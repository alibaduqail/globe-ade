#!/usr/bin/env python3
"""Records real Claude Code sessions as fixtures.

Each scenario starts `claude` in print mode with JSON streaming in both
directions, plays a short script against it, and writes what crossed the pipe
to <out>/<scenario>.jsonl, one JSON object per line:

    {"t": 1847, "dir": "out", "msg": {...}}     a line Claude Code emitted
    {"t": 1850, "dir": "in", "msg": {...}}      a line the host sent
    {"t": 2741, "dir": "host", "msg": {...}}    something the host did to the process
    {"t": 2790, "dir": "end", "msg": {...}}     how the process ended

`t` is milliseconds since the process was started, as the host saw it. An "out"
line is stamped when the host finished reading it and an "in" line when the
host finished writing it, so two lines a few milliseconds apart may have
crossed in the pipe.

Recordings are committed, so nothing personal may reach them. Sessions run in
/tmp/globe-fixture/<scenario>, whose path names no user. Before writing, the
recorder removes the installed plugin and skill lists, the account's details,
settings and rate-limit figures, and the encrypted thinking payload. It
renumbers every id and moves every timestamp to start at 2026-01-01. It then
scans the result, and refuses to write if anything that looks personal is left.

Usage: scripts/record-claude-session.py <out-dir> [scenario ...]

Each run spends a little of the signed-in account's usage. The scenarios use
the cheapest model to keep that small. `models` sends no prompt and spends none.
The scenarios in OFFLINE use no account. They run against `stand_in_api.py`,
with a settings folder of their own.
"""

import base64
import datetime
import json
import math
import os
import queue
import re
import shutil
import signal
import struct
import subprocess
import sys
import threading
import time
import zlib

from stand_in_api import Api, error, reply, text as words, tool as use

MODEL = "haiku"
TIMEOUT_S = 120
ROOT = "/tmp/globe-fixture"

# Variables Claude Code sets for its own children. A recorded session must
# look like one a separate host started, so they are removed.
INHERITED = (
    "CLAUDECODE",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_CODE_TASK_LIST_ID",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
)

# What could sign an offline session in to a real account.
CREDENTIALS = ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN")

# Routes permission prompts to the host over the same pipe.
ASK_HOST = ("--permission-prompt-tool", "stdio")

EOF = object()


class Failed(Exception):
    """The session did not do what the scenario's script expected."""


