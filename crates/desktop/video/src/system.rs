//! Windows' own H.264 decoder, through Media Foundation. It decodes in software into ordinary memory: a phone's
//! screen needs little work, and this way nothing depends on graphics drivers.
//!
//! The N editions of Windows don't have it. So its library is only opened when it is needed, never with Pairova.

use crate::{nv12, Broken, Frame, Picture, MAX_SIDE};
use libloading::os::windows::{Library, LOAD_LIBRARY_SEARCH_SYSTEM32};
use std::{ffi::c_void, mem::ManuallyDrop, path::PathBuf, ptr::null_mut, slice};
use windows::{
    core::{Interface, Result, HRESULT},
    Win32::{
        Foundation::E_FAIL,
        Media::MediaFoundation::{
            CMSH264DecoderMFT, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MFMediaType_Video, MFVideoFormat_H264, MFVideoFormat_NV12, MFSTARTUP_LITE, MFT_MESSAGE_COMMAND_FLUSH, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_VERSION,
        },
        System::{
            Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED},
            SystemInformation::GetSystemDirectoryW,
        },
    },
};

/// Enough for the largest picture, with room for how the decoder lines it up.
const MAX_BUFFER: usize = MAX_SIDE * MAX_SIDE * 2;

/// A quick look, for showing. `works` really tries.
pub fn present() -> bool {
    let mut b = [0; 260];
    // SAFETY: it writes no more than the length of the slice.
    let n = unsafe { GetSystemDirectoryW(Some(&mut b)) } as usize;
    let dir = b.get(..n).map(|p| PathBuf::from(String::from_utf16_lossy(p)));
    dir.is_some_and(|d| ["mfplat.dll", "msmpeg2vdec.dll"].iter().all(|f| d.join(f).is_file()))
}

/// Start it and stop it again. On its own thread, because the window has already set up COM differently on this one.
pub fn works() -> std::result::Result<(), String> {
    std::thread::spawn(|| Decoder::new().map(drop)).join().map_err(|_| "it crashed".to_string())?
}

/// What is needed from mfplat.dll, by hand. The usual way would keep Pairova from starting without that file.
struct Platform {
    stop: unsafe extern "system" fn() -> HRESULT,
    media_type: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    sample: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    buffer: unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT,
}

impl Platform {
    fn start() -> std::result::Result<Self, String> {
        let gone = |e: libloading::Error| e.to_string();
        // SAFETY: this is Windows' own file from its own folder, and the types are those from mfapi.h.
        let (start, all) = unsafe {
            // Never unloaded, because its threads may take a moment to end.
            let lib = ManuallyDrop::new(Library::load_with_flags("mfplat.dll", LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(gone)?);
            let start = *lib.get::<unsafe extern "system" fn(u32, u32) -> HRESULT>(b"MFStartup\0").map_err(gone)?;
            let all = Self {
                stop: *lib.get(b"MFShutdown\0").map_err(gone)?,
                media_type: *lib.get(b"MFCreateMediaType\0").map_err(gone)?,
                sample: *lib.get(b"MFCreateSample\0").map_err(gone)?,
                buffer: *lib.get(b"MFCreateMemoryBuffer\0").map_err(gone)?,
            };
            (start, ManuallyDrop::new(all))
        };
        // SAFETY: COM is ended by the same thread, because nothing in here can move to another one.
        // Stopping belongs only to a start that worked, so until then `all` isn't dropped.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.to_string())?;
            if let Err(e) = start(MF_VERSION, MFSTARTUP_LITE).ok() {
                CoUninitialize();
                return Err(e.to_string());
            }
        }
        Ok(ManuallyDrop::into_inner(all))
    }

    fn make<T: Interface>(f: impl FnOnce(*mut *mut c_void) -> HRESULT) -> Result<T> {
        let mut p = null_mut();
        f(&mut p).ok()?;
        if p.is_null() {
            return Err(E_FAIL.into());
        }
        // SAFETY: each caller asks for the type that its function makes, and the result is ours to release.
        Ok(unsafe { T::from_raw(p) })
    }

    /// A sample around one new buffer.
    fn sample(&self, size: usize) -> Result<(IMFSample, IMFMediaBuffer)> {
        // SAFETY: both functions only write the address of what they made.
        let sample: IMFSample = Self::make(|p| unsafe { (self.sample)(p) })?;
        let buffer: IMFMediaBuffer = Self::make(|p| unsafe { (self.buffer)(size as u32, p) })?;
        // SAFETY: both are valid.
        unsafe { sample.AddBuffer(&buffer)? };
        Ok((sample, buffer))
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        // SAFETY: once for the start in `start`, after everything made with it is gone.
        unsafe {
            let _ = (self.stop)();
            CoUninitialize();
        }
    }
}

/// Look at what is in a buffer.
fn with_bytes<R>(b: &IMFMediaBuffer, f: impl FnOnce(&mut [u8]) -> R) -> Result<R> {
    let (mut at, mut len) = (null_mut(), 0);
    // SAFETY: between Lock and Unlock there are `len` bytes at `at`, and they are nobody else's.
    unsafe {
        b.Lock(&mut at, None, Some(&mut len))?;
        let r = f(if at.is_null() { &mut [] } else { slice::from_raw_parts_mut(at, len as usize) });
        b.Unlock()?;
        Ok(r)
    }
}

