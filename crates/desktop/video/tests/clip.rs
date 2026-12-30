//! Decodes a clip made on the spot, the way a phone would send it. Needs the internet: this is the only test of
//! the real download, so it has to fail without it. On Windows everything runs with its own decoder too, and fails if
//! there is none.

use openh264::{
    encoder::{BitRate, Encoder, EncoderConfig, FrameType, VuiConfig},
    formats::YUVBuffer,
    OpenH264API,
};
use pairova_video::{codec, Decoder, Painter, Picture};
use std::{
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// Cisco's library, downloaded once for all tests.
fn library() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("decoder");
        codec::remove(&dir).unwrap();
        assert!(!codec::installed(&dir));
        assert_eq!(codec::load(&dir).err(), Some(codec::Fault::Missing));
        let mut last = 0.0;
        codec::install(&dir, |p| last = p).expect("the download from Cisco works");
        assert_eq!(last, 1.0);
        assert!(codec::installed(&dir));
        dir
    });
    dir.clone()
}

fn cisco() -> Decoder {
    Decoder::new(codec::load(&library()).unwrap()).unwrap()
}

#[cfg(windows)]
fn system() -> Decoder {
    Decoder::new(codec::system().expect("this Windows has a video decoder")).unwrap()
}

/// All that this system can use.
const DECODERS: &[fn() -> Decoder] = &[
    cisco,
    #[cfg(windows)]
    system,
];

/// Dark on the left, light on the right, with one colour everywhere.
fn frame(w: usize, h: usize, light: u8) -> YUVBuffer {
    let y = (0..w * h).map(|i| if i % w < w / 2 { 40 } else { light });
    let c = vec![90u8; w * h / 4].into_iter().chain(vec![170u8; w * h / 4]);
    YUVBuffer::from_vec(y.chain(c).collect(), w, h)
}

fn encoder(hd: bool) -> Encoder {
    let vui = if hd { VuiConfig::bt709() } else { VuiConfig::bt601() };
    Encoder::with_api_config(OpenH264API::from_blob_path(codec::path(&library())).unwrap(), EncoderConfig::new().vui(vui).bitrate(BitRate::from_bps(8_000_000)).skip_frames(false)).unwrap()
}

/// Something to look at that moves, with enough detail that every kind of block gets used.
fn busy(w: usize, h: usize, n: usize) -> YUVBuffer {
    let y = (0..w * h).map(|i| {
        let (x, y) = (i % w, i / w + n * 8);
        (if (x / 24 + y / 40) % 3 == 0 { x * y / 16 } else { 60 + y / 40 % 5 * 30 }) as u8
    });
    let c = (0..w / 2 * (h / 2) * 2).map(|i| (100 + (i % (w / 2) / 8 + (i / (w / 2) + n * 4) / 8) % 60) as u8);
    YUVBuffer::from_vec(y.chain(c).collect(), w, h)
}

#[test]
fn a_clip_becomes_pixels() {
    for make in DECODERS {
        let mut enc = encoder(true);
        let (mut dec, mut pic, mut painter) = (make(), Picture::default(), Painter::default());
        for i in 0..6u8 {
            // The phone turns on its side halfway.
            let (w, h) = if i < 3 { (96, 208) } else { (208, 96) };
            let bits = enc.encode(&frame(w, h, 200 + i)).unwrap();
            let key = matches!(bits.frame_type(), FrameType::IDR);
            assert_eq!(key, i % 3 == 0);
            assert!(dec.decode(&bits.to_vec(), key, &mut pic).unwrap(), "every packet gives a picture at once");
            assert_eq!((pic.w, pic.h), (w, h));
            for (w, h) in [(w, h), (31, 67), (w * 2 + 1, h * 2 + 1), (1, 1)] {
                let mut out = vec![[0u8; 3]; w * h];
                painter.paint(&pic, dec.colors, w, h, &mut out);
                if w > 1 {
                    // By hand from BT.709: 1.164 * (y - 16) + 1.793 * 42, and so on.
                    let near = |p: [u8; 3], want: [i32; 3]| p.iter().zip(want).all(|(a, b)| (*a as i32 - b).abs() <= 6);
                    assert!(near(out[0], [103, 16, 0]), "{:?}", out[0]);
                    assert!(near(out[w * h - 1], [255, 203 + i as i32, 134 + i as i32]), "{:?}", out[w * h - 1]);
                }
            }
        }
    }
}

