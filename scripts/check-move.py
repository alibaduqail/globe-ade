#!/usr/bin/env python3
"""Run the move CLI between two disposable Git repositories and local Globe hosts."""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import subprocess
import sys
import tempfile
import time
import uuid

BINARY = Path(sys.argv[1]).resolve()


def env(home):
    return dict(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"), PATH="/usr/bin:/bin",
                GLOBE_FROM_TERMINAL="1", GIT_ALLOW_PROTOCOL="file", GIT_CONFIG_NOSYSTEM="1",
                GIT_CONFIG_GLOBAL="/dev/null", GIT_TERMINAL_PROMPT="0",
                GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                GIT_AUTHOR_EMAIL="user@example.invalid", GIT_COMMITTER_EMAIL="user@example.invalid")


def git(path, *args):
    return subprocess.check_output(["/usr/bin/git", *args], cwd=path, env=env(path.parent), timeout=20)


def run(home, *args, stdin=b""):
    return subprocess.run([BINARY, *args], env=env(home), cwd=home, input=stdin,
                          capture_output=True, timeout=60, check=True).stdout.decode().strip()


def error_of(home, *args):
    """The error of a command that must stop before it asks or changes anything."""
    done = subprocess.run([BINARY, *args], env=env(home), cwd=home, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=60)
    assert done.returncode != 0, done
    return done.stderr.decode()


def profile(home):
    return home / ("Library/Application Support" if sys.platform == "darwin" else ".config") / "Globe ADE"


