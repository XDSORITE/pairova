//! Turns a phone's H.264 into pixels for the window. Everything that comes in here was made by another
//! device, so nothing it claims is used before it has been checked.

pub mod codec;

use codec::Codec;
use openh264::{decoder, formats::YUVSource};

/// Longer sides than any phone sends.
const MAX_SIDE: usize = 4096;

/// How the brightness and colour values of a video map to red, green and blue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    /// BT.709 instead of BT.601.
    hd: bool,
    full: bool,
}

/// The last decoded picture: full brightness, colour at half the size.
#[derive(Default)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    planes: [Vec<u8>; 3],
}

pub struct Decoder {
    inner: decoder::Decoder,
    pub colors: Colors,
}

#[derive(Debug)]
pub struct Broken;

impl Decoder {
    pub fn new(codec: Codec) -> Result<Self, String> {
        let inner = decoder::Decoder::with_api_config(codec.0, decoder::DecoderConfig::new()).map_err(|e| e.to_string())?;
        Ok(Self { inner, colors: Colors { hd: false, full: false } })
    }

    /// Decode one packet into `to`. Returns whether there is a new picture. After an error only a key frame helps.
    pub fn decode(&mut self, data: &[u8], key: bool, to: &mut Picture) -> Result<bool, Broken> {
        if key {
            self.colors = colors(data).unwrap_or(Colors { hd: false, full: false });
        }
        let Some(p) = self.inner.decode(data).map_err(|_| Broken)? else { return Ok(false) };
        let (w, h) = p.dimensions();
        let (sy, su, sv) = p.strides();
        if !(2..=MAX_SIDE).contains(&w) || !(2..=MAX_SIDE).contains(&h) {
            return Err(Broken);
        }
        for (plane, src, stride, w, h) in [(0, p.y(), sy, w, h), (1, p.u(), su, w / 2, h / 2), (2, p.v(), sv, w / 2, h / 2)] {
            if stride < w || src.len() < stride * (h - 1) + w {
                return Err(Broken);
            }
            let out = &mut to.planes[plane];
            out.clear();
            for row in src.chunks(stride).take(h) {
                out.extend_from_slice(&row[..w]);
            }
        }
        (to.w, to.h) = (w, h);
        Ok(true)
    }
}

/// For each output position, where to start reading and how much of each input to take. Shares add up to 256.
struct Axis {
    taps: usize,
    at: Vec<usize>,
    share: Vec<u16>,
}

impl Axis {
    /// Averages when shrinking, blends neighbours when growing.
    fn new(from: usize, to: usize) -> Self {
        let step = from as f32 / to as f32;
        let taps = (step.ceil() as usize + 1).min(from);
        let (mut at, mut share) = (Vec::with_capacity(to), Vec::with_capacity(to * taps));
        for i in 0..to {
            let mid = (i as f32 + 0.5) * step - 0.5;
            let (start, end) = if step > 1.0 { (i as f32 * step, (i as f32 + 1.0) * step) } else { (mid.max(0.0), 0.0) };
            let first = (start as usize).min(from - taps);
            let part = |k: f32| if step > 1.0 { end.min(k + 1.0) - start.max(k) } else { 1.0 - (k - mid).abs() };
            let raw: Vec<f32> = (first..first + taps).map(|k| part(k as f32).max(0.0)).collect();
            let sum: f32 = raw.iter().sum::<f32>().max(1e-6);
            let mut s: Vec<u16> = raw.iter().map(|r| (r / sum * 256.0) as u16).collect();
            // Rounding always loses a little. The biggest share hides it best.
            let lost = 256 - s.iter().sum::<u16>();
            if let Some(m) = s.iter_mut().max() {
                *m += lost;
            }
            at.push(first);
            share.extend(s);
        }
        Self { taps, at, share }
    }
}

/// Resizes pictures and converts them to RGB. Keeps its tables while the sizes stay the same.
#[derive(Default)]
pub struct Painter {
    size: [usize; 4],
    axes: Option<[Axis; 4]>,
    sums: Vec<u16>,
    lines: [Vec<u8>; 3],
}

impl Painter {
    /// `out` holds `w * h` pixels.
    pub fn paint(&mut self, p: &Picture, c: Colors, w: usize, h: usize, out: &mut [[u8; 3]]) {
        if p.w == 0 || w == 0 || h == 0 || out.len() != w * h {
            return;
        }
        let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
        let size = [p.w, p.h, w, h];
        if self.size != size || self.axes.is_none() {
            self.axes = Some([Axis::new(p.w, w), Axis::new(p.h, h), Axis::new(p.w / 2, hw), Axis::new(p.h / 2, hh)]);
            self.size = size;
        }
        let Self { axes: Some([x, y, cx, cy]), sums, lines: [ly, lu, lv], .. } = self else { return };
        let k = Factors::new(c);
        for (row, line) in out.chunks_exact_mut(w).enumerate() {
            resize(&p.planes[0], p.w, x, y, row, sums, ly);
            if row % 2 == 0 {
                resize(&p.planes[1], p.w / 2, cx, cy, row / 2, sums, lu);
                resize(&p.planes[2], p.w / 2, cx, cy, row / 2, sums, lv);
            }
            for (((px, y), u), v) in line.chunks_mut(2).zip(ly.chunks(2)).zip(lu.iter()).zip(lv.iter()) {
                let (u, v) = (*u as i32 - 128, *v as i32 - 128);
                let (r, g, b) = (k.rv * v, k.gu * u + k.gv * v, k.bu * u);
                for (px, y) in px.iter_mut().zip(y) {
                    let y = (*y as i32 - k.black) * k.y + (1 << 15);
                    *px = [y + r, y - g, y + b].map(|c| (c >> 16).clamp(0, 255) as u8);
                }
            }
        }
    }
}

