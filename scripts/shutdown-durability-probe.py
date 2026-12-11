"""Run a CI suite under a durability-only trace and publish a bounded projection."""

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path


FIXTURE = r"(?P<fixture>garcon-integration-[a-zA-Z0-9]{6})"
WORKSPACE = re.compile(
    rf"{re.escape(tempfile.gettempdir())}/{FIXTURE}/"
    r"(?:workspace|config/workspace-[a-zA-Z0-9_-]+)(?=[/\"<> ]|$)"
    r"(?:(?P<file>/(?:\.)?(?:chat-metadata\.json|chats\.json))"
    r"(?=[.\"<> ]|$)|(?=[\"<> ]|$))"
)
SYSCALL = re.compile(
    r"^(\d+\.\d+)\s+(fsync|fdatasync|rename|renameat|renameat2)"
    r"\((.*)\)\s+=\s+(-?\d+).*?\s+<(\d+\.\d+)>$"
)
RECEIVE_TIME = re.compile(r"^\[recv (\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+Z)\]")
PHASES = (
    ("server: shutting down...", "shutdown-start"),
    ("Failed to start or stop server:", "server-start-or-stop-failed"),
    ("metadata drain timed out (writing the final snapshot)", "metadata-final-snapshot-timeout"),
    ("chat registry drain timed out (writing the final snapshot)", "registry-final-snapshot-timeout"),
    ("metadata drain timed out", "metadata-other-phase-timeout"),
    ("chat registry drain timed out", "registry-other-phase-timeout"),
    ("Local executor stopped", "local-executor-stopped"),
    ("Event loop stalled", "event-loop-stall"),
    ("session-retired", "executor-session-retired"),
    ("TRANSPORT_ERROR", "executor-transport-error"),
)


def syscall_rows(files):
    for trace in files:
        thread = trace.suffix.removeprefix(".")
        if not thread.isascii() or not thread.isdigit():
            continue
        with trace.open(errors="replace") as lines:
            for line in lines:
                call = SYSCALL.fullmatch(line.rstrip())
                if call is None:
                    continue
                started, syscall, arguments, result, duration = call.groups()
                for path in WORKSPACE.finditer(arguments):
                    file = path.group("file")
                    target = "workspace-directory" if file is None else file[1:]
                    yield started, thread, syscall, path.group("fixture"), target, result, duration


def diagnostics_rows(files):
    for artifact in files:
        try:
            data = json.loads(artifact.read_text())
            data = data.get("integration", data)
            workspace = Path(data["directories"]["workspace"])
            fixture = next(part for part in workspace.parts if re.fullmatch(FIXTURE, part))
            logs = [("worker", data["workerLogs"])]
            logs.extend(("controller", run["serverLogs"]) for run in data["processRuns"])
            for process, lines in logs:
                for line in lines:
                    received = RECEIVE_TIME.match(line)
                    if received:
                        for pattern, event in PHASES:
                            if pattern in line:
                                yield received[1], fixture, process, event
                                break
        except (KeyError, StopIteration, TypeError, ValueError):
            continue


def write_table(path, columns, rows):
    with path.open("w") as output:
        print("\t".join(columns), file=output)
        for row in sorted(set(rows)):
            print("\t".join(row), file=output)


def main(artifact_name, command):
    runner_temp = Path(os.environ["RUNNER_TEMP"])
    repo_root = Path(__file__).resolve().parents[1]
    output = runner_temp / "shutdown-durability"
    output.mkdir(mode=0o700, exist_ok=True)
    diagnostics = repo_root / "integration-tests" / "artifacts" / artifact_name
    with tempfile.TemporaryDirectory(prefix="shutdown-durability-private-", dir=runner_temp) as scratch:
        prefix = Path(scratch) / "trace"
        status = subprocess.run([
            "strace", "-ff", "--seccomp-bpf", "-ttt", "-T", "-yy", "-s", "512",
            "-e", "trace=fsync,fdatasync,rename,renameat,renameat2", "-o", str(prefix),
            *command,
        ]).returncode
        try:
            write_table(output / "syscalls.tsv",
                        ("started_epoch", "tid", "syscall", "fixture", "target", "result", "duration_seconds"),
                        syscall_rows(Path(scratch).glob("trace.*")))
            write_table(output / "fixture-events.tsv",
                        ("received_utc", "fixture", "process", "event"),
                        diagnostics_rows(diagnostics.rglob("*.json")))
        except Exception:
            print("Unable to project shutdown durability diagnostics", file=sys.stderr)
            if status == 0:
                raise
    return status if status >= 0 else 128 - status


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1], sys.argv[2:]))