class Session:
    def __init__(self, workdir, extra_args, extra_env):
        without = (*INHERITED, *CREDENTIALS) if extra_env else INHERITED
        env = {k: v for k, v in os.environ.items() if k not in without} | extra_env
        self.workdir = workdir
        self.log = []
        self.lock = threading.Lock()
        self.inbox = queue.Queue()
        self.stderr = []
        self.started = time.monotonic()
        self.proc = subprocess.Popen(
            [
                "claude",
                "--print",
                "--model", MODEL,
                "--setting-sources", "user",
                "--safe-mode",
                "--strict-mcp-config",
                "--input-format", "stream-json",
                "--output-format", "stream-json",
                "--include-partial-messages",
                "--verbose",
                *extra_args,
            ],
            cwd=workdir,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.reader = threading.Thread(target=self._read_stdout, daemon=True)
        self.errors = threading.Thread(target=self._read_stderr, daemon=True)
        self.reader.start()
        self.errors.start()

    def _stamp(self, direction, msg):
        with self.lock:
            ms = round((time.monotonic() - self.started) * 1000)
            self.log.append({"t": ms, "dir": direction, "msg": msg})

    def _read_stdout(self):
        try:
            for line in self.proc.stdout:
                line = line.strip()
                if not line:
                    continue
                msg = json.loads(line)
                self._stamp("out", msg)
                self.inbox.put(msg)
        except Exception as error:  # reported to the waiting script
            self.inbox.put(Failed(f"could not read Claude Code's output: {error}"))
        self.inbox.put(EOF)

    def _read_stderr(self):
        # Read continuously so a chatty process cannot fill the pipe and stall.
        for line in self.proc.stderr:
            self.stderr.append(line)
            del self.stderr[:-40]

    def send(self, msg):
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()
        self._stamp("in", msg)

    def say(self, text):
        self.send({"type": "user", "message": {"role": "user", "content": text}})

    def note(self, action, **details):
        self._stamp("host", {"action": action, **details})

    def next(self, deadline, what):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise Failed(f"timed out waiting for {what}")
        try:
            msg = self.inbox.get(timeout=remaining)
        except queue.Empty:
            raise Failed(f"timed out waiting for {what}") from None
        if isinstance(msg, Failed):
            raise msg
        return msg

    def wait(self, wanted, what, timeout=TIMEOUT_S):
        """Returns the next emitted message for which wanted(msg) is true.

        Fails if the turn or the process ends first.
        """
        deadline = time.monotonic() + timeout
        while True:
            msg = self.next(deadline, what)
            if msg is EOF:
                raise Failed(f"claude exited while the script waited for {what}")
            if wanted(msg):
                return msg
            if msg.get("type") == "result":
                raise Failed(f"the turn ended before {what}: {msg.get('subtype')}")

    def wait_result(self, timeout=TIMEOUT_S):
        return self.wait(lambda m: m.get("type") == "result", "the turn's result", timeout)

    def wait_deltas(self, count):
        for _ in range(count):
            self.wait(
                lambda m: m.get("type") == "stream_event"
                and m["event"].get("type") == "content_block_delta",
                "streamed content",
            )

    def wait_exit(self, timeout=30):
        deadline = time.monotonic() + timeout
        while self.next(deadline, "the process to exit") is not EOF:
            pass

    def interrupt(self, request_id):
        self.send(
            {
                "type": "control_request",
                "request_id": request_id,
                "request": {"subtype": "interrupt"},
            }
        )

    def signal(self, sig):
        self.proc.send_signal(sig)
        self.note("signal", name=signal.Signals(sig).name)

    def close(self):
        """Ends the process and records how it ended."""
        forced = False
        if self.proc.poll() is None:
            self.proc.stdin.close()
            self.note("stdin_closed")
        try:
            self.proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            forced = True
            self.proc.kill()
            self.proc.wait()
        self.reader.join(timeout=10)
        self.errors.join(timeout=10)
        code = self.proc.returncode
        self._stamp(
            "end",
            {
                "exit_code": code if code >= 0 else None,
                "signal": signal.Signals(-code).name if code < 0 else None,
                "killed_by_recorder": forced,
                "stderr": "".join(self.stderr),
            },
        )


def is_permission_request(msg):
    return (
        msg.get("type") == "control_request"
        and msg.get("request", {}).get("subtype") == "can_use_tool"
    )


def wait_permission(session, tool_names, must_mention):
    """Waits for a permission request and checks it is the one the script expects.

    The scripts approve requests, so an unexpected one must stop the run.
    """
    msg = session.wait(is_permission_request, "a permission request")
    request = msg["request"]
    text = json.dumps(request.get("input"))
    outside = [
        path
        for path in re.findall(r"(?<![\w.])/[\w./-]+", text)
        if not path.startswith(("/private" + session.workdir, session.workdir, "/dev/null"))
    ]
    if request.get("tool_name") not in tool_names or must_mention not in text or outside:
        answer(session, msg, {"behavior": "deny", "message": "Not the expected request."})
        raise Failed(f"unexpected permission request: {request.get('tool_name')} {text}")
    return msg


def answer(session, request, decision):
    session.send(
        {
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request["request_id"],
                "response": decision,
            },
        }
    )


def allow(session, request, **extra):
    answer(
        session,
        request,
        {"behavior": "allow", "updatedInput": {**request["request"]["input"], **extra}},
    )


WRITE_HELLO = "Create a file named hello.txt that contains only the word hi."
COUNT = "Count from 1 to 300, one number per line, with no other text."


def text(session):
    session.say("In two sentences, say what a git worktree is.")
    session.wait_result()


def tool(session):
    session.say("Read notes.txt and tell me its first line.")
    session.wait_result()


def permission_allow(session):
    session.say(WRITE_HELLO)
    request = wait_permission(session, ("Bash", "Write"), "hello.txt")
    # A person takes time to decide. Wait, to record what the stream does meanwhile.
    time.sleep(1.5)
    allow(session, request)
    session.wait_result()


def permission_deny(session):
    session.say(WRITE_HELLO)
    request = wait_permission(session, ("Bash", "Write"), "hello.txt")
    answer(session, request, {"behavior": "deny", "message": "The user declined this change."})
    session.wait_result()


def permission_interrupt(session):
    session.say(WRITE_HELLO)
    wait_permission(session, ("Bash", "Write"), "hello.txt")
    time.sleep(0.5)
    session.interrupt("interrupt-1")
    session.wait_result()


def permission_mode(session):
    # The mode decides, so a request here ends the turn early and fails the script.
    session.say(WRITE_HELLO)
    msg = session.wait(
        lambda m: is_permission_request(m) or m.get("type") == "result", "the turn's result"
    )
    if is_permission_request(msg):
        answer(session, msg, {"behavior": "deny", "message": "Not the expected request."})
        raise Failed("this mode asked for permission")


