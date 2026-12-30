"""Drives the real app on an emulator against a real desktop service. Usage: try.py APK PAIROVA_BINARY OUT [daily|screen|more|long]

The parts can run side by side on several emulators. Without one, everything runs in a row."""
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
import traceback
import xml.etree.ElementTree as ET

from settle import settle

apk, binary, out = map(os.path.abspath, sys.argv[1:4])
part = sys.argv[4] if len(sys.argv) > 4 else "all"
assert part in ("daily", "screen", "more", "long", "all"), part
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
    for i in range(6):
        if i == 3:  # Android 8 sometimes forgets which window is in front
            sh(f"input keyevent HOME; sleep 1; am start -W -n {PKG}/.MainActivity", check=False)
            time.sleep(1)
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
        print(sh("cat $(ls -t /data/anr/* | head -1) < /dev/null | grep -A25 '\"main\"'", check=False))
    print(sh("dumpsys connectivity | grep -iE 'Active default|NetworkAgentInfo|DISCONNECTED|lost' | cut -c1-200 | head -20", check=False))
    print(sh(f"logcat -d -t 1500 | grep -iE '{PKG}|AndroidRuntime|pairova|ANR in|MediaProjection|CCodec|MediaCodec' | grep -v CCodecConfig | tail -80", check=False), flush=True)


def find(text, t=12):
    end = time.time() + t
    while True:
        seen = nodes()
        for n in seen:
            if re.fullmatch(text, n.get("text", ""), re.I) or re.fullmatch(text, n.get("content-desc", ""), re.I):
                return n
        if API and any(n.get("text", "").endswith("isn't responding") for n in seen):
            wait = next(n for n in seen if n.get("text") == "Wait")
            print("   something else froze:", [n.get("text") for n in seen if n.get("text")])
            sh("input tap {} {}".format(*middle(wait)))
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
        self.got, self.at, self.over = [], [], False
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        f = self.s.makefile("rb")
        while len(h := f.read(12)) == 12:
            kind, flags, zero, n, ms = struct.unpack(">BBHII", h)
            assert kind in (1, 2) and flags < 2 and zero == 0 and n <= 4 << 20, h
            data = f.read(n)
            self.at.append(time.time())
            self.got.append((kind, flags, ms, data))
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


def meminfo():
    """The app's memory by part in MB. "System" is its share of what other apps use too."""
    info = sh(f"dumpsys meminfo {PKG}")
    total = int(re.search(r"TOTAL(?: PSS)?:\s*(\d+)", info)[1]) // 1024
    part = {k: re.search(k + r":\s*(\d+)", info[info.index("App Summary"):]) for k in ("Java Heap", "Native Heap", "Code", "Stack", "Graphics", "Private Other", "System")}
    part = {k: int(m[1]) / 1024 for k, m in part.items() if m}
    things = {k: int(m[1]) for k in ("Views", "ViewRootImpl", "Activities", "AppContexts") if (m := re.search(rf"\b{k}:\s*(\d+)", info))}
    return total, round(sum(part.values()) - part["System"], 1), part, things


def threads():
    return sorted(re.sub(r"[\d:_-]+\w*$", "", n) for n in sh(f"cat /proc/$(pidof {PKG})/task/*/comm").split("\n"))


def cost():
    """Memory in MB, threads, and the part of the memory that no other app shares."""
    total, own, part, things = meminfo()
    names = threads()
    print("  ", {k: round(v) for k, v in part.items()}, things, {n: names.count(n) for n in dict.fromkeys(names)}, flush=True)
    # Android starts threads for calls between apps as it likes, up to 15.
    return total, sum(n.lower() != "binder" for n in names), own


def ticks():
    f = sh(f"cat /proc/{sh(f'pidof {PKG}')}/stat").rsplit(")", 1)[1].split()
    return int(f[11]) + int(f[12])


def asleep(seconds):
    """CPU time in ms in the background with the screen off, then see [cost]."""
    sh("input keyevent HOME")
    sh("input keyevent SLEEP")
    time.sleep(8)
    a = ticks()
    time.sleep(seconds)
    b = ticks()
    r = (b - a) * 10, *cost()
    sh("input keyevent WAKEUP")
    sh("wm dismiss-keyguard")
    time.sleep(2)
    return r


def pc(op, **k):
    d.send(cmd="app", id=phone, body={"k": "screen", "op": op, **k})


def says(*ops, t=30):
    return d.wait("screen " + " or ".join(ops), lambda e: app("screen")(e) and e["body"]["op"] in ops, t)["body"]


def no(why, most):
    """Not now, why, and how many seconds to wait."""
    b = says("denied", "asking")
    assert b["op"] == "denied" and b["why"] == why and 0 < b["wait"] <= most, b
    return b["wait"]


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


def wifi_off():
    if API < 30:
        adb("root", check=False)  # Android 8 kills the command otherwise
        time.sleep(3)
        adb("wait-for-device")
    for _ in range(6):  # Android 8 sometimes kills the command before it did anything
        print(sh("svc wifi disable", check=False), end="", flush=True)
        time.sleep(1)
        if sh("settings get global wifi_on") == "0":
            return
    raise SystemExit("FAIL Wi-Fi stays on")


def front():
    # Waiting for it can take forever if it was in front already when the screen came on.
    sh(f"timeout 30 am start -W -n {PKG}/.MainActivity || am start -n {PKG}/.MainActivity")


