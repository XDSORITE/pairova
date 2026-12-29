"""Drives the real app on an emulator against a real desktop service. Usage: try.py APK PAIROVA_BINARY OUT [daily|screen]

The two parts can run side by side on two emulators. Without one, everything runs in a row."""
import hashlib
import json
import os
import queue
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import xml.etree.ElementTree as ET

apk, binary, out = map(os.path.abspath, sys.argv[1:4])
part = sys.argv[4] if len(sys.argv) > 4 else "all"
assert part in ("daily", "screen", "all"), part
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
    print(sh(f"logcat -d -t 1500 | grep -iE '{PKG}|AndroidRuntime|pairova|ANR in|MediaProjection|CCodec|MediaCodec' | grep -v CCodecConfig | tail -80", check=False), flush=True)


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


def screenshot():
    """The phone's screen as (width, height, rows of RGB)."""
    f = f"{home}/now.png"
    open(f, "wb").write(adb("exec-out", "screencap", "-p", raw=True))
    return pixels(["-i", f])


def pixels(source):
    """The last picture that ffmpeg finds."""
    r = subprocess.run(["ffmpeg", "-v", "error", *source, "-f", "image2pipe", "-c:v", "ppm", "-"], capture_output=True, timeout=60)
    at = r.stdout.rfind(b"P6\n")
    assert at >= 0, r.stderr.decode()[-500:]
    size, _, data = r.stdout[at + 3:].split(b"\n", 2)
    w, h = map(int, size.split())
    return w, h, data


