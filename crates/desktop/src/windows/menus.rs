//! Explorer's right-click menu, "Send to", start with Windows, and browser registration.

use super::{store, AUMID};
use crate::{config_dir, daemon::Dev, ids};
use std::{fs, path::PathBuf};
use windows::{
    core::{Interface, HSTRING, PCWSTR},
    Win32::{
        System::{
            Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED},
            Registry::*,
        },
        UI::Shell::{IShellLinkW, SHChangeNotify, ShellLink, SHCNE_ASSOCCHANGED, SHCNF_IDLIST},
    },
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const BROWSERS: [&str; 5] = [r"Google\Chrome", "Chromium", r"Microsoft\Edge", r"BraveSoftware\Brave-Browser", "Vivaldi"];

/// Everything goes under HKEY_CURRENT_USER, so no administrator rights are needed.
fn set(key: &str, name: &str, value: &str) {
    let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_ne_bytes).collect();
    // SAFETY: strings and buffers outlive the calls, and the key is closed.
    unsafe {
        let mut k = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut k, None).is_ok() {
            let _ = RegSetValueExW(k, &HSTRING::from(name), None, REG_SZ, Some(&data));
            let _ = RegCloseKey(k);
        }
    }
}

fn delete(key: &str) {
    // SAFETY: a constant hive and a valid string.
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
}

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Notifications need a registered name and icon to show up.
pub fn register_app() {
    let key = format!(r"Software\Classes\AppUserModelId\{AUMID}");
    let icon = config_dir().join("pairova.png");
    if !icon.exists() {
        let _ = fs::create_dir_all(config_dir());
        let _ = fs::write(&icon, include_bytes!("../../../../assets/pairova-128.png"));
    }
    set(&key, "DisplayName", "Pairova");
    set(&key, "IconUri", &icon.to_string_lossy());
}

fn send_to() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"Microsoft\Windows\SendTo")
}

pub fn menus(devices: &[Dev]) {
    if store::family().is_some() {
        return store::menus(devices);
    }
    let exe = exe();
    for class in ["*", "Directory"] {
        let root = format!(r"Software\Classes\{class}\shell\Pairova");
        delete(&root);
        if devices.is_empty() {
            continue;
        }
        set(&root, "MUIVerb", "Send with Pairova");
        set(&root, "Icon", &exe);
        set(&root, "SubCommands", "");
        for d in devices {
            let k = format!(r"{root}\shell\{}", d.id);
            set(&k, "MUIVerb", &d.name.replace('&', "&&"));
            // Lets Explorer pass more than 15 selected files. Each file starts us once, and the
            // background service gathers them into one transfer.
            set(&k, "MultiSelectModel", "Player");
            set(&format!(r"{k}\command"), "", &format!("\"{exe}\" send --to {} \"%1\"", d.id));
        }
    }
    let _ = links(devices, &exe);
    // SAFETY: tells Explorer to reload, no pointers involved.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// "Send to" shortcuts hand over the whole selection at once.
fn links(devices: &[Dev], exe: &str) -> windows::core::Result<()> {
    for e in fs::read_dir(send_to()).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().ends_with(" (Pairova).lnk") {
            let _ = fs::remove_file(e.path());
        }
    }
    // SAFETY: COM is initialised first and all strings outlive their calls.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        for d in devices {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(exe))?;
            l.SetArguments(&HSTRING::from(format!("send --to {}", d.id)))?;
            l.SetIconLocation(&HSTRING::from(exe), 0)?;
            let name: String = d.name.chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect();
            let p = send_to().join(format!("{} (Pairova).lnk", name.trim()));
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(p.as_os_str()), true)?;
        }
    }
    Ok(())
}

pub fn setup() {
    if store::family().is_some() {
        return; // declared in the package
    }
    set(RUN, "Pairova", &format!("\"{}\" daemon", exe()));
}

pub fn unsetup() {
    // SAFETY: valid strings.
    let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN), &HSTRING::from("Pairova")) };
    delete(&format!(r"Software\Classes\AppUserModelId\{AUMID}"));
}

pub fn register_browsers(chrome: &str, firefox: &str) {
    if store::family().is_some() {
        return; // browsers can't see what a Store app writes to the registry
    }
    let dir = config_dir();
    let (c, f) = (dir.join("chrome-host.json"), dir.join("firefox-host.json"));
    let _ = fs::write(&c, chrome);
    let _ = fs::write(&f, firefox);
    for b in BROWSERS {
        set(&format!(r"Software\{b}\NativeMessagingHosts\{}", ids::HOST), "", &c.to_string_lossy());
    }
    set(&format!(r"Software\Mozilla\NativeMessagingHosts\{}", ids::HOST), "", &f.to_string_lossy());
}

pub fn unregister_browsers() {
    for b in BROWSERS.iter().chain(&["Mozilla"]) {
        delete(&format!(r"Software\{b}\NativeMessagingHosts\{}", ids::HOST));
    }
}