def reach():
    """The PC can't reach an emulator by itself, so lead that one connection through adb."""
    adb("forward", "tcp:47111", f"tcp:{PORT}")
    video = ["OUTPUT", "!", "-d", "127.0.0.0/8", "-p", "tcp", "--dport", PORT, "-j", "REDIRECT", "--to-ports", "47111"]
    if subprocess.run(["sudo", "iptables", "-t", "nat", "-C", *video], capture_output=True).returncode:
        subprocess.run(["sudo", "iptables", "-t", "nat", "-A", *video], check=True)
    # The emulator hands over answers to a broadcast as if they came from 127.0.0.1, and at the PC's own
    # address the rule above leads the phone to itself. So it only gets to ask at 10.0.2.2. Needs root.
    sh(f"iptables -I OUTPUT -p udp --dport {PORT} ! -d 10.0.2.2 -j DROP", check=False)


def touch_service(on):
    if on:
        sh(f"settings put secure enabled_accessibility_services {PKG}/{PKG}.ControlService")
        sh("settings put secure accessibility_enabled 1")
    else:
        sh("settings delete secure enabled_accessibility_services")


def turn(side):
    if API >= 33:
        sh(f"cmd window user-rotation lock {side}")
    else:
        sh("settings put system accelerometer_rotation 0")
        sh(f"settings put system user_rotation {side}")


def screen_control(d, phone):
    """Seeing and controlling the phone, from the setting to the viewer's window."""
    reach()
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
    # Back to its old name while the question is open.
    d.send(cmd="rename", name="Laptop")
    wait = no("renamed", 15)
    time.sleep(1)
    assert not seen("Continue"), "the question stayed with a name that is no longer true"
    ok("a computer that changes its name while it asks has to ask again")
    time.sleep(wait)
    pc("start", max=1600, fps=60)
    says("asking")
    find("Laptop wants to see and control this phone", 20)
    assert not seen("It was called .*")
    go_on()
    find("Start|Start now|Share screen", 20)
    shot("12-screen-question")
    tap("Cancel")
    no("refused", 30)
    refused = time.time()
    pc("start", max=1600, fps=60)
    no("wait", 30)
    ok("the question names the computer, and after a no it can't ask again right away")

    before = asleep(20)
    print(f"MEASURED before any session: {before[0]} ms of CPU in 20 s, {before[1]} MB ({before[3]} its own), {before[2]} threads")
    front()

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
    no("wait", 15)
    ok("a request that was taken back leaves nothing behind, and isn't counted as a no")

    touch_service(True)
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
    time.sleep(max(0, taken_back + 16 - time.time()))
    pc("start", max=1600, fps=60)
    says("asking")
    approve()
    t = time.time()
    v = Video(phone)
    v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
    print(f"MEASURED first picture {time.time() - t:.2f} s after connecting")
    w, h = v.size()
    # The encoder in software of older versions only does small pictures.
    small = API < 34 and h < 1600
    assert v.got[0][0] == 1 and ((w, h) == (720, 1600) or small and abs(w / h - 0.45) < 0.01), v.got[0]
    close = 10 if small else 6
    first = next(p for p in v.got if p[0] == 2)
    assert first[1] == 1 and first[3][:5].lstrip(b"\0")[:2] in (b"\x01\x67", b"\x01\x27"), first[3][:20]
    time.sleep(1.5)
    a = v.picture("13-screen-list")
    off = differ(a, screenshot())
    print(f"MEASURED the decoded picture is {off:.1f} of 255 away from the real screen")
    assert a[:2] == (w, h) and off < close
    ok("size, key frame, and the right picture and colours")

    n = len(v.got)
    poke(x / 720, y / 1600)
    v.until("no new picture after a tap", lambda: len(v.got) > n)
    time.sleep(2)
    b = v.picture("14-screen-settings")
    assert differ(a, b) > 8 and differ(b, screenshot()) < close, (differ(a, b), differ(b, screenshot()))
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

    turn(1)
    v.until("no new size after turning", lambda: v.size()[0] > v.size()[1])
    turned = [i for i, p in enumerate(v.got) if p[0] == 1][-1]
    v.until("no key frame after turning", lambda: any(p[0] == 2 for p in v.got[turned:]))
    assert next(p for p in v.got[turned:] if p[0] == 2)[1] == 1
    for _ in range(4):
        sh("input swipe 800 250 800 650 200")
    x1, y1 = middle(find("Back"))
    time.sleep(4)
    side = v.picture("15-screen-turned")
    assert differ(side, screenshot()) < close, (side[:2], differ(side, screenshot()))
    poke(x1 / 1600, y1 / 720)
    find("Your devices")
    ok("turned on its side, and touch still lands in the right place")
    turn(0)
    v.until("no size after turning back", lambda: v.size()[0] < v.size()[1])

    # The accessibility service comes and goes in the middle.
    touch_service(False)
    d.wait("touch turned off", lambda e: app("screen", "started")(e) and e["body"]["touch"] is False)
    sh("cmd statusbar expand-notifications")
    time.sleep(1.5)
    find(".*can see this phone")
    sh("cmd statusbar collapse")
    touch_service(True)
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
    assert 0 < says("ended")["wait"] <= 15
    pc("start", max=1600, fps=60)
    no("wait", 15)
    v.until("the link stays open", lambda: v.over, 5)
    sh("cmd statusbar collapse")
    ok("Stop in the notification ends it, and the PC can't ask again right away")
    sh("input keyevent HOME")
    front()
    find("Your devices")
    time.sleep(4)
    poke(x / 720, y / 1600)
    time.sleep(1.5)
    assert not seen("This phone's name"), "touch worked after the end"
    ok("touch does nothing after the end")

    once = asleep(20)
    print(f"MEASURED after two sessions: {once[0]} ms of CPU in 20 s, {once[1]} MB ({once[3]} its own), {once[2]} threads")
    front()

    # Then the window that people use. The dialog has a text field that stays put.
    tap("Add by IP address", scroll=2)
    find("Add a device by IP address")
    field = middle(next(n for n in nodes() if n.get("class", "").endswith("EditText")))
    screen = subprocess.Popen(["Xvfb", ":77", "-screen", "0", "900x900x24"], stderr=subprocess.DEVNULL)
    time.sleep(2)
    x11 = env | {"DISPLAY": ":77"}
    subprocess.run([binary, "decoder", "install"], env=env, check=True, timeout=60)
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
        assert 0 < says("ended")["wait"] <= 15
        locked = time.time()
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
    time.sleep(max(0, locked + 16 - time.time()))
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

    after = asleep(20)
    print(f"MEASURED after four sessions: {after[0]} ms of CPU in 20 s, {after[1]} MB ({after[3]} its own), {after[2]} threads")
    names = sh(f"cat /proc/$(pidof {PKG})/task/*/comm")
    assert "pairova-screen" not in names, names
    assert after[0] <= before[0] + 100, (before, after)
    # Android keeps its video library loaded after the first use, which other apps share.
    assert after[3] <= once[3] + 3 and after[2] <= once[2] + 5, (once, after)
    ok("no work left once it is over, and nothing piles up")
    touch_service(False)
    front()


