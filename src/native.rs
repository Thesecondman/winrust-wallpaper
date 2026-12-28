use crate::{now, paths};
use std::{
    ffi::c_void,
    fs,
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows::Win32::{Foundation::GENERIC_READ, Graphics::Imaging::*, System::Com::*};
use windows_sys::Win32::{
    Foundation::*,
    Networking::WinHttp::*,
    System::{Registry::*, Time::FileTimeToSystemTime},
    UI::WindowsAndMessaging::*,
};
use windows_sys::core::w;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn china_day() -> u32 {
    // Bing zh-CN's enddate is the calendar date in UTC+8.
    let ticks = (now() + 11644473600 + 8 * 3600) * 10_000_000;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut t = SYSTEMTIME::default();
    unsafe { FileTimeToSystemTime(&ft, &mut t) };
    t.wYear as u32 * 10000 + t.wMonth as u32 * 100 + t.wDay as u32
}

pub fn wallpaper() -> io::Result<PathBuf> {
    let mut buf = [0u16; 2048];
    let mut bytes = size_of_val(&buf) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Desktop"),
            w!("WallPaper"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(PathBuf::new());
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(String::from_utf16_lossy(&buf[..(bytes as usize / 2).saturating_sub(1)]).into())
}

pub fn apply(path: &Path) -> io::Result<()> {
    if !path.as_os_str().is_empty() && !path.is_file() {
        return Err(io::Error::other("missing wallpaper"));
    }
    let mut w: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            w.as_mut_ptr().cast(),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if wallpaper()? != path {
        return Err(io::Error::other("wallpaper update not persisted"));
    }
    Ok(())
}

pub fn restore() -> io::Result<()> {
    let current = wallpaper()?;
    if current.parent() == Some(paths().pictures.as_path()) {
        let original = fs::read_to_string(&paths().original)?;
        apply(Path::new(original.trim_start_matches('\u{feff}')))?;
    }
    Ok(())
}

struct Internet(*mut c_void);
impl Internet {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

pub fn download(url: &str, sink: &mut impl Write, limit: usize) -> io::Result<()> {
    // All handles are synchronous and scoped to the fetch process. Never buffer a full image.
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("WinRust-BingRotation/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 5000, 7000, 7000, 15000) == 0 {
            return Err(io::Error::last_os_error());
        }
        let conn = Internet::new(WinHttpConnect(session.0, w!("www.bing.com"), 443, 0))?;
        let req = Internet::new(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            wide(url).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let (mut status, mut len) = (0u32, 4);
        if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(req.0, null_mut()) == 0
            || WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&raw mut status).cast(),
                &mut len,
                null_mut(),
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if status != 200 {
            let kind = if status == 404 {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::Other
            };
            return Err(io::Error::new(kind, format!("HTTP {status}")));
        }
        let mut buf = [0u8; 32768];
        let mut total = 0;
        loop {
            let mut count = 0;
            if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut count) == 0 {
                return Err(io::Error::last_os_error());
            }
            if count == 0 {
                return Ok(());
            }
            total += count as usize;
            if total > limit {
                return Err(io::Error::other("oversize response"));
            }
            sink.write_all(&buf[..count as usize])?;
        }
    }
}

pub fn validate(path: &Path) -> io::Result<()> {
    let filename: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // Decode in bands to avoid a second full-size 4K bitmap. COM objects drop before CoUninitialize.
    let decode = || -> windows::core::Result<bool> {
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let decoder = factory.CreateDecoderFromFilename(
                windows::core::PCWSTR(filename.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?;
            if decoder.GetContainerFormat()? != GUID_ContainerFormatJpeg {
                return Ok(false);
            }
            let frame = decoder.GetFrame(0)?;
            let (mut width, mut height) = (0, 0);
            frame.GetSize(&mut width, &mut height)?;
            if !(1920..=8192).contains(&width) || !(1080..=8192).contains(&height) {
                return Ok(false);
            }
            let mut buffer = vec![0u8; width as usize * 4 * 32];
            for row in (0..height).step_by(32) {
                let rect = WICRect {
                    X: 0,
                    Y: row as i32,
                    Width: width as i32,
                    Height: (height - row).min(32) as i32,
                };
                frame.CopyPixels(&rect, width * 4, &mut buffer)?;
            }
            Ok(true)
        }
    };
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.map_err(io::Error::other)?;
    let result = decode();
    unsafe { CoUninitialize() };
    if result.map_err(io::Error::other)? {
        Ok(())
    } else {
        Err(io::Error::other("not a wallpaper JPEG"))
    }
}
