//! Finds something that decodes video. Windows normally has its own decoder. Everywhere else, and on Windows without
//! one, this fetches Cisco's own build of OpenH264 and loads it. Cisco pays the patent fees for that file, but only if
//! each person's computer downloads it by itself, so it never comes with Pairova.
//!
//! The download is plain HTTP. What makes it safe is that nothing but the exact file below is kept or loaded.

use openh264::OpenH264API;
use openh264_sys2::libloading::APILoader;
use ring::digest::{digest, SHA256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const HOST: &str = "ciscobinary.openh264.org";
/// The packed files are around half a megabyte.
const MAX_PACKED: u64 = 2 << 20;

struct Blob {
    /// The file on Cisco's server is this name plus ".bz2".
    name: &'static str,
    size: u64,
    /// Of the unpacked file, the same as in Cisco's NAME.signed.sha256.txt.
    sha256: &'static str,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const BLOB: Blob = Blob { name: "libopenh264-2.7.0-linux64.8.so", size: 1_701_040, sha256: "1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3" };
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const BLOB: Blob = Blob { name: "libopenh264-2.7.0-linux-arm64.8.so", size: 1_505_912, sha256: "9ac664b0154fd0868491c2a904397b8a05779874c0603b8b1f16ad15de1ffd82" };
#[cfg(all(windows, target_arch = "x86_64"))]
const BLOB: Blob = Blob { name: "openh264-2.7.0-win64.dll", size: 975_352, sha256: "0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288" };
#[cfg(all(windows, target_arch = "aarch64"))]
const BLOB: Blob = Blob { name: "openh264-2.7.0-win-arm64.dll", size: 795_128, sha256: "2f8f11a40d1450fd5c7afc1c5e38b9f6ba6c95c47582845b16c0bfe154ed75a4" };

/// What people are told before the download.
pub const DOWNLOAD_SIZE: &str = if cfg!(windows) { "0.5 MB" } else { "0.6 MB" };
/// Cisco's licence asks for exactly these words next to the switch.
pub const CREDIT: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";

/// Held while files change. Take it before the program ends, so that no half a file stays behind.
pub static WRITING: Mutex<()> = Mutex::new(());

/// Something that decodes video, ready for use.
pub enum Codec {
    /// The loaded library.
    Cisco(OpenH264API),
    /// What Windows has built in.
    #[cfg(windows)]
    System,
}

#[derive(Debug, PartialEq)]
pub enum Fault {
    /// Not there, or not the right file. Downloading it helps.
    Missing,
    Other(String),
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join(BLOB.name)
}

/// A quick look, for showing. `load` checks properly.
pub fn installed(dir: &Path) -> bool {
    fs::metadata(path(dir)).is_ok_and(|m| m.is_file() && m.len() == BLOB.size)
}

/// For trying out what happens on a Windows without a decoder. All it can do is lead to the question and the checked
/// download below.
#[cfg(windows)]
fn without_system() -> bool {
    std::env::var_os("PAIROVA_DECODER").is_some_and(|v| v == "cisco")
}

/// Whether this computer can only show a phone's screen with Cisco's library. A quick look, for showing.
pub fn needed() -> bool {
    #[cfg(windows)]
    return without_system() || !crate::system::present();
    #[cfg(not(windows))]
    true
}

/// Windows' own decoder if it starts, and Cisco's otherwise.
pub fn choose(dir: &Path) -> Result<Codec, Fault> {
    #[cfg(windows)]
    if !without_system() && system().is_ok() {
        return Ok(Codec::System);
    }
    load(dir)
}

/// Windows' own decoder, or why it doesn't start.
#[cfg(windows)]
pub fn system() -> Result<Codec, String> {
    crate::system::works().map(|()| Codec::System)
}

/// Cisco's library.
pub fn load(dir: &Path) -> Result<Codec, Fault> {
    let path = path(dir);
    let file = open(&path, &BLOB)?;
    // SAFETY: this is the exact file that these bindings were made for.
    let lib = unsafe { load_checked(&path, &file) }.map_err(|e| Fault::Other(explain(&e)))?;
    // SAFETY: as above.
    let api = unsafe { APILoader::from_library(lib) }.map_err(|e| Fault::Other(e.to_string()))?;
    Ok(Codec::Cisco(OpenH264API::Libloading(api)))
}

/// Open the library and check it. While the result is open, loading gets what was checked.
fn open(path: &Path, blob: &Blob) -> Result<File, Fault> {
    let mut o = OpenOptions::new();
    o.read(true);
    // Let others read it, but not write, rename or delete it.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 1);
    let mut file = o.open(path).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Fault::Missing,
        _ => Fault::Other(e.to_string()),
    })?;
    let mut data = Vec::with_capacity(blob.size as usize + 1);
    (&mut file).take(blob.size + 1).read_to_end(&mut data).map_err(|e| Fault::Other(e.to_string()))?;
    if matches(&data, blob) {
        Ok(file)
    } else {
        Err(Fault::Missing)
    }
}

fn matches(data: &[u8], blob: &Blob) -> bool {
    let hex: String = digest(&SHA256, data).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    data.len() as u64 == blob.size && hex == blob.sha256
}

