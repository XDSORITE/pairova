"""Copies text on an X11 screen and pastes it on another device, and back.
Usage: xvfb-run clipboard.py PAIROVA_BINARY (needs xclip)"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

home = tempfile.mkdtemp()
base = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY")} | {"HOME": home, "DBUS_SESSION_BUS_ADDRESS": "none"}
screen = {"DISPLAY": os.environ["DISPLAY"]}
if "XAUTHORITY" in os.environ:
    screen["XAUTHORITY"] = os.environ["XAUTHORITY"]


class App:
    def __init__(self, name, port, env):
        self.dir = f"{home}/{name}"
        self.p = subprocess.Popen([sys.argv[1], "daemon"], env=base | env | {"PAIROVA_CONFIG": self.dir, "PAIROVA_PORT": str(port)})
        time.sleep(1.5)
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(self.dir + "/pairova.sock")
        self.s.settimeout(15)
        self.f = self.s.makefile("rwb")
        self.send(do="subscribe")
        self.wait("state")

    def send(self, **k):
        self.f.write((json.dumps(k) + "\n").encode())
        self.f.flush()

    def wait(self, ev):
        while True:
            e = json.loads(self.f.readline())
            if e["ev"] == ev:
                return e


a = App("screen", 47411, screen)
b = App("other", 47412, {})
try:
    a.send(cmd="connect", addr="127.0.0.1:47412")
    x, y = a.wait("pair_code"), b.wait("pair_code")
    assert x["code"] == y["code"]
    a.send(cmd="pair_answer", id=x["id"], accept=True)
    b.send(cmd="pair_answer", id=y["id"], accept=True)
    a.wait("pair_done")
    b.wait("pair_done")
    time.sleep(1)

    for text in ("copied on the screen, größer 日本", "long " * 100_000):
        subprocess.run(["xclip", "-selection", "clipboard"], input=text.encode(), env=base | screen, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        got = b.wait("clip")["text"]
        assert got == text, got[:80]
    print("PASS copied here, arrived there")

    for text in ("from the other device, größer 日本", "huge " * 100_000):
        b.send(cmd="clip", text=text, force=True)
        for _ in range(40):
            time.sleep(0.2)
            r = subprocess.run(["xclip", "-selection", "clipboard", "-o"], env=base | screen, capture_output=True, timeout=10)
            if r.stdout.decode() == text:
                break
        else:
            raise AssertionError(r.stdout[:80])
    print("PASS copied there, pasted here")
finally:
    a.p.terminate()
    b.p.terminate()
