//! A phone's screen in a window. A separate process, so the decoder and its memory exist only while it is open.

use crate::{
    decoder_dir,
    gui::{use_light_drawing, Viewer},
    ipc,
};
use pairova_core::screen::{Header, HEADER, VIDEO};
use pairova_video::{
    codec::{self, Codec, Fault},
    Decoder, Painter, Picture,
};
use serde_json::{json, Value};
use slint::{platform::Key, ComponentHandle, Image, LogicalSize, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode, Weak};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io::{self, Read},
    rc::Rc,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// More waiting pictures than this means we are behind, so start over from a fresh key frame.
const BEHIND: usize = 20;
/// Pointer moves and scrolling go out at most this often.
const PACE: Duration = Duration::from_millis(16);

// ---- decoding ------------------------------------------------------------------------------

#[derive(Default)]
struct Work {
    queue: VecDeque<(bool, Vec<u8>)>,
    /// Skip everything up to the next key frame.
    skip: bool,
    asked: Option<Instant>,
    /// How many pixels the window has for the picture.
    room: (u32, u32),
    repaint: bool,
    over: bool,
}

/// Between the thread that reads packets, the one that decodes them, and the window.
struct Feed {
    work: Mutex<Work>,
    wake: Condvar,
    /// Only the newest picture is worth showing, so there is one place.
    ready: Mutex<Option<Shot>>,
    ask_key: Box<dyn Fn() + Send + Sync>,
}

struct Shot {
    pixels: SharedPixelBuffer<Rgb8Pixel>,
    /// The size of the picture that came in, for the window's shape.
    from: (usize, usize),
}

impl Feed {
    fn new(room: (u32, u32), ask_key: impl Fn() + Send + Sync + 'static) -> Self {
        let work = Work { room, skip: true, ..Default::default() };
        Self { work: Mutex::new(work), wake: Condvar::new(), ready: Mutex::default(), ask_key: Box::new(ask_key) }
    }

    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap()
    }

    /// Ask for a key frame, but not again and again.
    fn lost(&self, w: &mut Work) {
        w.queue.clear();
        w.skip = true;
        if w.asked.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            w.asked = Some(Instant::now());
            (self.ask_key)();
        }
    }

    fn push(&self, key: bool, data: Vec<u8>) {
        let mut w = self.work();
        if key {
            w.queue.clear();
            w.skip = false;
        } else if w.skip || w.queue.len() >= BEHIND {
            return self.lost(&mut w);
        }
        w.queue.push_back((key, data));
        self.wake.notify_one();
    }

    fn room(&self, room: (u32, u32)) {
        let mut w = self.work();
        if w.room != room {
            w.room = room;
            w.repaint = true;
            self.wake.notify_one();
        }
    }

    fn end(&self) {
        self.work().over = true;
        self.wake.notify_one();
    }

    /// Read packets until the link closes or stops making sense.
    fn read(&self, mut s: impl Read) -> io::Result<()> {
        loop {
            let mut h = [0; HEADER];
            s.read_exact(&mut h)?;
            let h = Header::parse(&h)?;
            let mut data = Vec::with_capacity(h.len);
            (&mut s).take(h.len as u64).read_to_end(&mut data)?;
            if data.len() < h.len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // The decoder finds the size in the video itself, so that packet isn't needed here.
            if h.kind == VIDEO {
                self.push(h.key, data);
            }
        }
    }

    /// Decode every picture but paint only the newest. `show` says that `ready` was empty and now isn't.
    fn decode(&self, codec: Codec, show: impl Fn()) -> Result<(), String> {
        let (mut dec, mut pic, mut painter) = (Decoder::new(codec)?, Picture::default(), Painter::default());
        let mut painted = Instant::now();
        loop {
            let next = {
                let mut w = self.work();
                while w.queue.is_empty() && !w.repaint && !w.over {
                    w = self.wake.wait(w).unwrap();
                }
                if w.over {
                    return Ok(());
                }
                w.queue.pop_front()
            };
            if let Some((key, data)) = next {
                match dec.decode(&data, key, &mut pic) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => {
                        self.lost(&mut self.work());
                        continue;
                    }
                }
            }
            let room = {
                let mut w = self.work();
                // On a slow computer there is always another one waiting. Show something all the same.
                if !w.queue.is_empty() && painted.elapsed() < Duration::from_millis(50) {
                    continue;
                }
                w.repaint = false;
                w.room
            };
            let (w, h) = fit((pic.w, pic.h), room);
            if pic.w == 0 || w == 0 {
                continue;
            }
            let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
            painter.paint(&pic, dec.colors, w as usize, h as usize, as_arrays(pixels.make_mut_slice()));
            painted = Instant::now();
            if self.ready.lock().unwrap().replace(Shot { pixels, from: (pic.w, pic.h) }).is_none() {
                show();
            }
        }
    }
}