/// Through the open file instead of its name, so another file put in its place doesn't count.
#[cfg(target_os = "linux")]
unsafe fn load_checked(_: &Path, file: &File) -> Result<libloading::Library, libloading::Error> {
    use std::os::fd::AsRawFd;
    let path = format!("/proc/self/fd/{}", file.as_raw_fd());
    libloading::os::unix::Library::open(Some(path), libc::RTLD_NOW | libc::RTLD_LOCAL).map(Into::into)
}

/// By its full path. What it needs comes from Windows' own folder only.
#[cfg(windows)]
unsafe fn load_checked(path: &Path, _: &File) -> Result<libloading::Library, libloading::Error> {
    use libloading::os::windows::{Library, LOAD_LIBRARY_SEARCH_SYSTEM32};
    let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
    Library::load_with_flags(path, LOAD_LIBRARY_SEARCH_SYSTEM32).map(Into::into)
}

fn explain(e: &libloading::Error) -> String {
    // Cisco's Linux builds use the C++ library, which nearly every desktop has.
    let text = format!("{e:?}");
    match text.contains("libstdc++") {
        true => "It needs the C++ library. Install libstdc++ (libstdc++6 on Debian and Ubuntu) and try again.".into(),
        false => format!("This system didn't let it load: {e}"),
    }
}

/// Download, check and keep the library. `progress` gets 0.0 to 1.0. The error is for people.
pub fn install(dir: &Path, progress: impl FnMut(f32)) -> Result<(), String> {
    let packed = fetch((HOST, 80), &BLOB, progress)?;
    store(dir, &unpack(&packed, &BLOB)?, &BLOB)
}

/// Delete everything that `install` left.
pub fn remove(dir: &Path) -> Result<(), String> {
    let _w = WRITING.lock();
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied && cfg!(windows) => Err("It is in use. Close the phone's window first.".into()),
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("Couldn't remove it: {e}")),
        _ => Ok(()),
    }
}

fn fetch(server: impl ToSocketAddrs, blob: &Blob, mut progress: impl FnMut(f32)) -> Result<Vec<u8>, String> {
    let lost = |_: io::Error| "The download broke off. Check your internet connection.".to_string();
    let began = Instant::now();
    let mut s = BufReader::new(connect(server).ok_or("Couldn't reach Cisco's server. Check your internet connection.")?);
    // Nothing in here says who or what is asking.
    write!(s.get_mut(), "GET /{}.bz2 HTTP/1.0\r\nHost: {HOST}\r\n\r\n", blob.name).map_err(lost)?;

    let (mut head, mut len) = ((&mut s).take(16 << 10), None);
    for n in 0.. {
        let mut line = Vec::new();
        head.read_until(b'\n', &mut line).map_err(lost)?;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end();
        if n == 0 && line.split(' ').nth(1) != Some("200") {
            break;
        }
        match line.split_once(':') {
            Some((k, v)) if k.eq_ignore_ascii_case("content-length") => len = v.trim().parse::<u64>().ok(),
            _ if line.is_empty() => break,
            _ => {}
        }
    }
    // Hotels and trains answer with their own page.
    let len = len.filter(|n| (1..=MAX_PACKED).contains(n)).ok_or("Something else than the decoder came back. If this network has a sign-in page, open that first.")?;
    let mut data = Vec::with_capacity(len as usize);
    while (data.len() as u64) < len {
        let left = len - data.len() as u64;
        let n = (&mut s).take(left.min(16 << 10)).read_to_end(&mut data).map_err(lost)?;
        if n == 0 || began.elapsed() > Duration::from_secs(300) {
            return Err(lost(ErrorKind::TimedOut.into()));
        }
        progress(data.len() as f32 / len as f32);
    }
    Ok(data)
}

fn connect(server: impl ToSocketAddrs) -> Option<TcpStream> {
    let mut all: Vec<_> = server.to_socket_addrs().ok()?.collect();
    // Broken IPv6 is common and takes long to notice. Missing IPv4 shows at once.
    all.sort_by_key(|a| a.is_ipv6());
    let s = all.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(5)).ok())?;
    s.set_read_timeout(Some(Duration::from_secs(15))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(15))).ok()?;
    Some(s)
}

fn unpack(packed: &[u8], blob: &Blob) -> Result<Vec<u8>, String> {
    let mut data = Vec::with_capacity(blob.size as usize + 1);
    let r = bzip2::read::BzDecoder::new(packed).take(blob.size + 1).read_to_end(&mut data);
    if r.is_err() || !matches(&data, blob) {
        return Err("The file that came isn't the one Pairova expects, so it was thrown away.".into());
    }
    Ok(data)
}

