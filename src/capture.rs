// Screen capture through GDI: one monitor (or any rectangle of the virtual screen) is copied into a
// memory bitmap, scaled on the way when the output is smaller, and the mouse cursor is drawn on top.
// The bitmap is 32-bit top-down BGRA. The DCs belong to the thread that made the Grabber.
use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct Monitor {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

#[cfg(windows)]
mod imp {
    use super::Monitor;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO};

    pub fn monitors() -> Vec<Monitor> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
            let list = &mut *(data as *mut Vec<Monitor>);
            let mut info: MONITORINFOEXW = std::mem::zeroed();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(m, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) != 0 {
                let r = info.monitorInfo.rcMonitor;
                let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                let dev = String::from_utf16_lossy(&info.szDevice[..len]);
                list.push(Monitor {
                    index: list.len(),
                    name: dev.trim_start_matches("\\\\.\\").to_string(),
                    x: r.left,
                    y: r.top,
                    w: r.right - r.left,
                    h: r.bottom - r.top,
                    primary: info.monitorInfo.dwFlags & 1 != 0,
                });
            }
            1
        }
        let mut list: Vec<Monitor> = Vec::new();
        unsafe {
            EnumDisplayMonitors(null_mut(), null_mut(), Some(each), &mut list as *mut Vec<Monitor> as LPARAM);
        }
        // primary first, then left to right
        list.sort_by_key(|m| (!m.primary, m.x, m.y));
        for (i, m) in list.iter_mut().enumerate() {
            m.index = i;
        }
        list
    }

    pub struct Grabber {
        screen: HDC,
        mem: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
        src: (i32, i32, i32, i32),
        pub w: usize,
        pub h: usize,
        cursor: bool,
    }

    impl Grabber {
        /// `src` — x, y, w, h on the virtual screen; `w`×`h` — output size.
        pub fn new(src: (i32, i32, i32, i32), w: usize, h: usize, cursor: bool) -> Result<Self, String> {
            unsafe {
                let screen = GetDC(null_mut());
                if screen.is_null() {
                    return Err("screen is not available".into());
                }
                let mem = CreateCompatibleDC(screen);
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = w as i32;
                bi.bmiHeader.biHeight = -(h as i32);
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                let mut bits: *mut core::ffi::c_void = null_mut();
                let bmp = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                if bmp.is_null() || bits.is_null() {
                    DeleteDC(mem);
                    ReleaseDC(null_mut(), screen);
                    return Err("cannot create capture bitmap".into());
                }
                let old = SelectObject(mem, bmp);
                if (src.2, src.3) != (w as i32, h as i32) {
                    SetStretchBltMode(mem, HALFTONE);
                    SetBrushOrgEx(mem, 0, 0, null_mut());
                }
                Ok(Grabber { screen, mem, bmp, old, bits: bits as *mut u8, src, w, h, cursor })
            }
        }

        /// Copies the screen now; the BGRA pixels stay valid until the next call.
        pub fn grab(&mut self) -> &[u8] {
            let (x, y, sw, sh) = self.src;
            let (w, h) = (self.w as i32, self.h as i32);
            unsafe {
                if (sw, sh) == (w, h) {
                    BitBlt(self.mem, 0, 0, w, h, self.screen, x, y, SRCCOPY);
                } else {
                    StretchBlt(self.mem, 0, 0, w, h, self.screen, x, y, sw, sh, SRCCOPY);
                }
                if self.cursor {
                    self.draw_cursor();
                }
                GdiFlush();
                std::slice::from_raw_parts(self.bits, self.w * self.h * 4)
            }
        }

        unsafe fn draw_cursor(&self) {
            let mut ci: CURSORINFO = std::mem::zeroed();
            ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
                return;
            }
            let mut ii: ICONINFO = std::mem::zeroed();
            if GetIconInfo(ci.hCursor, &mut ii) == 0 {
                return;
            }
            // cursor size from its mask (a monochrome cursor's mask holds two images, one over the other)
            let mut bm: BITMAP = std::mem::zeroed();
            let mut cw = 32;
            let mut chh = 32;
            if !ii.hbmMask.is_null() && GetObjectW(ii.hbmMask, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as *mut _) != 0 {
                cw = bm.bmWidth;
                chh = if ii.hbmColor.is_null() { bm.bmHeight / 2 } else { bm.bmHeight };
            }
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask);
            }
            if !ii.hbmColor.is_null() {
                DeleteObject(ii.hbmColor);
            }
            let (x, y, sw, sh) = self.src;
            let kx = self.w as f64 / sw as f64;
            let ky = self.h as f64 / sh as f64;
            let POINT { x: px, y: py } = ci.ptScreenPos;
            let dx = ((px - ii.xHotspot as i32 - x) as f64 * kx).round() as i32;
            let dy = ((py - ii.yHotspot as i32 - y) as f64 * ky).round() as i32;
            let dw = ((cw as f64 * kx).round() as i32).max(1);
            let dh = ((chh as f64 * ky).round() as i32).max(1);
            DrawIconEx(self.mem, dx, dy, ci.hCursor, dw, dh, 0, null_mut(), DI_NORMAL);
        }
    }

    impl Drop for Grabber {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.mem, self.old);
                DeleteObject(self.bmp);
                DeleteDC(self.mem);
                ReleaseDC(null_mut(), self.screen);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{monitors, Grabber};

#[cfg(not(windows))]
pub fn monitors() -> Vec<Monitor> {
    Vec::new()
}

#[cfg(not(windows))]
pub struct Grabber {
    pub w: usize,
    pub h: usize,
    buf: Vec<u8>,
}

#[cfg(not(windows))]
impl Grabber {
    pub fn new(_src: (i32, i32, i32, i32), w: usize, h: usize, _cursor: bool) -> Result<Self, String> {
        Err("screen capture works on Windows only".into())
    }
    pub fn grab(&mut self) -> &[u8] {
        &self.buf
    }
}

/// Output size for a source of `w`×`h` limited to `max_h` lines (0 — as is); both sides even.
pub fn out_size(w: i32, h: i32, max_h: u32) -> (usize, usize) {
    let (mut ow, mut oh) = (w.max(2) as f64, h.max(2) as f64);
    if max_h > 0 && oh > max_h as f64 {
        ow = ow * max_h as f64 / oh;
        oh = max_h as f64;
    }
    // OpenH264 limit: 3840×2160 (or turned)
    let k = (3840.0 / ow.max(oh)).min(2160.0 / ow.min(oh)).min(1.0);
    let even = |v: f64| ((v * k).round() as usize / 2 * 2).max(2);
    (even(ow), even(oh))
}
