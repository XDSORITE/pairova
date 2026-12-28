//! Length-prefixed JSON frames.

use serde::{de::DeserializeOwned, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Strangers get very little room; paired devices may send large clipboards.
pub const MAX_UNPAIRED: usize = 16 * 1024;
pub const MAX_PAIRED: usize = 8 * 1024 * 1024;

pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut buf = vec![0u8; 4];
    serde_json::to_writer(&mut buf, msg).expect("messages always serialise");
    let len = (buf.len() - 4) as u32;
    buf[..4].copy_from_slice(&len.to_be_bytes());
    buf
}

pub async fn write<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    w.write_all(&encode(msg)).await?;
    w.flush().await
}

pub async fn read<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, max: usize) -> io::Result<T> {
    read_limited(r, || max).await
}

/// `max` is asked once the size is known, because trust can change while waiting.
pub async fn read_limited<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, max: impl Fn() -> usize) -> io::Result<T> {
    let len = r.read_u32().await? as usize;
    if len > max() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
