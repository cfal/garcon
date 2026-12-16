import json
import os
from pathlib import Path
import sys
import threading
import time

root = Path(__file__).parent
config = json.loads((root / "config").read_text())
waiting = set(config["hold"])
read_in, write_in = os.pipe()
read_out, write_out = os.pipe()
child = os.fork()
if child == 0:
    os.dup2(read_in, 3)
    os.dup2(write_out, 4)
    os.execv(config["binary"], [config["binary"], *sys.argv[1:]])

(root / 'browser.pid').write_text(str(child))
os.close(read_in)
os.close(write_out)
methods = {}
output = threading.Lock()


def frames(fd):
    pending = bytearray()
    while chunk := os.read(fd, 65536):
        parts = chunk.split(b"\0")
        pending.extend(parts[0])
        for part in parts[1:]:
            yield bytes(pending) + b"\0"
            pending = bytearray(part)


def send(fd, frame):
    view = memoryview(frame)
    while view:
        view = view[os.write(fd, view):]


def commands():
    opens = 0
    try:
        for frame in frames(3):
            message = json.loads(frame[:-1])
            method = message.get("method")
            if method == "Target.createTarget":
                opens += 1
            if method in waiting and (method != "Target.createTarget" or opens == config["targetOpen"]):
                methods[message["id"]] = method
            send(write_in, frame)
    finally:
        os.close(write_in)


def release(method, frame):
    start = time.monotonic_ns()
    (root / (method + ".held")).touch()
    while not (root / (method + ".release")).exists():
        if time.monotonic_ns() - start > 35_000_000_000:
            break
        time.sleep(0.01)
    with output:
        send(4, frame)
    temporary = root / (method + ".elapsed.tmp")
    temporary.write_text(str((time.monotonic_ns() - start) / 1e6))
    os.replace(temporary, root / (method + ".elapsed"))


threading.Thread(target=commands, daemon=True).start()
target = None
for frame in frames(read_out):
    message = json.loads(frame[:-1])
    method = methods.pop(message.get("id"), None)
    if method == "Target.createTarget":
        target = message.get("result", {}).get("targetId")
    if method in waiting:
        waiting.remove(method)
        threading.Thread(target=release, args=(method, frame), daemon=True).start()
    else:
        with output:
            send(4, frame)
    if target and message.get("method") == "Target.targetDestroyed" and message["params"]["targetId"] == target:
        (root / "destroyed").touch()
os.waitpid(child, 0)
