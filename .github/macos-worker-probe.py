import json
from pathlib import Path
import shutil
import subprocess
import sys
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
    lines = [f"pid={data['pid']} thread={data['faultingThread']} exception={data.get('exception')}"]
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


for attempt in range(1, 41):
    before = reports()
    result = subprocess.run(["cargo", "test", "--locked", "-p", "garcon-eval-client", "--test", "supervision"],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    (evidence / f"supervision-{attempt}.log").write_bytes(result.stdout)
    print(f"supervision run {attempt} status {result.returncode}", flush=True)
    if result.returncode == 0:
        continue
    print(result.stdout.decode(errors="replace"), flush=True)
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline and not (reports() - before):
        time.sleep(2)
    for report in sorted(reports() - before):
        saved = evidence / report.name
        shutil.copyfile(report, saved)
        try:
            trace = backtrace(saved, exe)
            (evidence / (report.name + ".trace")).write_text(trace)
            print(trace[:4000])
        except (ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
            print(report.name, error)
    if not list(evidence.glob("*.trace")):
        print("No usable system backtrace. Attribution unresolved.")
    sys.exit(1)