def interrupt(session):
    session.say(COUNT)
    session.wait_deltas(12)
    session.interrupt("interrupt-1")
    session.wait_result()


def interrupt_then_continue(session):
    interrupt(session)
    session.say("Reply with only the word: resumed.")
    session.wait_result()


def interrupt_tool(session):
    session.say("Run the shell command `sleep 20` and then reply with only: done.")
    # A plain sleep runs without a permission request.
    session.wait(
        lambda m: m.get("type") == "assistant"
        and any(block.get("type") == "tool_use" for block in m["message"]["content"]),
        "the tool call",
    )
    time.sleep(1.5)
    session.interrupt("interrupt-1")
    session.wait_result()


def two_turns(session):
    session.say("Reply with only the word: one.")
    session.wait_result()
    session.say("Reply with only the word: two.")
    session.wait_result()


def queued_prompt(session):
    session.say("Count from 1 to 40, one number per line, with no other text.")
    session.wait_deltas(5)
    session.say("Reply with only the word: second.")
    session.wait_result()
    # The second prompt may be folded into the first turn or get its own.
    try:
        session.wait_result(timeout=30)
    except Failed:
        session.note("no_second_result_within_30s")


def ask_question(session):
    session.say(
        "Use the AskUserQuestion tool to ask me whether I prefer tabs or spaces, "
        "with exactly those two options. Then reply with only my answer."
    )
    msg = session.wait(is_permission_request, "the question")
    request = msg["request"]
    if request.get("tool_name") != "AskUserQuestion":
        answer(session, msg, {"behavior": "deny", "message": "Not the expected request."})
        raise Failed(f"expected AskUserQuestion, got {request.get('tool_name')}")
    question = request["input"]["questions"][0]
    allow(session, msg, answers={question["question"]: question["options"][0]["label"]})
    session.wait_result()


def kill_mid_turn(session):
    session.say(COUNT)
    session.wait_deltas(12)
    session.signal(signal.SIGTERM)
    session.wait_exit()


def resume_missing(session):
    session.say("Reply with only the word: hello.")
    session.wait_exit()


def resume_first(session):
    session.say("Remember the word marigold. Reply with only: noted.")
    session.wait_result()


def resume_second(session):
    session.say("Which word did I ask you to remember? Reply with only that word.")
    session.wait_result()


def allow_for_session(session, msg):
    """Allows the call and everything the CLI suggests with it, for this session only."""
    request = msg["request"]
    suggested = request.get("permission_suggestions")
    if not suggested:
        answer(session, msg, {"behavior": "deny", "message": "Not the expected request."})
        raise Failed("the request came with no suggestion")
    answer(
        session,
        msg,
        {
            "behavior": "allow",
            "updatedInput": request["input"],
            "updatedPermissions": [{**rule, "destination": "session"} for rule in suggested],
        },
    )


def run_unasked(session, text):
    """The turn must end without asking the host."""
    session.say(text)
    msg = session.wait(
        lambda m: is_permission_request(m) or m.get("type") == "result", "the turn's result"
    )
    if is_permission_request(msg):
        answer(session, msg, {"behavior": "deny", "message": "Not the expected request."})
        raise Failed("it asked again")


def ask_and_deny(session, text, tools, must_mention):
    session.say(text)
    request = wait_permission(session, tools, must_mention)
    answer(session, request, {"behavior": "deny", "message": "The user declined this change."})
    session.wait_result()


def run_exactly(command):
    return f"Run exactly this with the Bash tool, then reply with only: done.\n\n{command}"


def write_exactly(name):
    return f"Use the Write tool to create {name} containing only the word hi. Then reply with only: done."


def session_rule(session):
    command = run_exactly('python3 -c "print(6 * 7)"')
    session.say(command)
    allow_for_session(session, wait_permission(session, ("Bash",), "6 * 7"))
    session.wait_result()
    run_unasked(session, command)
    ask_and_deny(session, run_exactly('python3 -c "print(6 * 8)"'), ("Bash",), "6 * 8")
    # What the CLI suggests for a redirect does not cover the file it writes, so it asks again.
    redirect = run_exactly("date > first.txt")
    session.say(redirect)
    allow_for_session(session, wait_permission(session, ("Bash",), "first.txt"))
    session.wait_result()
    ask_and_deny(session, redirect, ("Bash",), "first.txt")
    wrote_no_settings(session)


