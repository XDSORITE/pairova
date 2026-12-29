//! One hidden window that owns the tray icon and listens for clipboard changes, plus input.

use crate::daemon::{Act, Dev, Hub};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc, Mutex, OnceLock,
    },
    time::Duration,
};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
            Ole::CF_UNICODETEXT,
        },
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

const MAX: usize = 4 << 20;
const WM_TRAY: u32 = WM_APP + 1;
const WM_QUEUE: u32 = WM_APP + 2;

enum Job {
    SetClip(String),
    Devices(Vec<Dev>),
    Quit,
}

struct Shared {
    hub: Hub,
    jobs: Mutex<VecDeque<Job>>,
    devices: Mutex<Vec<Dev>>,
    on: AtomicBool,
    restart: u32,
}

static S: OnceLock<Shared> = OnceLock::new();

pub struct Shell(isize);

impl Shell {
    pub fn start(hub: Hub) -> Self {
        // SAFETY: registering a constant name.
        let restart = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let _ = S.set(Shared { hub, jobs: Default::default(), devices: Default::default(), on: AtomicBool::new(false), restart });
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("shell".into())
            .spawn(move || unsafe { pump(tx) })
            .expect("window thread starts");
        Shell(rx.recv().unwrap_or(0))
    }
    fn job(&self, j: Job) {
        if let Some(s) = S.get() {
            s.jobs.lock().unwrap().push_back(j);
            // SAFETY: posting to a window owned by this process; a stale handle only fails.
            let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), WM_QUEUE, WPARAM(0), LPARAM(0)) };
        }
    }
    pub fn stop(&self) {
        self.job(Job::Quit);
    }
    pub fn devices(&self, d: Vec<Dev>) {
        self.job(Job::Devices(d));
    }
    pub fn set_clipboard(&self, t: String) {
        self.job(Job::SetClip(t));
    }
    pub fn watch(&self, on: bool) {
        if let Some(s) = S.get() {
            s.on.store(on, Relaxed);
        }
    }
}

/// SAFETY: runs on its own thread, which owns the window for its whole life.
unsafe fn pump(ready: mpsc::Sender<isize>) {
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: w!("PairovaShell"), ..Default::default() };
    RegisterClassW(&class);
    // A real top-level window rather than a message-only one, which would miss TaskbarCreated.
    let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("PairovaShell"), w!("Pairova"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(inst.into()), None).unwrap_or_default();
    let _ = AddClipboardFormatListener(hwnd);
    tray(hwnd, NIM_ADD);
    let _ = ready.send(hwnd.0 as isize);
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&m);
        DispatchMessageW(&m);
    }
}

unsafe fn tray(hwnd: HWND, op: NOTIFY_ICON_MESSAGE) {
    let mut n = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
    n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    n.uCallbackMessage = WM_TRAY;
    let inst = GetModuleHandleW(None).unwrap_or_default();
    // winresource stores the program icon under number 1.
    n.hIcon = LoadIconW(Some(inst.into()), PCWSTR(1 as _)).or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default();
    let on: Vec<String> = S.get().map(|s| s.devices.lock().unwrap().iter().filter(|d| d.online).map(|d| d.name.clone()).collect()).unwrap_or_default();
    let tip = if on.is_empty() { "Pairova".into() } else { format!("Pairova, connected to {}", on.join(", ")) };
    for (d, c) in n.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *d = c;
    }
    let _ = Shell_NotifyIconW(op, &n);
    if op == NIM_ADD {
        n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &n);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(s) = S.get() else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_CLIPBOARDUPDATE if s.on.load(Relaxed) => {
            // Reading can wait for the program that owns the data, so do it elsewhere.
            std::thread::spawn(|| {
                if let (Some(t), Some(s)) = (read_clipboard(false), S.get()) {
                    s.hub.act(Act::Clipboard(t));
                }
            });
        }
        WM_TRAY => match (lp.0 & 0xffff) as u32 {
            NIN_SELECT | WM_LBUTTONDBLCLK => s.hub.act(Act::OpenWindow),
            WM_CONTEXTMENU => menu(hwnd, s),
            _ => {}
        },
        WM_QUEUE => loop {
            let j = s.jobs.lock().unwrap().pop_front();
            match j {
                Some(Job::SetClip(t)) => write_clipboard(hwnd, &t),
                Some(Job::Devices(d)) => {
                    *s.devices.lock().unwrap() = d;
                    tray(hwnd, NIM_MODIFY);
                }
                Some(Job::Quit) => {
                    tray(hwnd, NIM_DELETE);
                    let _ = DestroyWindow(hwnd);
                    PostQuitMessage(0);
                    break;
                }
                None => break,
            }
        },
        WM_ENDSESSION if wp.0 != 0 => s.hub.act(Act::Quit),
        // Explorer restarted and forgot every icon.
        m if m == s.restart => tray(hwnd, NIM_ADD),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

