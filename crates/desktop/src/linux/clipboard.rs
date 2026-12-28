//! Clipboard text, without polling.
//!
//! KDE, Sway, Hyprland, COSMIC and others let background programs see the clipboard through the
//! data-control protocol. GNOME does not, but it mirrors the clipboard to X11 programs, so there
//! and on plain X11 we watch that instead.

use crate::daemon::Hub;

mod wayland;
mod x11;

pub const MAX: usize = 4 << 20;
/// Password managers set this so clipboard tools leave their contents alone.
pub const SECRET: &str = "x-kde-passwordManagerHint";
/// Marks clipboard contents that we put there.
pub const OURS: &str = "application/x-pairova";
pub const TEXT: [&str; 4] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING"];

pub enum Clipboard {
    Wayland(wayland::Wl),
    X11(x11::X),
    None,
}

impl Clipboard {
    pub fn start(hub: Hub) -> Self {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            if let Some(w) = wayland::Wl::start(hub.clone()) {
                return Self::Wayland(w);
            }
        }
        match x11::X::start(hub) {
            Some(x) => Self::X11(x),
            None => Self::None,
        }
    }
    pub fn watch(&self, on: bool) {
        match self {
            Self::Wayland(w) => w.watch(on),
            Self::X11(x) => x.watch(on),
            Self::None => {}
        }
    }
    pub fn set(&self, text: String) {
        match self {
            Self::Wayland(w) => w.set(text),
            Self::X11(x) => x.set(text),
            Self::None => {}
        }
    }
    /// May block for a moment while another program hands over its text.
    pub fn get(&self) -> Option<String> {
        match self {
            Self::Wayland(w) => w.get(),
            Self::X11(x) => x.get(),
            Self::None => None,
        }
    }
}
