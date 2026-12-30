#![cfg_attr(windows, windows_subsystem = "windows")]

mod daemon;
mod gui;
mod ipc;
mod viewer;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod sys;

use pairova_video::codec;
use serde_json::{json, Value};
use std::{path::PathBuf, sync::mpsc::channel, time::Duration};

const HELP: &str = "\
Pairova shares files, clipboard and more between your devices.

  pairova                         Open the window
  pairova devices                 List devices and their IDs
  pairova send [--to ID] FILE...  Send files or folders
  pairova clip [--to ID]          Send the clipboard
  pairova screen ID               See and control a phone
  pairova decoder                 Show whether Cisco's video decoder for that is there
  pairova decoder install         Download it from Cisco now
  pairova decoder remove          Delete it
  pairova pair ADDRESS            Pair with a device by IP address
  pairova daemon                  Run the background service
  pairova setup                   Add file manager menus
  pairova remove                  Undo `setup`
  pairova quit                    Stop the background service

Without --to, `send` uses the only connected device, or asks you to pick one.
";

pub fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PAIROVA_CONFIG") {
        return d.into();
    }
    #[cfg(windows)]
    {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
        return match sys::store::family() {
            Some(f) => local.join("Packages").join(f).join("LocalState"),
            None => local.join("Pairova"),
        };
    }
    #[cfg(not(windows))]
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("pairova")
}

/// Where Cisco's video decoder goes. Nothing else may be in there.
pub fn decoder_dir() -> PathBuf {
    config_dir().join("decoder")
}

#[cfg(not(windows))]
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

fn main() {
    let mut args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    #[cfg(windows)]
    if args.is_empty() && sys::store::at_sign_in() {
        args.push("daemon".into());
    }
    let cmd = if args.is_empty() { String::from("gui") } else { args.remove(0) };
    let r = match cmd.as_str() {
        "gui" => gui::run(args),
        "daemon" => daemon::run(),
        "screen" => viewer::run(args),
        _ => {
            sys::attach_console();
            cli(&cmd, args)
        }
    };
    if let Err(e) = r {
        eprintln!("pairova: {e}");
        // These start without a console, so nobody would see that.
        #[cfg(windows)]
        if matches!(cmd.as_str(), "gui" | "daemon" | "screen" | "send") {
            sys::alert(&e);
        }
        std::process::exit(1);
    }
}