/// One output line of one plane.
fn resize(src: &[u8], w: usize, x: &Axis, y: &Axis, row: usize, sums: &mut Vec<u16>, out: &mut Vec<u8>) {
    sums.clear();
    sums.resize(w, 0);
    let shares = &y.share[row * y.taps..][..y.taps];
    for (line, share) in src[y.at[row] * w..].chunks_exact(w).zip(shares).filter(|(_, s)| **s > 0) {
        for (s, v) in sums.iter_mut().zip(line) {
            *s += *v as u16 * share;
        }
    }
    out.clear();
    // Knowing the count beforehand makes this much faster, and these are all the usual ones.
    match x.taps {
        2 => across::<2>(sums, x, out),
        3 => across::<3>(sums, x, out),
        4 => across::<4>(sums, x, out),
        _ => out.extend(x.at.iter().zip(x.share.chunks_exact(x.taps)).map(|(at, shares)| mix(&sums[*at..*at + x.taps], shares))),
    }
}

fn across<const N: usize>(sums: &[u16], x: &Axis, out: &mut Vec<u8>) {
    out.extend(x.at.iter().zip(x.share.as_chunks::<N>().0).map(|(at, shares)| {
        let line: &[u16; N] = sums[*at..*at + N].try_into().expect("N long");
        mix(line, shares)
    }));
}

#[inline(always)]
fn mix(line: &[u16], shares: &[u16]) -> u8 {
    let v: u32 = line.iter().zip(shares).map(|(v, s)| *v as u32 * *s as u32).sum();
    (v >> 16) as u8
}

/// 16.16 fixed point.
struct Factors {
    black: i32,
    y: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

impl Factors {
    fn new(c: Colors) -> Self {
        let (kr, kb) = if c.hd { (0.2126, 0.0722) } else { (0.299, 0.114) };
        let kg = 1.0 - kr - kb;
        let (y, uv, black) = if c.full { (1.0, 1.0, 0) } else { (255.0 / 219.0, 255.0 / 224.0, 16) };
        let f = |v: f64| (v * 65536.0).round() as i32;
        let (r, b) = (2.0 * (1.0 - kr) * uv, 2.0 * (1.0 - kb) * uv);
        Self { black, y: f(y), rv: f(r), gu: f(b * kb / kg), gv: f(r * kr / kg), bu: f(b) }
    }
}

/// The colour rules written in the stream's header, if there are any. The decoder reads them but doesn't tell.
fn colors(packet: &[u8]) -> Option<Colors> {
    let at = packet.windows(4).position(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 7)? + 4;
    // Drop the filler that keeps start codes out of the data.
    let mut sps = Vec::with_capacity(128);
    for b in packet[at..].iter().take(256) {
        if !(*b == 3 && sps.ends_with(&[0, 0])) {
            sps.push(*b);
        }
    }
    let mut b = Bits(&sps, 0);
    let profile = b.take(8)?;
    b.take(16)?;
    b.exp()?;
    if !matches!(profile, 66 | 77 | 88) {
        if b.exp()? == 3 {
            b.take(1)?;
        }
        b.exp()?;
        b.exp()?;
        b.take(1)?;
        if b.take(1)? == 1 {
            return None; // scaling lists, which no phone sends
        }
    }
    b.exp()?;
    match b.exp()? {
        0 => drop(b.exp()?),
        1 => {
            b.take(1)?;
            b.exp()?;
            b.exp()?;
            for _ in 0..b.exp()?.min(255) {
                b.exp()?;
            }
        }
        _ => {}
    }
    b.exp()?;
    b.take(1)?;
    b.exp()?;
    b.exp()?;
    if b.take(1)? == 0 {
        b.take(1)?;
    }
    b.take(1)?;
    if b.take(1)? == 1 {
        for _ in 0..4 {
            b.exp()?;
        }
    }
    if b.take(1)? == 0 {
        return None;
    }
    if b.take(1)? == 1 && b.take(8)? == 255 {
        b.take(32)?;
    }
    if b.take(1)? == 1 {
        b.take(1)?;
    }
    if b.take(1)? == 0 {
        return None;
    }
    b.take(3)?;
    let full = b.take(1)? == 1;
    let hd = b.take(1)? == 1 && {
        b.take(16)?;
        b.take(8)? == 1
    };
    Some(Colors { hd, full })
}

struct Bits<'a>(&'a [u8], usize);

impl Bits<'_> {
    fn take(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let bit = self.0.get(self.1 / 8)? >> (7 - self.1 % 8) & 1;
            v = v << 1 | bit as u32;
            self.1 += 1;
        }
        Some(v)
    }
    fn exp(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.take(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.take(zeros)?)
    }
}
