"""Drives the real app on an emulator against a real desktop service. Usage: try.py APK PAIROVA_BINARY OUT"""
import hashlib
import json
import os
import queue
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
import xml.etree.ElementTree as ET

apk, binary, out = map(os.path.abspath, sys.argv[1:4])
os.makedirs(out, exist_ok=True)
PKG = "io.github.xdsorite.pairova"
PORT = "47110"  # the usual one, because reconnecting looks for devices there


def adb(*a, check=True, raw=False):
    r = subprocess.run(["adb", *a], capture_output=True, timeout=180)
    if check and r.returncode:
        raise SystemExit(f"adb {a}: {r.stderr.decode()}")
    return r.stdout if raw else r.stdout.decode(errors="replace").strip()


def sh(cmd, check=True):
    return adb("shell", cmd, check=check)


def shot(name):
    open(f"{out}/{name}.png", "wb").write(adb("exec-out", "screencap", "-p", raw=True))


def nodes():
    for _ in range(5):
        x = adb("exec-out", "uiautomator dump /dev/tty", check=False)
        if "<hierarchy" in x:
            return list(ET.fromstring(x[x.index("<?xml"):x.rindex(">") + 1]).iter("node"))
        why = x[-200:]
        time.sleep(1)
    print("   screen not readable:", why, flush=True)
    return []


def details():
    """Everything needed to tell a stuck app from a slow emulator."""
    print(sh("dumpsys activity activities | grep -E 'ResumedActivity|mFocusedApp'", check=False))
    print("load", sh("cat /proc/loadavg", check=False))
    adb("root", check=False)
    time.sleep(3)
    adb("wait-for-device")
    pid = sh(f"pidof {PKG}", check=False)
    if pid:
        sh(f"kill -3 {pid}", check=False)
        time.sleep(3)
        print(sh("cat $(ls -t /data/anr/* | head -1) | grep -A25 '\"main\"'", check=False))
    print(sh("dumpsys connectivity | grep -iE 'Active default|NetworkAgentInfo|DISCONNECTED|lost' | cut -c1-200 | head -20", check=False))
    print(sh(f"logcat -d -t 1500 | grep -iE '{PKG}|AndroidRuntime|pairova|ANR in|MediaProjection|CCodec|MediaCodec' | tail -80", check=False), flush=True)


def find(text, t=12):
    end = time.time() + t
    while True:
        seen = nodes()
        for n in seen:
            if re.fullmatch(text, n.get("text", ""), re.I) or re.fullmatch(text, n.get("content-desc", ""), re.I):
                return n
        if time.time() > end:
            shot("missing")
            details()
            raise SystemExit(f"FAIL no '{text}' on screen, saw {[n.get('text') for n in seen if n.get('text')]}")


def tap(text, scroll=0):
    for _ in range(scroll):
        if any(re.fullmatch(text, n.get("text", ""), re.I) for n in nodes()):
            break
        sh("input swipe 360 1200 360 500 250")
        time.sleep(0.6)
    x1, y1, x2, y2 = map(int, re.findall(r"\d+", find(text).get("bounds")))
    sh(f"input tap {(x1 + x2) // 2} {(y1 + y2) // 2}")
    time.sleep(0.6)


def ok(text):
    print("PASS", text, flush=True)


class App:
    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(path)
        self.q = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()
        self.send(do="subscribe")

    def read(self):
        for x in self.s.makefile():
            e = json.loads(x)
            if e["ev"] in ("connected", "disconnected", "error"):
                print(f"   {time.strftime('%X')} {e['ev']} {e.get('text', '')}", flush=True)
            self.q.put(e)

    def send(self, **k):
        self.s.sendall((json.dumps(k) + "\n").encode())

    def wait(self, what, f, t=30):
        end = time.time() + t
        while True:
            try:
                e = self.q.get(timeout=max(0.01, end - time.time()))
            except queue.Empty:
                shot("timeout")
                details()
                raise SystemExit(f"FAIL {what} did not arrive")
            if f(e):
                return e


def app(k, op=None):
    return lambda e: e["ev"] == "app" and e["body"]["k"] == k and (op is None or e["body"].get("op") == op)


def middle(n):
    x1, y1, x2, y2 = map(int, re.findall(r"\d+", n.get("bounds")))
    return (x1 + x2) // 2, (y1 + y2) // 2