fn cli(cmd: &str, mut args: Vec<String>) -> Result<(), String> {
    let mut to = None;
    if let Some(i) = args.iter().position(|a| a == "--to") {
        if i + 1 >= args.len() {
            return Err("--to needs a device ID".into());
        }
        to = Some(args.remove(i + 1));
        args.remove(i);
    }
    match cmd {
        "devices" => {
            let (_c, st) = connect_and_state()?;
            let list = st["devices"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("No devices found. Open Pairova on the other device, on the same network.");
            }
            for d in list {
                let state = match (d["paired"] == true, d["online"] == true) {
                    (true, true) => "connected",
                    (true, false) => "offline",
                    _ => "not paired",
                };
                println!("{}  {:<11} {}", d["id"].as_str().unwrap_or(""), state, d["name"].as_str().unwrap_or(""));
            }
            Ok(())
        }
        "send" => {
            if args.is_empty() {
                return Err("nothing to send".into());
            }
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            let paths: Vec<String> = args.iter().map(|a| from_uri(a)).map(|a| cwd.join(a).to_string_lossy().into_owned()).collect();
            if let Some(p) = paths.iter().find(|p| !std::path::Path::new(p).exists()) {
                return Err(format!("{p} does not exist"));
            }
            let (c, st) = connect_and_state()?;
            let online: Vec<&Value> = st["devices"].as_array().into_iter().flatten().filter(|d| d["paired"] == true && d["online"] == true).collect();
            let id = match (to, online.as_slice()) {
                (Some(id), _) => id,
                (None, [one]) => one["id"].as_str().unwrap_or("").into(),
                _ => {
                    let mut a = vec!["gui", "--send"];
                    a.extend(paths.iter().map(String::as_str));
                    return ipc::spawn_self(&a).map_err(|e| e.to_string());
                }
            };
            c.send(json!({"do": "send", "id": id, "paths": paths}));
            Ok(())
        }
        "clip" => {
            let c = connect_and_state()?.0;
            c.send(json!({"do": "clip", "id": to}));
            Ok(())
        }
        "decoder" => {
            let dir = decoder_dir();
            let ready = || match codec::load(&dir) {
                Ok(_) => Ok(true),
                Err(codec::Fault::Missing) => Ok(false),
                Err(codec::Fault::Other(e)) => Err(format!("the video decoder doesn't work. {e}")),
            };
            match args.first().map(String::as_str) {
                None => {}
                Some("install") if ready()? => {}
                Some("install") => codec::install(&dir, |_| ())?,
                Some("remove") => codec::remove(&dir)?,
                Some(a) => return Err(format!("unknown command decoder {a}")),
            }
            // It loads the file, so this also tells whether it works here.
            if !codec::needed() {
                println!("Windows has its own video decoder. Pairova only needs the one from Cisco if that doesn't work.");
            }
            println!("{}\n{}", if ready()? { "The video decoder is downloaded and works." } else { "The video decoder isn't downloaded." }, codec::CREDIT);
            Ok(())
        }
        "pair" => {
            let c = connect_and_state()?.0;
            c.send(json!({"cmd": "connect", "addr": args.first().ok_or("give an IP address")?}));
            ipc::spawn_self(&["gui"]).map_err(|e| e.to_string())
        }
        "quit" if !ipc::running() => Ok(()),
        "quit" => {
            let c = connect_and_state()?.0;
            c.send(json!({"do": "quit"}));
            Ok(())
        }
        "setup" => {
            sys::setup();
            let c = connect_and_state()?.0;
            c.send(json!({"do": "menus"}));
            println!("Done. File managers may need a restart to show the new menu.");
            Ok(())
        }
        "remove" => {
            sys::menus(&[]);
            sys::unsetup();
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("pairova {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => Err(format!("unknown command {cmd}\n\n{HELP}")),
    }
}

fn connect_and_state() -> Result<(ipc::Client, Value), String> {
    let (tx, rx) = channel();
    let c = ipc::Client::connect(move |v| drop(tx.send(v))).map_err(|e| e.to_string())?;
    c.send(json!({"do": "subscribe"}));
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Some(v)) if v["ev"] == "state" => return Ok((c, v)),
            Ok(Some(_)) => {}
            _ => return Err("the background service did not answer".into()),
        }
    }
}

/// Some file managers pass file:// addresses instead of paths.
fn from_uri(s: &str) -> String {
    let Some(rest) = s.strip_prefix("file://") else { return s.into() };
    let b = rest.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| rest.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn human(bytes: u64) -> String {
    let (mut v, mut u) = (bytes as f64, 0);
    while v >= 1000.0 && u < 4 {
        v /= 1000.0;
        u += 1;
    }
    let unit = ["bytes", "KB", "MB", "GB", "TB"][u];
    if u == 0 || v >= 100.0 {
        format!("{v:.0} {unit}")
    } else {
        format!("{v:.1} {unit}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uris() {
        assert_eq!(super::from_uri("file:///a%20b/%C3%A9.txt"), "/a b/é.txt");
        assert_eq!(super::from_uri("/plain%20"), "/plain%20");
        assert_eq!(super::from_uri("file:///100%"), "/100%");
    }
    #[test]
    fn sizes() {
        assert_eq!(super::human(999), "999 bytes");
        assert_eq!(super::human(1_500_000), "1.5 MB");
        assert_eq!(super::human(250_000_000_000), "250 GB");
    }
}
