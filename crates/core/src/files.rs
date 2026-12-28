//! Reading what we send and safely placing what we receive.

use crate::{
    identity::{fingerprint, hex, random},
    wire::Entry,
};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{mpsc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub enum Source {
    Dir,
    Path(PathBuf),
    /// An already open file, from Android.
    #[cfg_attr(windows, allow(dead_code))]
    Open(File),
}

pub struct Item {
    pub entry: Entry,
    pub src: Source,
}

fn mtime(m: &fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// Expand files and folders into a flat list. Returns the list and how many entries were skipped.
pub fn collect(paths: &[PathBuf]) -> (Vec<Item>, u64) {
    let (mut out, mut skipped) = (Vec::new(), 0);
    let mut names: HashMap<String, u32> = HashMap::new();
    for p in paths {
        let Some(mut name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            skipped += 1;
            continue;
        };
        // Two picks with the same name from different folders must not overwrite each other.
        let n = names.entry(name.clone()).or_default();
        *n += 1;
        if *n > 1 {
            name = numbered(&name, *n - 1);
        }
        walk(p, name, true, &mut out, &mut skipped);
    }
    (out, skipped)
}

fn walk(path: &Path, rel: String, top: bool, out: &mut Vec<Item>, skipped: &mut u64) {
    let Ok(meta) = fs::metadata(path) else {
        *skipped += 1;
        return;
    };
    if meta.is_file() {
        let entry = Entry { p: rel, s: meta.len(), m: mtime(&meta), d: false };
        out.push(Item { entry, src: Source::Path(path.into()) });
    } else if meta.is_dir() {
        // Linked folders can loop forever, so only follow one the user picked directly.
        if !top && fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            *skipped += 1;
            return;
        }
        out.push(Item { entry: Entry { p: rel.clone(), s: 0, m: 0, d: true }, src: Source::Dir });
        match fs::read_dir(path) {
            Ok(rd) => {
                for e in rd.flatten() {
                    let child = format!("{rel}/{}", e.file_name().to_string_lossy());
                    walk(&e.path(), child, false, out, skipped);
                }
            }
            Err(_) => *skipped += 1,
        }
    } else {
        *skipped += 1; // sockets, pipes, devices
    }
}

fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(f, buf, off);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(f, buf, off);
}

pub const CHUNK: usize = 256 * 1024;

/// Read a batch into full chunks. Small files share a chunk, so a folder of thousands of tiny
/// files moves about as fast as one big file.
pub fn read_batch(
    items: &[Item],
    have: &[u64],
    out: &tokio::sync::mpsc::Sender<Result<Vec<u8>, String>>,
    spare: &mpsc::Receiver<Vec<u8>>,
) {
    let fresh = || {
        let mut b = spare.try_recv().unwrap_or_else(|_| Vec::with_capacity(CHUNK));
        b.resize(CHUNK, 0);
        b
    };
    let (mut buf, mut used) = (fresh(), 0);
    for (it, &have) in items.iter().zip(have) {
        if it.entry.d || have >= it.entry.s {
            continue;
        }
        let opened;
        let file = match &it.src {
            Source::Dir => continue,
            Source::Open(f) => f,
            Source::Path(p) => match File::open(p) {
                Ok(f) => {
                    opened = f;
                    &opened
                }
                Err(e) => {
                    let _ = out.blocking_send(Err(format!("Can't read {}: {e}", it.entry.p)));
                    return;
                }
            },
        };
        let mut off = have;
        while off < it.entry.s {
            let want = ((it.entry.s - off) as usize).min(CHUNK - used);
            match read_at(file, &mut buf[used..used + want], off) {
                Ok(0) => {
                    let _ = out.blocking_send(Err(format!("{} changed while it was being sent", it.entry.p)));
                    return;
                }
                Ok(n) => {
                    off += n as u64;
                    used += n;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = out.blocking_send(Err(format!("Can't read {}: {e}", it.entry.p)));
                    return;
                }
            }
            if used == CHUNK {
                if out.blocking_send(Ok(std::mem::replace(&mut buf, fresh()))).is_err() {
                    return;
                }
                used = 0;
            }
        }
    }
    if used > 0 {
        buf.truncate(used);
        let _ = out.blocking_send(Ok(buf));
    }
}

/// Turn a path from another device into one that is safe to join to the download folder.
pub fn safe_path(p: &str) -> Option<PathBuf> {
    if p.is_empty() || p.len() > 4096 {
        return None;
    }
    let mut out = PathBuf::new();
    for part in p.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        let mut s: String = part
            .chars()
            .map(|c| if c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
            .collect();
        // Windows drops trailing dots and spaces, and reserves a few device names.
        let trimmed = s.trim_end_matches(['.', ' ']).len();
        s.replace_range(trimmed.., &"_".repeat(s.len() - trimmed));
        let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|r| r.len() == 1 && r.as_bytes()[0].is_ascii_digit());
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
            s.insert(0, '_');
        }
        while s.len() > 240 {
            s.pop();
        }
        out.push(s);
    }
    out.components().all(|c| matches!(c, Component::Normal(_))).then_some(out)
}

fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

fn free_name(p: &Path) -> PathBuf {
    if fs::symlink_metadata(p).is_err() {
        return p.into();
    }
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    (1..10_000)
        .map(|n| p.with_file_name(numbered(&name, n)))
        .find(|c| fs::symlink_metadata(c).is_err())
        .unwrap_or_else(|| p.with_file_name(format!("{}-{name}", hex(&random::<4>()))))
}

