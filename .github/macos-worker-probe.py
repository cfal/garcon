import json
from pathlib import Path
import shutil
import subprocess
import sys
import time

evidence = Path(sys.argv[1])
evidence.mkdir()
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


source = Path("crates/garcon-eval-client/src/unix.rs")
original = source.read_text()
cargo = ["cargo", "test", "--locked", "-p", "garcon-eval-client", "--test", "supervision"]


def build():
    data = subprocess.check_output(cargo + ["--no-run", "--message-format=json"], text=True)
    return Path(next(item["executable"] for item in map(json.loads, data.splitlines())
                     if item.get("executable") and item["target"]["name"] == "supervision"))


def collect(before, exe, folder):
    time.sleep(5)
    for report in sorted(reports() - before):
        saved = folder / report.name
        shutil.copyfile(report, saved)
        try:
            trace = backtrace(saved, exe)
            (folder / (report.name + ".trace")).write_text(trace)
            print(trace[:900])
        except (ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
            print(report.name, error)


def full(label):
    exe = build()
    errors = 0
    for attempt in range(1, 21):
        before = reports()
        result = subprocess.run(cargo, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        folder = evidence / f"{label}-{attempt}"
        folder.mkdir()
        (folder / "full.log").write_text(result.stdout)
        print(label, attempt, result.returncode, flush=True)
        if result.returncode:
            print(result.stdout, flush=True)
            collect(before, exe, folder)
            errors += 1
    print(label, "failed", errors, "of 20", flush=True)
    return errors


def witness(label):
    selector = "platform::tests::confinement_setup_precedes_the_workload_budget"
    for i in range(5):
        result = subprocess.run(cargo[:-2] + ["--lib", selector, "--", "--exact"],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        (evidence / f"{label}-{i}.log").write_text(result.stdout)
        print(label, i, result.returncode, result.stdout[-900:], flush=True)
        expected = "ok" if label == "candidate" else "FAILED"
        assert f"test {selector} ... {expected}" in result.stdout
        assert (result.returncode == 0) == (label == "candidate")
        if label == "timeout":
            assert "Timeout" in result.stdout or "timed out" in result.stdout


try:
    early = original.replace("restrict(parent)?;\n            set_limit(libc::RLIMIT_AS, address_space_limit(budget)?)",
                             "set_limit(libc::RLIMIT_AS, address_space_limit(budget)?)?;\n            restrict(parent)")
    assert early != original
    source.write_text(early)
    witness("control")
    late = original.replace("if ready.send(()).is_err()", "std::thread::sleep(std::time::Duration::from_secs(3));\n        if ready.send(()).is_err()")
    assert late != original
    source.write_text(late)
    witness("timeout")
    source.write_text(original.replace("384 << 20", "64 << 20"))
    small = full("small")
    source.write_text(original)
    witness("candidate")
    normal = full("normal")
    subprocess.run(["cargo", "test", "--locked", "-p", "garcon-eval-client"], check=True)
    subprocess.run(["cargo", "clippy", "--locked", "-p", "garcon-eval-client", "--all-targets", "--", "-D", "warnings"], check=True)
    assert small == normal == 0
finally:
    source.write_text(original)
