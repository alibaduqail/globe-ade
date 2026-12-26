"""A stand-in for the Anthropic API, for recording what an account can't.

It answers Claude Code's own requests on this machine, so a recording costs
nothing and shows cases that can't be asked for: a limit, an overloaded
service, or a subagent that asks for permission just as the main turn ends.

A scenario gives it rules, each a piece of text and a reply. The first rule
whose text is in the newest message that Claude Code sent decides. A reply can
also be a function that makes it from the request.
"""

import http.server
import itertools
import json
import threading
import time


def text(words, chunks=1, pause=0.0):
    """A text block, streamed in this many equal pieces."""
    return {"type": "text", "text": words, "chunks": chunks, "pause": pause}


def tool(name, **input):
    return {"type": "tool_use", "name": name, "input": input}


def reply(*blocks, after=0.0):
    return {"blocks": blocks, "after": after}


def error(status, kind, message, times=None, **headers):
    """An error for the first `times` requests that match, or for every one."""
    return {
        "status": status,
        "body": {"type": "error", "error": {"type": kind, "message": message}},
        "headers": {name.replace("_", "-"): value for name, value in headers.items()},
        "left": times,
    }


class Api:
    def __init__(self, rules):
        numbers = itertools.count(1)
        rules = [(wanted, answer if callable(answer) else dict(answer)) for wanted, answer in rules]
        lock = threading.Lock()

        def choose(body):
            newest = json.dumps(newest_message(body.get("messages", [])))
            with lock:
                for wanted, answer in rules:
                    if wanted not in newest:
                        continue
                    if callable(answer):
                        return answer(body)
                    if answer.get("left") == 0:
                        continue
                    if answer.get("left"):
                        answer["left"] -= 1
                    return answer
            return reply(text("Nothing to do."))

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def do_GET(self):
                self.fail(404, {"type": "error"}, {})

            do_HEAD = do_GET

            def do_POST(self):
                size = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(size) or b"{}")
                if not self.path.startswith("/v1/messages") or "count_tokens" in self.path:
                    return self.fail(404, {"type": "error"}, {})
                answer = choose(body)
                if "status" in answer:
                    return self.fail(answer["status"], answer["body"], answer["headers"])
                time.sleep(answer["after"])
                try:
                    self.stream(body["model"], answer["blocks"])
                except (BrokenPipeError, ConnectionResetError):
                    pass  # Claude Code hangs up when it is interrupted.

            def fail(self, status, body, headers):
                body = json.dumps(body).encode()
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def event(self, kind, **fields):
                data = json.dumps({"type": kind, **fields})
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()

            def stream(self, model, blocks):
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                self.send_header("connection", "close")
                self.end_headers()
                self.close_connection = True
                self.event(
                    "message_start",
                    message={
                        "id": f"msg_{next(numbers):08d}",
                        "type": "message",
                        "role": "assistant",
                        "model": model,
                        "content": [],
                        "stop_reason": None,
                        "stop_sequence": None,
                        "usage": {"input_tokens": 10, "output_tokens": 1},
                    },
                )
                for index, block in enumerate(blocks):
                    self.block(index, block)
                stop = "tool_use" if blocks[-1]["type"] == "tool_use" else "end_turn"
                self.event(
                    "message_delta",
                    delta={"stop_reason": stop, "stop_sequence": None},
                    usage={"output_tokens": 5},
                )
                self.event("message_stop")

            def block(self, index, block):
                if block["type"] == "text":
                    start = {"type": "text", "text": ""}
                    words, size = block["text"], -(-len(block["text"]) // block["chunks"])
                    pieces = [words[i : i + size] for i in range(0, len(words), size)]
                    deltas = [{"type": "text_delta", "text": piece} for piece in pieces]
                else:
                    start = {
                        "type": "tool_use",
                        "id": f"toolu_{next(numbers):08d}",
                        "name": block["name"],
                        "input": {},
                    }
                    whole = json.dumps(block["input"])
                    deltas = [{"type": "input_json_delta", "partial_json": whole}]
                self.event("content_block_start", index=index, content_block=start)
                for delta in deltas:
                    self.event("content_block_delta", index=index, delta=delta)
                    time.sleep(block.get("pause", 0))
                self.event("content_block_stop", index=index)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


def newest_message(messages):
    """What the CLI added since the last reply, which can be several messages."""
    last = max((i for i, m in enumerate(messages) if m["role"] == "assistant"), default=-1)
    return [m for m in messages[last + 1 :] if m["role"] == "user"]
