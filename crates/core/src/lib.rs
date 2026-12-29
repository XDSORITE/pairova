//! Pairova core: discovery, pairing, encrypted links and transfers.
//!
//! Everything platform specific (tray, clipboard, notifications, input) lives in the apps.
//! They talk to this crate with [`Command`]s and listen to [`Event`]s, both plain JSON.

mod discovery;
mod engine;
mod files;
mod frame;
mod identity;
mod net;
pub mod screen;
mod store;
mod tls;
mod transfer;
mod watch;
mod wire;

pub use engine::{start, Config, Handle};
pub use store::Settings;
pub use wire::{Command, DeviceView, Event, FdItem, Kind, TransferView};

/// UDP discovery port, and the preferred TCP port.
pub const PORT: u16 = 47110;
