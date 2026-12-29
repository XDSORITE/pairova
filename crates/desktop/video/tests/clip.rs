//! Decodes a clip made on the spot, the way a phone would send it. Needs the internet: this is the only test of
//! the real download, so it has to fail without it.

use openh264::{
    encoder::{Encoder, EncoderConfig, FrameType, VuiConfig},
    formats::YUVBuffer,
    OpenH264API,
};
use pairova_video::{codec, Decoder, Painter, Picture};
use std::{path::PathBuf, sync::OnceLock};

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

fn decoder() -> Decoder {
    Decoder::new(codec::load(&library()).unwrap()).unwrap()
}

/// Dark on the left, light on the right, with one colour everywhere.
fn frame(w: usize, h: usize, light: u8) -> YUVBuffer {
    let y = (0..w * h).map(|i| if i % w < w / 2 { 40 } else { light });
    let c = vec![90u8; w * h / 4].into_iter().chain(vec![170u8; w * h / 4]);
    YUVBuffer::from_vec(y.chain(c).collect(), w, h)
}

fn encoder(hd: bool) -> Encoder {
    let vui = if hd { VuiConfig::bt709() } else { VuiConfig::bt601() };
    Encoder::with_api_config(OpenH264API::from_blob_path(codec::path(&library())).unwrap(), EncoderConfig::new().vui(vui)).unwrap()
}

#[test]
fn a_clip_becomes_pixels() {
    let mut enc = encoder(true);
    let (mut dec, mut pic, mut painter) = (decoder(), Picture::default(), Painter::default());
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

#[test]
fn damaged_packets_do_no_harm() {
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
}