/// Where one incoming transfer lands.
pub struct Sink {
    root: PathBuf,
    from: String,
    /// Files finished in this transfer, so a reconnect does not fetch them twice.
    done: Mutex<HashMap<String, PathBuf>>,
    current: Mutex<Option<PathBuf>>,
}

pub struct Plan {
    entry: Entry,
    part: PathBuf,
    target: PathBuf,
    pub have: u64,
    skip: bool,
}

impl Sink {
    pub fn new(root: PathBuf, from: &str) -> Self {
        Self { root, from: from.into(), done: Default::default(), current: Default::default() }
    }

    /// Create folders and work out what is already here.
    pub fn plan(&self, files: Vec<Entry>) -> Result<Vec<Plan>, String> {
        let say = |e: io::Error| format!("Can't write to the download folder: {e}");
        fs::create_dir_all(&self.root).map_err(say)?;
        let done = self.done.lock().unwrap();
        files
            .into_iter()
            .map(|entry| {
                let rel = safe_path(&entry.p).ok_or("The sender used an unsafe file name")?;
                let target = self.root.join(rel);
                if entry.d {
                    fs::create_dir_all(&target).map_err(say)?;
                    return Ok(Plan { entry, part: PathBuf::new(), target, have: 0, skip: true });
                }
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p).map_err(say)?;
                }
                let same = entry.m > 0
                    && fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() == entry.s && mtime(&m) == entry.m);
                if same || done.contains_key(&entry.p) {
                    let have = entry.s;
                    return Ok(Plan { entry, part: PathBuf::new(), target, have, skip: true });
                }
                let key = fingerprint(format!("{}\0{}\0{}\0{}", self.from, entry.p, entry.s, entry.m).as_bytes());
                let part = target.with_file_name(format!(".{}.pairova-part", &key[..16]));
                let have = fs::symlink_metadata(&part).ok().filter(|m| m.is_file() && m.len() <= entry.s).map_or(0, |m| m.len());
                Ok(Plan { entry, part, target, have, skip: false })
            })
            .collect()
    }

    /// Write chunks into the planned files in order. Returns finished chunks through `spare`.
    pub fn write(&self, plan: Vec<Plan>, mut chunks: tokio::sync::mpsc::Receiver<Vec<u8>>, spare: mpsc::Sender<Vec<u8>>) -> Result<(), String> {
        let mut buf: Vec<u8> = Vec::new();
        let mut pos = 0;
        for p in plan.into_iter().filter(|p| !p.skip) {
            let say = |e: io::Error| format!("Can't save {}: {e}", p.entry.p);
            let mut o = fs::OpenOptions::new();
            o.create(true);
            if p.have > 0 {
                o.append(true);
            } else {
                o.write(true).truncate(true);
            }
            let mut f = o.open(&p.part).map_err(say)?;
            *self.current.lock().unwrap() = Some(p.part.clone());
            let mut left = p.entry.s - p.have;
            while left > 0 {
                if pos == buf.len() {
                    let _ = spare.send(std::mem::take(&mut buf));
                    // The network side hung up. Keep the part file so the transfer can resume.
                    buf = chunks.blocking_recv().ok_or_else(String::new)?;
                    pos = 0;
                }
                let n = left.min((buf.len() - pos) as u64) as usize;
                f.write_all(&buf[pos..pos + n]).map_err(say)?;
                pos += n;
                left -= n as u64;
            }
            if p.entry.m > 0 {
                let _ = f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(p.entry.m));
            }
            drop(f);
            let to = free_name(&p.target);
            fs::rename(&p.part, &to).map_err(say)?;
            *self.current.lock().unwrap() = None;
            self.done.lock().unwrap().insert(p.entry.p, to);
        }
        Ok(())
    }

    /// The user cancelled: remove the half-written file.
    pub fn discard(&self) {
        if let Some(p) = self.current.lock().unwrap().take() {
            let _ = fs::remove_file(p);
        }
    }

    /// The single received file, or the folder that holds everything.
    pub fn result(&self) -> PathBuf {
        let d = self.done.lock().unwrap();
        match d.values().next() {
            Some(p) if d.len() == 1 => p.clone(),
            _ => self.root.clone(),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_paths_are_refused_or_defused() {
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a//b", "a/./b", "..", "a/"] {
            assert!(safe_path(bad).is_none(), "{bad:?}");
        }
        for (raw, safe) in [
            ("a/b.txt", "a/b.txt"),
            ("C:\\x", "C__x"),
            ("..\\x", ".._x"),
            ("nul.txt", "_nul.txt"),
            ("com1", "_com1"),
            ("community.txt", "community.txt"),
            ("trail. .", "trail___"),
            ("naïve 日本.txt", "naïve 日本.txt"),
        ] {
            assert_eq!(safe_path(raw).unwrap(), PathBuf::from(safe), "{raw:?}");
        }
    }

    #[test]
    fn names_never_collide() {
        assert_eq!(numbered("a.txt", 1), "a (1).txt");
        assert_eq!(numbered(".bashrc", 2), ".bashrc (2)");
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.txt");
        assert_eq!(free_name(&p), p);
        fs::write(&p, "x").unwrap();
        assert_eq!(free_name(&p), d.path().join("a (1).txt"));
    }
}
