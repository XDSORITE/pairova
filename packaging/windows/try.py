"""Pairs two copies of Pairova on one PC and checks the parts that need a real Windows desktop."""
import ctypes
import json
import msvcrt
import os
import queue
import subprocess
import sys
import threading
import time
import winreg

exe, second, out = sys.argv[1:4]
user = f"{os.environ['USERDOMAIN']}-{os.environ['USERNAME']}"


class App:
    def __init__(self, extra="", window=False):
        fd = os.open(rf"\\.\pipe\pairova-{user}{extra}", os.O_RDWR | os.O_BINARY)
        self.q, self.fd = queue.Queue(), fd
        threading.Thread(target=self.read, daemon=True).start()
        self.send(do="subscribe", window=window)

    def read(self):
        left = b""
        while True:
            # A waiting read would block writes on the same pipe, so only read what is there.
            n = ctypes.c_ulong()
            if not ctypes.windll.kernel32.PeekNamedPipe(ctypes.c_void_p(msvcrt.get_osfhandle(self.fd)), None, 0, None, ctypes.byref(n), None):
                return
            if not n.value:
                time.sleep(0.02)
                continue
            left += os.read(self.fd, n.value)
            *lines, left = left.split(b"\n")
            for line in lines:
                self.q.put(json.loads(line))

    def send(self, **k):
        os.write(self.fd, (json.dumps(k) + "\n").encode())

    def wait(self, f, t=15):
        end = time.time() + t
        while True:
            e = self.q.get(timeout=max(0.01, end - time.time()))
            if f(e):
                return e


def is_(kind):
    return lambda e: e["ev"] == kind


def shot(name, box=None):
    size = "$x,$y,$w,$h={},{},{},{};".format(*box) if box else "$s=[Windows.Forms.Screen]::PrimaryScreen.Bounds; $x,$y,$w,$h=0,0,$s.Width,$s.Height;"
    ps = (f"Add-Type -AssemblyName System.Windows.Forms,System.Drawing; {size}"
          "$b=New-Object Drawing.Bitmap $w,$h; [Drawing.Graphics]::FromImage($b).CopyFromScreen($x,$y,0,0,$b.Size);"
          f"$b.Save('{out}\\{name}.png')")
    subprocess.run(["powershell", "-NoProfile", "-Command", ps], check=True)


def ps(cmd):
    return subprocess.run(["powershell", "-NoProfile", "-Command", cmd], capture_output=True, text=True, encoding="utf-8").stdout.strip()


def ok(text):
    print("PASS", text, flush=True)


a, b = App(), App("-custom")
a.wait(is_("state"))
b.wait(is_("state"))
b.send(cmd="rename", name="Test Phone")
a.send(cmd="connect", addr="127.0.0.1:47222")
ca, cb = a.wait(is_("pair_code")), b.wait(is_("pair_code"))
assert ca["code"] == cb["code"]
a.send(cmd="pair_answer", id=ca["id"], accept=True)
b.send(cmd="pair_answer", id=cb["id"], accept=True)
a.wait(is_("pair_done"))
ok("paired")

# Both copies share this PC's clipboard, so only the first should be watching it.
off = b.wait(is_("state"))["settings"] | {"clipboard": False}
b.send(cmd="settings", settings=off)
time.sleep(1)
b.send(cmd="clip", text="from the phone \u2713", force=True)
time.sleep(1.5)
got = ps("[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Clipboard")
assert got == "from the phone \u2713", got
ok("clipboard in")

store = "--store" in sys.argv
if not store:
    menus = []
    for root in (r"*", "Directory"):
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, rf"Software\Classes\{root}\shell") as k:
            menus.append(winreg.EnumKey(k, 0))
    ok(f"Explorer menu {menus}")
    print(ps(r"Get-ChildItem -Recurse 'HKCU:\Software\Classes\Directory\shell' | Out-String -Width 220"))
    print(ps(r"Get-ChildItem $env:APPDATA\Microsoft\Windows\SendTo | Select-Object -Expand Name"))

folder = os.path.join(second, "My stuff")
os.makedirs(folder)
data = os.urandom(20_000_000)
open(os.path.join(folder, "photo \u00fc.bin"), "wb").write(data)
if store:
    import explorer
    title, names = explorer.menu(folder, "Test Phone")
    assert title == "Send with Pairova" and names == ["Test Phone"], (title, names)
    ok(f"Explorer menu {title}: {names}")
else:
    subprocess.run([exe, "send", "--to", ca["id"], folder], check=True)
t = b.wait(lambda e: e["ev"] == "transfer" and e["status"] in ("done", "failed"), 40)
assert t["status"] == "done", t
assert open(t["path"], "rb").read() == data  # a single file is reported by its own path
ok(f"folder sent over {t['route']}")