def edit_text():
    return next(n for n in nodes() if n.get("class", "").endswith("EditText"))


def begin(**k):
    """A whole start, up to the first picture."""
    pc("start", **({"max": 1600, "fps": 60} | k))
    b = says("asking", "denied", "off")
    if b.get("why") == "wait":  # whatever ended the last one may have counted as the person's own Stop
        time.sleep(b["wait"])
        return begin(**k)
    assert b["op"] == "asking", b
    approve()
    v = Video(phone)
    v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
    return v


def ended(v, t=10):
    v.until("the link stays open", lambda: v.over, t)
    time.sleep(1)
    left = sh(f"dumpsys activity services {PKG}/.ScreenService | grep -c ServiceRecord", check=False)
    assert left in ("", "0"), f"the capture still runs: {left}"


def finish(v):
    pc("stop")
    says("ended")
    ended(v)


def to_list():
    front()
    for _ in range(4):
        if seen("Your devices"):
            return
        if not any(n.get("package") == PKG for n in nodes()):
            sh("cmd statusbar collapse")
            sh("input keyevent HOME")
            front()
        else:
            sh("input keyevent BACK")
        time.sleep(1)
    find("Your devices")


def hold(x, y, seconds=1.0):
    pc("touch", a="down", x=x, y=y)
    time.sleep(seconds)
    pc("touch", a="up", x=x, y=y)


def ten_sessions():
    sh("input keyevent HOME")
    seen_so_far = []
    for i in range(1, 21 if API < 30 else 11):
        to_list()
        v = begin()
        for _ in range(3):
            pc("scroll", x=0.5, y=0.5, dx=0, dy=-3)
            time.sleep(0.4)
        if i % 2:
            turn(1)
            v.until("no new size after turning", lambda: v.size()[0] > v.size()[1])
            turn(0)
            v.until("no size after turning back", lambda: v.size()[0] < v.size()[1])
        finish(v)
        if i in (1, 2, 10, 20):
            # Collect garbage, so only what is held counts. The system holds on to some of our objects until it does.
            for name in ("system_server", PKG, PKG):
                sh(f"kill -10 $(pidof {name})", check=False)
                time.sleep(2)
            m = asleep(10)
            seen_so_far.append(m)
            print(f"MEASURED after {i} sessions: {m[1]} MB ({m[3]} its own), {m[2]} threads, {m[0]} ms of CPU in 10 s", flush=True)
    # Android 8 goes up by about 2 MB in the first ten, so there it is the next ten that count.
    a, b = seen_so_far[2 if API < 30 else 1], seen_so_far[-1]
    assert b[3] <= a[3] + 2 and b[2] <= a[2] + 3, seen_so_far
    assert "pairova-screen" not in " ".join(threads())
    ok("ten sessions, and nothing grows")