def screen_control(d, phone):
    """From the settings page: the setting, Android's question, touch, typing and Stop. Not the video."""
    def pc(op, **k):
        d.send(cmd="app", id=phone, body={"k": "screen", "op": op, **k})

    def says(*ops):
        return d.wait("screen " + " or ".join(ops), lambda e: app("screen")(e) and e["body"]["op"] in ops)["body"]

    allow = "Start|Start now|Share screen"
    pc("start", max=1600, fps=60)
    assert says("off", "asking")["op"] == "off", "it is off until someone turns it on"
    ok("screen control is off by default")
    tap("Let paired computers control this phone", scroll=4)
    find("Touch and typing")
    shot("9-screen-setting")

    pc("start", max=1600, fps=60)
    says("asking")
    find(allow, 20)
    shot("9-screen-question")
    tap("Cancel")
    assert says("denied", "started")["op"] == "denied"
    ok("saying no")

    # The dialog has a text field that stays put, which makes it a good place to type.
    svc = f"{PKG}/{PKG}.ControlService"
    sh(f"settings put secure enabled_accessibility_services {svc}")
    sh("settings put secure accessibility_enabled 1")
    sh("input swipe 360 500 360 1400 200"); sh("input swipe 360 500 360 1400 200")
    tap("Back")
    tap("Add by IP address", scroll=2)
    find("Add a device by IP address")
    field = middle(next(n for n in nodes() if n.get("class", "").endswith("EditText")))
    pc("touch", a="down", x=0.5, y=0.5)  # not approved yet, so this must do nothing
    pc("start", max=1600, fps=60)
    says("asking")
    yes = middle(find(allow, 20))
    # Reading the screen for this test pauses accessibility services. Give ours time to come back.
    time.sleep(4)
    sh(f"input tap {yes[0]} {yes[1]}")
    b = says("started", "denied", "ended")
    assert b == {"k": "screen", "op": "started", "touch": True}, b
    ok("approved session started, with touch")
    time.sleep(1)
    at = {"x": field[0] / 720, "y": field[1] / 1600}
    pc("touch", a="down", **at)
    pc("touch", a="up", **at)
    time.sleep(1.5)
    pc("text", text="10.1.2.34")
    pc("key", key="backspace")
    time.sleep(1)
    typed = [n.get("text") for n in nodes() if n.get("class", "").endswith("EditText")]
    shot("9-screen-typed")
    assert typed == ["10.1.2.3"], typed
    ok("tapped a field and typed into it from the PC")
    time.sleep(3)
    pc("key", key="home")
    time.sleep(2)
    top = sh("dumpsys activity activities | grep -m1 ResumedActivity")
    assert PKG not in top, top
    ok("home key from the PC")
    sh("cmd statusbar expand-notifications")
    time.sleep(1.5)
    shot("9-screen-notification")
    tap("Stop")
    says("ended")
    time.sleep(1)
    assert "isForeground=true" not in sh(f"dumpsys activity services {PKG}/.ScreenService", check=False), "still running"
    ok("Stop in the notification ends it")

    sh("cmd statusbar collapse")
    sh(f"am start -W -n {PKG}/.MainActivity")
    pc("start", max=800, fps=30)
    says("asking")
    tap(allow)
    says("started")
    sh("input keyevent SLEEP")
    says("ended")
    ok("locking the phone ends it")
    sh("input keyevent WAKEUP")
    sh("wm dismiss-keyguard")
    sh("settings delete secure enabled_accessibility_services")


home = tempfile.mkdtemp()
env = os.environ | {"HOME": home, "PAIROVA_CONFIG": home + "/c", "PAIROVA_PORT": PORT, "DBUS_SESSION_BUS_ADDRESS": "none", "PAIROVA_DEBUG": "1"}
for v in ("DISPLAY", "WAYLAND_DISPLAY"):
    env.pop(v, None)
