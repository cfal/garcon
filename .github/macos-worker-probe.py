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
test = Path("crates/garcon-eval-client/tests/supervision.rs")
original = source.read_text()
fixture = test.read_text()
cargo = ["cargo", "test", "--locked", "-p", "garcon-eval-client", "--test", "supervision"]
start = original.index('fn restrict(parent: i32)')
end = original.index('    std::thread::Builder', start)
reordered = original[:start] + original[start:end].replace('fn restrict(parent: i32)', 'fn install_sandbox()') + '''    Ok(())
}

#[cfg(target_os = "macos")]
fn restrict(parent: i32) -> io::Result<()> {
''' + original[end:]
reordered = reordered.replace('            if libc::setrlimit(', '''            #[cfg(target_os = "macos")]
            if resource == libc::RLIMIT_AS {
                install_sandbox()?;
            }
            if libc::setrlimit(''', 1)
reordered = reordered.replace("let address_space = address_space_limit()?;", "let address_space = 0;")
reordered = reordered.replace("if resource == libc::RLIMIT_AS {\n                install_sandbox()?;\n            }", """let max = if resource == libc::RLIMIT_AS {
                install_sandbox()?;
                address_space_limit()?
            } else {
                max
            };""")
assert reordered.index("install_sandbox()?;") < reordered.index("address_space_limit()?")
short = fixture.replace('1..=100', '1..=12')
a = short.index('        assert!(\n            output.status.success()')
b = short.index('\n    }', a)
short = short[:a] + '''        println!("START {} {} {:?}", attempt, output.status, String::from_utf8_lossy(&output.stderr));''' + short[b:]
short = short.replace('            #[cfg(unix)]\n            check_worker_startup', '            #[cfg(unix)]\n            return check_worker_startup')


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
    for attempt in range(1, 41):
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
    print(label, "failed", errors, "of 40", flush=True)


full("baseline")
try:
    test.write_text(short)
    for budget in ["64 << 10", "8 << 20", "32 << 20", "64 << 20", "128 << 20"]:
        for order, code in [("before", original), ("after", reordered)]:
            folder = evidence / (order + "-" + budget.replace(" << ", "x"))
            folder.mkdir()
            source.write_text(code.replace(".checked_add(MEMORY_BUDGET)", f".checked_add({budget})"))
            exe = build()
            before = reports()
            result = subprocess.run([exe], capture_output=True, text=True, timeout=90)
            (folder / "output.log").write_text(result.stdout + result.stderr)
            print(folder.name, result.stdout, result.stderr, flush=True)
            assert result.returncode == 0 and result.stdout.count("START ") == 12
            if result.stdout.count("exit status: 0") != 12:
                collect(before, exe, folder)
    test.write_text(fixture)
    source.write_text(reordered)
    full("remeasured")
finally:
    source.write_text(original)
    test.write_text(fixture)
