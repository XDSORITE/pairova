//! Moving file contents over a data connection.
//!
//! The sender announces files in batches, the receiver answers with how much of each it already
//! has, and the missing bytes follow back to back. That makes resuming the normal case.

use crate::{
    files::{self, Item, Sink, CHUNK},
    frame,
    tls::Stream,
    wire::{Batch, Reply},
};
use std::{
    io,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc as std_mpsc, Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
    task::spawn_blocking,
    time::timeout,
};

const BATCH: usize = 256;
const QUEUE: usize = 4;
const STALL: Duration = Duration::from_secs(30);

pub enum Fail {
    /// The connection broke. Worth another try.
    Net(String),
    /// Trying again will not help.
    Final(String),
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Fail::Net(e.to_string())
    }
}

async fn patient<T>(f: impl std::future::Future<Output = io::Result<T>>) -> Result<T, Fail> {
    timeout(STALL, f).await.map_err(|_| Fail::Net("The other device stopped responding".into()))?.map_err(Fail::from)
}

pub async fn send(mut stream: Stream, items: Arc<Vec<Item>>, done: Arc<AtomicU64>) -> Result<(), Fail> {
    crate::tls::for_files(&mut stream);
    let (mut rd, mut wr) = tokio::io::split(stream);
    done.store(0, Relaxed);
    let mut start = 0;
    loop {
        let end = (start + BATCH).min(items.len());
        let last = end == items.len();
        let batch = Batch { files: items[start..end].iter().map(|i| i.entry.clone()).collect(), last };
        patient(frame::write(&mut wr, &batch)).await?;
        let r: Reply = patient(frame::read(&mut rd, frame::MAX_PAIRED)).await?;
        if !r.err.is_empty() {
            return Err(Fail::Final(r.err));
        }
        if r.have.len() != end - start {
            return Err(Fail::Final("The other device sent an invalid reply".into()));
        }
        done.fetch_add(r.have.iter().zip(&items[start..end]).map(|(h, i)| (*h).min(i.entry.s)).sum(), Relaxed);

        let (tx, mut rx) = mpsc::channel(QUEUE);
        let (spare_tx, spare_rx) = std_mpsc::channel();
        let (src, have) = (items.clone(), r.have);
        spawn_blocking(move || files::read_batch(&src[start..end], &have, &tx, &spare_rx));
        {
            // The receiver only speaks up mid-batch when something is wrong, such as a full disk.
            let early = frame::read::<_, Reply>(&mut rd, frame::MAX_UNPAIRED);
            tokio::pin!(early);
            while let Some(chunk) = rx.recv().await {
                let chunk = chunk.map_err(Fail::Final)?;
                tokio::select! {
                    biased;
                    r = &mut early => return Err(match r {
                        Ok(r) if !r.err.is_empty() => Fail::Final(r.err),
                        _ => Fail::Net("The connection was lost".into()),
                    }),
                    w = patient(wr.write_all(&chunk)) => w?,
                }
                done.fetch_add(chunk.len() as u64, Relaxed);
                let _ = spare_tx.send(chunk);
            }
        }
        patient(wr.flush()).await?;
        start = end;
        if last {
            break;
        }
    }
    let r: Reply = patient(frame::read(&mut rd, frame::MAX_UNPAIRED)).await?;
    if r.err.is_empty() {
        Ok(())
    } else {
        Err(Fail::Final(r.err))
    }
}

pub async fn receive(mut s: Stream, sink: Arc<Sink>, done: Arc<AtomicU64>, count: u64, bytes: u64) -> Result<(), Fail> {
    let r = receive_inner(&mut s, sink, done, count, bytes).await;
    let reply = Reply { have: vec![], err: if let Err(Fail::Final(e)) = &r { e.clone() } else { String::new() } };
    if !matches!(r, Err(Fail::Net(_))) {
        let _ = patient(frame::write(&mut s, &reply)).await;
        if r.is_err() {
            // Keep reading for a moment, otherwise a reset could overtake the explanation.
            let mut junk = vec![0u8; 64 * 1024];
            let _ = timeout(Duration::from_secs(2), async { while s.read(&mut junk).await.is_ok_and(|n| n > 0) {} }).await;
        }
        let _ = timeout(Duration::from_secs(2), s.shutdown()).await;
    }
    r
}

async fn receive_inner(s: &mut Stream, sink: Arc<Sink>, done: Arc<AtomicU64>, count: u64, bytes: u64) -> Result<(), Fail> {
    done.store(0, Relaxed);
    let (mut seen, mut total) = (0u64, 0u64);
    loop {
        let b: Batch = patient(frame::read(s, frame::MAX_PAIRED)).await?;
        seen += b.files.len() as u64;
        for f in &b.files {
            total = total.checked_add(f.s).ok_or_else(|| Fail::Final("Invalid file size".into()))?;
        }
        if seen > count || total > bytes || b.files.len() > BATCH {
            return Err(Fail::Final("The sender tried to send more than it offered".into()));
        }
        let (batch_total, last) = (b.files.iter().map(|f| f.s).sum::<u64>(), b.last);
        let sk = sink.clone();
        let plan = spawn_blocking(move || sk.plan(b.files)).await.map_err(|e| Fail::Final(e.to_string()))?.map_err(Fail::Final)?;
        let have: Vec<u64> = plan.iter().map(|p| p.have).collect();
        let had: u64 = have.iter().sum();
        done.fetch_add(had, Relaxed);
        patient(frame::write(s, &Reply { have, err: String::new() })).await?;

        // The bounded queue holds the reader back when the disk is slower than the network.
        let (tx, rx) = mpsc::channel::<Vec<u8>>(QUEUE);
        let (spare_tx, spare_rx) = std_mpsc::channel::<Vec<u8>>();
        let sk = sink.clone();
        let writer = spawn_blocking(move || sk.write(plan, rx, spare_tx));
        let mut left = batch_total - had;
        let mut broken = None;
        while left > 0 {
            let mut buf = spare_rx.try_recv().unwrap_or_default();
            buf.resize(left.min(CHUNK as u64) as usize, 0);
            if let Err(e) = patient(s.read_exact(&mut buf)).await {
                broken = Some(e);
                break;
            }
            left -= buf.len() as u64;
            done.fetch_add(buf.len() as u64, Relaxed);
            if tx.send(buf).await.is_err() {
                break; // the writer stopped and will say why
            }
        }
        drop(tx);
        let wrote = writer.await.map_err(|e| Fail::Final(e.to_string()))?;
        if let Some(e) = broken {
            return Err(e);
        }
        wrote.map_err(Fail::Final)?;
        if last {
            return if seen == count { Ok(()) } else { Err(Fail::Final("Some files never arrived".into())) };
        }
    }
}