def fingers():
    """Holding, two quick taps, dragging and typing, on the real thing."""
    to_list()
    tap("Settings")
    v = begin()
    try:
        w, h = 720, 1600
        find("Receive clipboard")
        y = middle(find("Receive clipboard"))[1]
        time.sleep(4)
        pc("touch", a="down", x=0.5, y=0.7)
        for i in range(1, 11):
            time.sleep(0.05)
            pc("touch", a="move", x=0.5, y=0.7 - 0.02 * i)
        time.sleep(0.6)
        pc("touch", a="up", x=0.5, y=0.5)
        time.sleep(1)
        moved = y - middle(find("Receive clipboard"))[1]
        print(f"   dragged by 320, moved by {moved}")
        assert 260 <= moved <= 330, moved
        ok("a slow drag moves the page along with the finger")
        # The field with the phone's name. It isn't saved.
        for _ in range(3):
            sh("input swipe 360 500 360 1400 200")
        x, y = middle(edit_text())
        time.sleep(4)
        poke(x / w, y / h)
        time.sleep(2)
        left, top, _, bottom = map(int, re.findall(r"\d+", edit_text().get("bounds")))  # may move for the keyboard
        line = (top + bottom) / 2 / h
        time.sleep(4)
        for press in (0, 0.07):  # from a touchpad and from a mouse
            for _ in range(40):
                pc("key", key="backspace")
                pc("key", key="delete")
            time.sleep(2)
            for c in "mmmmmmmm nnnnnnnn":
                pc("text", text=c)
            time.sleep(1)
            for _ in range(2):
                hold((left + 70) / w, line, press)
                time.sleep(0.1)
            time.sleep(1.5)
            shot(f"20-two-taps-{press}")
            pc("text", text="A")
            time.sleep(1.5)
            got = edit_text().get("text")
            assert got == "A nnnnnnnn", f"two quick taps: {got}"
            time.sleep(4)
        ok("two quick taps pick a word, and typing replaces it")
        hold((left + 100) / w, line)
        time.sleep(1.5)
        shot("21-held")
        pc("text", text="B")
        time.sleep(1.5)
        got = edit_text().get("text")
        assert got == "A B", f"holding: {got}"
        ok("holding picks a word")
        time.sleep(4)
        # Every key that edits: A B -> "A B\U0001f600x" and back, then around with the arrows.
        def look(what):
            time.sleep(1.5)
            print("   after", what, ascii(edit_text().get("text")), flush=True)
            shot(f"22-{what}")

        pc("text", text="\U0001f600x")
        look("text")
        for i, k in enumerate(("backspace", "backspace", "left", "left", "delete", "right")):
            pc("key", key=k)
            look(f"{i}-{k}")
        pc("text", text="\u00e9!")
        time.sleep(1.5)
        got = edit_text().get("text")
        assert got == "AB\u00e9!", f"editing keys: {got}"
        time.sleep(4)
        # All at once, and still in order.
        for k in ("backspace", "backspace"):
            pc("key", key=k)
        pc("text", text="c\U0001f600")
        for k in ("backspace", "left", "delete"):
            pc("key", key=k)
        pc("text", text="de")
        pc("key", key="backspace")
        pc("text", text="f")
        time.sleep(2)
        got = edit_text().get("text")
        assert got == "ABdf", f"keys and text in a hurry: {got}"
        ok("arrows, both ways of deleting, accents and emoji")
        time.sleep(4)
        pc("key", key="back")
        pc("key", key="back")
    finally:
        finish(v)


def password():
    """A password field shows dots to other apps. Android's own screen for a new lock has one."""
    to_list()
    v = begin()
    try:
        sh("am start -W -a android.app.action.SET_NEW_PASSWORD")
        find("Password|.*password.*")
        tap("Password.*|.* password")
        time.sleep(2)
        if seen("NO"):  # Android 8 first asks whether to protect the start too
            tap("NO")
            time.sleep(2)
        if not any(n.get("class", "").endswith("EditText") for n in nodes()):
            print("   no password field here:", [n.get("text") for n in nodes() if n.get("text")])
            return
        time.sleep(4)
        for c in "abc12":
            pc("text", text=c)
        pc("key", key="backspace")
        pc("text", text="3456")
        time.sleep(1.5)
        shot("22-password")
        f = edit_text()
        assert f.get("password") == "true" and len(f.get("text")) == 8, (f.get("password"), f.get("text"))
        ok("typing a password")
    finally:
        sh("input keyevent HOME")
        finish(v)


def same_name():
    """A second computer with the same name as the first."""
    to_list()
    other = env | {"PAIROVA_CONFIG": home + "/c2", "PAIROVA_PORT": "47112"}
    p = subprocess.Popen([binary, "daemon"], env=other)
    try:
        time.sleep(1.5)
        e = App(home + "/c2/pairova.sock")
        e.send(cmd="rename", name="LAPTOP")
        time.sleep(1)
        me = pair(e, 47112)
        time.sleep(1)
        to_list()
        pc("start", max=1600, fps=60)
        says("asking")
        find("Laptop wants to see and control this phone", 20)
        find("Careful: you paired another device with this name.")
        shot("23-same-name")
        ok("a warning about two devices with one name")
        # The other one asks while this question is open, and again during the session.
        def ask():
            e.send(cmd="app", id=me, body={"k": "screen", "op": "start", "max": 1600, "fps": 60})
            return e.wait("answer for the other computer", app("screen"))["body"]["op"]
        assert ask() == "denied"
        approve()
        v = Video(phone)
        v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
        assert ask() == "denied"
        # Nor can it touch anything, or end what isn't its own.
        e.send(cmd="app", id=me, body={"k": "screen", "op": "key", "key": "home"})
        e.send(cmd="app", id=me, body={"k": "screen", "op": "stop"})
        time.sleep(2)
        assert not v.over and seen("Your devices"), "another computer got through"
        ok("another computer can't ask, touch or stop during a session")
        finish(v)
        e.send(cmd="unpair", id=me)
        time.sleep(1)
    finally:
        p.terminate()
        p.wait(10)


def from_notification():
    to_list()
    sh("input keyevent BACK")
    time.sleep(1)
    task = re.search(rf"taskId=(\d+): {PKG}", sh("am stack list", check=False))
    if task:
        sh(f"am stack remove {task[1]}", check=False)
    sh("input keyevent HOME")
    time.sleep(1)
    pc("start", max=1600, fps=60)
    says("asking")
    time.sleep(1)
    shot("24-asks")
    assert not seen("Continue"), "a window opened over what the person was doing"
    if API > 30:
        time.sleep(7)  # until it has moved up out of the way
        sh("cmd statusbar expand-notifications")
        time.sleep(3)
        tap("Laptop wants to control this phone")
    else:
        sh("input tap 300 115")  # the test tool can't read it there
    approve()
    v = Video(phone)
    v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
    sh("cmd statusbar collapse")
    time.sleep(2)
    assert differ(v.picture(), screenshot()) < 8
    ok("from a notification, with the app closed")
    finish(v)
    sh("input keyevent HOME")
    time.sleep(1)
    pc("start", max=1600, fps=60)
    says("asking")
    time.sleep(1)
    front()
    find("Laptop wants to see and control this phone", 20)
    ok("opening Pairova also leads to the question")
    sh("input keyevent HOME")
    time.sleep(2)
    assert not seen("Continue")
    front()
    approve()
    v = Video(phone)
    v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
    finish(v)
    ok("and leads back to it after Home")
    to_list()
    pc("start", max=1600, fps=60)
    says("asking")
    find("Laptop wants to see and control this phone", 20)
    sh("input keyevent BACK")
    no("refused", 30)
    time.sleep(2)
    assert not seen("Continue"), "the question came back"
    ok("going back is a no")