b.send(cmd="app", id=cb["id"], body={"k": "notify", "op": "post", "key": "1", "app": "Messages", "title": "Ada", "text": "Train leaves at 18:05"})
b.send(cmd="app", id=cb["id"], body={"k": "battery", "level": 81, "charging": False})
time.sleep(2)
shot("store-toast" if store else "toast")
a.send(do="gui")
time.sleep(5)
shot("store-window" if store else "window")
u = ctypes.windll.user32
assert u.FindWindowW(None, "Pairova"), "no window"
ok("window")
print(ps("Get-Process pairova | Select-Object Id,CPU,@{n='PrivateMB';e={[math]::Round($_.PrivateMemorySize64/1MB,1)}},@{n='WorkingSetMB';e={[math]::Round($_.WorkingSet64/1MB,1)}} | Format-Table | Out-String"))

# The second copy plays a phone that says yes but has no picture to show.
body = lambda op: lambda e: e["ev"] == "app" and e["body"].get("k") == "screen" and e["body"]["op"] == op


def seen():
    all = []
    while not b.q.empty():
        all.append(b.q.get())
    return all


if not store:
    # As on a Windows without its own decoder.
    without = os.environ | {"PAIROVA_DECODER": "cisco"}
    viewer = subprocess.Popen([exe, "screen", ca["id"]], env=without)
    time.sleep(4)
    shot("viewer-question")
    assert not any(map(body("start"), seen())), "it asked the phone before it had the decoder"
    assert viewer.poll() is None, "the viewer crashed"
    viewer.kill()
    subprocess.run([exe, "decoder", "install"], check=True, timeout=60)
    viewer = subprocess.Popen([exe, "screen", ca["id"]], env=without)
    b.wait(body("start"))
    viewer.kill()
    subprocess.run([exe, "decoder", "remove"], check=True, timeout=60)
    ok("without Windows' own decoder it asks for Cisco's and uses that")
    time.sleep(1)
    seen()

# Nothing is downloaded now, so it can only be Windows' own decoder that lets it ask the phone.
viewer = subprocess.Popen([exe, "screen", ca["id"]])
b.wait(body("start"))
b.send(cmd="app", id=cb["id"], body={"k": "screen", "op": "asking"})
time.sleep(2)
if not store:
    shot("viewer")
b.send(cmd="app", id=cb["id"], body={"k": "screen", "op": "started", "touch": True})
b.wait(body("stop"))
assert viewer.poll() is None, "the viewer crashed"
ok("viewer window with Windows' own decoder")
viewer.kill()

s = a.wait(is_("state"), 1) if not a.q.empty() else None
a.send(cmd="state")
s = a.wait(is_("state"))
a.send(cmd="settings", settings=s["settings"] | {"remote_input": True})
time.sleep(0.5)
u.SetCursorPos(100, 100)
b.send(cmd="app", id=cb["id"], body={"k": "input", "op": "move", "dx": 60, "dy": 40})
time.sleep(0.5)


class P(ctypes.Structure):
    _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]


p = P()
u.GetCursorPos(ctypes.byref(p))
assert (p.x, p.y) != (100, 100), "the pointer did not move"
ok(f"pointer moved to {p.x},{p.y}")

if store:
    # Pictures for the Store page, which wants at least 1366 x 768.
    a.send(cmd="settings", settings=s["settings"] | {"remote_input": False})
    a.send(cmd="rename", name="Desk PC")
    b.send(cmd="rename", name="Ada's phone")
    mode = bytearray(220)  # DEVMODEW: its size, which fields are set, width and height
    for at, n, v in ((68, 2, 220), (72, 4, 0x180000), (172, 4, 1920), (176, 4, 1080)):
        mode[at:at + n] = v.to_bytes(n, "little")
    print("screen size:", u.ChangeDisplaySettingsW((ctypes.c_char * 220).from_buffer(mode), 0))
    time.sleep(2)
    u.FindWindowW.restype = ctypes.c_void_p
    w = u.FindWindowW(None, "Pairova")
    # The window has an invisible border of 8 pixels at the sides and bottom.
    u.MoveWindow(ctypes.c_void_p(w), 100, 60, 1416, 808, True)
    time.sleep(2)
    box = (108, 60, 1400, 800)
    shot("listing-device", box)

    def click(x, y):
        u.SetCursorPos(x, y)
        for event in (2, 4):
            time.sleep(0.3)
            u.mouse_event(event, 0, 0, 0, 0)

    # The ARM build machines show Windows' first-time setup on top of everything.
    u.WindowFromPoint.argtypes, u.WindowFromPoint.restype = [P], ctypes.c_void_p
    u.GetAncestor.argtypes, u.GetAncestor.restype = [ctypes.c_void_p, ctypes.c_uint], ctypes.c_void_p
    if u.GetAncestor(u.WindowFromPoint(P(1444, 389)), 2) == w:
        click(1444, 389)
        a.wait(lambda e: e["ev"] == "app" and e["body"].get("op") == "gone", 5)
        ok("one click dismisses a notification")
        click(226, 832)
        time.sleep(0.5)
    else:
        print("SKIPPED the mouse clicks: another window covers Pairova")
    u.SetCursorPos(1300, 700)
    time.sleep(1)
    shot("listing-settings", box)
    print("shown notifications:", ps("$null=[Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime];"
                                     f"[Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory('{os.environ['STORE_APP']}').Count"))
