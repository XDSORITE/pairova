//! This device's certificate, and the maths behind pairing codes.

use ring::{digest, hkdf, hmac, rand::SecureRandom};
use std::{fs, io, path::Path};

/// Domain separation tag. Both devices must use the same value or pairing codes will not match.
const DOMAIN: [u8; 16] = [
    0xbe, 0x9e, 0xda, 0x46, 0x97, 0xbc, 0xf3, 0x11, 0x64, 0xd8, 0x69, 0xe2, 0xb9, 0x08, 0x7a, 0xb9,
];

pub struct Identity {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
    /// SHA-256 of the certificate, in hex.
    pub fp: String,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> io::Result<Self> {
        let (cp, kp) = (dir.join("device.crt"), dir.join("device.key"));
        let (cert, key) = match (fs::read(&cp), fs::read(&kp)) {
            (Ok(c), Ok(k)) if !c.is_empty() && !k.is_empty() => (c, k),
            _ => {
                let made = rcgen::generate_simple_self_signed(vec!["pairova.local".into()])
                    .map_err(io::Error::other)?;
                let (c, k) = (made.cert.der().to_vec(), made.signing_key.serialize_der());
                write_private(&kp, &k)?;
                write_private(&cp, &c)?;
                (c, k)
            }
        };
        let fp = fingerprint(&cert);
        Ok(Self { cert, key, fp })
    }

    pub fn id(&self) -> &str {
        id_of(&self.fp)
    }
}

/// Write a file only its owner can read, replacing the old one in a single step.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)
}

pub fn fingerprint(cert: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, cert).as_ref())
}

pub fn id_of(fp: &str) -> &str {
    &fp[..32]
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("system random source");
    b
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn commit(nonce: &str) -> String {
    hex(digest::digest(&digest::SHA256, nonce.as_bytes()).as_ref())
}

/// The six digits both screens show. `a` started the pairing, `b` answered.
///
/// `a` commits to its nonce before seeing `b`'s, so someone in the middle gets one blind
/// guess at the code instead of being able to search for a match.
pub fn pair_code(fp_a: &str, fp_b: &str, nonce_a: &str, nonce_b: &str, exporter: &[u8]) -> String {
    let mut m = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, &DOMAIN));
    for part in [fp_a.as_bytes(), fp_b.as_bytes(), nonce_a.as_bytes(), nonce_b.as_bytes(), exporter] {
        m.update(&(part.len() as u32).to_be_bytes());
        m.update(part);
    }
    let t = m.sign();
    let n = u64::from_be_bytes(t.as_ref()[..8].try_into().unwrap()) % 1_000_000;
    format!("{n:06}")
}

/// Wi-Fi Direct network name and password shared by two paired devices.
pub fn direct_credentials(secret: &str) -> (String, String) {
    struct Len(usize);
    impl hkdf::KeyType for Len {
        fn len(&self) -> usize {
            self.0
        }
    }
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &DOMAIN).extract(secret.as_bytes());
    let mut out = [0u8; 20];
    prk.expand(&[b"wifi-direct"], Len(20)).and_then(|o| o.fill(&mut out)).expect("20 bytes is a valid length");
    (format!("DIRECT-PV-{}", hex(&out[..4])), hex(&out[4..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_depends_on_every_input() {
        let base = pair_code("a", "b", "n1", "n2", b"x");
        assert_eq!(base.len(), 6);
        assert_eq!(base, pair_code("a", "b", "n1", "n2", b"x"));
        for other in [
            pair_code("z", "b", "n1", "n2", b"x"),
            pair_code("a", "z", "n1", "n2", b"x"),
            pair_code("a", "b", "zz", "n2", b"x"),
            pair_code("a", "b", "n1", "zz", b"x"),
            pair_code("a", "b", "n1", "n2", b"z"),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn identity_survives_restart() {
        let d = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(d.path()).unwrap();
        let b = Identity::load_or_create(d.path()).unwrap();
        assert_eq!(a.fp, b.fp);
    }

    #[test]
    fn direct_credentials_fit_wpa2() {
        let (s, p) = direct_credentials("secret");
        assert!(s.starts_with("DIRECT-") && s.len() <= 32);
        assert!((8..=63).contains(&p.len()));
    }
}