def confirm(home, args, word, required, cancel=False, *, during_review=None, refused=None):
    master, slave = pty.openpty()
    with contextlib.ExitStack() as stack:
        stack.callback(os.close, master)
        proc = subprocess.Popen([BINARY, "move", *args], cwd=home, env=env(home),
                                stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
        os.close(slave)
        end = time.monotonic() + 120
        output = b""
        answered = False
        try:
            while time.monotonic() < end:
                if not select.select([master], [], [], 0.5)[0]:
                    if proc.poll() is not None:
                        break
                    continue
                try:
                    block = os.read(master, 16384)
                except OSError:
                    break
                if not block:
                    break
                output += block
                if not answered and ("Type " + word + " to continue").encode() in output:
                    for token in required:
                        assert token.encode() in output, (token, output)
                    if during_review:
                        during_review()
                    os.write(master, b"\n" if cancel else (word + "\n").encode())
                    answered = True
            result = output.decode(errors="replace").replace("\r", "")
            code = proc.wait(timeout=3)
            assert answered, result
            if refused:
                assert code > 0 and refused in result, result
            else:
                assert code == 0, result
            return result
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


@contextlib.contextmanager
def host(home, project, seed=False):
    folder = profile(home)
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    thread = str(uuid.uuid4())
    if not (folder / "spaces.json").exists():
        (folder / "spaces.json").write_text(json.dumps({"projects": [{
            "root": str(project), "profile": {"name": "Review project", "model": {"provider": "Claude"}},
            "theme": {"top": "Rose", "bottom": "Iris", "grain": 50}
        }]}))
    if seed:
        key = str(uuid.uuid5(uuid.NAMESPACE_URL, str(project)))
        thread_dir = folder / "threads/v2" / key / thread
        thread_dir.mkdir(parents=True)
        state = {"Finished": "Completed"}
        (thread_dir / "meta.json").write_text(json.dumps({
            "project": str(project), "id": thread, "title": "Move fixture", "history_off": False,
            "updated_ms": int(time.time() * 1000), "outline": {"turns": 1, "last": state}
        }))
        (thread_dir / "snapshot.json").write_text(json.dumps({
            "next_seq": 4, "info": None, "process": {"Exited": {"code": 0}},
            "turns": [{"prompt": "Review my edits", "state": state, "items": [
                {"block": 1, "state": "Completed", "content": {"Text": "Reviewed the file"}}]}],
            "diagnostics": {"discrepancies": 0, "unrecognized": 0, "unmatched": 0}
        }))
    proc = subprocess.Popen([BINARY, "serve", "--project", ".", "--pair", "--operate"], cwd=project,
                            env=env(home), stdout=subprocess.PIPE, stderr=subprocess.PIPE, stdin=subprocess.DEVNULL,
                            start_new_session=True)
    try:
        assert select.select([proc.stdout], [], [], 45)[0], "No local host"
        assert proc.stdout.readline(), "The fixture host stopped without a pairing link."
        yield thread
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(10)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
        proc.stdout.close()
        proc.stderr.close()


def no_host(home):
    """Wait until the host that `globe serve` started has ended with it."""
    end = time.monotonic() + 30
    while time.monotonic() < end:
        with open(profile(home) / "lock", "rb") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
                return
            except BlockingIOError:
                pass
        time.sleep(0.2)
    raise AssertionError("The previous local host is still running.")


def open_folder(home, folder):
    """What Open folder… in the Globe ADE window saves, in this disposable profile."""
    spaces = profile(home) / "spaces.json"
    settings = json.loads(spaces.read_text())
    settings["projects"].append({
        "root": str(folder), "profile": {"name": "Adopted project", "model": {"provider": "Claude"}},
        "theme": {"top": "Rose", "bottom": "Iris", "grain": 50}
    })
    spaces.write_text(json.dumps(settings))


def verify_clone(root, home, origin, fingerprint, required):
    folder = root / "adopted"
    clone = ["accept", fingerprint, "--clone", str(origin), "--into", str(folder)]
    secret = "https://token@example.invalid/team/project.git"
    error = error_of(home, "move", "accept", fingerprint, "--clone", secret, "--into", str(folder))
    assert "credentials" in error and secret not in error, error
    shown = [str(folder), fingerprint, "leaves your projects as they are", *required]
    assert "Cancelled" in confirm(home, clone, "clone", shown, True)
    assert not folder.exists()
    cloned = confirm(home, clone, "clone", shown)
    assert "Cloned into" in cloned and "Run the same command again" in cloned, cloned
    assert (folder / "doc.txt").read_text() == "original\n"
    assert git(folder, "config", "--get", "remote.origin.url").decode().strip() == str(origin)
    assert not any((folder / ".git" / "hooks").glob("*"))
    assert git(folder, "status", "--porcelain") == b""
    print("Reviewed, cancelled and cloned into a new folder without changing the project list", flush=True)
    error = error_of(home, "move", *clone)
    assert "run the same command again" in error, error
    assert git(folder, "status", "--porcelain") == b""
    print("Refused to go on before the folder is a project", flush=True)
    no_host(home)
    open_folder(home, folder)
    with host(home, folder):
        skipped = "is a project already. Nothing is cloned."
        imported = confirm(home, clone, "import", [skipped, fingerprint, *required])
        checkout = Path(re.search(r"(?m)^Checkout\s+(.+)$", imported)[1])
        assert (checkout / "unpushed.txt").read_text() == "not on the remote\n"
        assert git(folder, "status", "--porcelain") == b""
        replay = confirm(home, clone, "import", [skipped, fingerprint])
        assert "already imported" in replay and str(checkout) in replay, replay
    print("Imported into the new project once, and a replay of the command changed nothing", flush=True)


def verify(root):
    origin, a, b, first, second = [root / name for name in ("origin", "A", "B", "first", "second")]
    for path in [origin, a, b]:
        path.mkdir()
    git(origin, "init", "-q", "--template=", "-b", "main")
    (origin / "doc.txt").write_text("original\n")
    (origin / ".gitignore").write_text("ignored\n")
    git(origin, "add", ".")
    git(origin, "commit", "-qm", "Base")
    for path in [first, second]:
        git(root, "clone", "-q", "--no-local", str(origin), str(path))
    (first / "unpushed.txt").write_text("not on the remote\n")
    git(first, "add", ".")
    git(first, "commit", "-qm", "Unpushed")
    (first / "doc.txt").write_text("index version\n")
    git(first, "add", "doc.txt")
    (first / "doc.txt").write_text("working version\n")
    (first / "picture.bin").write_bytes(bytes(range(256)))
    (first / "ignored").write_text("stay behind\n")
    status = git(first, "status", "--porcelain")
    output = root / "move.globe-move"
    required = ["Reviewed the file", "doc.txt", "picture.bin"]
    with host(a, first, True) as thread:
        args = ["export", thread, str(output)]
        assert "Cancelled" in confirm(a, args, "export", required, True)
        assert not output.exists()
        folder = root / "destination"
        folder.mkdir()

        def switch_folder():
            folder.rename(root / "earlier")
            folder.mkdir()

        chosen = folder / output.name
        confirm(a, ["export", thread, str(chosen)], "export", required,
                during_review=switch_folder, refused="destination folder changed")
        assert not chosen.exists() and not (root / "earlier" / output.name).exists()
        print("Refused a replaced destination folder", flush=True)

        message = confirm(a, args, "export", required)
        assert output.stat().st_mode & 0o777 == 0o600
        assert git(first, "status", "--porcelain") == status
        files = json.loads(output.read_bytes())["payload"]["manifest"]["files"]
        assert {row["path"] for row in files} == {"doc.txt", "picture.bin"}
        print("Reviewed, cancelled and exported the sample conversation and Git edits", flush=True)
    receipt = run(b, "--ssh-receive-move", stdin=output.read_bytes())
    assert receipt.startswith("received ")
    fingerprint = receipt.split()[1]
    assert fingerprint in message and fingerprint in run(b, "move", "inbox")
    assert run(b, "--ssh-receive-move", stdin=output.read_bytes()) == receipt
    stored = profile(b) / "Incoming" / (fingerprint + ".globe-move")
    assert stored.stat().st_mode & 0o777 == 0o600
    # A package that changed in the inbox is refused before anyone is asked.
    original = stored.read_bytes()
    changed = json.loads(original)
    changed["title"] = "Changed in the inbox"
    stored.write_text(json.dumps(changed))
    error = error_of(b, "move", "accept", fingerprint, "--project", str(second))
    assert "received file changed" in error, error
    stored.write_bytes(original)
    assert git(second, "status", "--porcelain") == b""
    print("Refused a package that changed in the inbox", flush=True)
    with host(b, second):
        args = ["accept", fingerprint, "--project", str(second)]
        assert "Cancelled" in confirm(b, args, "import", required, True)
        assert git(second, "status", "--porcelain") == b""
        received = root / "changed.globe-move"
        received.write_bytes(output.read_bytes())

        def replace_file():
            updated = json.loads(received.read_bytes())
            updated["title"] = "A different conversation"
            received.write_text(json.dumps(updated))

        confirm(b, ["import", str(received), "--project", str(second)], "import", required,
                during_review=replace_file, refused="move file changed")
        assert git(second, "status", "--porcelain") == b""
        print("Refused a changed move file", flush=True)

        imported = confirm(b, args, "import", required)
        checkout = Path(re.search(r"(?m)^Checkout\s+(.+)$", imported)[1])
        assert (checkout / "picture.bin").read_bytes() == bytes(range(256))
        assert git(checkout, "show", ":doc.txt") == b"index version\n"
        assert (checkout / "doc.txt").read_text() == "working version\n"
        assert (checkout / "unpushed.txt").read_text() == "not on the remote\n"
        assert not (checkout / "ignored").exists()
        assert git(checkout, "status", "--porcelain") == status
        assert git(second, "status", "--porcelain") == b""
        assert git(first, "status", "--porcelain") == status
        print("Verified separate checkout, unpushed commit, index, edits, binary, ignores and both originals", flush=True)
    with host(b, second):
        replay = confirm(b, ["import", str(output), "--project", str(second)], "import", required)
        assert "already imported" in replay and str(checkout) in replay
        print("Verified an idempotent retry after restarting the recipient", flush=True)
    verify_clone(root, b, origin, fingerprint, required)


if __name__ == "__main__":
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="globe-move-", dir="/tmp") as folder:
        verify(Path(folder).resolve())
