//! Bridge between the browser extension and the daemon.
//!
//! The browser starts `pairova` and talks to it over stdin and stdout, so there is no local web
//! server that other pages or programs could reach.

use crate::{ids, ipc};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    sync::Mutex,
};

/// The extension may only do what its own interface offers.
fn allowed(v: &Value) -> bool {
    match (v["do"].as_str(), v["cmd"].as_str()) {
        (Some("subscribe" | "clip" | "send" | "gui"), None) => true,
        (None, Some("state" | "refresh" | "clip")) => true,
        (None, Some("app")) => matches!(v["body"]["k"].as_str(), Some("url" | "ring")),
        _ => false,
    }
}

pub fn run() -> Result<(), String> {
    let out = Mutex::new(std::io::stdout());
    let client = ipc::Client::connect(move |v| {
        let Some(v) = v else { std::process::exit(0) };
        // Only what the popup shows. Phone notifications and clipboard text stay out of the browser.
        if !matches!(v["ev"].as_str(), Some("state" | "transfer" | "error")) {
            return;
        }
        let b = v.to_string();
        let mut o = out.lock().unwrap();
        let _ = o.write_all(&(b.len() as u32).to_ne_bytes()).and_then(|_| o.write_all(b.as_bytes())).and_then(|_| o.flush());
    })
    .map_err(|e| e.to_string())?;
    let mut stdin = std::io::stdin().lock();
    let mut len = [0u8; 4];
    while stdin.read_exact(&mut len).is_ok() {
        let n = u32::from_ne_bytes(len) as usize;
        if n > 8 << 20 {
            break;
        }
        let mut b = vec![0; n];
        if stdin.read_exact(&mut b).is_err() {
            break;
        }
        match serde_json::from_slice::<Value>(&b) {
            Ok(v) if allowed(&v) => client.send(v),
            _ => {}
        }
    }
    Ok(())
}

fn manifests() -> (String, String) {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string()).unwrap_or_default();
    let base = |k: &str, v: Value| {
        let mut m = json!({"name": ids::HOST, "description": "Pairova", "path": exe, "type": "stdio"});
        m[k] = v;
        serde_json::to_string_pretty(&m).unwrap()
    };
    (
        base("allowed_origins", json!([format!("chrome-extension://{}/", ids::CHROME_ID)])),
        base("allowed_extensions", json!([ids::FIREFOX_ID])),
    )
}

/// Let installed browsers start the bridge. Cheap enough to run at every start, which also
/// repairs the path after an update or move.
pub fn register() {
    let (chrome, firefox) = manifests();
    crate::sys::register_browsers(&chrome, &firefox);
}

pub fn unregister() {
    crate::sys::unregister_browsers();
}