def session_rule_resumed(session):
    command = run_exactly('python3 -c "print(6 * 7)"')
    ask_and_deny(session, command, ("Bash",), "6 * 7")


def wrote_no_settings(session):
    """A grant for the session must not reach the project's files."""
    if os.path.exists(os.path.join(session.workdir, ".claude")):
        raise Failed("it wrote settings into the project")


def session_edits_resumed(session):
    ask_and_deny(session, write_exactly("third.txt"), ("Write",), "third.txt")


def session_edits(session):
    session.say(write_exactly("first.txt"))
    allow_for_session(session, wait_permission(session, ("Write",), "first.txt"))
    session.wait_result()
    run_unasked(session, write_exactly("second.txt"))
    run_unasked(session, run_exactly("rm second.txt"))
    wrote_no_settings(session)


def background_command(session):
    session.say("Run the build in the background.")
    session.wait_result()
    session.wait_result()


def background_agents(session):
    session.say("Ask two helpers.")
    request = wait_permission(session, ("Bash",), "second.txt")
    session.wait_result()
    # The first helper is done, and the second still waits for an answer.
    session.wait_result()
    allow(session, request)
    session.wait_result()


def background_interrupt(session):
    session.say("Run the build in the background.")
    session.wait_result()
    session.wait_deltas(5)
    session.interrupt("interrupt-1")
    session.wait_result()


def background_stop(session):
    session.say("Ask a helper and run the build.")
    wait_permission(session, ("Bash",), "second.txt")
    session.wait_result()
    session.interrupt("interrupt-1")
    left = session.wait(is_task_list, "the tasks that go on")["tasks"]
    session.wait(is_answer, "the answer to the interrupt")
    for task in left:
        session.send(
            {
                "type": "control_request",
                "request_id": f"stop-{task['task_id']}",
                "request": {"subtype": "stop_task", "task_id": task["task_id"]},
            }
        )
        session.wait(is_answer, "the answer to a stop")
    # Long enough to see that no turn follows.
    time.sleep(1.5)


def background_prompt(session):
    session.say("Run the build in the background.")
    session.wait_result()
    session.wait(lambda m: m.get("subtype") == "task_notification", "the end of the build")
    # It crosses the turn that Claude Code starts by itself.
    session.say("Say hello.")
    session.wait_result()
    session.wait_result()


def foreground_agent(session):
    session.say("Ask a helper.")
    allow(session, wait_permission(session, ("Bash",), "second.txt"))
    session.wait_result()


def is_task_list(msg):
    return msg.get("subtype") == "background_tasks_changed"


def is_answer(msg):
    return msg.get("type") == "control_response"


def one_turn(session):
    session.say("Say hello.")
    session.wait_result()


def png(width, height, color):
    """A picture in one color."""

    def chunk(kind, data):
        check = zlib.crc32(kind + data)
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", check)

    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    rows = (b"\0" + bytes(color) * width) * height
    parts = chunk(b"IHDR", head), chunk(b"IDAT", zlib.compress(rows)), chunk(b"IEND", b"")
    return b"\x89PNG\r\n\x1a\n" + b"".join(parts)


def picture_block(data):
    source = {"type": "base64", "media_type": "image/png", "data": base64.b64encode(data).decode()}
    return {"type": "image", "source": source}


def pictures(session):
    """Two pictures with words, and one without."""
    orange, blue = png(60, 40, (255, 64, 32)), png(40, 60, (32, 64, 255))
    said = {"type": "text", "text": "Which colors are these?"}
    session.say([picture_block(orange), picture_block(blue), said])
    session.wait_result()
    session.say([picture_block(orange)])
    session.wait_result()


def refused_request(session):
    session.say("Write the date.")
    request = wait_permission(session, ("Bash",), "second.txt")
    session.send(
        {
            "type": "control_response",
            "response": {
                "subtype": "error",
                "request_id": request["request_id"],
                "error": "Globe can't answer this request.",
            },
        }
    )
    session.wait_result()


def models(session):
    for request_id, request in (
        ("models", {"subtype": "initialize"}),
        ("settings", {"subtype": "get_settings"}),
        ("model", {"subtype": "set_model", "model": "opus"}),
        ("effort", {"subtype": "get_settings"}),
    ):
        session.send(
            {"type": "control_request", "request_id": request_id, "request": request}
        )
        session.wait(
            lambda m: m.get("type") == "control_response"
            and m["response"].get("request_id") == request_id,
            f"the answer about {request_id}",
        )