def restarted():
    """Android kills Pairova with a question open, and later brings the old window back."""
    def kill():
        while not d.q.empty():
            d.q.get()
        old = sh(f"pidof {PKG}")
        sh(f"kill -9 {old}")
        d.wait("the link after a restart", lambda e: e["ev"] == "connected", 90)
        assert sh(f"pidof {PKG}") != old
        time.sleep(3)
    finish(begin())  # so that nothing is left from the pieces before
    to_list()
    pc("start", max=1600, fps=60)
    says("asking")
    find("Laptop wants to see and control this phone", 20)
    sh("input keyevent HOME")
    time.sleep(3)
    kill()
    touch_service(False)  # Android doesn't always start it again by itself
    time.sleep(1)
    touch_service(True)
    d.send(cmd="rename", name="Laptop 3")
    time.sleep(1)
    pc("start", max=1600, fps=60)
    says("asking")
    print("   the old window:", sh(f"dumpsys activity activities | grep -m3 ScreenActivity", check=False))
    sh(f"am start -n {PKG}/.ScreenActivity")
    find("Laptop 3 wants to see and control this phone", 20)
    find("It was called Laptop when you paired it.")
    approve()
    v = Video(phone)
    v.until("no picture", lambda: any(k == 2 for k, *_ in v.got))
    finish(v)
    d.send(cmd="rename", name="Laptop")
    ok("a question from before a restart is gone, and doesn't stand in for a new one")
    to_list()
    for _ in range(5):
        pc("start", max=1600, fps=60)
        says("asking")
        pc("stop")
        time.sleep(16)
    pc("start", max=1600, fps=60)
    assert no("wait", 600) > 60
    ok("asking and taking it back over and over stops working")
    kill()  # which also forgets that
    touch_service(False)
    time.sleep(1)
    touch_service(True)
    to_list()


def phone_call():
    to_list()
    v = begin()
    n = len(v.got)
    adb("emu", "gsm", "call", "5551234")
    time.sleep(6)
    shot("25-call")
    print("   during the call:", "over" if v.over else f"{len(v.got) - n} packets")
    adb("emu", "gsm", "cancel", "5551234")
    time.sleep(3)
    if v.over:
        says("ended")
        ended(v)
        ok("a call ended the session, and the computer was told")
    else:
        n = len(v.got)
        sh("input keyevent HOME")
        v.until("no picture after a call", lambda: len(v.got) > n)
        ok("the session goes on through a call")
        finish(v)


def other_capture():
    """The phone's own screen recorder also uses a projection, and Android 14 allows only one."""
    to_list()
    v = begin()
    sh("cmd statusbar expand-settings")
    time.sleep(2)
    for _ in range(4):
        tile = next((n for n in nodes() if re.search("screen record|record screen", n.get("content-desc", "") + n.get("text", ""), re.I)), None)
        if tile is not None:
            break
        sh("input swipe 650 700 80 700 200")
        time.sleep(1)
    if tile is None:
        print("   no recorder found:", [n.get("content-desc") or n.get("text") for n in nodes() if n.get("content-desc") or n.get("text")])
        sh("cmd statusbar collapse")
        return finish(v)
    x, y = middle(tile)
    sh(f"input tap {x} {y}")
    time.sleep(3)
    shot("26-recorder")
    print("   recorder asks:", [n.get("text") for n in nodes() if n.get("text")])
    if seen("Record one app"):
        tap("Record one app")
        tap("Record entire screen|Record this screen")
        time.sleep(1)
    go = next((n for n in nodes() if re.fullmatch("Start|Start recording|Record screen|Start now", n.get("text", ""))), None)
    if go is not None:
        x, y = middle(go)
        sh(f"input tap {x} {y}")
        time.sleep(8)
        shot("27-recording")
        print("   while recording:", "over" if v.over else "both run")
    sh("cmd statusbar collapse")
    if v.over:
        says("ended")
        ended(v)
        ok("another capture ended the session, and the computer was told")
    else:
        n = len(v.got)
        sh("input keyevent HOME")
        v.until("no picture next to another capture", lambda: len(v.got) > n)
        ok("the session goes on next to another capture")
        finish(v)
    to_list()
    finish(begin())