fn store(dir: &Path, data: &[u8], blob: &Blob) -> Result<(), String> {
    let _w = WRITING.lock();
    let (new, path) = (dir.join(format!("{}.part", std::process::id())), dir.join(blob.name));
    let write = || {
        fs::create_dir_all(dir)?;
        // Older versions, and what a crash left.
        for old in fs::read_dir(dir)?.flatten().filter(|f| f.file_name() != blob.name) {
            let _ = fs::remove_file(old.path());
        }
        let mut f = File::create_new(&new)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&new, &path)
    };
    let r = write();
    if r.is_err() {
        let _ = fs::remove_file(&new);
    }
    match r {
        Ok(()) => Ok(()),
        // Another window was quicker, and may be using it already.
        Err(_) if open(&path, blob).is_ok() => Ok(()),
        Err(e) if matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded) => Err("There isn't enough space on the disk.".into()),
        Err(e) => Err(format!("Couldn't save it: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    const GOOD: &[u8] = b"not really a library";
    const SMALL: Blob = Blob { name: "small.so", size: 20, sha256: "SUM" };

    fn small() -> Blob {
        let sum: String = digest(&SHA256, GOOD).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        Blob { sha256: sum.leak(), ..SMALL }
    }

    fn pack(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        bzip2::read::BzEncoder::new(data, bzip2::Compression::best()).read_to_end(&mut out).unwrap();
        out
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pairova-codec-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    /// What `fetch` makes of this answer.
    fn answer(head: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let all = [head.as_bytes(), body].concat();
        let t = thread::spawn(move || {
            let mut s = l.accept().unwrap().0;
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                let mut b = [0];
                s.read_exact(&mut b).unwrap();
                asked.push(b[0]);
            }
            let _ = s.write_all(&all);
            String::from_utf8(asked).unwrap()
        });
        let r = fetch(at, &SMALL, |p| assert!((0.0..=1.0).contains(&p)));
        assert_eq!(t.join().unwrap(), format!("GET /small.so.bz2 HTTP/1.0\r\nHost: {HOST}\r\n\r\n"));
        r
    }

    #[test]
    fn only_a_whole_answer_counts() {
        assert_eq!(answer("HTTP/1.1 200 OK\r\nServer: x\r\ncontent-length: 5\r\n\r\n", b"hello and more").unwrap(), b"hello");
        assert!(answer("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n", b"hello").unwrap_err().contains("broke off"));
        for head in [
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", MAX_PACKED + 1),
            "HTTP/1.1 200 OK\r\n\r\n".into(),
            "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n".into(),
            "HTTP/1.1 302 Found\r\nLocation: http://sign-in/\r\nContent-Length: 5\r\n\r\n".into(),
            "HTTP/1.1 404 Not Found\r\nContent-Length: 5\r\n\r\n".into(),
            "junk".into(),
            String::new(),
            format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "x".repeat(20 << 10)),
        ] {
            let e = answer(&head, b"hello").unwrap_err();
            assert!(e.contains("sign-in page") || e.contains("broke off"), "{e}");
        }
        // Nobody listens on a port that was just closed.
        let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(fetch(gone, &SMALL, |_| ()).unwrap_err().contains("Couldn't reach"));
    }

    #[test]
    fn only_the_right_file_is_kept() {
        let blob = small();
        assert_eq!(unpack(&pack(GOOD), &blob).unwrap(), GOOD);
        let packed = pack(GOOD);
        let wrong = [pack(b"not really a librarY"), pack(b"short"), pack(&vec![0; 50 << 20]), packed[..packed.len() - 5].to_vec(), b"junk".to_vec(), vec![]];
        for p in wrong {
            assert!(unpack(&p, &blob).unwrap_err().contains("thrown away"));
        }
    }

    #[test]
    fn a_swapped_file_is_refused() {
        let (blob, dir) = (small(), folder("swap"));
        let path = dir.join(blob.name);
        assert_eq!(open(&path, &blob).err(), Some(Fault::Missing));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("99.part"), "from a crash").unwrap();
        store(&dir, GOOD, &blob).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "only the library itself");
        let held = open(&path, &blob).unwrap();
        // Windows doesn't let anyone touch it while it is held. Linux does, and `held` stays the old file.
        fs::write(dir.join("other"), "not really a librarY").unwrap();
        assert_eq!(fs::rename(dir.join("other"), &path).is_err(), cfg!(windows));
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            assert_eq!(fs::read(format!("/proc/self/fd/{}", held.as_raw_fd())).unwrap(), GOOD);
        }
        drop(held);
        for bad in [&b"not really a librarY"[..], b"", b"not really a library and more"] {
            fs::write(&path, bad).unwrap();
            assert_eq!(open(&path, &blob).err(), Some(Fault::Missing));
        }
        // The same through the front door, with a file of the right size.
        fs::write(super::path(&dir), vec![0; BLOB.size as usize]).unwrap();
        assert!(installed(&dir));
        assert_eq!(load(&dir).err(), Some(Fault::Missing));
        remove(&dir).unwrap();
        remove(&dir).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn a_failed_save_leaves_nothing() {
        let (blob, dir) = (small(), folder("save"));
        // Something in the way that can't be replaced.
        fs::create_dir_all(dir.join(blob.name).join("x")).unwrap();
        assert!(store(&dir, GOOD, &blob).unwrap_err().contains("Couldn't save"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        remove(&dir).unwrap();
    }
}