def plan(session):
    def asked(tool):
        return session.wait(
            lambda m: m.get("type") == "control_request"
            and m["request"].get("tool_name") == tool,
            f"the request for {tool}",
            30,
        )

    session.say("Date the notes. Show me a plan first.")
    answer(
        session,
        asked("ExitPlanMode"),
        {"behavior": "deny", "message": "Ask first which file to change."},
    )
    allow(session, asked("ExitPlanMode"))
    allow(session, asked("Bash"))
    session.wait_result()


def plan_usage(session):
    # Without `skip_behaviors`, the CLI first reads every transcript on the computer.
    for request_id, request in (
        ("models", {"subtype": "initialize"}),
        ("usage", {"subtype": "get_usage", "skip_behaviors": True}),
    ):
        session.send(
            {"type": "control_request", "request_id": request_id, "request": request}
        )
        session.wait(
            lambda m: m.get("type") == "control_response"
            and m["response"].get("request_id") == request_id,
            f"the answer about {request_id}",
            30,
        )
    session.say("Reply with only the word: ok.")
    session.wait_result()


# name -> list of (output file, script, extra arguments). A later entry may
# use the session id of the first through the "{session}" placeholder.
SCENARIOS = {
    "models": [("models", models, ("--no-session-persistence",))],
    "plan-usage": [("plan-usage", plan_usage, ("--no-session-persistence",))],
    "text": [("text", text, ())],
    "tool": [("tool", tool, ())],
    "permission-allow": [("permission-allow", permission_allow, ASK_HOST)],
    "permission-deny": [("permission-deny", permission_deny, ASK_HOST)],
    "permission-interrupt": [("permission-interrupt", permission_interrupt, ASK_HOST)],
    "permission-auto": [
        ("permission-auto", permission_mode, (*ASK_HOST, "--permission-mode", "auto")),
    ],
    "permission-bypass": [
        ("permission-bypass", permission_mode, (*ASK_HOST, "--permission-mode", "bypassPermissions")),
    ],
    "ask-question": [("ask-question", ask_question, ASK_HOST)],
    "session-rule": [
        ("session-rule-1", session_rule, (*ASK_HOST, "--permission-mode", "manual")),
        (
            "session-rule-2",
            session_rule_resumed,
            (*ASK_HOST, "--permission-mode", "manual", "--resume", "{session}"),
        ),
    ],
    "session-edits": [
        ("session-edits-1", session_edits, (*ASK_HOST, "--permission-mode", "manual")),
        (
            "session-edits-2",
            session_edits_resumed,
            (*ASK_HOST, "--permission-mode", "manual", "--resume", "{session}"),
        ),
    ],
    "interrupt": [("interrupt", interrupt, ())],
    "interrupt-then-continue": [("interrupt-then-continue", interrupt_then_continue, ())],
    "interrupt-tool": [("interrupt-tool", interrupt_tool, ())],
    "two-turns": [("two-turns", two_turns, ())],
    "queued-prompt": [("queued-prompt", queued_prompt, ())],
    "kill-mid-turn": [("kill-mid-turn", kill_mid_turn, ())],
    "resume": [
        ("resume-1", resume_first, ()),
        ("resume-2", resume_second, ("--resume", "{session}")),
    ],
    "resume-missing": [
        ("resume-missing", resume_missing, ("--resume", "00000000-0000-4000-8000-000000000000")),
    ],
}


BUILD = use("Bash", command="sleep 1; echo built", description="Build", run_in_background=True)
DATE = use("Bash", command="date > second.txt", description="Write the date")
ONE_COMMAND = [
    ("<task-notification>", reply(words("The build is done. " * 6, chunks=24, pause=0.02))),
    ("Say hello.", reply(words("Hello."))),
    ("running in background", reply(words("It builds in the background."))),
    ("Run the build", reply(BUILD)),
]


def helper(name, prompt, **more):
    return use(
        "Agent", description=name, prompt=prompt, subagent_type="general-purpose", **more
    )


HELPERS = [
    ("<task-notification>", reply(words("One helper is done."))),
    ("agent launched", reply(words("The helpers are at work."), after=0.5)),
    ("FIRST", reply(words("There was nothing to do."), after=1.5)),
    ("SECOND", reply(words("I will write the date."), DATE)),
    ("tool_result", reply(words("The date is written."))),
    ("Ask two helpers", reply(helper("Look around", "FIRST"), helper("Write the date", "SECOND"))),
    ("Ask a helper and", reply(helper("Write the date", "SECOND"), BUILD)),
    ("Ask a helper", reply(helper("Write the date", "SECOND", run_in_background=False))),
    ("Write the date", reply(DATE)),
]


