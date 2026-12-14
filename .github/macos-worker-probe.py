import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

build, evidence = map(Path, sys.argv[1:])
evidence.mkdir()
exe, = (Path(item["executable"]) for item in map(json.loads, build.read_text().splitlines())
        if item.get("executable") and item["target"]["name"] == "supervision")
name = "garcon-monty-worker"
roots = [root / "Library/Logs/DiagnosticReports" for root in (Path.home(), Path("/"))]


def reports():
    return {p for root in roots for p in root.glob(name + "*") if p.suffix in (".ips", ".crash")}


def backtrace(report, worker):
    if report.suffix == ".crash":
        return report.read_text()
    data = json.loads(report.read_text().split("\n", 1)[1])
    thread = data["threads"][data["faultingThread"]]
    lines = [f"pid={data['pid']} exception={data.get('exception')}"]
    for frame in thread["frames"]:
        image = data["usedImages"][frame["imageIndex"]]
        offset = frame["imageOffset"]
        symbol = frame.get("symbol", "?")
        if image.get("name") == name:
            base = image["base"]
            result = subprocess.run(["xcrun", "atos", "-o", str(worker), "-l", hex(base),
                                     hex(base + offset)], capture_output=True, text=True, timeout=10)
            symbol = result.stdout.strip() or symbol
        lines.append(f"{image.get('name')}+{offset:#x} {symbol}")
    return "\n".join(lines)


before = reports()
crashed = set()
failures = 0
with tempfile.TemporaryDirectory() as tmp, socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    listener.settimeout(10)
    folder = Path(tmp) / str(listener.getsockname()[1])
    folder.mkdir()
    (folder / "sentinel").write_text("synthetic")
    worker = folder / name
    shutil.copy2(exe, worker)
    subprocess.run([worker, "control"], env={**os.environ, "GARCON_TEST_EVALUATOR_PARENT": "synthetic"},
                   check=True, timeout=15)
    listener.accept()[0].close()
    with (evidence / "launches.jsonl").open("w", buffering=1) as log:
        for attempt in range(1, 3001):
            with subprocess.Popen([worker, "startup"], cwd=tmp, env={"EVAL_PARENT": str(os.getpid())},
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                expired = False
                try:
                    _, stderr = child.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    expired = True
                    child.kill()
                    _, stderr = child.communicate()
                code = child.returncode
                row = dict(attempt=attempt, pid=child.pid, status=code, signal=max(0, -code),
                           timed_out=expired, stderr=stderr.decode(errors="replace"))
                print(json.dumps(row), file=log)
                if code:
                    failures += 1
                    print(row, flush=True)
                if code < 0 and not expired:
                    crashed.add(child.pid)
    print(f"3000 launches, {failures} failures, {len(crashed)} signalled PIDs", flush=True)
    if crashed:
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and not (reports() - before):
            time.sleep(2)
        for report in sorted(reports() - before):
            saved = evidence / report.name
            shutil.copyfile(report, saved)
            try:
                trace = backtrace(saved, worker)
                (evidence / (report.name + ".trace")).write_text(trace)
                print(trace[:4000])
            except (ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
                print(report.name, error)
        if not list(evidence.glob("*.trace")):
            print("No usable system backtrace. Attribution unresolved.")
sys.exit(int(bool(failures)))