fn as_arrays(p: &mut [Rgb8Pixel]) -> &mut [[u8; 3]] {
    // SAFETY: both are three bytes in a row, and Rgb8Pixel is repr(C).
    unsafe { std::slice::from_raw_parts_mut(p.as_mut_ptr().cast(), p.len()) }
}

/// The largest size with the picture's proportions that fits.
fn fit((w, h): (usize, usize), (rw, rh): (u32, u32)) -> (u32, u32) {
    if w == 0 || h == 0 || rw == 0 || rh == 0 {
        return (0, 0);
    }
    let (w, h, wide, high) = (w as u64, h as u64, rw as u64, rh as u64);
    let (a, b) = if wide * h <= high * w { (wide, wide * h / w) } else { (high * w / h, high) };
    (a.max(1) as u32, b.max(1) as u32)
}

// ---- window --------------------------------------------------------------------------------

struct View {
    id: String,
    client: ipc::Client,
    /// Counts sessions, so that the end of an old one doesn't end the next.
    round: u32,
    waiting: bool,
    online: bool,
    /// Loaded before the phone is asked, so that nobody approves something that can't work.
    codec: Option<Codec>,
    feed: Option<Arc<Feed>>,
    decoding: Option<JoinHandle<()>>,
    /// The last picture's size.
    shape: (usize, usize),
    pressed: bool,
    moved: Option<(f32, f32)>,
    scrolled: Option<(f32, f32, f32, f32)>,
    pace: Timer,
    patience: Timer,
    /// Counts down until the phone can be asked again.
    rest: Timer,
}

thread_local!(static V: RefCell<Option<View>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut View) -> R) -> Option<R> {
    V.with_borrow_mut(|v| v.as_mut().map(f))
}

impl View {
    fn tell(&self, op: &str, more: Value) {
        let mut body = json!({"k": "screen", "op": op});
        if let (Some(b), Value::Object(m)) = (body.as_object_mut(), more) {
            b.extend(m);
        }
        self.client.send(json!({"cmd": "app", "id": self.id, "body": body}));
    }

    /// Send what the pointer did since the last time.
    fn flush(&mut self) {
        if let Some((x, y)) = self.moved.take() {
            self.tell("touch", json!({"a": "move", "x": x, "y": y}));
        }
        if let Some((x, y, dx, dy)) = self.scrolled.take() {
            self.tell("scroll", json!({"x": x, "y": y, "dx": dx, "dy": dy}));
        }
    }

    fn flush_soon(&self) {
        if !self.pace.running() {
            self.pace.start(TimerMode::SingleShot, PACE, || {
                with(View::flush);
            });
        }
    }
}

pub fn run(args: Vec<String>) -> Result<(), String> {
    let id = args.into_iter().next().ok_or("give the phone's ID. `pairova devices` lists them")?;
    use_light_drawing();
    let app = Viewer::new().map_err(|e| format!("can't open a window: {e}"))?;
    #[cfg(target_os = "linux")]
    let _ = slint::set_xdg_app_id("pairova");
    app.set_window_title("Pairova".into());
    app.set_message("Connecting".into());
    let w = app.as_weak();
    let client = ipc::Client::connect(move |v| {
        let _ = w.upgrade_in_event_loop(move |app| match v {
            Some(v) => on_event(&app, &v),
            None => end(&app, "Pairova stopped", "", false),
        });
    })
    .map_err(|e| e.to_string())?;
    client.send(json!({"do": "subscribe", "viewer": id}));
    let view = View {
        id,
        client,
        round: 0,
        waiting: false,
        online: false,
        codec: None,
        feed: None,
        decoding: None,
        shape: (0, 0),
        pressed: false,
        moved: None,
        scrolled: None,
        pace: Timer::default(),
        patience: Timer::default(),
        rest: Timer::default(),
    };
    V.set(Some(view));
    wire(&app);
    let r = app.run().map_err(|e| e.to_string());
    let last = V.take();
    // The daemon tells the phone to stop when we disconnect.
    if let Some(v) = last {
        if let Some(f) = &v.feed {
            f.end();
        }
        // Windows' decoder wants to be put away properly. It never waits for anything, so this is quick.
        if let Some(d) = v.decoding {
            let _ = d.join();
        }
    }
    // Let a download finish writing, and don't let another one begin.
    std::mem::forget(codec::WRITING.lock());
    r
}