/// H.264 leaves no room for taste, so every decoder has to give exactly the same pictures at the same moment.
#[test]
fn all_decoders_agree() {
    let mut enc = encoder(true);
    let mut all: Vec<_> = DECODERS.iter().map(|make| (make(), Picture::default())).collect();
    // With and without parts that have to be cut off, turning, and as large as phones send.
    for (w, h) in [(96, 208), (98, 206), (206, 98), (738, 1600), (1600, 738), (1080, 1920)] {
        for n in 0..8 {
            let bits = enc.encode(&busy(w, h, n)).unwrap();
            let key = matches!(bits.frame_type(), FrameType::IDR);
            assert_eq!(key, n == 0);
            for (dec, pic) in &mut all {
                assert!(dec.decode(&bits.to_vec(), key, pic).unwrap(), "a picture at once: {w}x{h}, {n}");
                assert_eq!((pic.w, pic.h), (w, h));
            }
            for (i, (dec, pic)) in all.iter().enumerate() {
                assert!(*pic == all[0].1, "decoder {i} differs: {w}x{h}, {n}");
                assert_eq!(dec.colors, all[0].0.colors);
            }
        }
    }
}

/// Windows' decoder needs nothing. Without it there is the question about Cisco's.
#[test]
fn the_right_decoder_is_chosen() {
    let empty = library().join("empty");
    if cfg!(windows) {
        assert!(!codec::needed());
        assert!(codec::choose(&empty).is_ok());
    }
    std::env::set_var("PAIROVA_DECODER", "cisco");
    assert!(codec::needed());
    assert_eq!(codec::choose(&empty).err(), Some(codec::Fault::Missing));
    assert!(matches!(codec::choose(&library()), Ok(codec::Codec::Cisco(_))));
}

#[test]
fn damaged_packets_do_no_harm() {
    for make in DECODERS {
        damage(*make);
    }
}

fn damage(decoder: fn() -> Decoder) {
    let mut enc = encoder(false);
    let packets: Vec<Vec<u8>> = (0..4).map(|i| enc.encode(&frame(160, 320, 150 + i * 20)).unwrap().to_vec()).collect();
    let mut x = 1u64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as usize
    };
    for _ in 0..300 {
        let (mut dec, mut pic) = (decoder(), Picture::default());
        for (i, p) in packets.iter().enumerate() {
            let mut p = p.clone();
            for _ in 0..next() % 4 {
                let at = next() % p.len();
                p[at] ^= next() as u8;
            }
            p.truncate(p.len() - next() % 8);
            let _ = dec.decode(&p, i == 0, &mut pic);
            Painter::default().paint(&pic, dec.colors, 50, 90, &mut vec![[0; 3]; 50 * 90]);
        }
    }
    let mut dec = decoder();
    for junk in [&b""[..], &[0, 0, 1, 0x67], &[0, 0, 1, 0x67, 66, 0, 0, 0], &[0xff; 4000]] {
        assert!(!dec.decode(junk, true, &mut Picture::default()).unwrap_or(false));
    }
    // A key frame makes everything good again.
    let (mut pic, mut want) = (Picture::default(), Picture::default());
    let _ = dec.decode(&packets[0][..packets[0].len() / 2], true, &mut pic);
    let _ = dec.decode(&packets[2], false, &mut pic);
    assert!(dec.decode(&packets[0], true, &mut pic).unwrap());
    assert!(cisco().decode(&packets[0], true, &mut want).unwrap());
    assert!(pic == want);
}

/// For people: `cargo test -p pairova-video --test clip measure_cisco -- --ignored --nocapture`, one at a time.
fn measure(name: &str, make: fn() -> Decoder) {
    let mut enc = encoder(true);
    let packets: Vec<Vec<u8>> = (0..300).map(|n| enc.encode(&busy(720, 1600, n)).unwrap().to_vec()).collect();
    drop(enc);
    let before = memory();
    let began = Instant::now();
    let (mut dec, mut pic) = (make(), Picture::default());
    let ready = began.elapsed();
    let mut late = 0;
    let mut times: Vec<Duration> = Vec::new();
    for (i, p) in packets.iter().enumerate() {
        let t = Instant::now();
        late += !dec.decode(p, i == 0, &mut pic).unwrap() as usize;
        times.push(t.elapsed());
    }
    let more = memory() - before;
    let first = times[0];
    times.sort();
    let size = packets.iter().map(Vec::len).sum::<usize>() / packets.len();
    println!("{name}: ready in {ready:.1?}, first {first:.1?}, middle {:.2?}, slowest {:.1?}, {late} frames late, {more:.1} MB more, {size} bytes a frame", times[150], times[299]);
}

/// In MB, what this process has for itself.
fn memory() -> f64 {
    if cfg!(windows) {
        let ask = format!("(Get-Process -Id {}).PrivateMemorySize64", std::process::id());
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &ask]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap() / 1e6
    } else {
        let all = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
        let line = all.lines().find_map(|l| l.strip_prefix("Private_Dirty:")).unwrap();
        line.trim().trim_end_matches(" kB").parse::<f64>().unwrap() / 1e3
    }
}

#[test]
#[ignore]
fn measure_cisco() {
    measure("Cisco", cisco);
}

#[cfg(windows)]
#[test]
#[ignore]
fn measure_system() {
    measure("Windows", system);
}