unsafe fn menu(hwnd: HWND, s: &Shared) {
    let Ok(m) = CreatePopupMenu() else { return };
    let online: Vec<Dev> = s.devices.lock().unwrap().iter().filter(|d| d.online).cloned().collect();
    let add = |m: HMENU, id: usize, t: &str| drop(AppendMenuW(m, MF_STRING, id, &HSTRING::from(t.replace('&', "&&"))));
    add(m, 1, "Open Pairova");
    let _ = SetMenuDefaultItem(m, 1, 0);
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    for (i, d) in online.iter().enumerate() {
        if let Ok(sub) = CreatePopupMenu() {
            add(sub, 100 + i * 3, "Send files");
            add(sub, 101 + i * 3, "Send clipboard");
            if d.phone {
                add(sub, 102 + i * 3, "Control phone");
            }
            let _ = AppendMenuW(m, MF_POPUP, sub.0 as usize, &HSTRING::from(d.name.replace('&', "&&")));
        }
    }
    if !online.is_empty() {
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    }
    add(m, 2, "Quit");
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    // Without this the menu stays open after clicking elsewhere.
    let _ = SetForegroundWindow(hwnd);
    let pick = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0 as usize;
    let _ = DestroyMenu(m);
    match pick {
        1 => s.hub.act(Act::OpenWindow),
        2 => s.hub.act(Act::Quit),
        n if n >= 100 => {
            if let Some(d) = online.get((n - 100) / 3) {
                let id = d.id.clone();
                s.hub.act(match (n - 100) % 3 {
                    0 => Act::PickFiles(id),
                    1 => Act::SendClipboard(Some(id)),
                    _ => Act::ViewScreen(id),
                });
            }
        }
        _ => {}
    }
}

fn ours() -> u32 {
    // SAFETY: registering a constant name returns the same number every time.
    unsafe { RegisterClipboardFormatW(w!("PairovaClipboard")) }
}

struct Open;
impl Open {
    fn new(h: Option<HWND>) -> Option<Self> {
        // Another program may hold the clipboard for a moment.
        for _ in 0..10 {
            // SAFETY: closed again in Drop.
            if unsafe { OpenClipboard(h) }.is_ok() {
                return Some(Open);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: only constructed after a successful open.
        let _ = unsafe { CloseClipboard() };
    }
}

pub fn read_clipboard(own: bool) -> Option<String> {
    let _open = Open::new(None)?;
    // SAFETY: the clipboard is open, and the handle stays valid until it is closed.
    unsafe {
        // Password managers mark their entries with one of these.
        for f in [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("Clipboard Viewer Ignore")] {
            if IsClipboardFormatAvailable(RegisterClipboardFormatW(f)).is_ok() {
                return None;
            }
        }
        if let Ok(h) = GetClipboardData(RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"))) {
            let p = GlobalLock(HGLOBAL(h.0)) as *const u32;
            let hidden = !p.is_null() && GlobalSize(HGLOBAL(h.0)) >= 4 && p.read_unaligned() == 0;
            let _ = GlobalUnlock(HGLOBAL(h.0));
            if hidden {
                return None;
            }
        }
        if !own && IsClipboardFormatAvailable(ours()).is_ok() {
            return None;
        }
        let h = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?.0);
        let p = GlobalLock(h) as *const u16;
        if p.is_null() {
            return None;
        }
        let all = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
        let end = all.iter().position(|c| *c == 0).unwrap_or(all.len());
        let t = (end * 2 <= MAX && end > 0).then(|| String::from_utf16_lossy(&all[..end]).replace("\r\n", "\n"));
        let _ = GlobalUnlock(h);
        t
    }
}

unsafe fn write_clipboard(hwnd: HWND, text: &str) {
    let Some(_open) = Open::new(Some(hwnd)) else { return };
    if EmptyClipboard().is_err() {
        return;
    }
    let put = |format: u32, data: &[u8]| {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else { return };
        let p = GlobalLock(h) as *mut u8;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(h);
        }
        // On success Windows owns the memory.
        if SetClipboardData(format, Some(HANDLE(h.0))).is_err() {
            let _ = GlobalFree(Some(h));
        }
    };
    let wide: Vec<u8> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).flat_map(u16::to_ne_bytes).collect();
    put(CF_UNICODETEXT.0 as u32, &wide);
    put(ours(), &[1]);
}