def differ(a, b):
    """Average difference of two pictures at a grid of places, 0 to 255. Sizes may differ."""
    total = n = 0
    for y in range(8, 96, 2):  # not the clock at the top
        for x in range(2, 98, 3):
            p, q = [(h * y // 100 * w + w * x // 100) * 3 for w, h, _ in (a, b)]
            total += sum(abs(i - j) for i, j in zip(a[2][p:p + 3], b[2][q:q + 3]))
            n += 3
    return total / n


class Video:
    """The packets of the phone's screen, the way the viewer gets them from the service."""
    def __init__(self, phone):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(home + "/c/pairova.sock")
        self.s.sendall((json.dumps({"do": "screen", "id": phone}) + "\n").encode())
        self.got, self.over = [], False
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        f = self.s.makefile("rb")
        while len(h := f.read(12)) == 12:
            kind, flags, zero, n, ms = struct.unpack(">BBHII", h)
            assert kind in (1, 2) and flags < 2 and zero == 0 and n <= 4 << 20, h
            self.got.append((kind, flags, ms, f.read(n)))
        self.over = True

    def until(self, what, f, t=15):
        end = time.time() + t
        while not f():
            if time.time() > end:
                details()
                raise SystemExit(f"FAIL {what}, after {[(k, b, m, len(p)) for k, b, m, p in self.got][-20:]}")
            time.sleep(0.05)

    def size(self):
        return [struct.unpack(">HH", p) for k, _, _, p in self.got if k == 1][-1]

    def picture(self, name=None):
        """Decode from the last key frame."""
        got = list(self.got)
        first = max(i for i, p in enumerate(got) if p[0] == 2 and p[1])
        f = f"{home}/clip.h264"
        open(f, "wb").write(b"".join(p for k, _, _, p in got[first:] if k == 2))
        pic = pixels(["-f", "h264", "-i", f])
        if name:
            w, h, data = pic
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{w}x{h}", "-i", "-", f"{out}/{name}.png"], input=data, check=True)
        return pic


def cost():
    pid = sh(f"pidof {PKG}")
    return int(re.search(r"TOTAL PSS:\s*(\d+)", sh(f"dumpsys meminfo {PKG}"))[1]) // 1024, int(sh(f"ls /proc/{pid}/task | wc -l"))


def inside():
    """What the app's memory and threads are, for a look by hand."""
    info = sh(f"dumpsys meminfo {PKG}")
    part = {k: re.search(k + r":\s*(\d+)", info[info.index("App Summary"):]) for k in ("Java Heap", "Native Heap", "Code", "Stack", "Graphics", "Private Other", "System")}
    names = sorted(re.sub(r"[\d:_-]+\w*$", "", n) for n in sh(f"cat /proc/$(pidof {PKG})/task/*/comm").split("\n"))
    print("  ", {k: int(m[1]) // 1024 for k, m in part.items() if m}, {n: names.count(n) for n in dict.fromkeys(names)}, flush=True)


def ticks():
    f = sh(f"cat /proc/{sh(f'pidof {PKG}')}/stat").rsplit(")", 1)[1].split()
    return int(f[11]) + int(f[12])


def asleep(seconds):
    """CPU time in ms in the background with the screen off, then memory in MB and threads."""
    sh("input keyevent HOME")
    sh("input keyevent SLEEP")
    time.sleep(8)
    a = ticks()
    time.sleep(seconds)
    b = ticks()
    r = (b - a) * 10, *cost()
    inside()
    sh("input keyevent WAKEUP")
    sh("wm dismiss-keyguard")
    time.sleep(2)
    return r


def screen_control(d, phone):
    """Seeing and controlling the phone, from the setting to the viewer's window."""
    def pc(op, **k):
        d.send(cmd="app", id=phone, body={"k": "screen", "op": op, **k})

    def says(*ops, t=30):
        return d.wait("screen " + " or ".join(ops), lambda e: app("screen")(e) and e["body"]["op"] in ops, t)["body"]

    def poke(x, y):
        pc("touch", a="down", x=x, y=y)
        pc("touch", a="up", x=x, y=y)

    def seen(text):
        return any(re.fullmatch(text, n.get("text", "")) for n in nodes())

    def go_on():
        """Our own question first. Its button only works after a second."""
        find(".* wants to see and control this phone", 20)
        time.sleep(1)
        tap("Continue")

    def approve():
        """Say yes to both questions, as the person at the phone."""
        go_on()
        yes = middle(find("Start|Start now|Share screen", 20))
        # Reading the screen for this test pauses accessibility services. Give ours time to come back.
        time.sleep(4)
        sh(f"input tap {yes[0]} {yes[1]}")
        b = says("started", "denied", "ended")
        assert b == {"k": "screen", "op": "started", "touch": True}, b

    def front():
        sh(f"am start -W -n {PKG}/.MainActivity")

    # The PC can't reach an emulator by itself, so lead that one connection through adb.
    adb("forward", "tcp:47111", f"tcp:{PORT}")
    rule = ["OUTPUT", "-d", "10.0.2.0/24", "-p", "tcp", "--dport", PORT, "-j", "REDIRECT", "--to-ports", "47111"]
    subprocess.run(["sudo", "iptables", "-t", "nat", "-A", *rule], check=True)

    before = asleep(40)
    print(f"MEASURED before any session: {before[0]} ms of CPU in 40 s, {before[1]} MB, {before[2]} threads")
    front()
    find("Settings")
    pc("start", max=1600, fps=60)
    assert says("off", "asking")["op"] == "off", "it is off until someone turns it on"
    v = Video(phone)
    v.until("the link should be refused", lambda: v.over)
    assert not v.got
    ok("off by default, for the question and for the link")
    tap("Let paired computers control this phone", scroll=4)
    find("Touch and typing")
    shot("11-screen-setting")

    # A name with hidden characters and one that changed since pairing.
    d.send(cmd="rename", name="Lap\u200btop \u202e2")
    time.sleep(2)
    pc("start", max=1600, fps=60)
    says("asking")
    find("Laptop 2 wants to see and control this phone", 20)
    find("It was called Laptop when you paired it.")
    shot("12-screen-who")
    d.send(cmd="rename", name="Laptop")
    go_on()
    find("Start|Start now|Share screen", 20)
    shot("12-screen-question")
    tap("Cancel")
    assert says("denied", "started")["op"] == "denied"
    refused = time.time()
    pc("start", max=1600, fps=60)
    assert says("denied", "asking")["op"] == "denied", "it asked again right away"
    ok("the question names the computer, and after a no it can't ask again right away")

    # Taking the request back closes the question, also Android's part of it.
    time.sleep(max(0, refused + 32 - time.time()))
    pc("start", max=1600, fps=60)
    says("asking")
    go_on()
    find("Start|Start now|Share screen", 20)
    pc("stop")
    time.sleep(2)
    assert not seen("Start|Start now|Share screen|Continue"), "the question stayed"
    taken_back = time.time()
    pc("start", max=1600, fps=60)
    assert says("denied", "asking")["op"] == "denied"
    ok("a request that was taken back leaves nothing behind")

    svc = f"{PKG}/{PKG}.ControlService"
    sh(f"settings put secure enabled_accessibility_services {svc}")
    sh("settings put secure accessibility_enabled 1")
    for _ in range(3):
        sh("input swipe 360 500 360 1400 200")
    tap("Back")
    x, y = middle(find("Settings"))
    time.sleep(4)
    poke(x / 720, y / 1600)
    time.sleep(1.5)
    assert not seen("This phone's name"), "touch worked without approval"
    ok("touch does nothing before approval")

    # First the raw packets.
    time.sleep(max(0, taken_back + 62 - time.time()))
    pc("start", max=1600, fps=60)
    says("asking")
    approve()
    t = time.time()
    v = Video(phone)
    v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
    print(f"MEASURED first picture {time.time() - t:.2f} s after connecting")
    assert v.got[0][0] == 1 and v.size() == (720, 1600), v.got[0]
    first = next(p for p in v.got if p[0] == 2)
    assert first[1] == 1 and first[3][:5].lstrip(b"\0")[:2] in (b"\x01\x67", b"\x01\x27"), first[3][:20]
    time.sleep(1.5)
    a = v.picture("13-screen-list")
    off = differ(a, screenshot())
    print(f"MEASURED the decoded picture is {off:.1f} of 255 away from the real screen")
    assert a[:2] == (720, 1600) and off < 6
    ok("size, key frame, and the right picture and colours")

    n = len(v.got)
    poke(x / 720, y / 1600)
    v.until("no new picture after a tap", lambda: len(v.got) > n)
    time.sleep(2)
    b = v.picture("14-screen-settings")
    assert differ(a, b) > 8 and differ(b, screenshot()) < 6, (differ(a, b), differ(b, screenshot()))
    ok("a tap from the PC changes the picture")
    time.sleep(3)
    m, n, c = len(v.got), sum(len(p[3]) for p in v.got), ticks()
    time.sleep(10)
    print(f"MEASURED still screen, apart from Android's own timer: {len(v.got) - m} packets, {sum(len(p[3]) for p in v.got) - n} bytes and {(ticks() - c) * 10} ms of CPU in 10 s")
    keys = sum(p[1] for p in v.got)
    pc("key_frame")
    v.until("no key frame on request", lambda: sum(p[1] for p in v.got) > keys)
    ok("a still screen gives a key frame when asked")

    pc("scroll", x=0.5, y=0.5, dx=0, dy=-9)
    time.sleep(2)
    assert differ(b, v.picture()) > 4, "nothing moved"
    assert seen("Source code|Stop Pairova"), "scrolled the wrong way"
    ok("scrolling")

    sh("cmd window user-rotation lock 1")
    v.until("no new size after turning", lambda: v.size() == (1600, 720))
    turned = [i for i, p in enumerate(v.got) if p[0] == 1][-1]
    v.until("no key frame after turning", lambda: any(p[0] == 2 for p in v.got[turned:]))
    assert next(p for p in v.got[turned:] if p[0] == 2)[1] == 1
    for _ in range(4):
        sh("input swipe 800 250 800 650 200")
    x1, y1 = middle(find("Back"))
    time.sleep(4)
    side = v.picture("15-screen-turned")
    assert side[:2] == (1600, 720) and differ(side, screenshot()) < 6, (side[:2], differ(side, screenshot()))
    poke(x1 / 1600, y1 / 720)
    find("Your devices")
    ok("turned on its side, and touch still lands in the right place")
    sh("cmd window user-rotation lock 0")
    v.until("no size after turning back", lambda: v.size() == (720, 1600))

    # The accessibility service comes and goes in the middle.
    sh("settings delete secure enabled_accessibility_services")
    d.wait("touch turned off", lambda e: app("screen", "started")(e) and e["body"]["touch"] is False)
    sh("cmd statusbar expand-notifications")
    time.sleep(1.5)
    find(".*can see this phone")
    sh("cmd statusbar collapse")
    sh(f"settings put secure enabled_accessibility_services {svc}")
    sh("settings put secure accessibility_enabled 1")
    d.wait("touch turned on", lambda e: app("screen", "started")(e) and e["body"]["touch"] is True)
    ok("the PC hears when touch is turned off and on")
    # The same PC starting over gets a new question and no "ended".
    pc("start", max=1600, fps=60)
    assert says("asking", "ended")["op"] == "asking", "it was told that the new request had ended"
    v.until("the old link stays open", lambda: v.over, 5)
    approve()
    v = Video(phone)
    v.until("no picture after starting over", lambda: any(k == 2 for k, *_ in v.got))
    ok("starting over asks again")

    sh("cmd statusbar expand-notifications")
    time.sleep(1.5)
    shot("16-screen-notification")
    if not seen("Stop"):
        nx, ny = middle(find(".* this phone"))
        sh(f"input swipe {nx} {ny} {nx} {ny + 300} 300")  # opens it
        time.sleep(1)
    tap("Stop")
    says("ended")
    v.until("the link stays open", lambda: v.over, 5)
    sh("cmd statusbar collapse")
    ok("Stop in the notification ends it")
    front()
    assert seen("Your devices")
    time.sleep(4)
    poke(x / 720, y / 1600)
    time.sleep(1.5)
    assert not seen("This phone's name"), "touch worked after the end"
    ok("touch does nothing after the end")

    once = asleep(20)
    print(f"MEASURED after two sessions: {once[0]} ms of CPU in 20 s, {once[1]} MB, {once[2]} threads")
    front()

    # Then the window that people use. The dialog has a text field that stays put.
    tap("Add by IP address", scroll=2)
    find("Add a device by IP address")
    field = middle(next(n for n in nodes() if n.get("class", "").endswith("EditText")))
    screen = subprocess.Popen(["Xvfb", ":77", "-screen", "0", "900x900x24"], stderr=subprocess.DEVNULL)
    time.sleep(2)
    x11 = env | {"DISPLAY": ":77"}
    viewer = subprocess.Popen([binary, "screen", phone], env=x11)

    def xdo(*a):
        return subprocess.run(["xdotool", *map(str, a)], env=x11, check=True, capture_output=True, timeout=30).stdout.decode()

    def window(name=None):
        w, h, data = pixels(["-f", "x11grab", "-video_size", "900x900", "-i", ":77", "-frames:v", "1"])
        if name:
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "900x900", "-i", "-", f"{out}/{name}.png"], input=data, check=True)
        return w, h, data
    try:
        says("asking")
        approve()
        time.sleep(4)
        wid = xdo("search", "--onlyvisible", "--pid", viewer.pid).split()[-1]
        g = dict(n.split("=") for n in xdo("getwindowgeometry", "--shell", wid).split() if "=" in n)
        wx, wy, ww = int(g["X"]), int(g["Y"]), int(g["WIDTH"])
        _, _, data = window("17-viewer")
        # The picture sits in the middle with black beside it.
        line = [data[((wy + 200) * 900 + wx + i) * 3:][:3] for i in range(ww)]
        lit = [i for i, p in enumerate(line) if sum(p) > 12]
        left, wide = lit[0], lit[-1] - lit[0] + 1
        print(f"   viewer window {g}, picture {left}+{wide}")
        xdo("windowfocus", wid)
        xdo("mousemove", wx + left + wide * field[0] // 720, wy + wide * field[1] // 720)
        xdo("click", 1)
        time.sleep(2)
        xdo("type", "--delay", 80, "10.1.2.34")
        xdo("key", "BackSpace")
        time.sleep(2)
        window("18-viewer-typed")
        shot("18-screen-typed")
        typed = [n.get("text") for n in nodes() if n.get("class", "").endswith("EditText")]
        assert typed == ["10.1.2.3"], typed
        ok("clicked and typed in the viewer's window")
        time.sleep(4)
        for _ in range(3):
            pc("key", key="home")
            time.sleep(1.5)
        top = sh("dumpsys activity activities | grep -m1 ResumedActivity")
        assert PKG not in top, top
        ok("home key")
        sh("input keyevent SLEEP")
        says("ended")
        time.sleep(1)
        window("19-viewer-ended")
        assert viewer.poll() is None, "the viewer crashed"
        ok("locking the phone ends it")
    finally:
        viewer.terminate()
        viewer.wait(10)
        screen.terminate()

    sh("input keyevent WAKEUP")
    sh("wm dismiss-keyguard")
    sh("input keyevent HOME")
    front()
    if seen("Add a device by IP address"):
        tap("Cancel")
    pc("start", max=800, fps=30)
    says("asking")
    approve()
    v = Video(phone)
    v.until("no smaller picture", lambda: any(k == 2 for k, *_ in v.got))
    assert max(v.size()) <= 800, v.size()
    tap("Settings")
    tap("Let paired computers control this phone", scroll=4)
    says("ended")
    v.until("the link stays open", lambda: v.over, 5)
    pc("start", max=800, fps=30)
    assert says("off", "asking")["op"] == "off"
    ok("turning the setting off ends it, and it stays off")

    after = asleep(40)
    print(f"MEASURED after four sessions: {after[0]} ms of CPU in 40 s, {after[1]} MB, {after[2]} threads")
    names = sh(f"cat /proc/$(pidof {PKG})/task/*/comm")
    assert "pairova-screen" not in names, names
    assert after[0] <= before[0] + 100, (before, after)
    # Android keeps its video library loaded after the first use. More than that must not pile up.
    assert after[1] <= once[1] + 5 and after[2] <= once[2] + 5, (once, after)
    ok("no work left once it is over, and nothing piles up")
    sh("settings delete secure enabled_accessibility_services")
    subprocess.run(["sudo", "iptables", "-t", "nat", "-D", *rule], check=True)
    front()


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

    if part != "screen":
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

    if part != "daily":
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
    if part != "screen":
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
