//! Everything Pairova asks of Windows.

mod media;
mod menus;
pub mod pipe;
mod shell;
pub mod store;
mod toast;
mod wifi;

use crate::daemon::{Dev, Hub};
use pairova_core::Kind;
use serde_json::Value;
use std::{ffi::OsString, os::windows::ffi::OsStringExt, os::windows::process::CommandExt, path::PathBuf, sync::Arc};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE},
        Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_LOOP, SND_NODEFAULT},
        Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::{
            Com::CoTaskMemFree,
            Console::{AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE},
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        },
        UI::{
            Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DEFAULT},
            WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK, SW_SHOWNORMAL},
        },
    },
};

pub use menus::{forget_browsers, menus, setup, unsetup};

pub const KIND: Kind = Kind::Windows;
pub const AUMID: &str = "XDSORITE.Pairova";

/// Print to the terminal we were started from. Windows gives GUI programs no console.
/// Show an error from a program that has no window yet.
pub fn alert(text: &str) {
    // SAFETY: both strings live until the box is closed.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Pairova"), MB_OK | MB_ICONWARNING) };
}

pub fn attach_console() {
    // SAFETY: plain console calls with valid constants.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| !h.is_invalid() && !h.0.is_null()) {
            return; // redirected to a file or pipe
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let out = CreateFileW(w!("CONOUT$"), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None);
        if let Ok(h) = out {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
            let _ = SetStdHandle(STD_ERROR_HANDLE, h);
        }
    }
}

pub fn device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into())
}

pub fn downloads() -> PathBuf {
    // SAFETY: the returned string is freed after copying.
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) {
            let s = OsString::from_wide(p.as_wide());
            CoTaskMemFree(Some(p.0 as _));
            return s.into();
        }
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Downloads")
}

pub fn open(target: &str) {
    // SAFETY: strings outlive the call.
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
}

pub fn show(path: &str) {
    if PathBuf::from(path).is_dir() {
        return open(path);
    }
    // Explorer parses this argument itself, so it needs its own quoting. Paths cannot contain quotes.
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
}

pub fn battery() -> Option<(u32, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: `s` is a valid out pointer.
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some((s.BatteryLifePercent as u32, s.ACLineStatus == 1))
}

pub fn ring(on: bool) {
    // SAFETY: a static path, and null to stop.
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_ASYNC);
        if on {
            let _ = PlaySoundW(w!("C:\\Windows\\Media\\Alarm01.wav"), None, SND_FILENAME | SND_ASYNC | SND_LOOP | SND_NODEFAULT);
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(30));
                let _ = PlaySoundW(PCWSTR::null(), None, SND_ASYNC);
            });
        }
    }
}

#[derive(Clone)]
pub struct Sys {
    shell: Arc<shell::Shell>,
    toasts: Arc<toast::Toasts>,
    media: Arc<media::Media>,
}

impl Sys {
    pub async fn start(hub: Hub) -> Self {
        if store::family().is_some() {
            store::restart_after_update();
        } else {
            menus::register_app();
        }
        Sys {
            shell: Arc::new(shell::Shell::start(hub.clone())),
            toasts: Arc::new(toast::Toasts::new(hub.clone())),
            media: Arc::new(media::Media::new(hub)),
        }
    }
    pub async fn stop(&self) {
        self.shell.stop();
        ring(false);
    }
    pub async fn tray(&self, devices: &[Dev]) {
        self.shell.devices(devices.to_vec());
    }
    pub fn watch_clipboard(&self, on: bool) {
        self.shell.watch(on);
    }
    pub fn set_clipboard(&self, text: String) {
        self.shell.set_clipboard(text);
    }
    pub async fn get_clipboard(&self) -> Option<String> {
        tokio::task::spawn_blocking(|| shell::read_clipboard(true)).await.ok().flatten()
    }
    pub async fn note(&self, key: &str, title: &str, body: &str, actions: &[(&str, &str)]) {
        self.toasts.show(key, title, body, actions);
    }
    pub async fn close_note(&self, key: &str) {
        self.toasts.close(key);
    }
    pub async fn media(&self) -> Value {
        let m = self.media.clone();
        tokio::task::spawn_blocking(move || m.state()).await.unwrap_or_default()
    }
    pub async fn media_do(&self, player: &str, act: &str) {
        let (m, p, a) = (self.media.clone(), player.to_string(), act.to_string());
        let _ = tokio::task::spawn_blocking(move || m.act(&p, &a)).await;
    }
    pub async fn set_volume(&self, level: u32) {
        let _ = tokio::task::spawn_blocking(move || media::set_volume(level)).await;
    }
    pub async fn input(&self, body: &Value) {
        shell::input(body);
    }
    pub async fn join_direct(&self, ssid: &str, pass: &str) -> Result<(), String> {
        let (s, p) = (ssid.to_string(), pass.to_string());
        tokio::task::spawn_blocking(move || wifi::join(&s, &p)).await.map_err(|e| e.to_string())?
    }
}