def write_plan(words):
    """Writes the plan where Claude Code tells the model to."""

    def answer(body):
        file = re.search(r'/[^\s"\\]*/plans/[a-z0-9-]+\.md', json.dumps(body)).group(0)
        return reply(use("Write", file_path=file, content=words))

    return answer


PLAN = [
    ("has been updated", reply(use("ExitPlanMode"))),
    ("Ask first", write_plan("# Date the notes\n\n1. Ask which file.\n2. Write the date.\n")),
    ("File created", reply(use("ExitPlanMode"))),
    ("approved your plan", reply(words("I will write the date."), DATE)),
    ("tool_result", reply(words("The date is written."))),
    ("Date the notes", write_plan("# Date the notes\n\n1. Write the date.\n")),
]


def refusal(status, kind, message, **more):
    return [("Say hello.", error(status, kind, message, **more)), ("Say hello.", reply(words("Hello.")))]


PICTURES = [
    ("Which colors", reply(words("Orange and blue."))),
    ('"type": "image"', reply(words("Orange again."))),
]

# In 2030, so that recording again gives the same words.
RESET = "1893456000"
LIMIT = refusal(
    429,
    "rate_limit_error",
    "This request would exceed your account's rate limit.",
    x_should_retry="false",
    anthropic_ratelimit_unified_status="rejected",
    anthropic_ratelimit_unified_reset=RESET,
    anthropic_ratelimit_unified_representative_claim="five_hour",
)
API_KEY = {"ANTHROPIC_API_KEY": "not-a-key"}
SUBSCRIPTION = {"CLAUDE_CODE_OAUTH_TOKEN": "not-a-token"}

# name -> what the stand-in for the API answers, and how the session signs in.
OFFLINE = {
    "background-agents": (HELPERS, API_KEY),
    "background-command": (ONE_COMMAND, API_KEY),
    "background-interrupt": (ONE_COMMAND, API_KEY),
    "background-prompt": (ONE_COMMAND, API_KEY),
    "background-stop": (HELPERS, API_KEY),
    "subagent": (HELPERS, API_KEY),
    "refused-request": (HELPERS, API_KEY),
    "retry": (refusal(529, "overloaded_error", "Overloaded", times=3), API_KEY),
    "usage-limit": (LIMIT, SUBSCRIPTION),
    "api-error": (refusal(400, "invalid_request_error", "The request is not valid."), API_KEY),
    "signed-out": ([], {}),
    # The rules match what Claude Code passes on, so a reply that names a color proves that
    # the API got a picture.
    "pictures": (PICTURES, API_KEY),
    "plan": (PLAN, API_KEY),
}
MANUAL = (*ASK_HOST, "--permission-mode", "manual")
SCENARIOS |= {
    "background-agents": [("background-agents", background_agents, MANUAL)],
    "background-command": [("background-command", background_command, MANUAL)],
    "background-interrupt": [("background-interrupt", background_interrupt, MANUAL)],
    "background-prompt": [("background-prompt", background_prompt, MANUAL)],
    "background-stop": [("background-stop", background_stop, MANUAL)],
    "subagent": [("subagent", foreground_agent, MANUAL)],
    "refused-request": [("refused-request", refused_request, MANUAL)],
    "retry": [("retry", one_turn, MANUAL)],
    "usage-limit": [("usage-limit", one_turn, MANUAL)],
    "api-error": [("api-error", one_turn, MANUAL)],
    "signed-out": [("signed-out", one_turn, MANUAL)],
    "pictures": [("pictures", pictures, MANUAL)],
    "plan": [("plan", plan, (*ASK_HOST, "--permission-mode", "plan"))],
}


def offline(name):
    """The API stand-in for a scenario, and what sends Claude Code to it."""
    rules, account = OFFLINE[name]
    api = Api(rules)
    return api, {
        "ANTHROPIC_BASE_URL": api.url,
        "CLAUDE_CONFIG_DIR": os.path.join(ROOT, "config"),
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "DISABLE_TELEMETRY": "1",
        # The words of a limit name the time zone.
        "TZ": "UTC",
        **account,
    }


UUID = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
ID = re.compile(rf"\b(?:{UUID}|(?:msg|req|toolu)_[A-Za-z0-9]{{8,}})\b")
STAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z")
EPOCH = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)
LEAKS = (
    re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+"),
    re.compile(r"/(?:Users|home)/"),
    re.compile(r"sk-ant-|Bearer |/var/folders/"),
)