// Dropped from top to bottom, so the platform has to stay last.
pub struct Decoder {
    transform: IMFTransform,
    out: Option<(IMFSample, IMFMediaBuffer)>,
    frame: Frame,
    platform: Platform,
}

impl Decoder {
    pub fn new() -> std::result::Result<Self, String> {
        let platform = Platform::start()?;
        Self::with(platform).map_err(|e| e.to_string())
    }

    fn with(platform: Platform) -> Result<Self> {
        // SAFETY: plain calls on valid objects. COM is running on this thread.
        let transform: IMFTransform = unsafe { CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)? };
        // Also when something below fails, everything has to go before the platform.
        let mut d = Self { transform, out: None, frame: Frame::default(), platform };
        // SAFETY: as above.
        unsafe {
            // A picture for each packet, instead of holding some back.
            d.transform.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let t: IMFMediaType = Platform::make(|p| (d.platform.media_type)(p))?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            d.transform.SetInputType(0, &t, 0)?;
        }
        d.agree()?;
        Ok(d)
    }

    /// Settle on what comes out. The decoder asks for it again when the picture's size changes.
    fn agree(&mut self) -> Result<()> {
        self.out = None;
        // SAFETY: plain calls on valid objects.
        unsafe {
            let mut n = 0;
            let t = loop {
                // Fails after the last one.
                let t = self.transform.GetOutputAvailableType(0, n)?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    break t;
                }
                n += 1;
            };
            self.transform.SetOutputType(0, &t, 0)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (wide, high) = ((size >> 32) as usize, size as u32 as usize);
            let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(wide, |s| s as usize);
            // The part to show. What is around it only fills up blocks.
            let mut a = [0; 16];
            self.frame = match t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut a, None) {
                Ok(()) => {
                    // MFVideoArea: a fraction and a whole number for each side, then the size.
                    let short = |i: usize| i16::from_le_bytes([a[i], a[i + 1]]) as usize;
                    let long = |i: usize| i32::from_le_bytes([a[i], a[i + 1], a[i + 2], a[i + 3]]) as usize;
                    Frame { stride, high, x: short(2), y: short(6), w: long(8), h: long(12) }
                }
                Err(_) => Frame { stride, high, x: 0, y: 0, w: wide, h: high },
            };
            let need = self.frame.bytes().ok_or(E_FAIL)?.max(self.transform.GetOutputStreamInfo(0)?.cbSize as usize);
            if need > MAX_BUFFER {
                return Err(E_FAIL.into());
            }
            self.out = Some(self.platform.sample(need)?);
        }
        Ok(())
    }

    pub fn decode(&mut self, data: &[u8], to: &mut Picture) -> std::result::Result<bool, Broken> {
        self.feed(data, to).map_err(|_| {
            // Forget what was going on. The next key frame starts afresh.
            // SAFETY: a plain call on a valid object.
            let _ = unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
            Broken
        })
    }

    fn feed(&mut self, data: &[u8], to: &mut Picture) -> Result<bool> {
        if data.is_empty() {
            return Ok(false);
        }
        let (sample, buffer) = self.platform.sample(data.len())?;
        // SAFETY: the buffer has room for this many bytes, and new ones hold zeros.
        unsafe { buffer.SetCurrentLength(data.len() as u32)? };
        with_bytes(&buffer, |b| b.copy_from_slice(data))?;
        // SAFETY: a plain call on valid objects. Everything that was ready has been taken out before.
        unsafe { self.transform.ProcessInput(0, &sample, 0)? };
        let mut got = false;
        // One picture and one new size are normal. Nothing may keep us here forever.
        for _ in 0..20 {
            match self.take() {
                Ok(false) => {}
                Ok(true) => {
                    let (_, b) = self.out.as_ref().ok_or(E_FAIL)?;
                    with_bytes(b, |b| nv12(b, self.frame, to))?.ok_or(E_FAIL)?;
                    got = true;
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(got),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.agree()?,
                Err(e) => return Err(e),
            }
        }
        Err(E_FAIL.into())
    }

    /// Let the decoder write a picture into our buffer, if it has one.
    fn take(&mut self) -> Result<bool> {
        let (sample, buffer) = self.out.as_ref().ok_or(E_FAIL)?;
        let mut out = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(Some(sample.clone())), ..Default::default() }];
        let mut status = 0;
        // SAFETY: the sample is as large as the decoder asked for. Afterwards it and any events are ours to release.
        let r = unsafe {
            buffer.SetCurrentLength(0)?;
            let r = self.transform.ProcessOutput(0, &mut out, &mut status);
            ManuallyDrop::drop(&mut out[0].pSample);
            ManuallyDrop::drop(&mut out[0].pEvents);
            r
        };
        let none = MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE.0 as u32;
        r.map(|()| out[0].dwStatus & none != none)
    }
}
