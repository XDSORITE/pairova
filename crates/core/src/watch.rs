//! Tells us when this computer's addresses change, so nothing has to check regularly.
//! Android reports changes through its own service instead.

#[cfg(target_os = "linux")]
mod sys {
    use socket2::{Domain, SockAddr, Socket, Type};
    use std::{io, mem};
    use tokio::io::{unix::AsyncFd, Interest};

    pub struct Watch(AsyncFd<Socket>);

    impl Watch {
        pub fn new() -> io::Result<Self> {
            let s = Socket::new_raw(Domain::from(libc::AF_NETLINK), Type::RAW.nonblocking().cloexec(), Some(libc::NETLINK_ROUTE.into()))?;
            // SAFETY: the storage is zeroed and larger than sockaddr_nl, and the length matches.
            let (_, addr) = unsafe {
                SockAddr::try_init(|storage, len| {
                    let a = &mut *storage.cast::<libc::sockaddr_nl>();
                    a.nl_family = libc::AF_NETLINK as _;
                    a.nl_groups = (libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR) as _;
                    *len = mem::size_of::<libc::sockaddr_nl>() as _;
                    Ok(())
                })?
            };
            s.bind(&addr)?;
            // SAFETY: `AsyncFd` owns the socket and never swaps or closes it early.
            Ok(Self(unsafe { AsyncFd::register_with_interest(s, Interest::READABLE) }.map_err(io::Error::from)?))
        }

        pub async fn changed(&mut self) {
            loop {
                let Ok(mut ready) = self.0.readable().await else { return std::future::pending().await };
                // What changed doesn't matter. Empty the queue and let the caller look.
                let mut buf = [mem::MaybeUninit::uninit(); 4096];
                let mut any = false;
                while let Ok(Ok(_)) = ready.try_io(|s| s.get_ref().recv(&mut buf)) {
                    any = true;
                }
                if any {
                    return;
                }
            }
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::{ffi::c_void, io, ptr, sync::Arc};
    use tokio::sync::Notify;

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn NotifyUnicastIpAddressChange(family: u16, call: extern "system" fn(*const c_void, *const c_void, i32), context: *const c_void, initial: u8, handle: *mut *mut c_void) -> u32;
        fn CancelMibChangeNotify2(handle: *mut c_void) -> u32;
    }

    pub struct Watch {
        told: Arc<Notify>,
        handle: *mut c_void,
    }
    // SAFETY: the handle is only used to cancel, which works from any thread.
    unsafe impl Send for Watch {}

    extern "system" fn call(context: *const c_void, _: *const c_void, _: i32) {
        // SAFETY: `Watch` keeps this alive until Windows has stopped calling.
        unsafe { &*context.cast::<Notify>() }.notify_one();
    }

    impl Watch {
        pub fn new() -> io::Result<Self> {
            let told = Arc::new(Notify::new());
            let mut handle = ptr::null_mut();
            // SAFETY: the context outlives the registration. Family 0 means IPv4 and IPv6.
            match unsafe { NotifyUnicastIpAddressChange(0, call, Arc::as_ptr(&told).cast(), 0, &mut handle) } {
                0 => Ok(Self { told, handle }),
                e => Err(io::Error::from_raw_os_error(e as i32)),
            }
        }
        pub async fn changed(&mut self) {
            self.told.notified().await
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: waits for running calls to end before `told` goes away.
            unsafe { CancelMibChangeNotify2(self.handle) };
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod sys {
    pub struct Watch;
    impl Watch {
        pub fn new() -> std::io::Result<Self> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
        pub async fn changed(&mut self) {}
    }
}

/// `None` when the system can't tell us.
pub struct Watch(Option<sys::Watch>);

impl Watch {
    pub fn new() -> Self {
        Self(sys::Watch::new().ok())
    }
    pub fn works(&self) -> bool {
        self.0.is_some()
    }
    pub async fn changed(&mut self) {
        match &mut self.0 {
            Some(w) => w.changed().await,
            None => std::future::pending().await,
        }
    }
}
