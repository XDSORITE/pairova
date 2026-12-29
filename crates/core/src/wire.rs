use crate::store::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Linux,
    Windows,
    Android,
}

/// Requests from an app to the core.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Ask for an [`Event::State`] now.
    State,
    /// Look for devices again. Call this after a network change.
    Refresh,
    /// Connect to a device discovery cannot see, by IP address.
    Connect { addr: String },
    Pair { id: String },
    PairAnswer { id: String, accept: bool },
    Unpair { id: String },
    Send { id: String, paths: Vec<String> },
    /// Android hands over open file descriptors instead of paths. The core owns and closes them.
    SendFds { id: String, items: Vec<FdItem> },
    Answer { xfer: String, accept: bool },
    Cancel { xfer: String },
    /// Clipboard text. Without `id` it goes to every connected device.
    Clip {
        text: String,
        #[serde(default)]
        id: Option<String>,
        /// Send even if it matches the last synced text or sync is off.
        #[serde(default)]
        force: bool,
    },
    /// Feature message (notifications, media, input...) passed through untouched.
    App {
        #[serde(default)]
        id: Option<String>,
        body: Value,
    },
    Settings { settings: Settings },
    Rename { name: String },
    /// Network name and password for a Wi-Fi Direct link, derived from the pairing secret.
    Direct { id: String },
    /// Tests only: pretend a device listens on another port.
    #[doc(hidden)]
    #[serde(skip)]
    TestPort { id: String, port: u16 },
    /// See [`Handle::screen_view`](crate::Handle::screen_view).
    #[doc(hidden)]
    #[serde(skip)]
    ScreenView { id: String, to: tokio::sync::mpsc::Sender<Vec<u8>> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FdItem {
    pub name: String,
    pub size: u64,
    pub fd: i32,
    #[serde(default)]
    pub mtime: u64,
}

/// News from the core to an app.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Event {
    State {
        id: String,
        name: String,
        port: u16,
        /// This device's own addresses, for pairing by hand.
        addrs: String,
        devices: Vec<DeviceView>,
        transfers: Vec<TransferView>,
        settings: Settings,
    },
    /// Show `code` and ask whether the other screen shows the same one.
    PairCode { id: String, name: String, code: String },
    PairDone { id: String, name: String, ok: bool },
    Connected { id: String, name: String },
    Disconnected { id: String, name: String },
    Clip { id: String, name: String, text: String },
    App { id: String, name: String, body: Value },
    Offer { xfer: String, id: String, name: String, label: String, count: u64, bytes: u64 },
    Transfer(TransferView),
    Direct { id: String, ssid: String, pass: String },
    /// The screen session with this device ended, and not because the app closed it.
    ScreenGone { id: String },
    Error { text: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub paired: bool,
    pub online: bool,
    pub addr: String,
    /// What it was called when it was paired, if that was something else.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub was: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferView {
    pub xfer: String,
    pub id: String,
    pub name: String,
    pub label: String,
    pub count: u64,
    pub outgoing: bool,
    pub done: u64,
    pub total: u64,
    /// Bytes per second.
    pub rate: u64,
    /// Which path won, such as "Wi-Fi" or "Ethernet".
    pub route: String,
    /// waiting, active, done, failed or cancelled
    pub status: String,
    #[serde(default)]
    pub error: String,
    /// Where received files went.
    #[serde(default)]
    pub path: String,
}

/// Messages between two devices on the control link.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub(crate) enum Wire {
    Hello {
        v: u32,
        name: String,
        kind: Kind,
        port: u16,
        addrs: Vec<String>,
        paired: bool,
    },
    /// First frame on a data connection.
    Data { xfer: String },
    /// Throughput probe: `n` bytes follow, then the other side answers `Ok`.
    Probe { n: u32 },
    Ok,
    PairReq { commit: String },
    PairNonce { nonce: String },
    PairReveal { nonce: String },
    PairYes,
    PairNo,
    Unpair,
    /// Sent when something about this device changes. 0.1.0 sends no name.
    Addrs {
        port: u16,
        addrs: Vec<String>,
        #[serde(default)]
        name: String,
    },
    Clip { text: String },
    Offer { xfer: String, label: String, count: u64, bytes: u64 },
    Accept { xfer: String },
    Reject { xfer: String },
    Cancel { xfer: String },
    /// "I can't reach you, please dial me for this transfer."
    Pull { xfer: String },
    App { body: Value },
    /// First frame on a link that carries this phone's screen. Packets follow, see `screen.rs`.
    Screen {},
}

/// Files announced on a data connection, a batch at a time.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Batch {
    pub files: Vec<Entry>,
    pub last: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub p: String,
    #[serde(default)]
    pub s: u64,
    #[serde(default)]
    pub m: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub d: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Reply {
    /// How many bytes of each file the receiver already has.
    #[serde(default)]
    pub have: Vec<u64>,
    #[serde(default)]
    pub err: String,
}
