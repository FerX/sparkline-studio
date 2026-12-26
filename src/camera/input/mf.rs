//! Video only. Resolve Media Foundation on demand so the editor still opens on Windows N.
use super::*;
use std::{
    ffi::c_void,
    ptr,
    sync::{mpsc, OnceLock},
    time::{Duration, Instant},
};
use windows::{
    core::{implement, Interface, HRESULT, PCSTR, PCWSTR},
    Win32::{
        Foundation::HMODULE,
        Media::MediaFoundation::*,
        System::{Com::*, LibraryLoader::*},
    },
};

type Raw = *mut c_void;
const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn failure(e: windows::core::Error) -> Fault {
    match e.code().0 as u32 {
        0x80070005 => Fault::Permission,
        0x80070020 => Fault::Busy,
        _ => Fault::Unavailable,
    }
}

// System modules stay loaded for the lifetime of any outstanding COM callbacks.
// Only fixed names and ABI signatures from the Windows SDK are used here.
macro_rules! api {
    ($lib:literal, $name:literal, $($arg:ty),*) => {{
        static ENTRY:OnceLock<Option<unsafe extern "system" fn($($arg),*)->HRESULT>>=OnceLock::new();
        ENTRY.get_or_init(||{
            let dll:Vec<_>=concat!($lib,".dll\0").encode_utf16().collect();
            let module:HMODULE=LoadLibraryExW(PCWSTR(dll.as_ptr()),None,LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let entry=GetProcAddress(module,PCSTR(concat!($name,"\0").as_ptr()))?;
            Some(std::mem::transmute::<unsafe extern "system" fn()->isize,
                unsafe extern "system" fn($($arg),*)->HRESULT>(entry))
        }).ok_or(Fault::Unavailable)?
    }};
}

struct Session(unsafe extern "system" fn() -> HRESULT);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.0)();
            CoUninitialize();
        }
    }
}
unsafe fn session() -> Result<Session> {
    let shutdown = api!("mfplat", "MFShutdown",);
    let startup = api!("mfplat", "MFStartup", u32, u32);
    CoInitializeEx(None, COINIT_MULTITHREADED)
        .ok()
        .map_err(failure)?;
    if let Err(e) = startup(MF_VERSION, MFSTARTUP_FULL).ok() {
        CoUninitialize();
        return Err(failure(e));
    }
    Ok(Session(shutdown))
}
unsafe fn attributes() -> Result<IMFAttributes> {
    let mut raw = ptr::null_mut();
    api!("mfplat", "MFCreateAttributes", *mut Raw, u32)(&mut raw, 2)
        .ok()
        .map_err(failure)?;
    if raw.is_null() {
        return Err(Fault::Unavailable);
    }
    Ok(IMFAttributes::from_raw(raw))
}
unsafe fn field(a: &IMFAttributes, k: &windows::core::GUID) -> Result<String> {
    let n = a.GetStringLength(k).map_err(failure)? as usize;
    if !(1..=4096).contains(&n) {
        return Err(Fault::Format);
    }
    let mut buf = vec![0; n + 1];
    a.GetString(k, &mut buf, None).map_err(failure)?;
    String::from_utf16(&buf[..n]).map_err(|_| Fault::Format)
}
unsafe fn devices_mf(stop: &Stop) -> Result<Vec<(Device, IMFActivate)>> {
    let attr = attributes()?;
    attr.SetGUID(
        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    )
    .map_err(failure)?;
    let mut arr: *mut Option<IMFActivate> = ptr::null_mut();
    let mut n = 0;
    api!(
        "mf",
        "MFEnumDeviceSources",
        Raw,
        *mut *mut Option<IMFActivate>,
        *mut u32
    )(attr.as_raw(), &mut arr, &mut n)
    .ok()
    .map_err(failure)?;
    if arr.is_null() {
        return Err(Fault::Unavailable);
    }
    let entries = std::slice::from_raw_parts_mut(arr, n as usize);
    let result = (|| {
        if n > 128 {
            return Err(Fault::Unavailable);
        }
        let mut out = Vec::new();
        for a in entries.iter().flatten() {
            stop.check()?;
            let id = field(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)?;
            let label = field(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?;
            out.push((Device { label, id }, a.clone()));
        }
        Ok(out)
    })();
    ptr::drop_in_place(entries);
    CoTaskMemFree(Some(arr.cast()));
    result
}
pub fn list(stop: &Stop) -> Result<Vec<Device>> {
    unsafe {
        let _session = session()?;
        Ok(devices_mf(stop)?.into_iter().map(|(d, _)| d).collect())
    }
}

#[implement(IMFSourceReaderCallback)]
struct Callback(mpsc::SyncSender<Result<Option<Vec<u8>>>>);
impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        hr: HRESULT,
        _: u32,
        flags: u32,
        _: i64,
        sample: Option<&IMFSample>,
    ) -> windows::core::Result<()> {
        let result = (|| unsafe {
            hr.ok().map_err(failure)?;
            if flags & !(MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                return Err(Fault::Stale);
            }
            let Some(sample) = sample else {
                return Ok(None);
            };
            let length = sample.GetTotalLength().map_err(failure)? as usize;
            if length == 0 || length > 40 * 1024 * 1024 {
                return Err(Fault::Dimensions);
            }
            let b = sample.ConvertToContiguousBuffer().map_err(failure)?;
            let mut data = ptr::null_mut();
            let mut len = 0;
            b.Lock(&mut data, None, Some(&mut len)).map_err(failure)?;
            let result = if data.is_null() || len as usize != length {
                Err(Fault::Format)
            } else {
                Ok(Some(std::slice::from_raw_parts(data, length).to_vec()))
            };
            b.Unlock().map_err(failure)?;
            result
        })();
        let _ = self.0.try_send(result);
        Ok(())
    }
    fn OnFlush(&self, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnEvent(&self, _: u32, _: Option<&IMFMediaEvent>) -> windows::core::Result<()> {
        Ok(())
    }
}

