//! Who a named pipe belongs to. Any account on the computer can create a pipe with our name, so a client
//! has to look before it says anything.

use std::{ffi::c_void, io, os::windows::io::AsRawHandle};
use windows::{
    core::{HSTRING, PWSTR},
    Win32::{
        Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL},
        Security::{
            Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT},
            GetTokenInformation, TokenUser, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

/// Memory that Windows allocated for us.
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: only made from pointers that the caller has to free this way.
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn text(sid: PSID) -> io::Result<String> {
    let mut s = PWSTR::null();
    ConvertSidToStringSidW(sid, &mut s)?;
    let _free = Local(s.0.cast());
    s.to_string().map_err(io::Error::other)
}

/// The account we run as. It is the same with and without administrator rights.
fn me() -> io::Result<String> {
    // SAFETY: the buffer is aligned and as large as we say, and the token is closed again.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buf = [0u64; 32];
        let mut len = 0;
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut len);
        let _ = CloseHandle(token);
        r?;
        text((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// Does the pipe on the other end of this belong to us? Nobody can make someone else the owner without
/// being an administrator already.
pub fn is_ours(pipe: &impl AsRawHandle) -> io::Result<bool> {
    let (mut owner, mut desc) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: the handle is open, and `owner` points into `desc`, which lives until the end.
    unsafe {
        GetSecurityInfo(HANDLE(pipe.as_raw_handle()), SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut desc)).ok()?;
        let _free = Local(desc.0);
        Ok(text(owner)? == me()?)
    }
}

/// Calls `make` with attributes for a pipe that only we can use.
///
/// The owner is named because Windows would otherwise put down "Administrators" for a program that runs as
/// administrator. The label lets our copies without those rights connect to it.
pub fn private<T>(make: impl FnOnce(*mut c_void) -> io::Result<T>) -> io::Result<T> {
    let me = me()?;
    with(&format!("O:{me}D:P(A;;GA;;;{me})(A;;GA;;;SY)S:(ML;;NW;;;ME)"), make)
}

fn with<T>(rules: &str, make: impl FnOnce(*mut c_void) -> io::Result<T>) -> io::Result<T> {
    let mut desc = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the descriptor stays alive until `make` returns.
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(rules), SDDL_REVISION_1, &mut desc, None)? };
    let _free = Local(desc.0);
    let mut a = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: desc.0, bInheritHandle: false.into() };
    make((&raw mut a).cast())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{make_pipe, open_pipe};
    use tokio::net::windows::named_pipe::ServerOptions;

    #[test]
    fn only_our_own_pipe_is_used() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _in = rt.enter();
        let name = |n| format!(r"\\.\pipe\pairova-test-{n}-{}", std::process::id());

        let ours = name("ours");
        assert_eq!(open_pipe(&ours).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _server = make_pipe(&ours, true).unwrap();
        assert!(make_pipe(&ours, true).is_err(), "the first one has to be alone");
        open_pipe(&ours).unwrap();

        // Stands in for another account. Only administrators can do this, and the build machines are.
        let theirs = name("theirs");
        // SAFETY: `with` passes valid attributes.
        let make = |a| unsafe { ServerOptions::new().create_with_security_attributes_raw(&theirs, a) };
        match with("O:BAD:(A;;GA;;;WD)", make) {
            Ok(_server) => assert_eq!(open_pipe(&theirs).unwrap_err().kind(), io::ErrorKind::PermissionDenied),
            Err(e) => {
                assert!(std::env::var_os("CI").is_none(), "{e}");
                eprintln!("skipped, needs an administrator: {e}");
            }
        }
        // One that doesn't even let us look.
        let shut = name("shut");
        // SAFETY: as above.
        let _server = with("D:P(A;;GA;;;SY)", |a| unsafe { ServerOptions::new().create_with_security_attributes_raw(&shut, a) }).unwrap();
        assert_eq!(open_pipe(&shut).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
}
