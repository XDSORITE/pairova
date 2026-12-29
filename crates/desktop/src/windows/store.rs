//! What is different in the Microsoft Store version.
//!
//! Windows keeps a Store app's registry and AppData writes to itself, so the Explorer menu
//! (crates/explorer), start at sign-in and the firewall rule are declared in
//! packaging/windows/store/AppxManifest.xml instead.

use crate::{config_dir, daemon::Dev};
use std::{fs, sync::OnceLock};
use windows::{
    core::{w, PWSTR},
    ApplicationModel::{Activation::ActivationKind, AppInstance},
    Win32::{
        Storage::Packaging::Appx::GetCurrentPackageFamilyName,
        System::Recovery::{RegisterApplicationRestart, RESTART_NO_CRASH, RESTART_NO_HANG, RESTART_NO_REBOOT},
    },
};

/// The package's name, or nothing outside a Store package.
pub fn family() -> Option<&'static str> {
    static F: OnceLock<Option<String>> = OnceLock::new();
    F.get_or_init(|| {
        let mut n = 256u32;
        let mut buf = [0u16; 256];
        // SAFETY: the length matches the buffer.
        let r = unsafe { GetCurrentPackageFamilyName(&mut n, Some(PWSTR(buf.as_mut_ptr()))) };
        (r.0 == 0).then(|| String::from_utf16_lossy(&buf[..n.saturating_sub(1) as usize]))
    })
    .as_deref()
}

/// Did Windows start us because the user signed in?
pub fn at_sign_in() -> bool {
    family().is_some() && AppInstance::GetActivatedEventArgs().and_then(|a| a.Kind()).is_ok_and(|k| k == ActivationKind::StartupTask)
}

/// The Store closes the app to update it. Ask Windows to start the service again afterwards.
pub fn restart_after_update() {
    // SAFETY: a constant string.
    let _ = unsafe { RegisterApplicationRestart(w!("daemon"), RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT) };
}

/// The list the Explorer menu reads: ID and name, one device per line.
pub fn menus(devices: &[Dev]) {
    let text: String = devices.iter().map(|d| format!("{}\t{}\n", d.id, d.name.replace(['\t', '\n', '\r'], " "))).collect();
    let (tmp, path) = (config_dir().join("menu.new"), config_dir().join("menu"));
    let _ = fs::write(&tmp, text).and_then(|_| fs::rename(tmp, path));
}