/// Get the decoder ready, then ask the phone for its screen.
fn start(app: &Viewer) {
    match codec::choose(&decoder_dir()) {
        Ok(c) => with(|v| v.codec = Some(c)),
        Err(Fault::Missing) => {
            let why = if cfg!(windows) { "Windows' own video decoder isn't there or doesn't start. " } else { "" };
            say(app, "Download the video decoder?", &format!("{why}Showing a phone's screen needs OpenH264, a {} file from Cisco's server. It is downloaded once.", codec::DOWNLOAD_SIZE), false);
            return app.set_step("ask".into());
        }
        Err(Fault::Other(e)) => return say(app, "The video decoder doesn't work", &e, true),
    };
    app.set_live(false);
    app.set_again(false);
    app.set_later("".into());
    app.set_hint("".into());
    app.set_message("Asking the phone".into());
    let w = app.as_weak();
    with(|v| {
        v.waiting = true;
        v.tell("start", json!({"max": 1600, "fps": 60}));
        // Older versions don't know the question.
        v.patience.start(TimerMode::SingleShot, Duration::from_secs(8), move || {
            if let Some(a) = w.upgrade() {
                end(&a, "The phone didn't answer", "Check that it has the newest version of Pairova.", true);
            }
        });
    });
}

/// Show why there is no picture, and clean up. Does nothing when no session is running or wanted.
fn end(app: &Viewer, message: &str, hint: &str, again: bool) {
    let active = with(|v| {
        let feed = v.feed.take();
        let active = std::mem::take(&mut v.waiting) || feed.is_some();
        if active {
            v.tell("stop", Value::Null);
        }
        if let Some(f) = feed {
            f.end();
        }
        v.round += 1;
        v.patience.stop();
        v.pace.stop();
        (v.moved, v.scrolled, v.pressed) = (None, None, false);
        active
    });
    if active == Some(true) || !again {
        say(app, message, hint, again);
    }
}

/// Text in place of the picture.
fn say(app: &Viewer, message: &str, hint: &str, again: bool) {
    app.set_live(false);
    app.set_step("".into());
    app.set_message(message.into());
    app.set_hint(hint.into());
    app.set_again(again);
    app.set_later("".into());
    with(|v| v.rest.stop());
    app.set_picture(Image::default());
}

/// The phone doesn't take another request for this many seconds. Older versions don't say.
fn hold(app: &Viewer, seconds: u64) {
    if seconds == 0 || !app.get_again() {
        return;
    }
    let over = Instant::now() + Duration::from_secs(seconds.min(3600));
    let w = app.as_weak();
    let count = move || {
        let Some(a) = w.upgrade() else { return };
        let left = over.saturating_duration_since(Instant::now());
        a.set_later(later(left.as_secs_f32().ceil() as u64).into());
        if left.is_zero() {
            with(|v| v.rest.stop());
        }
    };
    count();
    with(|v| v.rest.start(TimerMode::Repeated, Duration::from_millis(250), count));
}

fn later(seconds: u64) -> String {
    match seconds {
        0 => String::new(),
        1 => "Try again in 1 second".into(),
        2..120 => format!("Try again in {seconds} seconds"),
        _ => format!("Try again in {} minutes", seconds.div_ceil(60)),
    }
}

/// Why the phone said no. Older versions only say that it did.
fn refusal(why: &str) -> (&'static str, &'static str) {
    match why {
        "" | "refused" => ("Denied", "This was refused on the phone."),
        "timeout" => ("No answer", "Nobody answered on the phone in time."),
        "wait" => ("Not yet", "The phone can't be asked again right away."),
        "busy" => ("The phone is busy", "Another computer is using it or asking to."),
        "renamed" => ("Ask again", "This computer's name changed while the phone was asking."),
        _ => ("No answer", "The phone closed the question."),
    }
}

fn not_connected(app: &Viewer) {
    end(app, "This phone isn't connected", "Check that both are on the same network and Pairova is open there.", false);
}