// ---- remote input ------------------------------------------------------------------------------

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, ..Default::default() } } }
}

fn key(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, ..Default::default() } } }
}

fn vk(name: &str) -> Option<u16> {
    Some(match name {
        "enter" => 0x0d,
        "backspace" => 0x08,
        "tab" => 0x09,
        "escape" => 0x1b,
        "delete" => 0x2e,
        "home" => 0x24,
        "end" => 0x23,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "f5" => 0x74,
        "f11" => 0x7a,
        "space" => 0x20,
        "ctrl" => 0x11,
        "shift" => 0x10,
        "alt" => 0x12,
        "super" => 0x5b,
        _ => {
            let c = name.chars().next().filter(|c| c.is_ascii_alphanumeric() && name.len() == 1)?;
            c.to_ascii_uppercase() as u16
        }
    })
}

/// Arrow and navigation keys need this flag or Windows takes them for the number pad.
fn ext(v: u16) -> KEYBD_EVENT_FLAGS {
    if matches!(v, 0x21..=0x28 | 0x2e | 0x5b) {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    }
}

pub fn input(m: &Value) {
    let num = |k: &str| m[k].as_f64().unwrap_or(0.0).clamp(-2000.0, 2000.0);
    let s = |k: &str| m[k].as_str().unwrap_or("");
    let (down, up) = match s("b") {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let mut v = vec![];
    match s("op") {
        "move" => v.push(mouse(num("dx").round() as i32, num("dy").round() as i32, 0, MOUSEEVENTF_MOVE)),
        "scroll" => {
            // One wheel notch is 120; a finger moves about 15 units per notch.
            if num("dy") != 0.0 {
                v.push(mouse(0, 0, (-num("dy") * 8.0) as i32, MOUSEEVENTF_WHEEL));
            }
            if num("dx") != 0.0 {
                v.push(mouse(0, 0, (num("dx") * 8.0) as i32, MOUSEEVENTF_HWHEEL));
            }
        }
        "click" => v.extend([mouse(0, 0, 0, down), mouse(0, 0, 0, up)]),
        "down" => v.push(mouse(0, 0, 0, down)),
        "up" => v.push(mouse(0, 0, 0, up)),
        "text" => {
            for c in s("s").encode_utf16().take(4000) {
                if c == 10 {
                    v.extend([key(0x0d, 0, KEYBD_EVENT_FLAGS(0)), key(0x0d, 0, KEYEVENTF_KEYUP)]);
                } else {
                    v.extend([key(0, c, KEYEVENTF_UNICODE), key(0, c, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]);
                }
            }
        }
        "key" => {
            let mut k: Vec<u16> = m["mods"].as_array().into_iter().flatten().filter_map(|k| vk(k.as_str()?)).collect();
            k.extend(vk(s("key")));
            v.extend(k.iter().map(|c| key(*c, 0, ext(*c))));
            v.extend(k.iter().rev().map(|c| key(*c, 0, ext(*c) | KEYEVENTF_KEYUP)));
        }
        _ => {}
    }
    if !v.is_empty() {
        // SAFETY: a valid slice of fully initialised inputs.
        unsafe { SendInput(&v, size_of::<INPUT>() as i32) };
    }
}