pc = subprocess.Popen([binary, "daemon"], env=env)
try:
    time.sleep(1.5)
    d = App(home + "/c/pairova.sock")
    d.wait("state", lambda e: e["ev"] == "state")
    d.send(cmd="rename", name="Laptop")

    # Drawing in software is slow, so use fewer pixels. Dialogs about other apps would cover ours;
    # crashes and freezes of our own are looked for in the log at the end instead.
    sh("wm size 720x1600"); sh("wm density 280")
    sh("settings put global hide_error_dialogs 1")
    sh("logcat -G 8M")
    # A freshly booted emulator is busy for minutes, and taps get lost until it settles.
    for i in range(48):
        now = float(sh("cat /proc/loadavg").split()[0])
        if i % 6 == 0:
            print("load", now, flush=True)
        if i > 3 and now < 5:
            break
        time.sleep(5)
    adb("install", "-r", apk)
    sh("logcat -c")
    sh(f"am start -W -n {PKG}/.MainActivity")
    find("Set up Pairova", 40)
    shot("1-setup")
    tap("Allow")
    time.sleep(1.5)
    shot("2-permission")
    sh("input keyevent BACK")
    for p in ("POST_NOTIFICATIONS", "NEARBY_WIFI_DEVICES"):
        sh(f"pm grant {PKG} android.permission.{p}")
    sh(f"dumpsys deviceidle whitelist +{PKG}")
    sh(f"cmd notification allow_listener {PKG}/{PKG}.NotesService")
    # Come back the way people do, from another screen.
    sh("input keyevent HOME")
    time.sleep(2)
    sh(f"am start -W -n {PKG}/.MainActivity")
    find("Set up Pairova", 40)
    seen = [n.get("text") for n in nodes() if n.get("text")]
    assert "Allow" not in seen, seen
    shot("2-allowed")
    ok("setup screen notices what was allowed")
    tap("Continue", scroll=4)
    find("Looking for devices|Nearby")  # it may already have found the laptop
    shot("3-devices")

    tap("Add by IP address")
    find("Add a device by IP address")
    box = next(n for n in nodes() if n.get("class", "").endswith("EditText"))
    x1, y1, x2, y2 = map(int, re.findall(r"\d+", box.get("bounds")))
    sh(f"input tap {(x1 + x2) // 2} {(y1 + y2) // 2}")
    time.sleep(1)
    sh(f"input text 10.0.2.2:{PORT}")
    tap("Connect")
    c = d.wait("pair code", lambda e: e["ev"] == "pair_code")
    find(c["code"])
    shot("4-pair")
    ok("same code on both screens")
    tap("Codes match")
    phone = c["id"]
    d.send(cmd="pair_answer", id=phone, accept=True)
    d.wait("pairing", lambda e: e["ev"] == "pair_done" and e["ok"])
    ok("paired")
    d.wait("battery", app("battery"))
    ok("battery level")
    find("Send files")
    shot("5-device")

    # The emulator sits behind NAT, so the PC can't reach it. This covers the fallback too.
    folder = home + "/Trip photos"
    os.makedirs(folder + "/day 1")
    data = os.urandom(30_000_000)
    open(folder + "/day 1/pic \u00fc.bin", "wb").write(data)
    d.send(do="send", id=phone, paths=[folder])
    t = d.wait("transfer", lambda e: e["ev"] == "transfer" and e["status"] in ("done", "failed", "cancelled"), 60)
    assert t["status"] == "done", t
    got = sh("sha256sum '/sdcard/Download/Pairova/Trip photos/day 1/pic \u00fc.bin'").split()[0]
    assert got == hashlib.sha256(data).hexdigest()
    ok("folder to phone")
    time.sleep(1)
    shot("6-received")

    row = sh("content query --uri content://media/external/downloads --projection _id:_display_name")
    n = re.search(r"_id=(\d+), _display_name=pic", row)
    sh(f"am start -W -n {PKG}/.ShareActivity -a android.intent.action.SEND -t application/octet-stream --eu android.intent.extra.STREAM content://media/external/downloads/{n[1]}")
    t = d.wait("file from phone", lambda e: e["ev"] == "transfer" and not e["outgoing"] and e["status"] in ("done", "failed", "cancelled"), 60)
    assert t["status"] == "done", t
    assert open(t["path"] if os.path.isfile(t["path"]) else t["path"] + "/pic \u00fc.bin", "rb").read() == data
    ok("shared a file to the PC")

    d.send(cmd="clip", id=phone, text="from the PC", force=True)
    time.sleep(1.5)
    sh(f"am start -W -n {PKG}/.MainActivity")
    tap("Send clipboard")
    e = d.wait("clipboard", lambda e: e["ev"] == "clip")
    assert e["text"] == "from the PC", e
    ok("clipboard both ways")

    sh("cmd notification post -S bigtext -t 'Ada' note1 'Train leaves at 18:05'")
    e = d.wait("notification", app("notify", "post"))
    assert "Ada" in e["body"]["title"] and "18:05" in e["body"]["text"], e
    ok("notification")
    d.send(do="dismiss", id=phone, key=e["body"]["key"])
    time.sleep(1.5)
    assert "note1" not in sh("cmd notification list"), "still there"
    ok("dismissed from the PC")

    d.send(cmd="app", id=phone, body={"k": "ring", "on": True})
    time.sleep(3)
    shot("7-ring")
    def players():
        x = sh("dumpsys audio", check=False)
        return [n.strip() for n in x.splitlines() if "AudioPlaybackConfiguration" in n and "USAGE_ALARM" in n and "state:started" in n]

    said = "is looking for this phone" in sh("dumpsys notification --noredact", check=False)
    loud = players()
    if not loud:
        print("\n".join(n for n in sh("dumpsys audio", check=False).splitlines() if "piid" in n or "USAGE_ALARM" in n)[-3000:])
        print(sh("logcat -d | grep -iE 'ringtone|mediaplayer' | tail -15", check=False))
    d.send(cmd="app", id=phone, body={"k": "ring", "on": False})
    time.sleep(2)
    after = players()
    print("   ring:", said, loud[:1], flush=True)
    assert said, "no notification for the ringing phone"
    assert loud, "the phone did not ring"
    assert not after, "it kept ringing"
    ok("ringing, and stopping it from the PC")

    sh(f"am start -W -n {PKG}/.MainActivity")
    tap("Touchpad")
    time.sleep(1.5)
    shot("8-touchpad")
    sh("input swipe 300 800 700 1000 300")
    sh("input keyevent BACK")
    find("Send files")
    sh("input keyevent BACK")
    find("Your devices")
    ok("back returns to the list")
    tap("Settings")
    time.sleep(0.5)
    shot("9-settings")

    screen_control(d, phone)

    # In the background with the screen off, for long enough to show up as CPU time.
    sh("cmd statusbar expand-notifications")
    time.sleep(1.5)
    shot("10-notification")
    sh("cmd statusbar collapse")
    sh("input keyevent HOME")
    sh("am kill-all")
    sh("input keyevent SLEEP")
    pid = sh(f"pidof {PKG}")
    time.sleep(5)

    def ticks():
        f = sh(f"cat /proc/{pid}/stat").rsplit(")", 1)[1].split()
        return int(f[11]) + int(f[12])

    a = ticks()
    time.sleep(60)
    b = ticks()
    d.send(cmd="clip", id=phone, text="screen is off", force=True)
    open(home + "/late.txt", "w").write("hello")
    d.send(do="send", id=phone, paths=[home + "/late.txt"])
    t = d.wait("transfer with the screen off", lambda e: e["ev"] == "transfer" and e["outgoing"] and e["label"] == "late.txt" and e["status"] in ("done", "failed"), 40)
    assert t["status"] == "done", t
    ok("still reachable with the screen off")
    print(f"MEASURED {(b - a) * 10} ms of CPU in 60 s idle")
    # Lose Wi-Fi. The phone falls back to its other network and has to find the PC again.
    while not d.q.empty():
        d.q.get()
    sh("svc wifi disable")
    start = time.time()
    d.wait("reconnecting", lambda e: e["ev"] == "connected", 60)
    ok(f"reconnected by itself, {time.time() - start:.0f} s after losing Wi-Fi")
    print("MEASURED", re.search(r"TOTAL PSS:.*", sh(f"dumpsys meminfo {PKG}"))[0])
    crash = sh("logcat -d -b crash | grep -A12 pairova", check=False)
    assert not crash, crash
    frozen = sh(f"logcat -d | grep 'ANR in {PKG}'", check=False)
    assert not frozen, frozen
    ok("no crashes or freezes")
except Exception:
    shot("failed")
    print("   on screen:", [n.get("text") for n in nodes() if n.get("text")], flush=True)
    details()
    raise
finally:
    pc.terminate()
