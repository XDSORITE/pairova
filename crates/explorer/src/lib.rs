//! "Send with Pairova" in Explorer, for the Microsoft Store version.
//!
//! Store apps can't add registry menus, so Windows loads this library in a small process of its
//! own when the menu opens. The background service writes the device list to a file, and picking a
//! device starts `pairova send`.
#![cfg(windows)]

use std::{
    ffi::{c_void, OsString},
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst},
};
use windows::Win32::{
    Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, HMODULE, S_FALSE, S_OK},
    Storage::Packaging::Appx::GetCurrentPackageFamilyName,
    System::{
        Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl},
        LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT},
    },
    UI::Shell::{
        IEnumExplorerCommand, IEnumExplorerCommand_Impl, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW, ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECS_ENABLED, ECS_HIDDEN,
        SIGDN_FILESYSPATH,
    },
};
use windows_core::{implement, Error, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};

/// Also in packaging/windows/store/AppxManifest.xml.
const CLSID: GUID = GUID::from_u128(0x6f1a3c52_9d0e_4b57_8a35_0c47110a7e21);

/// Windows limits a command line to 32,767 characters. Longer selections go out in several calls,
/// which the background service joins into one transfer.
const MAX_ARGS: usize = 30_000;

static LIVE: AtomicUsize = AtomicUsize::new(0);

/// Counts objects in use, so Windows can close the process when nobody needs it.
struct Live;
impl Live {
    fn new() -> Self {
        LIVE.fetch_add(1, SeqCst);
        Live
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, SeqCst);
    }
}

fn exe() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut m = HMODULE::default();
    // SAFETY: the address is inside this library and the buffer outlives the call.
    let n = unsafe {
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(&LIVE as *const _ as *const u16), &mut m).ok()?;
        GetModuleFileNameW(Some(m), &mut buf)
    };
    let dll = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
    Some(dll.parent()?.join("pairova.exe"))
}

/// Device IDs and names, one device per line.
fn devices() -> Vec<(String, String)> {
    let mut n = 256u32;
    let mut buf = [0u16; 256];
    // SAFETY: the length matches the buffer.
    if unsafe { GetCurrentPackageFamilyName(&mut n, Some(PWSTR(buf.as_mut_ptr()))) }.0 != 0 {
        return vec![];
    }
    let family = String::from_utf16_lossy(&buf[..n.saturating_sub(1) as usize]);
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let text = std::fs::read_to_string(local.join("Packages").join(family).join(r"LocalState\menu")).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).map(|(id, name)| (id.into(), name.into())).collect()
}

fn text(s: &str) -> Result<PWSTR> {
    // SAFETY: the string outlives the call, and Explorer frees the copy.
    unsafe { SHStrDupW(&HSTRING::from(s)) }
}

fn paths(items: &IShellItemArray) -> Result<Vec<OsString>> {
    // SAFETY: indexes are in range, and each returned string is freed after copying.
    unsafe {
        let mut out = vec![];
        for i in 0..items.GetCount()? {
            // Items without a path, such as the Control Panel, can't be sent.
            if let Ok(p) = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH) {
                out.push(OsString::from_wide(p.as_wide()));
                CoTaskMemFree(Some(p.0 as _));
            }
        }
        Ok(out)
    }
}

/// The menu itself, or one device in it.
#[implement(IExplorerCommand)]
struct Item {
    device: Option<(String, String)>,
    _live: Live,
}

impl IExplorerCommand_Impl for Item_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        text(self.device.as_ref().map_or("Send with Pairova", |d| &d.1))
    }
    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        match (&self.device, exe()) {
            (None, Some(e)) => text(&format!("{},0", e.display())),
            _ => Err(E_NOTIMPL.into()),
        }
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(GUID::zeroed())
    }
    fn GetState(&self, _: Ref<IShellItemArray>, _: BOOL) -> Result<u32> {
        let hide = self.device.is_none() && devices().is_empty();
        Ok(if hide { ECS_HIDDEN.0 } else { ECS_ENABLED.0 } as u32)
    }
    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        let (Some((id, _)), Some(items)) = (&self.device, items.as_ref()) else { return Err(E_FAIL.into()) };
        let exe = exe().ok_or(Error::from(E_FAIL))?;
        let mut left = paths(items)?.into_iter().peekable();
        while left.peek().is_some() {
            let (mut c, mut used) = (Command::new(&exe), 0);
            c.args(["send", "--to", id]).creation_flags(0x0000_0008); // DETACHED_PROCESS
            while let Some(p) = left.next_if(|p| used == 0 || used + p.len() + 3 < MAX_ARGS) {
                used += p.len() + 3;
                c.arg(p);
            }
            c.spawn().map_err(|_| Error::from(E_FAIL))?;
        }
        Ok(())
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(if self.device.is_none() { ECF_HASSUBCOMMANDS.0 } else { ECF_DEFAULT.0 } as u32)
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        if self.device.is_some() {
            return Err(E_NOTIMPL.into());
        }
        Ok(List { devices: devices(), at: AtomicU32::new(0), _live: Live::new() }.into())
    }
}

#[implement(IEnumExplorerCommand)]
struct List {
    devices: Vec<(String, String)>,
    at: AtomicU32,
    _live: Live,
}

impl IEnumExplorerCommand_Impl for List_Impl {
    fn Next(&self, want: u32, out: *mut Option<IExplorerCommand>, got: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mut n = 0;
        while n < want {
            let Some(d) = self.devices.get(self.at.load(SeqCst) as usize) else { break };
            self.at.fetch_add(1, SeqCst);
            let c: IExplorerCommand = Item { device: Some(d.clone()), _live: Live::new() }.into();
            // SAFETY: the caller provides room for `want` pointers.
            unsafe { out.add(n as usize).write(Some(c)) };
            n += 1;
        }
        if !got.is_null() {
            // SAFETY: checked above.
            unsafe { got.write(n) };
        }
        if n == want {
            S_OK
        } else {
            S_FALSE
        }
    }
    fn Skip(&self, n: u32) -> Result<()> {
        self.at.fetch_add(n, SeqCst);
        Ok(())
    }
    fn Reset(&self) -> Result<()> {
        self.at.store(0, SeqCst);
        Ok(())
    }
    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(List { devices: self.devices.clone(), at: AtomicU32::new(self.at.load(SeqCst)), _live: Live::new() }.into())
    }
}

#[implement(IClassFactory)]
struct Factory {
    _live: Live,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let c: IExplorerCommand = Item { device: None, _live: Live::new() }.into();
        // SAFETY: COM passes valid pointers.
        unsafe { c.query(iid, out).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LIVE.fetch_add(1, SeqCst);
        } else {
            LIVE.fetch_sub(1, SeqCst);
        }
        Ok(())
    }
}

/// # Safety
/// Called by COM with valid pointers.
#[no_mangle]
unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if *class != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f: IClassFactory = Factory { _live: Live::new() }.into();
    f.query(iid, out)
}

#[no_mangle]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if LIVE.load(SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}