/// The person agreed to the download.
fn download(app: &Viewer) {
    say(app, "Downloading the video decoder", "", false);
    app.set_progress(0.0);
    app.set_step("busy".into());
    let w = app.as_weak();
    std::thread::spawn(move || {
        let r = codec::install(&decoder_dir(), |p| drop(w.upgrade_in_event_loop(move |a| a.set_progress(p))));
        let _ = w.upgrade_in_event_loop(move |app| match r {
            // Pairova stopped in the meantime, and the window says so.
            _ if app.get_step() != "busy" => {}
            Ok(()) if with(|v| v.online) == Some(true) => start(&app),
            Ok(()) => not_connected(&app),
            Err(e) => {
                say(&app, "The download failed", &e, false);
                app.set_step("failed".into());
            }
        });
    });
}

fn on_event(app: &Viewer, v: &Value) {
    let mine = |v: &Value| with(|x| v["id"] == x.id.as_str()) == Some(true);
    match v["ev"].as_str().unwrap_or("") {
        // Another window already shows this phone.
        "taken" => drop(slint::quit_event_loop()),
        "raise" => {
            app.window().set_minimized(false);
            let _ = app.show();
        }
        "state" => {
            let device = v["devices"].as_array().into_iter().flatten().find(|d| d["paired"] == true && mine(d));
            let online = device.is_some_and(|d| d["online"] == true);
            if let Some(name) = device.and_then(|d| d["name"].as_str()) {
                app.set_window_title(name.into());
            }
            let was = with(|x| std::mem::replace(&mut x.online, online)).unwrap_or(false);
            // After a session the person decides when to ask the phone again.
            // And nothing starts behind the question about the decoder.
            if app.get_again() || app.get_step() != "" {
            } else if online && !was {
                start(app);
            } else if was && !online {
                end(app, "The phone disconnected", "", true);
            } else if !online {
                not_connected(app);
            }
        }
        "app" if v["body"]["k"] == "screen" && mine(v) => {
            let b = &v["body"];
            let waiting = with(|x| x.waiting) == Some(true);
            match b["op"].as_str().unwrap_or("") {
                "asking" if waiting => {
                    with(|x| x.patience.stop());
                    app.set_message("Approve this on your phone".into());
                }
                "started" if waiting => watch(app, b["touch"] == true),
                "started" => app.set_touch(b["touch"] == true),
                "off" => end(app, "Turned off on the phone", "Turn on screen sharing in Pairova's settings on the phone.", true),
                "denied" => {
                    let (message, hint) = refusal(b["why"].as_str().unwrap_or(""));
                    end(app, message, hint, true);
                    hold(app, b["wait"].as_u64().unwrap_or(0));
                }
                "ended" => {
                    end(app, "Ended", "", true);
                    hold(app, b["wait"].as_u64().unwrap_or(0));
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// The phone said yes. Fetch the picture.
fn watch(app: &Viewer, touch: bool) {
    app.set_touch(touch);
    app.set_message("Waiting for the picture".into());
    let room = room(app);
    let w = app.as_weak();
    let Some((id, round, feed, codec)) = with(|v| {
        v.patience.stop();
        v.waiting = false;
        let w = w.clone();
        let ask = move || {
            let _ = w.upgrade_in_event_loop(|_| {
                with(|v| v.tell("key_frame", Value::Null));
            });
        };
        let feed = Arc::new(Feed::new(room, ask));
        v.feed = Some(feed.clone());
        Some((v.id.clone(), v.round, feed, v.codec.take()?))
    })
    .flatten() else {
        return;
    };
    let (f, w2) = (feed.clone(), w.clone());
    std::thread::spawn(move || {
        let why = match ipc::screen(&id) {
            Ok(s) => {
                let _ = f.read(s);
                "The connection to the phone was closed.".to_string()
            }
            Err(e) => e.to_string(),
        };
        f.end();
        let _ = w2.upgrade_in_event_loop(move |app| {
            if with(|v| v.round) == Some(round) {
                match app.get_live() {
                    true => end(&app, "Ended", "", true),
                    false => end(&app, "Couldn't get the picture", &why, true),
                }
            }
        });
    });
    let decoding = std::thread::spawn(move || {
        let r = feed.decode(codec, || {
            let _ = w.upgrade_in_event_loop(move |app| show(&app, round));
        });
        if let Err(e) = r {
            let _ = w.upgrade_in_event_loop(move |app| end(&app, "Can't play the video", &e, true));
        }
    });
    with(|v| v.decoding = Some(decoding));
}

/// Put the newest picture in the window.
fn show(app: &Viewer, round: u32) {
    let shot = with(|v| v.feed.as_ref().filter(|_| v.round == round).and_then(|f| f.ready.lock().unwrap().take())).flatten();
    let Some(shot) = shot else { return };
    let (w, h) = (shot.pixels.width(), shot.pixels.height());
    let turned = with(|v| std::mem::replace(&mut v.shape, shot.from) != shot.from) == Some(true);
    let scale = app.window().scale_factor();
    app.set_picture(Image::from_rgb8(shot.pixels));
    app.set_pic_width(w as f32 / scale);
    app.set_pic_height(h as f32 / scale);
    app.set_live(true);
    if turned {
        reshape(app, shot.from);
    }
}

/// Make the window fit the picture, which stays about as large as it was.
fn reshape(app: &Viewer, (w, h): (usize, usize)) {
    let win = app.window();
    if win.is_maximized() || win.is_fullscreen() {
        return;
    }
    let (aw, ah) = (app.get_area_width(), app.get_area_height());
    let all = win.size().to_logical(win.scale_factor());
    let long = aw.max(ah);
    let k = long / w.max(h) as f32;
    // Not every desktop keeps to the smallest size from screen.slint, and then the buttons don't fit.
    win.set_size(LogicalSize::new((w as f32 * k + all.width - aw).max(312.0), (h as f32 * k + all.height - ah).max(240.0)));
}

fn room(app: &Viewer) -> (u32, u32) {
    let s = app.window().scale_factor();
    ((app.get_area_width() * s) as u32, (app.get_area_height() * s) as u32)
}

fn wire(app: &Viewer) {
    let on = |f: fn(&Viewer)| {
        let w: Weak<Viewer> = app.as_weak();
        move || {
            if let Some(a) = w.upgrade() {
                f(&a);
            }
        }
    };
    app.on_resized(on(|a| {
        let r = room(a);
        with(|v| v.feed.as_ref().map(|f| f.room(r)));
    }));
    app.on_stop(|| drop(slint::quit_event_loop()));
    app.set_credit(codec::CREDIT.into());
    app.on_download(on(download));
    app.on_retry(on(|a| {
        if with(|v| v.online) == Some(true) {
            start(a);
        }
    }));
    // Rust keeps the phone from getting anything it would only throw away.
    let w = app.as_weak();
    let ready = Rc::new(move || w.upgrade().is_some_and(|a| a.get_live() && a.get_touch()));
    let ok = ready.clone();
    app.on_pointer(move |what, x, y| {
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        with(|v| match what.as_str() {
            "down" if ok() => {
                v.flush();
                v.pressed = true;
                v.tell("touch", json!({"a": "down", "x": x, "y": y}));
            }
            "move" if v.pressed => {
                v.moved = Some((x, y));
                v.flush_soon();
            }
            "up" if v.pressed => {
                v.flush();
                v.pressed = false;
                v.tell("touch", json!({"a": "up", "x": x, "y": y}));
            }
            _ => {}
        });
    });
    let ok = ready.clone();
    app.on_wheel(move |x, y, dx, dy| {
        if ok() {
            with(|v| {
                let (_, _, ox, oy) = v.scrolled.unwrap_or_default();
                // Slint counts 60 for a notch.
                v.scrolled = Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), ox + dx / 60.0, oy + dy / 60.0));
                v.flush_soon();
            });
        }
    });
    let ok = ready.clone();
    app.on_key(move |k| {
        if ok() {
            with(|v| {
                v.flush();
                v.tell("key", json!({"key": k.as_str()}));
            });
        }
    });
    app.on_typed(move |e| {
        let m = &e.modifiers;
        // Shortcuts belong to this computer. Right Alt types letters on many keyboards and comes as both.
        if !ready() || m.meta || m.control != m.alt {
            return false;
        }
        with(View::flush);
        match key(&e.text) {
            Some(Typed::Key(k)) => with(|v| v.tell("key", json!({"key": k}))),
            Some(Typed::Text) => with(|v| v.tell("text", json!({"text": e.text.as_str()}))),
            None => return false,
        };
        true
    });
}

#[derive(Debug, PartialEq)]
enum Typed {
    Key(&'static str),
    Text,
}

fn key(text: &str) -> Option<Typed> {
    let c = text.chars().next()?;
    let special = [
        (Key::Escape, "back"),
        (Key::Return, "enter"),
        (Key::Backspace, "backspace"),
        (Key::Delete, "delete"),
        (Key::LeftArrow, "left"),
        (Key::RightArrow, "right"),
        (Key::UpArrow, "up"),
        (Key::DownArrow, "down"),
    ];
    if let Some((_, k)) = special.into_iter().find(|(k, _)| c == char::from(*k)) {
        return Some(Typed::Key(k));
    }
    // Slint gives the other keys control characters or private ones.
    let plain = text.chars().count() <= 1000 && text.chars().all(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c));
    plain.then_some(Typed::Text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_shape() {
        assert_eq!(fit((1080, 2400), (450, 1000)), (450, 1000));
        assert_eq!(fit((1080, 2400), (1000, 1000)), (450, 1000));
        assert_eq!(fit((2400, 1080), (1000, 1000)), (1000, 450));
        assert_eq!(fit((4096, 2), (10, 10)), (10, 1));
        assert_eq!(fit((0, 0), (10, 10)), (0, 0));
        assert_eq!(fit((10, 10), (0, 10)), (0, 0));
    }

    #[test]
    fn keys_for_the_phone() {
        assert_eq!(key("ä"), Some(Typed::Text));
        assert_eq!(key(" "), Some(Typed::Text));
        assert_eq!(key(&slint::SharedString::from(Key::Escape)), Some(Typed::Key("back")));
        assert_eq!(key(&slint::SharedString::from(Key::Return)), Some(Typed::Key("enter")));
        for k in [Key::Tab, Key::F5, Key::Shift, Key::Home, Key::CapsLock] {
            assert_eq!(key(&slint::SharedString::from(k)), None);
        }
        assert_eq!(key(""), None);
    }

    #[test]
    fn says_when_to_try_again() {
        assert_eq!(later(0), "");
        assert_eq!(later(1), "Try again in 1 second");
        assert_eq!(later(30), "Try again in 30 seconds");
        assert_eq!(later(120), "Try again in 2 minutes");
        assert_eq!(later(541), "Try again in 10 minutes");
        // A phone with an older version gives no reason.
        assert_eq!(refusal("").0, "Denied");
        assert_ne!(refusal("wait").0, "Denied");
    }

    /// A late start and a gap both have to wait for a key frame, and ask for one.
    #[test]
    fn falling_behind_asks_for_a_key_frame_once() {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        let f = Feed::new((10, 10), move || {
            n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        let asked = || asked.load(std::sync::atomic::Ordering::Relaxed);
        f.push(false, vec![1]);
        f.push(false, vec![1]);
        assert_eq!((f.work().queue.len(), asked()), (0, 1));
        f.push(true, vec![2]);
        f.work().asked = None;
        for _ in 1..BEHIND {
            f.push(false, vec![3]);
        }
        assert_eq!((f.work().queue.len(), asked()), (BEHIND, 1));
        f.push(false, vec![4]);
        assert_eq!((f.work().queue.len(), asked()), (0, 2));
        f.push(true, vec![5]);
        f.push(true, vec![6]);
        assert_eq!(f.work().queue, [(true, vec![6])]);
    }

    #[test]
    fn packets_are_checked_before_use() {
        let f = Feed::new((10, 10), || ());
        let packet = |kind: u8, key: u8, len: u32| [&[kind, key, 0, 0][..], &len.to_be_bytes(), &[0; 4]].concat();
        let read = |b: Vec<u8>| f.read(&b[..]).unwrap_err().kind();
        // Size, an unknown kind, then a picture.
        let good = [packet(1, 0, 4), vec![0; 4], packet(77, 0, 2), vec![0; 2], packet(2, 1, 3), vec![7; 3]].concat();
        assert_eq!(read(good), io::ErrorKind::UnexpectedEof);
        assert_eq!(f.work().queue, [(true, vec![7; 3])]);
        assert_eq!(read(packet(2, 1, (4 << 20) + 1)), io::ErrorKind::InvalidData);
        assert_eq!(read([packet(2, 1, 100), vec![0; 99]].concat()), io::ErrorKind::UnexpectedEof);
        assert_eq!(f.work().queue.len(), 1);
    }
}