def made_up(i, limit):
    """One limit of a plan with figures that are nobody's."""
    kept = {key: limit.get(key) for key in ("kind", "group", "severity", "scope", "scope_key")}
    used = 12.4 + 20 * i
    return kept | {
        "percent": math.ceil(used),
        "percent_precise": round(used, 1),
        "resets_at": "2030-01-01T00:00:00+00:00",
    }


class Scrubber:
    """Removes what is personal from a recording, the same way every time."""

    def __init__(self, offline):
        self.offline = offline
        self.ids = {}
        self.tasks = {}
        self.first_stamp = None
        self.signed_blocks = set()

    def _id(self, match):
        found = match.group(0)
        if found == "00000000-0000-4000-8000-000000000000":
            return found
        if found not in self.ids:
            n = len(self.ids) + 1
            prefix = found.split("_")[0] + "_" if "_" in found else None
            self.ids[found] = (
                f"{prefix}{n:06d}" if prefix else f"00000000-0000-4000-8000-{n:012d}"
            )
        return self.ids[found]

    def _stamp(self, match):
        at = datetime.datetime.strptime(match.group(0), "%Y-%m-%dT%H:%M:%S.%fZ").replace(
            tzinfo=datetime.timezone.utc
        )
        if self.first_stamp is None:
            self.first_stamp = at
        moved = EPOCH + (at - self.first_stamp)
        return moved.strftime("%Y-%m-%dT%H:%M:%S.") + f"{moved.microsecond // 1000:03d}Z"

    def _task(self, task):
        """Notes the ids of a background task, and moves its times."""
        for key in ("task_id", "run_id"):
            if key in task:
                names = [name for name in self.tasks.values() if name.startswith(key[:-3])]
                self.tasks.setdefault(task[key], f"{key[:-3]}-{len(names) + 1}")
        moved = dict(task)
        for key in ("start_time", "end_time"):
            if key in task:
                since = task[key] / 1000 - self.first_stamp.timestamp()
                moved[key] = round((EPOCH.timestamp() + since) * 1000)
        return moved

    def message(self, msg):
        if msg.get("type") == "system" and "task" in msg.get("subtype", ""):
            msg = self._task(msg)
            if "tasks" in msg:
                msg["tasks"] = [self._task(task) for task in msg["tasks"]]
            if "patch" in msg:
                msg["patch"] = self._task(msg["patch"])
        if msg.get("type") == "system" and msg.get("subtype") == "init":
            msg = {
                **msg,
                "plugins": [],
                "skills": [],
                "slash_commands": [],
                "terminal_slash_commands": [],
                "messaging_socket_path": "/tmp/cc-socks/0.sock",
            }
        # These answers also hold the account, its settings and its plugins.
        if msg.get("type") == "control_response":
            answer = msg["response"].get("response") or {}
            if "models" in answer:
                answer = {"models": answer["models"]}
            elif "applied" in answer:
                applied = answer["applied"]
                answer = {"applied": {key: applied.get(key) for key in ("model", "effort")}}
            elif "rate_limits" in answer:
                limits = (answer["rate_limits"] or {}).get("limits") or []
                answer = {"rate_limits": {"limits": [made_up(*limit) for limit in enumerate(limits)]}}
            if "response" in msg["response"]:
                msg = {**msg, "response": {**msg["response"], "response": answer}}
        if msg.get("type") == "rate_limit_event":
            info = msg.get("rate_limit_info", {})
            # A real account's figures are nobody's business. These are made up.
            kept = {"status": info.get("status"), "rateLimitType": info.get("rateLimitType")}
            if windows := info.get("unifiedWindows"):
                kept["resetsAt"] = int(RESET)
                kept["unifiedWindows"] = {
                    name: {"utilization": 0.12 + 0.2 * i, "resetsAt": int(RESET), "status": "allowed"}
                    for i, name in enumerate(windows)
                }
            if self.offline:
                kept = info
            msg = {**msg, "rate_limit_info": kept}
        # A thinking block's signature holds the model's thinking, encrypted.
        if msg.get("type") == "stream_event":
            delta = msg["event"].get("delta", {})
            if delta.get("type") == "signature_delta":
                # Joined, a block's pieces must still equal its snapshot.
                block = (msg.get("api_message_id"), msg["event"].get("index"))
                piece = "" if block in self.signed_blocks else "scrubbed"
                self.signed_blocks.add(block)
                event = {**msg["event"], "delta": {**delta, "signature": piece}}
                msg = {**msg, "event": event}
        if msg.get("type") == "assistant":
            content = [
                {**block, "signature": "scrubbed"} if "signature" in block else block
                for block in msg["message"]["content"]
            ]
            msg = {**msg, "message": {**msg["message"], "content": content}}

        text = json.dumps(msg, ensure_ascii=False)
        text = STAMP.sub(self._stamp, ID.sub(self._id, text))
        # A plan's file has a new name each time.
        text = re.sub(r"/plans/[a-z0-9-]+\.md", "/plans/plan.md", text)
        # The folder for a task's output is named after the user's number.
        text = re.sub(r"/claude-\d+/", "/claude-0/", text)
        for task, name in self.tasks.items():
            text = text.replace(task, name)
        msg = json.loads(text)
        if "credential_expires_at" in msg:
            msg["credential_expires_at"] = "2027-01-01T00:00:00.000Z"
        return msg


