//! "Send with Pairova" in Dolphin, Nautilus, Nemo, Caja and Thunar, plus browser registration.

use crate::{config_dir, daemon::Dev, home, ids};
use std::{fs, path::PathBuf};

const MARK: &str = "pairova";

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"))
}

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string()).unwrap_or_else(|_| "pairova".into())
}

pub fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Device names go into config files, so keep them to one harmless line.
fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !"/\\%[]<>&\"'`$;".contains(*c)).collect::<String>().trim().to_string()
}

fn put(path: PathBuf, text: String, exec: bool) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(d) = path.parent() {
        let _ = fs::create_dir_all(d);
    }
    if fs::read_to_string(&path).is_ok_and(|t| t == text) {
        return;
    }
    if fs::write(&path, text).is_ok() && exec {
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
    }
}

/// Delete only files we made, recognised by name and content.
fn clear(dir: PathBuf, keep: &[String]) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with(MARK) || n.starts_with("Send to ") {
            let ours = fs::read_to_string(e.path()).is_ok_and(|t| t.contains("X-Pairova") || t.contains("# Pairova"));
            if ours && !keep.contains(&n) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

pub fn menus(devices: &[Dev]) {
    let (data, exe) = (data_home(), exe());
    let have = |p: &str| std::env::var_os("PATH").is_some_and(|v| std::env::split_paths(&v).any(|d| d.join(p).exists()));

    // Dolphin: one submenu with an entry per device.
    let dir = data.join("kio/servicemenus");
    if devices.is_empty() || !have("dolphin") {
        clear(dir, &[]);
    } else {
        let ids: String = devices.iter().map(|d| format!("d{};", d.id)).collect();
        let mut t = format!(
            "[Desktop Entry]\nType=Service\nMimeType=all/all;\nX-KDE-ServiceTypes=KonqPopupMenu/Plugin\nX-KDE-Priority=TopLevel\nX-KDE-Submenu=Send with Pairova\nIcon=pairova\nX-Pairova=1\nActions={ids}\n"
        );
        for d in devices {
            t += &format!("\n[Desktop Action d{}]\nName={}\nIcon=pairova\nExec=\"{exe}\" send --to {} %F\n", d.id, plain(&d.name), d.id);
        }
        put(dir.join("pairova.desktop"), t, true);
    }

    // Nautilus and Caja: the packaged extension adds a real menu. Scripts are the fallback.
    let extension = PathBuf::from("/usr/share/nautilus-python/extensions/pairova.py").exists()
        && fs::read_dir("/usr/lib").is_ok()
        && ["/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/usr/lib64", "/usr/lib"]
            .iter()
            .any(|l| PathBuf::from(l).join("nautilus/extensions-4/libnautilus-python.so").exists());
    for (app, dir, skip) in [("nautilus", data.join("nautilus/scripts"), extension), ("caja", crate::home().join(".config/caja/scripts"), false)] {
        let mut keep = vec![];
        if have(app) && !skip {
            for d in devices {
                let name = format!("Send to {} with Pairova", plain(&d.name));
                put(dir.join(&name), format!("#!/bin/sh\n# Pairova\nexec \"{exe}\" send --to {} \"$@\"\n", d.id), true);
                keep.push(name);
            }
        }
        clear(dir, &keep);
    }

    // Nemo actions and Thunar's "Send To" list.
    for (app, dir, ext) in [("nemo", data.join("nemo/actions"), "nemo_action"), ("thunar", data.join("Thunar/sendto"), "desktop")] {
        let mut keep = vec![];
        if have(app) {
            for d in devices {
                let (file, name) = (format!("pairova-{}.{ext}", d.id), plain(&d.name));
                let text = if ext == "desktop" {
                    format!("[Desktop Entry]\nType=Application\nVersion=1.0\nName={name} (Pairova)\nIcon=pairova\nExec=\"{exe}\" send --to {} %F\nMimeType=all/all;inode/directory;\nX-Pairova=1\n", d.id)
                } else {
                    format!("[Nemo Action]\nName=Send to {name} with Pairova\nIcon-Name=pairova\nExec=\"{exe}\" send --to {} %F\nSelection=notnone\nExtensions=any;\nQuote=double\n# X-Pairova\n", d.id)
                };
                put(dir.join(&file), text, false);
                keep.push(file);
            }
        }
        clear(dir, &keep);
    }
}

/// Icon, launcher and autostart for people who did not install a package.
pub fn setup() {
    if PathBuf::from("/usr/share/applications/pairova.desktop").exists() {
        return;
    }
    let (data, exe) = (data_home(), exe());
    let icons = data.join("icons/hicolor");
    let _ = fs::create_dir_all(icons.join("scalable/apps"));
    let _ = fs::write(icons.join("scalable/apps/pairova.svg"), include_str!("../../../../assets/pairova.svg"));
    put(
        data.join("applications/pairova.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=Pairova\nComment=Share files, clipboard and notifications between your devices\nExec=\"{exe}\"\nIcon=pairova\nCategories=Network;Utility;\nStartupWMClass=pairova\nX-Pairova=1\n"),
        false,
    );
    put(
        autostart(),
        format!("[Desktop Entry]\nType=Application\nName=Pairova\nExec=\"{exe}\" daemon\nIcon=pairova\nX-GNOME-Autostart-enabled=true\nX-Pairova=1\n"),
        false,
    );
}

fn autostart() -> PathBuf {
    config_dir().parent().map(PathBuf::from).unwrap_or_default().join("autostart/pairova.desktop")
}

pub fn unsetup() {
    let data = data_home();
    for p in [autostart(), data.join("applications/pairova.desktop")] {
        if fs::read_to_string(&p).is_ok_and(|t| t.contains("X-Pairova")) {
            let _ = fs::remove_file(p);
        }
    }
    let _ = fs::remove_file(data.join("icons/hicolor/scalable/apps/pairova.svg"));
}

/// Browser profile folders that may hold native host manifests, and whether they are Firefox-like.
fn browser_dirs() -> Vec<(PathBuf, PathBuf, bool)> {
    let c = home().join(".config");
    let mut v: Vec<(PathBuf, PathBuf, bool)> = ["google-chrome", "google-chrome-beta", "chromium", "microsoft-edge", "microsoft-edge-beta", "BraveSoftware/Brave-Browser", "vivaldi", "opera"]
        .iter()
        .map(|b| (c.join(b), c.join(b).join("NativeMessagingHosts"), false))
        .collect();
    for d in [".mozilla", ".librewolf", ".zen", ".waterfox"] {
        v.push((home().join(d), home().join(d).join("native-messaging-hosts"), true));
    }
    v.push((home().join("snap/firefox"), home().join(".mozilla/native-messaging-hosts"), true));
    v
}

pub fn register_browsers(chrome: &str, firefox: &str) {
    for (base, dir, fx) in browser_dirs() {
        if base.is_dir() {
            put(dir.join(format!("{}.json", ids::HOST)), if fx { firefox } else { chrome }.into(), false);
        }
    }
}

pub fn unregister_browsers() {
    for (_, dir, _) in browser_dirs() {
        let _ = fs::remove_file(dir.join(format!("{}.json", ids::HOST)));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_names_cannot_inject() {
        assert_eq!(super::plain("a\nExec=rm;\"$(x)` b"), "aExec=rm(x) b");
        assert_eq!(super::percent("/a b/é"), "/a%20b/%C3%A9");
    }
}
