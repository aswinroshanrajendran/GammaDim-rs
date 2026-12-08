//! The tray icon handle, drawn from the artwork in icon_pixels.rs.

use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, HICON, SM_CXSMICON,
};

use crate::icon_pixels;

/// Create a Windows icon handle sized for the tray at the current DPI.
pub fn make_hicon(level: f64, warm: bool) -> HICON {
    let size = match unsafe { GetSystemMetrics(SM_CXSMICON) } {
        s if s > 0 => s as u32,
        _ => 16,
    };
    let data = icon_pixels::dib(size, level, warm);
    unsafe {
        CreateIconFromResourceEx(
            data.as_ptr(),
            data.len() as u32,
            1,
            0x0003_0000,
            size as i32,
            size as i32,
            0,
        )
    }
}