def streamed_text(log):
    """Everything the model streamed, joined, so a leak split across chunks shows."""
    parts = []
    for entry in log:
        if entry["msg"].get("type") != "stream_event":
            continue
        delta = entry["msg"]["event"].get("delta", {})
        parts.append(delta.get("text") or delta.get("partial_json") or delta.get("thinking") or "")
    return "".join(parts)


def check_clean(log):
    user = os.path.basename(os.path.expanduser("~"))
    haystack = json.dumps(log, ensure_ascii=False) + streamed_text(log)
    if user and user in haystack:
        raise Failed("the recording names the home directory")
    for leak in LEAKS:
        found = leak.search(haystack)
        if found and found.group(0) != "fixture@example.com":
            raise Failed(f"the recording contains {found.group(0)!r}")


def make_workdir(name):
    workdir = os.path.join(ROOT, name)
    os.mkdir(workdir)
    with open(os.path.join(workdir, "notes.txt"), "w") as f:
        f.write("First line of the notes.\nSecond line.\n")
    git = ["git", "-c", "user.name=fixture", "-c", "user.email=fixture@example.com"]
    subprocess.run(["git", "init", "-q", workdir], check=True)
    subprocess.run([*git, "-C", workdir, "add", "-A"], check=True)
    subprocess.run([*git, "-C", workdir, "commit", "-q", "-m", "Add notes"], check=True)
    return workdir


def record(file_name, script, extra_args, extra_env, workdir, out_dir, scrubber):
    session = Session(workdir, extra_args, extra_env)
    failure = None
    try:
        script(session)
    except Failed as error:
        failure = error
    finally:
        session.close()
    if failure:
        tail = session.log[-1]["msg"]["stderr"].strip()
        raise Failed(f"{file_name}: {failure}" + (f"\n{tail}" if tail else ""))

    raw_session = next(
        (e["msg"]["session_id"] for e in session.log if e["msg"].get("session_id")), None
    )
    log = [{**entry, "msg": scrubber.message(entry["msg"])} for entry in session.log]
    check_clean(log)

    # Write beside the target and rename, so a failed run never damages a good file.
    path = os.path.join(out_dir, f"{file_name}.jsonl")
    with open(path + ".tmp", "w") as f:
        for entry in log:
            f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    os.replace(path + ".tmp", path)
    end = log[-1]["msg"]
    print(f"{file_name}: {len(log)} lines, exit {end['exit_code']}, signal {end['signal']}")
    return raw_session


def run(names, out_dir):
    unknown = [name for name in names if name not in SCENARIOS]
    if unknown:
        raise SystemExit(f"unknown scenario: {', '.join(unknown)}\nknown: {', '.join(SCENARIOS)}")
    os.makedirs(out_dir, exist_ok=True)
    try:
        os.mkdir(ROOT)
    except FileExistsError:
        raise SystemExit(
            f"{ROOT} exists. Another recording is running, or one crashed. "
            "Remove it if no recording is running."
        ) from None

    failures = []
    try:
        for name in names:
            workdir = make_workdir(name)
            scrubber = Scrubber(name in OFFLINE)
            first_session = None
            api, env = offline(name) if name in OFFLINE else (None, {})
            try:
                for file_name, script, extra_args in SCENARIOS[name]:
                    args = [arg.replace("{session}", first_session or "") for arg in extra_args]
                    session = record(file_name, script, args, env, workdir, out_dir, scrubber)
                    first_session = first_session or session
            except Failed as error:
                failures.append(str(error))
                print(f"FAILED {error}", file=sys.stderr)
            finally:
                if api:
                    api.close()
    finally:
        shutil.rmtree(ROOT, ignore_errors=True)
    if failures:
        raise SystemExit(f"{len(failures)} scenario(s) failed")


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1].startswith("-"):
        raise SystemExit(__doc__)
    run(sys.argv[2:] or list(SCENARIOS), sys.argv[1])
