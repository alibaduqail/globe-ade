#!/bin/sh
# Check Globe against a separate, trusted T3 Code checkout with the native test fixtures.
# Use a temporary profile and the scripted replay provider on loopback.
set -eu
umask 077
if [ "$#" -ne 1 ]; then
    echo "Usage: scripts/verify-replay.sh /path/to/t3code-rust-gpui" >&2
    exit 2
fi
repo=$(cd "$1" && pwd -P)
cd "$(dirname "$0")/.."
node=$(command -v node)
export T3_NODE="$node"
export T3_REPLAY_AGENT="$repo/apps/server/scripts/dev-replay-agent.ts"
export T3_NATIVE_SCRIPTS="$repo/apps/native/scripts"
if [ ! -f "$T3_REPLAY_AGENT" ] || [ ! -f "$T3_NATIVE_SCRIPTS/verify-serve.mjs" ] || \
    [ ! -d "$repo/apps/server/node_modules" ]; then
    echo "Use a T3 checkout with apps/native and the server dependencies installed." >&2
    exit 2
fi

cargo build --locked --workspace --bin globe --example probe
target=$(cargo metadata --locked --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
tmp=$(mktemp -d /tmp/globe-replay.XXXXXXXX)
pid=
cleanup() {
    if [ -n "${pid:-}" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mkdir -p "$tmp/home" "$tmp/project" "$tmp/client"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$tmp/client" XDG_CONFIG_HOME="$tmp/client/.config"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
# Compile T3's own authoring examples without evaluating TypeScript. Only
# replace its fictional project ID with the absolute local fixture path.
python3 -B - "$target/debug/globe" "$repo/evals/workflow-authoring/fixtures" "$tmp/project" <<'PY'
import json, subprocess, sys
from pathlib import Path

binary, folder, project = sys.argv[1:]
for fixture, name in [
    ("scheduled-agent-then-approval", "todo-sweep"),
    ("webhook-filter-and-dedupe", "deploy-watch"),
    ("replay-keeps-what-it-read", "stamp"),
    ("replay-reads-outside-a-step", None),
    ("replay-keeps-in-a-module", None),
]:
    source = (Path(folder) / (fixture + ".ts")).read_text(encoding="utf-8")
    source = source.replace('"proj-1"', json.dumps(project))
    result = subprocess.run([binary, "workflow", "validate", "-"], input=source,
                            capture_output=True, text=True, timeout=20)
    if name:
        assert result.returncode == 0, (fixture, result.stderr)
        assert result.stdout.startswith(f"Valid workflow {name} v1 "), result.stdout
    else:
        assert result.returncode > 0 and "workflow at line" in result.stderr, (fixture, result)
print("Validated three T3 workflow examples and rejected both unrecorded time reads.")
PY

cargo test --workspace --locked --lib --test direct --test acp -- --ignored --test-threads=1 \
    upstream_runtime_opens_a_native_session upstream_mobile_runs_an_existing_task_from_a_visible_widget \
    upstream_schemas_accept_the_native_protocol shell::agents::integration:: t3_replay_

git -C "$tmp/project" init --quiet -b main
printf '# Replay project\n' >"$tmp/project/README.md"
printf '\357\273\277Café 🦀\r\nFirst\r\n' >"$tmp/project/save-fixture.txt"
git -C "$tmp/project" add README.md save-fixture.txt
git -C "$tmp/project" -c user.name=Replay -c user.email=replay@example.invalid -c commit.gpgsign=false -c core.hooksPath=/dev/null commit -qm "Start replay project"
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
T3_NATIVE_ENDPOINT="http://127.0.0.1:$port"
T3_NATIVE_TOKEN=$(openssl rand -hex 32)
t3="$tmp/home/.t3"
(
    cd "$tmp/project"
    # Exercise a known POSIX shell. A clean environment has no login shell
    # setting, so the upstream server would otherwise try its own fallbacks.
    exec env -i HOME="$tmp/home" TMPDIR="$tmp" LANG=en_US.UTF-8 CI=1 NO_COLOR=1 \
        SHELL=/bin/sh T3CODE_TERMINAL_SHELL=/bin/sh \
        PATH="$(dirname "$node"):/usr/bin:/bin:/usr/sbin:/sbin" DO_NOT_TRACK=1 \
        T3CODE_HOME="$t3" T3CODE_TELEMETRY_HOST=http://127.0.0.1:1 \
        T3CODE_DEV_SEED=0 T3CODE_DEV_AUTH_TOKEN="$T3_NATIVE_TOKEN" \
        "$node" "$repo/apps/server/src/bin.ts" --base-dir "$t3" --mode web \
        --port "$port" --host 127.0.0.1 --no-browser --dev-url http://127.0.0.1:1 \
        --auto-bootstrap-project-from-cwd "$tmp/project"
) >"$tmp/server.log" 2>&1 &
pid=$!
# A start-up error may include the one-time pairing URL. Keep the log private.
attempt=0
until curl -q -fsS --noproxy '*' --max-time 2 "$T3_NATIVE_ENDPOINT/.well-known/t3/environment" >/dev/null 2>&1; do
    if ! kill -0 "$pid" 2>/dev/null || [ "$attempt" -ge 180 ]; then
        echo "The disposable server did not become ready." >&2
        exit 1
    fi
    attempt=$((attempt+1))
    sleep 1
done
T3_NATIVE_REPLAY_PROJECT_ID=$(sqlite3 -readonly -init /dev/null "$t3/userdata/statev2.sqlite" 'SELECT project_id FROM projection_projects WHERE deleted_at IS NULL')
[ -n "$T3_NATIVE_REPLAY_PROJECT_ID" ]
unset T3_NATIVE_PAIRING_CODE T3_NATIVE_THREAD_ID T3_NATIVE_REPLAY_WORKTREE T3_NATIVE_REPLAY_EDIT T3_NATIVE_REPLAY_READY T3_NATIVE_REPLAY_ACTION
unset T3_NATIVE_REPLAY_IMAGE T3_NATIVE_REPLAY_PLAN
export T3_NATIVE_ENDPOINT T3_NATIVE_TOKEN T3_NATIVE_REPLAY_PROJECT_ID
# A new environment can answer HTTP before provider discovery completes.
# Only retry a read-only probe. Launch and dispatch are never retried.
attempt=0
until T3_NATIVE_REPLAY_READY=1 "$target/debug/examples/probe" >"$tmp/ready.log" 2>&1; do
    if ! kill -0 "$pid" 2>/dev/null || [ "$attempt" -ge 45 ]; then
        cat "$tmp/ready.log" >&2
        exit 1
    fi
    attempt=$((attempt+1))
    sleep 1
done
for action in turn approval question interrupt files terminal; do
    T3_NATIVE_REPLAY_ACTION="$action" "$target/debug/examples/probe"
done
T3_NATIVE_REPLAY_IMAGE=1 T3_NATIVE_REPLAY_PLAN=1 "$target/debug/examples/probe"
T3_NATIVE_REPLAY_ACTION=changes T3_NATIVE_REPLAY_EDIT=1 python3 - "$target/debug/examples/probe" "$tmp/project/README.md" "$tmp/changes-id" <<'PY'
import subprocess, sys
from pathlib import Path
file = Path(sys.argv[2])
with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as probe:
    edited = False
    for line in probe.stdout:
        if line.startswith("Fixture thread "):
            thread_id = line.removeprefix("Fixture thread ").strip()
            assert thread_id and len(thread_id) <= 256 and thread_id.isprintable()
            Path(sys.argv[3]).write_text(thread_id)
            continue
        print(line, end="")
        if line.strip() == "Ready for fixture edit.":
            assert not edited
            with file.open("a") as readme:
                readme.write("Globe checkpoint proof\n")
            edited = True
            probe.stdin.write("edited\n")
            probe.stdin.flush()
    if probe.wait(timeout=10) != 0 or not edited:
        raise SystemExit("The first-to-second turn diff did not verify.")
PY
export T3_NATIVE_EDIT_FIXTURE="$tmp/project"
T3_NATIVE_CHANGES_ID=$(cat "$tmp/changes-id")
export T3_NATIVE_CHANGES_ID
cargo test --workspace --locked --lib -- --ignored --test-threads=1 \
    shell::server::tests::replay_through_the_native_window \
    shell::server::tests::connected_write::concurrent_disk_edits_require_review_before_saving
printf '\357\273\277A second update\r\n' | cmp - "$tmp/project/save-fixture.txt"
echo "The editor preserved the server file's byte order mark and CRLF endings."
# The window asked for a worktree. Check the persisted checkout independently
# of the fields the client displayed, before stopping the owning server.
checkout=$(sqlite3 -readonly -init /dev/null "$t3/userdata/statev2.sqlite" \
    "SELECT json_extract(payload_json, '$.worktreePath') FROM orchestration_v2_projection_threads WHERE json_extract(payload_json, '$.worktreePath') IS NOT NULL")
test -n "$checkout"
test "$checkout" != "$tmp/project"
test -f "$checkout/.git"
test "$(git -C "$tmp/project" rev-parse HEAD)" = "$(git -C "$checkout" rev-parse HEAD)"
test "$(git -C "$checkout" symbolic-ref --short HEAD)" != main
echo "The server prepared a distinct branch and worktree at the project commit."

# Exercise the native importer with a closed snapshot and a profile with
# neither Claude nor Codex present. The original server remains live.
backup="$tmp/backup.sqlite"
sqlite3 -readonly -init /dev/null "$t3/userdata/statev2.sqlite" ".backup '$backup'"
cp "$backup" "$tmp/original"
profile="$tmp/reader"
mkdir -p "$profile"
read_backup() {
    env -i HOME="$profile" XDG_CONFIG_HOME="$profile/.config" PATH=/usr/bin:/bin LANG=en_US.UTF-8 \
        "$target/debug/globe" import-t3 "$backup" "$tmp/project"
}
read_backup
read_backup | grep -F 'New projects 0 · New threads 0 ·'
cmp "$tmp/original" "$backup"
test ! -e "$backup-wal"
test ! -e "$backup-shm"
python3 - "$profile" "$backup" <<'PY'
import json, sqlite3, sys
from pathlib import Path
root = Path(sys.argv[1])
settings, = root.rglob("spaces.json")
assert len(json.loads(settings.read_text())["projects"]) == 1
threads = list((settings.parent / "threads" / "v2").rglob("meta.json"))
assert len(threads) >= 4, f"only {len(threads)} persisted threads"
with sqlite3.connect(Path(sys.argv[2]).as_uri() + "?immutable=1", uri=True) as db:
    conversations, = db.execute("SELECT COUNT(DISTINCT thread_id) FROM orchestration_v2_projection_messages WHERE role='user'").fetchone()
    commands, = db.execute("SELECT COUNT(*) FROM orchestration_v2_projection_turn_items WHERE type='command_execution'").fetchone()
assert len(threads) == conversations
turns = [turn for meta in threads for turn in json.loads(meta.with_name("snapshot.json").read_text())["turns"]]
work = [item["content"]["ToolCall"] for turn in turns for item in turn.get("items", []) if "ToolCall" in item["content"]]
assert len(work) >= commands > 0
assert any(turn.get("state") == {"Finished": "Interrupted"} for turn in turns)
assert all(not item.get("result", {}).get("output") for item in work if item.get("result"))
print(f"Reopened {len(threads)} imported threads with {len(work)} work records, source unchanged.")
PY
