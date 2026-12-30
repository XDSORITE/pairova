//! Settings and paired devices, kept in one small JSON file.

use crate::{identity::write_private, wire::Kind};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub clipboard: bool,
    /// Take files from paired devices without asking.
    pub auto_accept: bool,
    pub notifications: bool,
    pub media: bool,
    /// Let paired devices move the pointer and type here.
    pub remote_input: bool,
    /// Offer Pairova in the file manager's right-click menu.
    pub file_menu: bool,
    /// Let paired computers ask to see this phone's screen. Each session still needs a yes on the phone.
    pub screen: bool,
    pub download_dir: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clipboard: true,
            auto_accept: true,
            notifications: true,
            media: true,
            remote_input: false,
            file_menu: true,
            screen: false,
            download_dir: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Paired {
    pub fp: String,
    pub name: String,
    /// What it was called when the two were paired.
    #[serde(default)]
    pub first_name: String,
    pub kind: Kind,
    /// Last addresses that worked, for networks that block broadcast.
    #[serde(default)]
    pub addrs: Vec<String>,
    pub secret: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    name: String,
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    paired: BTreeMap<String, Paired>,
}

pub struct Store {
    path: PathBuf,
    data: Data,
}

impl Store {
    pub fn open(path: PathBuf, default_name: &str, default_downloads: &str) -> io::Result<Self> {
        let mut data: Data = match fs::read(&path) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(d) => d,
                Err(_) => {
                    // Keep the damaged file so nothing is silently lost.
                    let _ = fs::rename(&path, path.with_extension("damaged"));
                    Data::default()
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e),
        };
        for p in data.paired.values_mut() {
            p.name = clean_name(&p.name);
            // Older versions didn't keep it, or cleaned it less.
            p.first_name = if p.first_name.is_empty() { p.name.clone() } else { clean_name(&p.first_name) };
        }
        data.name = clean_name(if data.name.is_empty() { default_name } else { &data.name });
        if data.settings.download_dir.is_empty() {
            data.settings.download_dir = default_downloads.into();
        }
        Ok(Self { path, data })
    }

    fn save(&self) {
        if let Ok(b) = serde_json::to_vec_pretty(&self.data) {
            let _ = write_private(&self.path, &b);
        }
    }

    pub fn name(&self) -> &str {
        &self.data.name
    }
    pub fn settings(&self) -> &Settings {
        &self.data.settings
    }
    pub fn paired(&self) -> &BTreeMap<String, Paired> {
        &self.data.paired
    }
    pub fn get(&self, id: &str) -> Option<&Paired> {
        self.data.paired.get(id)
    }
    pub fn set_name(&mut self, n: &str) {
        self.data.name = clean_name(n);
        self.save();
    }
    pub fn set_settings(&mut self, s: Settings) {
        self.data.settings = s;
        self.save();
    }
    pub fn add(&mut self, id: &str, p: Paired) {
        self.data.paired.insert(id.into(), p);
        self.save();
    }
    pub fn remove(&mut self, id: &str) -> bool {
        let had = self.data.paired.remove(id).is_some();
        if had {
            self.save();
        }
        had
    }
    /// Remember what a paired device calls itself and where it was. Writes only on change.
    pub fn touch(&mut self, id: &str, name: &str, addrs: Vec<String>) {
        if let Some(p) = self.data.paired.get_mut(id) {
            if p.name != name || p.addrs != addrs {
                p.name = name.into();
                p.addrs = addrs;
                self.save();
            }
        }
    }
}

/// Names come from other devices, so strip what can't be seen or changes how the rest is shown, and cap the length.
pub fn clean_name(n: &str) -> String {
    // First what can't be seen, because spaces can hide behind it. Then every gap becomes one plain space.
    let seen: String = n.chars().filter(|c| c.is_whitespace() || !c.is_control() && !invisible(*c)).collect();
    let s: String = seen.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
    match s.trim_end() {
        "" => "Unnamed device".into(),
        s => s.into(),
    }
}

/// Characters that turn the text around or have no shape of their own. Two names could look the same with them.
/// Unicode's list of ignorable characters, and the ones that are drawn blank. Without the joiners and
/// selectors in it a few emoji look plainer or fall apart into two, but none disappears.
fn invisible(c: char) -> bool {
    matches!(c as u32,
        0xAD | 0x34F | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0x2800 | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFFB
        | 0x1107F | 0x13441 | 0x13442 | 0x16FE4 | 0x1BCA0..=0x1BCA3 | 0x1D159 | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_hide_anything() {
        assert_eq!(clean_name(" Ada's PC\n"), "Ada's PC");
        assert_eq!(clean_name("Lap\u{202e}pot\u{200b}\u{2066}"), "Lappot");
        assert_eq!(clean_name("\u{200f}\u{3164}"), "Unnamed device");
        assert_eq!(clean_name("مكتب 電脑 é 🖥"), "مكتب 電脑 é 🖥");
        assert_eq!(clean_name(&"x".repeat(99)).len(), 48);
        // Spaces behind something invisible, and wide or doubled ones.
        assert_eq!(clean_name("\u{200b} Laptop \u{fe0f}\u{2060}"), "Laptop");
        assert_eq!(clean_name("Ada's\u{a0}\u{200b} \u{3000}PC\u{2028}2"), "Ada's PC 2");
        assert_eq!(clean_name(&format!("{} y", "x".repeat(47))), "x".repeat(47));
        for c in ['\u{fe00}', '\u{115f}', '\u{1160}', '\u{3164}', '\u{ffa0}', '\u{2800}', '\u{1d159}', '\u{1d173}', '\u{e0101}'] {
            assert_eq!(clean_name(&format!("Lap{c}top{c}")), "Laptop", "{c:?}");
            assert_eq!(clean_name(&format!(" {c} {c}")), "Unnamed device", "{c:?}");
        }
        assert_eq!(clean_name("❤\u{fe0f} 👩\u{200d}💻 👍🏽 🇫🇷"), "❤ 👩💻 👍🏽 🇫🇷");
    }

    #[test]
    fn the_name_from_pairing_is_kept() {
        let dir = std::env::temp_dir().join(format!("pairova-names-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.json");
        // Written by a version that didn't keep it.
        fs::write(&path, r#"{"paired":{"a":{"fp":"f","name":"Laptop","kind":"linux","secret":"s"}}}"#).unwrap();
        let mut s = Store::open(path.clone(), "me", "/d").unwrap();
        s.touch("a", "Desk PC", vec![]);
        let s = Store::open(path, "me", "/d").unwrap();
        let p = s.get("a").unwrap();
        assert_eq!((p.name.as_str(), p.first_name.as_str()), ("Desk PC", "Laptop"));
        let _ = fs::remove_dir_all(dir);
    }
}