def slow_network():
    """Squeeze the way between the app and adb, which is the phone's side of the video link."""
    sh("ip link set lo mtu 1500", check=False)
    to_list()
    tap("Settings")
    time.sleep(4)
    v = begin()
    stop = threading.Event()

    def move():
        i = 0
        while not stop.is_set():
            pc("scroll", x=0.5, y=0.5, dx=0, dy=-4 if i // 2 % 2 else 4)
            i += 1
            time.sleep(0.3)
    threading.Thread(target=move, daemon=True).start()
    base = [None]

    def watch(name, seconds, since=0):
        first = len(v.got)
        t0 = time.time()
        time.sleep(seconds)
        got = [(at, *p) for at, p in list(zip(v.at, v.got))[first:] if p[0] == 2]
        late = [at - ms / 1000 for at, _, _, ms, _ in got]
        if base[0] is None:
            base[0] = min(late)
        late = [(x - base[0]) * 1000 for x in late]
        gaps = [b[0] - a[0] for a, b in zip(got, got[1:])]
        size = sum(len(p[4]) for p in got)
        tail = sorted(x for x, p in zip(late, got) if p[0] - t0 > since) or [9999]
        print(f"MEASURED {name}: {len(got) / seconds:.0f} pictures/s, {size * 8 / seconds / 1000:.0f} kbit/s, {sum(p[2] for p in got)} key frames, delay {tail[len(tail) // 2]:.0f} ms, at worst {tail[-1]:.0f}, longest gap {max(gaps, default=seconds) * 1000:.0f} ms", flush=True)
        print("   size", v.size(), "by second:", [f"{sum(1 for p in got if i <= p[0] - t0 < i + 1)}/{max((round(x) for x, p in zip(late, got) if i <= p[0] - t0 < i + 1), default='-')}" for i in range(seconds)], flush=True)
        return tail[len(tail) // 2], tail[-1], len(got) / seconds
    try:
        usual = watch("free network", 8)[0]
        bad = []
        for name, rule, most, least in (("3 Mbit/s", "delay 15ms rate 3mbit limit 200", 800, 8), ("1 Mbit/s", "delay 30ms rate 1mbit limit 200", 1500, 4), ("half a Mbit/s", "delay 50ms rate 500kbit limit 200", 3000, 1)):
            said = sh(f"tc qdisc replace dev lo root netem {rule}", check=False)
            on = sh("tc qdisc show dev lo", check=False)
            if "netem" not in on:
                print("   this Android can't slow a network down:", said)
                return
            mid, worst, rate = watch(name, 18, since=6)
            if mid > most or rate < least:
                bad.append((name, mid, worst, rate))
        sh("tc qdisc del dev lo root")
        watch("just freed", 10)
        mid, worst, rate = watch("free again", 10)
        stop.set()
        time.sleep(4)
        off = differ(v.picture("28-after-slow"), screenshot())
        print(f"   {off:.1f} of 255 away from the real screen")
        assert not v.over, "it gave up"
        assert mid < max(300, 2.5 * usual) and off < 10, (mid, off)
        assert not bad, bad
        ok("a slow network: little delay, and the picture recovers")
    finally:
        stop.set()
        sh("tc qdisc del dev lo root", check=False)
        finish(v)


def back_online():
    """Wait until the phone found the PC again."""
    to_list()
    start = time.time()
    looked = False
    while time.time() - start < 120:
        if any(re.fullmatch("Connected.*", n.get("text", "")) for n in nodes()):
            print(f"   back after {time.time() - start:.0f} s", flush=True)
            return
        if not looked and time.time() - start > 15:
            looked = True
            see = "timeout 26 tcpdump -lni any '(udp or tcp[tcpflags] & (tcp-syn|tcp-fin|tcp-rst) != 0) and port " + PORT + "' 2>&1"
            host = subprocess.Popen("sudo " + see, shell=True, stdout=subprocess.PIPE, text=True)
            print("   still offline, on the phone:\n" + sh("ip -4 -o addr; " + see + "; echo -", check=False)[:6000])
            print("   and here:\n" + host.communicate()[0][:6000], flush=True)
        time.sleep(3)
    raise SystemExit("FAIL the phone doesn't find the PC again")


def network_gone():
    to_list()
    v = begin()
    sh("svc data disable")  # first, or it moves over to that
    time.sleep(2)
    assert not v.over, "it was on Wi-Fi"
    wifi_off()
    start = time.time()
    ended(v, 45)
    ok(f"losing every network ends it, after {time.time() - start:.0f} s")
    while not d.q.empty():
        d.q.get()
    sh("svc wifi enable")  # only this one, see where daily does the same
    time.sleep(20)
    back_online()
    finish(begin())
    ok("and a new session works once it is back")
    sh("svc data enable", check=False)


def unpaired():
    global phone
    to_list()
    v = begin()
    tap("Laptop")
    tap("Unpair", scroll=4)
    time.sleep(1)
    tap("Unpair")
    ended(v, 5)
    pc("start", max=1600, fps=60)
    time.sleep(3)
    assert not seen("Continue"), "an unpaired computer could ask"
    ok("unpairing on the phone ends it")
    to_list_empty()
    phone = pair(d, PORT)
    time.sleep(2)
    to_list()
    v = begin()
    d.send(cmd="unpair", id=phone)
    ended(v, 5)
    ok("unpairing on the computer ends it")
    to_list_empty()
    if API < 30:  # the test goes on there, and needs a link that Wi-Fi carries
        phone = pair(d, PORT)
        return
    # From the computer this time, while the name in Settings is being typed.
    tap("Settings")
    x, y = middle(edit_text())
    sh(f"input tap {x} {y}")
    time.sleep(1)
    d.send(cmd="connect", addr="127.0.0.1:47111")
    c = d.wait("pair code", lambda e: e["ev"] == "pair_code")
    find(c["code"])
    tap("Codes match")
    d.send(cmd="pair_answer", id=c["id"], accept=True)
    d.wait("pairing", lambda e: e["ev"] == "pair_done" and e["ok"])
    phone = c["id"]
    find("Send files")
    ok("pairing leads to the device's page, also from the name in Settings")


def to_list_empty():
    front()
    find("Looking for devices|Nearby")


def restricted():
    """What Android shows when a downloaded app wants touch, next to what our settings page says."""
    sh(f"cmd notification disallow_listener {PKG}/{PKG}.NotesService")
    if API < 35:  # these don't restrict what adb installs, so ask for it
        sh(f"appops set {PKG} ACCESS_RESTRICTED_SETTINGS deny", check=False)
    op = sh(f"appops get {PKG} ACCESS_RESTRICTED_SETTINGS", check=False)
    print("   restricted settings:", op)
    texts = lambda: [n.get("text") or n.get("content-desc") for n in nodes() if n.get("text") or n.get("content-desc")]

    def info():
        sh(f"am start -W -a android.settings.APPLICATION_DETAILS_SETTINGS -d package:{PKG}")
        time.sleep(2)
        dots = next((n for n in nodes() if n.get("content-desc") == "More options"), None)
        if dots is None:
            return ["no dots"]
        x, y = middle(dots)
        sh(f"input tap {x} {y}")
        time.sleep(1)
        return texts()
    print("   app info before trying:", info())
    shot("30-info-before")
    sh("input keyevent BACK")
    for name, action in (("touch", "android.settings.ACCESSIBILITY_SETTINGS"), ("notifications", "android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS")):
        sh("input keyevent HOME")
        sh(f"am start -W -a {action} --activity-clear-task")
        time.sleep(2)
        for _ in range(6):
            if seen("Pairova"):
                break
            sh("input swipe 360 1200 360 600 250")
            time.sleep(1)
        print(f"   {name} list:", texts())
        shot(f"31-{name}-list")
        tap("Pairova")
        time.sleep(2)
        print(f"   {name}, then:", texts())
        shot(f"32-{name}-then")
        sh("input keyevent BACK")
    print("   app info after trying:", info())
    shot("33-info-after")
    if seen("Allow restricted settings"):
        tap("Allow restricted settings")
        time.sleep(2)
        print("   allowed:", texts(), sh(f"appops get {PKG} ACCESS_RESTRICTED_SETTINGS", check=False))
        shot("34-allowed")
        ok("our words for restricted settings match")
    sh("input keyevent HOME")


MORE = [fingers, password, from_notification, restarted, phone_call, other_capture, network_gone]
LONG = [ten_sessions, slow_network]
LINKS = [same_name, unpaired]


def more(d, phone):
    """What happens less often. Each piece stands alone, so one that fails doesn't hide the others."""
    adb("root")
    time.sleep(3)
    adb("wait-for-device")
    failed = []

    def attempt(f):
        t = time.time()
        try:
            f()
        except (Exception, SystemExit) as e:
            failed.append(f.__name__)
            print(f"FAIL {f.__name__}: {type(e).__name__} {e} at line {e.__traceback__ and [x.lineno for x in traceback.extract_tb(e.__traceback__)]}", flush=True)
            shot(f"failed-{f.__name__}")
            pc("stop")
            sh("cmd statusbar collapse; svc wifi enable; svc data enable", check=False)
            time.sleep(65)  # a request that was taken back means a rest
            while not d.q.empty():
                d.q.get()
        print(f"   {f.__name__} took {time.time() - t:.0f} s", flush=True)
    only = os.environ.get("ONLY", "").split()
    pieces = [f for f in {"more": MORE, "long": LONG, "daily": LINKS}.get(part, MORE + LONG + LINKS) if not only or f.__name__ in only]
    if API >= 33 and part == "long" and (not only or "restricted" in only):
        attempt(restricted)
    reach()
    to_list()
    tap("Settings")
    tap("Let paired computers control this phone", scroll=4)
    touch_service(True)
    if part == "daily":
        attempt(back_online)
    for f in pieces:
        attempt(f)
    touch_service(False)
    assert not failed, failed
    ok("everything that happens less often")


def install():
    """The way a downloaded file arrives, which is when Android restricts some settings."""
    if part == "long" and API >= 33:
        adb("push", apk, "/data/local/tmp/pairova.apk")
        said = sh("pm install -r --package-source 4 /data/local/tmp/pairova.apk", check=False)
        if "Success" in said:
            return
        print("   no install as a downloaded file:", said[-300:])
    adb("install", "-r", apk)


def pair(pc, port):
    """From the list on the phone. Returns the phone's ID."""
    tap("Add by IP address", scroll=3)
    if not seen("Add a device by IP address"):
        tap("Add by IP address")  # it moves when a device turns up nearby
    find("Add a device by IP address")
    x, y = middle(next(n for n in nodes() if n.get("class", "").endswith("EditText")))
    sh(f"input tap {x} {y}")
    time.sleep(1)
    sh(f"input text 10.0.2.2:{port}")
    tap("Connect")
    c = pc.wait("pair code", lambda e: e["ev"] == "pair_code")
    find(c["code"])
    shot("4-pair")
    tap("Codes match")
    pc.send(cmd="pair_answer", id=c["id"], accept=True)
    pc.wait("pairing", lambda e: e["ev"] == "pair_done" and e["ok"])
    return c["id"]


API = 0
home = tempfile.mkdtemp()
env = os.environ | {"HOME": home, "PAIROVA_CONFIG": home + "/c", "PAIROVA_PORT": PORT, "DBUS_SESSION_BUS_ADDRESS": "none", "PAIROVA_DEBUG": "1"}
for v in ("DISPLAY", "WAYLAND_DISPLAY"):
    env.pop(v, None)
service = subprocess.Popen([binary, "daemon"], env=env)
try:
    time.sleep(1.5)
    d = App(home + "/c/pairova.sock")
    d.wait("state", lambda e: e["ev"] == "state")
    d.send(cmd="rename", name="Laptop")

    API = int(sh("getprop ro.build.version.sdk"))
    print("Android API", API, flush=True)
    # Drawing in software is slow, so use fewer pixels. Dialogs about other apps would cover ours;
    # crashes and freezes of our own are looked for in the log at the end instead.
    sh("wm size 720x1600"); sh("wm density 280")
    sh("settings put global hide_error_dialogs 1")
    sh("logcat -G 8M")
    settle()
    install()
    sh("logcat -c", check=False)  # Android 8 may refuse, and has nothing of ours yet
    sh(f"am start -W -n {PKG}/.MainActivity")
    find("Set up Pairova", 40)
    shot("1-setup")
    tap("Allow")
    time.sleep(1.5)
    shot("2-permission")
    sh("input keyevent BACK")
    for p in ("POST_NOTIFICATIONS", "NEARBY_WIFI_DEVICES") if API >= 33 else ("ACCESS_FINE_LOCATION", "READ_EXTERNAL_STORAGE", "WRITE_EXTERNAL_STORAGE") if API < 30 else ("ACCESS_FINE_LOCATION",):
        sh(f"pm grant {PKG} android.permission.{p}")
    sh(f"dumpsys deviceidle whitelist +{PKG}")
    if API >= 28:
        sh(f"cmd notification allow_listener {PKG}/{PKG}.NotesService")
    else:
        sh(f"settings put secure enabled_notification_listeners {PKG}/{PKG}.NotesService")
    # Come back the way people do, from another screen.
    sh("input keyevent HOME")
    time.sleep(2)
    sh(f"am start -W -n {PKG}/.MainActivity")
    find("Set up Pairova", 40)
    asks = [n.get("text") for n in nodes() if n.get("text")]
    assert "Allow" not in asks, asks
    shot("2-allowed")
    ok("setup screen notices what was allowed")
    tap("Continue", scroll=4)
    find("Looking for devices|Nearby")  # it may already have found the laptop
    shot("3-devices")

    phone = pair(d, PORT)
    ok("same code on both screens, and paired")
    d.wait("battery", app("battery"))
    ok("battery level")
    find("Send files")
    shot("5-device")

    if part in ("daily", "all"):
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

        where = "content://media/external/" + ("downloads" if API >= 29 else "file")
        row = sh(f"content query --uri {where} --projection _id:_data")
        n = re.search(r"_id=(\d+), _data=\S.*/pic ", row)
        assert n, row[-500:]
        sh(f"am start -W -n {PKG}/.ShareActivity -a android.intent.action.SEND -t application/octet-stream --eu android.intent.extra.STREAM {where}/{n[1]}")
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

        if API >= 29:  # older versions have no command for this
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
            return [n.strip() for n in x.splitlines() if "USAGE_ALARM" in n and "state:started" in n]

        said = "is looking for this phone" in sh("dumpsys notification --noredact", check=False)
        loud = players()
        if not loud:
            print("\n".join(n for n in sh("dumpsys audio", check=False).splitlines() if "piid" in n or "ALARM" in n or "state:" in n)[-3000:])
            print(sh("logcat -d | grep -iE 'ringtone|mediaplayer' | tail -15", check=False))
        d.send(cmd="app", id=phone, body={"k": "ring", "on": False})
        time.sleep(2)
        after = players()
        print("   ring:", said, loud[:1], flush=True)
        assert said, "no notification for the ringing phone"
        assert loud or API < 28, "the phone did not ring"  # Android 8 does not list its players
        assert not after, "it kept ringing"
        ok("ringing, and stopping it from the PC" if loud else "the ringing notification, though not that it makes a sound")

        sh(f"am start -W -n {PKG}/.MainActivity")
        tap("Touchpad")
        time.sleep(1.5)
        shot("8-touchpad")
        sh("input swipe 300 800 700 1000 300")
        sh("input keyevent BACK")
        if seen("Esc"):
            sh("input keyevent BACK")  # the first one only closed the keyboard
    find("Send files")
    sh("input keyevent BACK")
    find("Your devices")
    ok("back returns to the list")
    tap("Settings")
    time.sleep(0.5)
    shot("9-settings")

    if part in ("screen", "all"):
        screen_control(d, phone)
    if part in ("more", "long", "all"):
        more(d, phone)

    if part in ("daily", "all"):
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
        if part == "daily" and API < 30:  # before the link is on mobile data, which Android 8 never gives up again
            sh("input keyevent WAKEUP")
            sh("wm dismiss-keyguard")
            more(d, phone)
            sh("input keyevent HOME")
        # Lose Wi-Fi. The phone falls back to its other network and has to find the PC again.
        while not d.q.empty():
            d.q.get()
        wifi_off()
        start = time.time()
        d.wait("reconnecting", lambda e: e["ev"] == "connected", 60)
        ok(f"reconnected by itself, {time.time() - start:.0f} s after losing Wi-Fi")
        if part == "daily" and API >= 30:
            sh("svc wifi enable")
            sh("input keyevent WAKEUP")
            sh("wm dismiss-keyguard")
            time.sleep(15)
            to_list()
            while not d.q.empty():
                d.q.get()
            # The link now runs over mobile data, which reaches the PC only in an emulator. Nothing closes it
            # when that goes, so it has to time out before the phone comes back over Wi-Fi.
            sh("svc data disable", check=False)
            start = time.time()
            d.wait("the link over Wi-Fi", lambda e: e["ev"] == "connected", 150)
            print(f"   back on Wi-Fi after {time.time() - start:.0f} s", flush=True)
            more(d, phone)
    print(f"MEASURED {meminfo()[:2]} MB in all and its own")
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
    service.terminate()
