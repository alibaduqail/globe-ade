#!/usr/bin/env python3
"""Runs every check on GitHub's computers and prints failures and pending checks.

    scripts/check-on-github.py

It checks the commit you are on. It never pushes, because everyone can read what is
pushed here, so push the branch first. If a pull request already started a run for the
commit, it waits for that one. Stop it at any time: the run goes on, and the next call
finds it again.

Once Linux and the other jobs pass, it leaves macOS running on GitHub. It ends
with 0 if Linux passed and nothing failed, 1 if a job failed, and 2 if there is
no result.
"""

import json
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
POLL = 15
LONGEST = 45 * 60
# A line that says all there is to know, and one whose next lines say where or why.
ALONE = re.compile(r"test .+ FAILED$|error: test failed|##\[error\]")
EXPLAINED = re.compile(r"error(\[|:)|Diff in |.*panicked at ")


def stop(message):
    print(message)
    sys.exit(2)


def run(*command):
    return subprocess.run(command, cwd=ROOT, capture_output=True, text=True, errors="replace")


def read(*command):
    done = run(*command)
    if done.returncode:
        stop(f"`{' '.join(command[:3])}` failed: {done.stderr.strip()}")
    return done.stdout.rstrip()


def pushed_commit():
    if changed := read("git", "status", "--porcelain"):
        stop(f"GitHub checks only what is committed. Commit or remove these first:\n{changed}")
    branch = read("git", "branch", "--show-current")
    if not branch:
        stop("Check out a branch first. GitHub can't start a run for a commit without one.")
    commit = read("git", "rev-parse", "HEAD")
    if read("git", "ls-remote", "origin", f"refs/heads/{branch}").split("\t")[0] != commit:
        stop(
            "GitHub doesn't have this commit yet. This publishes it, for everyone to read:\n"
            f"  git push origin HEAD:refs/heads/{branch}"
        )
    return branch, commit


def find_run(commit, seconds=0):
    """The newest run for the commit that nobody cancelled."""
    end = time.monotonic() + seconds
    while True:
        fields = "databaseId,conclusion,url"
        runs = json.loads(
            read("gh", "run", "list", "--workflow", "ci.yml", "--commit", commit, "--json", fields)
        )
        runs = [r for r in runs if r["conclusion"] != "cancelled"]
        if runs:
            return max(runs, key=lambda r: r["databaseId"])
        if time.monotonic() >= end:
            return None
        time.sleep(3)


def start_run(branch, commit):
    # GitHub starts none by itself for a pull request that conflicts with its base.
    pulls = read("gh", "pr", "list", "--head", branch, "--state", "open", "--json", "number")
    if json.loads(pulls) and (found := find_run(commit, 30)):
        return found
    read("gh", "workflow", "run", "ci.yml", "--ref", branch)
    return find_run(commit, 60) or stop("GitHub took the request but shows no run. Try again.")


def settled(job):
    if job["status"] != "completed":
        return False
    return job["conclusion"] in ("success", "skipped") or (
        job["name"] == "check" and job["conclusion"] == "cancelled"
    )


def wait(number):
    """Return failures immediately. Only the macOS job can keep running after success."""
    end = time.monotonic() + LONGEST
    misses = 0
    while time.monotonic() < end:
        view = run("gh", "run", "view", str(number), "--json", "status,conclusion,jobs")
        misses = misses + 1 if view.returncode else 0
        if misses > 4:
            stop(f"Can't reach GitHub: {view.stderr.strip()}")
        if not misses:
            now = json.loads(view.stdout)
            jobs = now["jobs"]
            failed = [
                j for j in jobs if j["conclusion"] not in ("", "success", "skipped", "cancelled")
            ]
            if failed:
                return jobs, failed
            if now["conclusion"] == "cancelled":
                stop("The run was cancelled. A newer push to the branch does that.")
            linux = any(j["name"] == "linux" and j["conclusion"] == "success" for j in jobs)
            pending = [j for j in jobs if not settled(j)]
            if now["status"] == "completed":
                if not linux:
                    stop("The run ended without a result for Linux.")
                if now["conclusion"] != "success" or pending:
                    stop("The run ended without a complete result.")
                return jobs, failed
            # GitHub reports the whole run as queued when only the Mac is queued.
            active = now["status"] in ("queued", "in_progress") and not now["conclusion"]
            if linux and active and len(pending) == 1:
                job = pending[0]
                if (
                    job["name"] == "check"
                    and job["status"] in ("queued", "in_progress")
                    and not job["conclusion"]
                ):
                    return jobs, failed
        time.sleep(POLL)
    stop("Still no result. Run this again to go on waiting.")


def log_of(job):
    path = f"repos/{{owner}}/{{repo}}/actions/jobs/{job['databaseId']}/logs"
    # Newer versions of gh refuse a log with colors unless told, and older ones don't
    # know the option.
    done = run("gh", "api", "--allow-escape-sequences", path)
    if done.returncode:
        done = run("gh", "api", path)
    if done.returncode:
        return None
    text = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", done.stdout)
    return [re.sub(r"^\ufeff?\d{4}-\d\d-\d\dT[\d:.]+Z ", "", line) for line in text.splitlines()]


def show_failure(job):
    print(f"\n{job['name']} failed.")
    lines = log_of(job)
    if lines is None:
        print("GitHub has no log for it yet.")
        return
    folder = ROOT / "target" / "check-on-github"
    folder.mkdir(parents=True, exist_ok=True)
    file = folder / f"{re.sub(r'[^A-Za-z0-9]+', '-', job['name'])}-{job['databaseId']}.log"
    file.write_text("\n".join(lines), encoding="utf-8")

    keep = set()
    for number, line in enumerate(lines):
        if ALONE.match(line):
            keep.add(number)
        elif EXPLAINED.match(line):
            keep.update(range(number, min(number + 8, len(lines))))
    shown = [lines[n] for n in sorted(keep)] or lines[-40:]
    print("\n".join(shown[:150]))
    if len(shown) > 150:
        print(f"… and {len(shown) - 150} more lines")
    print(f"The whole log: {file}")


def main():
    branch, commit = pushed_commit()
    found = find_run(commit) or start_run(branch, commit)
    print(f"Checking {commit[:8]} on GitHub: {found['url']}", flush=True)
    jobs, failed = wait(found["databaseId"])
    for job in failed:
        show_failure(job)
    if failed:
        print("\nIf GitHub is to blame and not the change: gh run rerun --failed", found["databaseId"])
        sys.exit(1)
    print("Passed:", ", ".join(j["name"] for j in jobs if j["conclusion"] == "success"))
    if any(j["name"] == "check" and j["status"] == "in_progress" for j in jobs):
        print(f"Pending: check (macOS). Follow the run at {found['url']}")
    for job in jobs:
        if job["status"] == "queued" or job["conclusion"] == "cancelled":
            print("No result, so nothing is known yet from:", job["name"])


if __name__ == "__main__":
    main()
