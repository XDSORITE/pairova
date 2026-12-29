//! The daemon's local socket (a named pipe on Windows). One JSON object per line, both ways.

use serde_json::Value;
use std::{io, process::Command as Process, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
};

const MAX_LINE: usize = 16 << 20;

#[cfg(unix)]
fn path() -> std::path::PathBuf {
    // A custom settings folder means a separate instance.
    if std::env::var_os("PAIROVA_CONFIG").is_some() {
        return crate::config_dir().join("pairova.sock");
    }
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) => std::path::PathBuf::from(d).join("pairova.sock"),
        None => crate::config_dir().join("pairova.sock"),
    }
}

#[cfg(windows)]
fn path() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let session = std::env::var("USERDOMAIN").unwrap_or_default();
    let extra = if std::env::var_os("PAIROVA_CONFIG").is_some() { "-custom" } else { "" };
    format!(r"\\.\pipe\pairova-{session}-{user}{extra}")
}

/// What the server tells the daemon about its clients.
pub enum FromClient {
    Open(u64, UnboundedSender<String>),
    Line(u64, Value),
    Closed(u64),
}

/// Fails with `AddrInUse` when a daemon is already running.
pub async fn serve(tx: impl Fn(FromClient) + Clone + Send + Sync + 'static) -> io::Result<()> {
    let mut n = 0u64;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = path();
        if tokio::net::UnixStream::connect(&p).await.is_ok() {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let _ = std::fs::remove_file(&p);
        let l = tokio::net::UnixListener::bind(&p)?;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                n += 1;
                tokio::spawn(client(n, s, tx.clone()));
            }
        });
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let p = path();
        let mut next = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(&p).map_err(|_| io::Error::from(io::ErrorKind::AddrInUse))?;
        tokio::spawn(async move {
            loop {
                if next.connect().await.is_err() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                let Ok(fresh) = ServerOptions::new().reject_remote_clients(true).create(&p) else { return };
                n += 1;
                tokio::spawn(client(n, std::mem::replace(&mut next, fresh), tx.clone()));
            }
        });
    }
    Ok(())
}

async fn client<S: AsyncRead + AsyncWrite>(n: u64, s: S, tx: impl Fn(FromClient)) {
    let (out, rx) = unbounded_channel();
    tx(FromClient::Open(n, out));
    pump(s, rx, |v| tx(FromClient::Line(n, v))).await;
    tx(FromClient::Closed(n));
}

/// Copy lines both ways until either side stops.
async fn pump<S: AsyncRead + AsyncWrite>(s: S, mut rx: UnboundedReceiver<String>, on: impl Fn(Value)) {
    let (rd, mut wr) = tokio::io::split(s);
    let read = async {
        let mut rd = BufReader::new(rd);
        let mut line = Vec::new();
        loop {
            line.clear();
            match rd.read_until(b'\n', &mut line).await {
                Ok(k) if k > 0 && line.len() < MAX_LINE => {
                    if let Ok(v) = serde_json::from_slice(&line) {
                        on(v);
                    }
                }
                _ => return,
            }
        }
    };
    let write = async {
        while let Some(mut l) = rx.recv().await {
            l.push('\n');
            if wr.write_all(l.as_bytes()).await.is_err() || wr.flush().await.is_err() {
                // The other side hung up, but may have left requests for us. Reading ends this.
                return std::future::pending().await;
            }
        }
        let _ = wr.flush().await;
        #[cfg(windows)]
        tokio::time::sleep(Duration::from_millis(250)).await; // closing a pipe drops unread data
    };
    tokio::select! { _ = read => {}, _ = write => {} }
}

/// Is a daemon running? Unlike [`Client::connect`], this does not start one.
pub fn running() -> bool {
    #[cfg(unix)]
    return std::os::unix::net::UnixStream::connect(path()).is_ok();
    // Any error but "not found" means that the pipe exists and is busy.
    #[cfg(windows)]
    return !matches!(std::fs::OpenOptions::new().read(true).write(true).open(path()), Err(e) if e.kind() == io::ErrorKind::NotFound);
}

/// A connection to the daemon. Dropping it sends what is queued and disconnects.
pub struct Client {
    tx: Option<UnboundedSender<String>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Client {
    /// Connect, starting the daemon first if needed. `on(None)` means the daemon went away.
    pub fn connect(on: impl Fn(Option<Value>) + Send + 'static) -> io::Result<Self> {
        let (tx, rx) = unbounded_channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().expect("runtime");
            rt.block_on(async {
                let mut started = false;
                for _ in 0..50 {
                    #[cfg(unix)]
                    let s = tokio::net::UnixStream::connect(path()).await;
                    #[cfg(windows)]
                    let s = tokio::net::windows::named_pipe::ClientOptions::new().open(path());
                    if let Ok(s) = s {
                        let _ = ready_tx.send(true);
                        pump(s, rx, |v| on(Some(v))).await;
                        on(None);
                        return;
                    }
                    if !started {
                        started = true;
                        let _ = spawn_self(&["daemon"]);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let _ = ready_tx.send(false);
            });
        });
        if ready_rx.recv() != Ok(true) {
            return Err(io::Error::other("Pairova's background service did not start"));
        }
        Ok(Self { tx: Some(tx), worker: Some(worker) })
    }

    pub fn send(&self, v: Value) {
        if let Some(t) = &self.tx {
            let _ = t.send(v.to_string());
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// Run another copy of this program in the background.
pub fn spawn_self(args: &[&str]) -> io::Result<()> {
    // After an upgrade the running file is gone and Linux reports "/path (deleted)".
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().trim_end_matches(" (deleted)").to_string();
    let mut p = Process::new(exe);
    p.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        p.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        p.creation_flags(0x0000_0008); // DETACHED_PROCESS
    }
    let mut child = p.spawn()?;
    // Collect the exit status so finished children do not linger.
    std::thread::Builder::new().stack_size(64 * 1024).spawn(move || drop(child.wait()))?;
    Ok(())
}
