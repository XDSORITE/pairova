//! Stands in for a phone, to try `pairova screen` without one. It pairs with a copy of Pairova on this
//! computer and shows a made-up screen that follows touches and turns when "recents" is pressed.
//!
//! PAIROVA_CONFIG=/tmp/a PAIROVA_PORT=47300 pairova daemon
//! cargo run -p pairova --example fake_phone -- /tmp/b 47300 [asking|off|deny|view]
//!
//! It downloads Cisco's library into its own folder, for making the video.

use openh264::{
    encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, UsageType, VuiConfig},
    formats::YUVBuffer,
    OpenH264API,
};
use pairova_core::{Command, Config, Event, Kind, Settings};
use pairova_video::codec;
use serde_json::json;
use std::{
    path::Path,
    sync::mpsc::{channel, RecvTimeoutError},
    time::{Duration, Instant},
};

struct Phone {
    w: usize,
    h: usize,
    spot: (f64, f64),
    down: bool,
    page: f64,
}

impl Phone {
    /// Cards on a list, a clock hand that keeps moving, and a ring where the finger is.
    fn draw(&self, n: u32) -> YUVBuffer {
        let (w, h) = (self.w, self.h);
        let mut v = vec![0u8; w * h * 3 / 2];
        let (y, c) = v.split_at_mut(w * h);
        let (u, r) = c.split_at_mut(w * h / 4);
        let shift = (self.page * 60.0).rem_euclid(220.0) as usize;
        for (i, p) in y.iter_mut().enumerate() {
            let (px, py) = (i % w, i / w);
            let card = (px > 40 && px < w - 40) && (py + shift) % 220 > 30;
            *p = if card { 225 } else { 60 };
            if card && (py + shift) % 220 > 70 && (py + shift) % 220 < 90 && px > 80 && px < w / 2 {
                *p = 90;
            }
        }
        for (i, (u, r)) in u.iter_mut().zip(r).enumerate() {
            (*u, *r) = if (i / (w / 2) * 2 + shift) / 220 % 2 == 0 { (150, 110) } else { (110, 140) };
        }
        let mut dot = |x: f64, yy: f64, size: isize, light: u8| {
            for dy in -size..size {
                for dx in -size..size {
                    let (px, py) = ((x * w as f64) as isize + dx, (yy * h as f64) as isize + dy);
                    if dx * dx + dy * dy < size * size && px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                        y[py as usize * w + px as usize] = light;
                    }
                }
            }
        };
        let a = n as f64 / 30.0;
        dot(0.5 + 0.3 * a.cos(), 0.5 + 0.15 * a.sin(), 40, 30);
        dot(self.spot.0, self.spot.1, if self.down { 60 } else { 25 }, 250);
        YUVBuffer::from_vec(v, w, h)
    }
}

fn encoder(dir: &Path) -> Encoder {
    let c = EncoderConfig::new()
        .bitrate(BitRate::from_bps(8_000_000))
        .max_frame_rate(FrameRate::from_hz(60.0))
        .usage_type(UsageType::ScreenContentRealTime)
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .skip_frames(false)
        .vui(VuiConfig::bt709());
    Encoder::with_api_config(OpenH264API::from_blob_path(codec::path(dir)).expect("the library loads"), c).expect("an encoder")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, port, mode @ ..] = &args[..] else { panic!("give a folder and the other copy's port") };
    let mode = mode.first().map_or("", String::as_str);
    let lib = Path::new(dir).join("decoder");
    if !codec::installed(&lib) {
        codec::install(&lib, |_| ()).expect("the library downloads");
    }
    let (tx, rx) = channel();
    let cfg = Config { dir: dir.into(), downloads: Path::new(dir).join("in"), name: "Ada's phone".into(), kind: Kind::Android, port: 0 };
    let core = pairova_core::start(cfg, move |e| drop(tx.send(e))).expect("the core starts");
    core.send(Command::Settings { settings: Settings { clipboard: false, screen: true, download_dir: dir.clone(), ..Default::default() } });
    core.send(Command::Connect { addr: format!("127.0.0.1:{port}") });

    let mut phone = Phone { w: 720, h: 1600, spot: (0.5, 0.3), down: false, page: 0.0 };
    let say = |id: &str, body: serde_json::Value| core.send(Command::App { id: Some(id.into()), body });
    let mut enc: Option<Encoder> = None;
    let (mut n, mut fresh, mut next, mut counts) = (0u32, false, Instant::now(), [0u32; 4]);
    loop {
        let wait = if enc.is_some() { next.saturating_duration_since(Instant::now()) } else { Duration::from_secs(3600) };
        match rx.recv_timeout(wait) {
            Ok(Event::PairCode { id, .. }) => core.send(Command::PairAnswer { id, accept: true }),
            Ok(Event::PairDone { ok, .. }) => println!("paired: {ok}"),
            Ok(Event::ScreenGone { .. }) => {
                println!("the viewer left. queued, dropped, nobody, over: {counts:?}");
                enc = None;
            }
            Ok(Event::App { id, body, .. }) if body["k"] == "screen" => {
                let at = (body["x"].as_f64().unwrap_or(0.5), body["y"].as_f64().unwrap_or(0.5));
                println!("{body}");
                match body["op"].as_str().unwrap_or("") {
                    "start" if mode == "off" => say(&id, json!({"k": "screen", "op": "off"})),
                    "start" => {
                        say(&id, json!({"k": "screen", "op": "asking"}));
                        if mode == "asking" {
                            continue;
                        }
                        std::thread::sleep(Duration::from_secs(2));
                        if mode == "deny" {
                            say(&id, json!({"k": "screen", "op": "denied", "why": "refused", "wait": 30}));
                            continue;
                        }
                        core.screen_open(&id);
                        say(&id, json!({"k": "screen", "op": "started", "touch": mode != "view"}));
                        (enc, fresh, counts, next) = (Some(encoder(&lib)), true, [0; 4], Instant::now());
                    }
                    "stop" => {
                        core.screen_close();
                        enc = None;
                        say(&id, json!({"k": "screen", "op": "ended"}));
                    }
                    "key_frame" => fresh = true,
                    "touch" => {
                        phone.spot = at;
                        phone.down = body["a"] != "up";
                    }
                    "scroll" => phone.page -= body["dy"].as_f64().unwrap_or(0.0),
                    "key" if body["key"] == "recents" => {
                        (phone.w, phone.h) = (phone.h, phone.w);
                        enc = Some(encoder(&lib));
                        fresh = true;
                    }
                    _ => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some(e) = &mut enc else { continue };
                next += Duration::from_micros(16_667);
                n += 1;
                if fresh {
                    e.force_intra_frame();
                    let size = [(phone.w as u16).to_be_bytes(), (phone.h as u16).to_be_bytes()].concat();
                    core.screen_push(1, false, n * 16, &size);
                }
                let bits = e.encode(&phone.draw(n)).expect("it encodes");
                let key = matches!(bits.frame_type(), FrameType::IDR);
                let r = core.screen_push(2, key, n * 16, &bits.to_vec());
                counts[r as usize] += 1;
                fresh = r == 1 || r == 2;
                if Instant::now() > next + Duration::from_millis(100) {
                    next = Instant::now();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
            _ => {}
        }
    }
}
