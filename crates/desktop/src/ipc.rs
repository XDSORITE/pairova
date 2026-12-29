//! The daemon's local socket (a named pipe on Windows). One JSON object per line, both ways.

use serde_json::{json, Value};
use std::{io, process::Command as Process, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc::{unbounded_channel, Receiver, UnboundedReceiver, UnboundedSender},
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

#[cfg(windows)]
fn not_ours() -> io::Error {
    let text = "Another account on this computer is using Pairova's name, so nothing was sent. Restart the computer and try again.";
    io::Error::new(io::ErrorKind::PermissionDenied, text)
}

/// Open the pipe, but only if it is our own. Whoever made it can't act in our name either.
#[cfg(windows)]
pub fn open_pipe(path: &str) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const SECURITY_IDENTIFICATION: u32 = 0x1_0000;
    const PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    loop {
        match std::fs::OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(path) {
            Ok(f) if crate::sys::pipe::is_ours(&f)? => return Ok(f),
            Ok(_) => return Err(not_ours()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(not_ours()),
            // Between two clients the pipe is busy for a moment.
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(windows)]
pub fn make_pipe(path: &str, first: bool) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    let mut o = tokio::net::windows::named_pipe::ServerOptions::new();
    o.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: `private` passes attributes that are valid for the call.
    crate::sys::pipe::private(|a| unsafe { o.create_with_security_attributes_raw(path, a) })
}

/// What goes out on a connection.
pub enum Out {
    Line(String),
    /// Raw bytes from here on. The connection closes after the last ones.
    Raw(Receiver<Vec<u8>>),
}

impl From<String> for Out {
    fn from(l: String) -> Self {
        Out::Line(l)
    }
}

/// What the server tells the daemon about its clients.
pub enum FromClient {
    Open(u64, UnboundedSender<Out>),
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
        let p = path();
        let mut next = match make_pipe(&p, true) {
            Ok(s) => s,
            // The name is taken. By another copy of ours, or by someone else?
            Err(e) => {
                return Err(match open_pipe(&p) {
                    Ok(_) => io::ErrorKind::AddrInUse.into(),
                    Err(o) if o.kind() == io::ErrorKind::NotFound => e,
                    Err(o) => o,
                })
            }
        };
        tokio::spawn(async move {
            loop {
                if next.connect().await.is_err() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                let Ok(fresh) = make_pipe(&p, false) else { return };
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
async fn pump<S: AsyncRead + AsyncWrite>(s: S, mut rx: UnboundedReceiver<Out>, on: impl Fn(Value)) {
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
        while let Some(out) = rx.recv().await {
            let mut l = match out {
                Out::Line(l) => l,
                Out::Raw(mut bytes) => {
                    while let Some(b) = bytes.recv().await {
                        if wr.write_all(&b).await.is_err() || wr.flush().await.is_err() {
                            return;
                        }
                    }
                    break;
                }
            };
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
    return !matches!(open_pipe(&path()), Err(e) if e.kind() == io::ErrorKind::NotFound);
}

/// A connection to the daemon. Dropping it sends what is queued and disconnects.
pub struct Client {
    tx: Option<UnboundedSender<Out>>,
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
                    // Look at who is there before saying anything.
                    #[cfg(windows)]
                    let s = match s {
                        Ok(s) if crate::sys::pipe::is_ours(&s).unwrap_or(false) => Ok(s),
                        Err(e) if e.kind() != io::ErrorKind::PermissionDenied => Err(e),
                        _ => {
                            let _ = ready_tx.send(Err(not_ours()));
                            return;
                        }
                    };
                    if let Ok(s) = s {
                        let _ = ready_tx.send(Ok(()));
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
                let _ = ready_tx.send(Err(io::Error::other("Pairova's background service did not start")));
            });
        });
        ready_rx.recv().map_err(io::Error::other)??;
        Ok(Self { tx: Some(tx), worker: Some(worker) })
    }

    pub fn send(&self, v: Value) {
        if let Some(t) = &self.tx {
            let _ = t.send(v.to_string().into());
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

/// The packets of a phone's screen, on a connection of their own. See `pairova_core::screen`.
pub fn screen(id: &str) -> io::Result<impl io::Read> {
    use io::Write;
    #[cfg(unix)]
    let mut s = std::os::unix::net::UnixStream::connect(path())?;
    #[cfg(windows)]
    let mut s = open_pipe(&path())?;
    s.write_all(format!("{}\n", json!({"do": "screen", "id": id})).as_bytes())?;
    Ok(s)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use tokio::sync::mpsc::channel;

    /// The daemon turns a connection into a stream of bytes, and notices when the viewer goes away.
    #[test]
    fn a_connection_can_carry_a_picture() {
        let dir = std::env::temp_dir().join(format!("pairova-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: no other test here reads or changes the environment.
        unsafe { std::env::set_var("PAIROVA_CONFIG", &dir) };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (tx, mut rx) = unbounded_channel();
            serve(move |m| drop(tx.send(m))).await.unwrap();
            let block: Vec<u8> = (0..32 * 1024).map(|i| (i * 7 % 251) as u8).collect();
            let want = block.repeat(100);
            let viewer = tokio::task::spawn_blocking(move || {
                let mut all = Vec::new();
                let end = screen("some-id").unwrap().read_to_end(&mut all);
                // Windows reports a closed pipe as an error.
                assert!(end.is_ok() || cfg!(windows));
                all == want
            });
            let Some(FromClient::Open(_, out)) = rx.recv().await else { panic!("no connection") };
            let Some(FromClient::Line(_, v)) = rx.recv().await else { panic!("no request") };
            assert_eq!(v, json!({"do": "screen", "id": "some-id"}));
            let (to, bytes) = channel(2);
            assert!(out.send(Out::Raw(bytes)).is_ok());
            for _ in 0..100 {
                to.send(block.clone()).await.unwrap();
            }
            drop(to);
            assert!(viewer.await.unwrap(), "every byte in order");

            // One that leaves after a moment.
            let viewer = tokio::task::spawn_blocking(|| screen("some-id").unwrap().read_exact(&mut [0; 10]));
            let to = loop {
                // The end of the first connection comes in between.
                if let Some(FromClient::Open(_, out)) = rx.recv().await {
                    let (to, bytes) = channel(2);
                    assert!(out.send(Out::Raw(bytes)).is_ok());
                    break to;
                }
            };
            to.send(vec![1; 10]).await.unwrap();
            viewer.await.unwrap().unwrap();
            tokio::time::timeout(Duration::from_secs(5), to.closed()).await.expect("the link would stay open");
        });
        let _ = std::fs::remove_dir_all(dir);
    }
}