struct Source(IMFMediaSource);
impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Shutdown();
        }
    }
}
pub fn capture(device: &Device, stop: &Stop) -> Result<Frame> {
    let mut photo = None;
    frames(device, stop, &mut |f| {
        photo = Some(f);
        false
    })?;
    photo.ok_or(Fault::Unavailable)
}

pub fn frames(device: &Device, stop: &Stop, send: &mut dyn FnMut(Frame) -> bool) -> Result<()> {
    unsafe {
        let _session = session()?;
        let (_, activation) = devices_mf(stop)?
            .into_iter()
            .find(|(d, _)| d == device)
            .ok_or(Fault::Stale)?;
        stop.check()?;
        let source = Source(activation.ActivateObject().map_err(failure)?);
        let attr = attributes()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let callback: IMFSourceReaderCallback = Callback(tx).into();
        attr.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)
            .map_err(failure)?;
        attr.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(failure)?;
        let mut raw = ptr::null_mut();
        api!(
            "mfreadwrite",
            "MFCreateSourceReaderFromMediaSource",
            Raw,
            Raw,
            *mut Raw
        )(source.0.as_raw(), attr.as_raw(), &mut raw)
        .ok()
        .map_err(failure)?;
        if raw.is_null() {
            return Err(Fault::Unavailable);
        }
        let reader = IMFSourceReader::from_raw(raw);
        let mut fmt = ptr::null_mut();
        api!("mfplat", "MFCreateMediaType", *mut Raw)(&mut fmt)
            .ok()
            .map_err(failure)?;
        if fmt.is_null() {
            return Err(Fault::Unavailable);
        }
        let format = IMFMediaType::from_raw(fmt);
        format
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(failure)?;
        format
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(failure)?;
        reader
            .SetCurrentMediaType(STREAM, None, &format)
            .map_err(|_| Fault::Format)?;
        let current = reader.GetCurrentMediaType(STREAM).map_err(failure)?;
        if current.GetGUID(&MF_MT_SUBTYPE).map_err(failure)? != MFVideoFormat_RGB32 {
            return Err(Fault::Format);
        }
        let dims = current.GetUINT64(&MF_MT_FRAME_SIZE).map_err(failure)?;
        let size = [(dims >> 32) as u32, dims as u32];
        pixels(size)?;
        let stride = current
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map_err(|_| Fault::Format)? as i32;
        let mut last = Instant::now();
        loop {
            stop.check()?;
            reader
                .ReadSample(STREAM, 0, None, None, None, None)
                .map_err(failure)?;
            let next = loop {
                if stop.check().is_err() || last.elapsed() > Duration::from_secs(5) {
                    let _ = reader.Flush(STREAM);
                    stop.check()?;
                    return Err(Fault::Timeout);
                }
                match rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(bytes) => break bytes?,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Fault::Unavailable),
                    Err(_) => {}
                }
            };
            if let Some(bytes) = next {
                stop.check()?;
                if !send(packed::bgrx(&bytes, size, stride)?) {
                    return Ok(());
                }
                last = Instant::now();
            }
        }
    }
}
