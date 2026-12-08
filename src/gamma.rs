//! Driver-level dimming through the display gamma ramp (SetDeviceGammaRamp).
//!
//! The gamma ramp is a lookup table the graphics driver applies to every pixel
//! as it is sent to the panel. Scaling it down dims *everything* on that display,
//! with no overlay window, so nothing flickers when windows change.
//!
//! Windows only accepts ramps that stay "close" to normal unless the registry
//! value GdiIcmGammaRange = 256 is set (the default limit is about 50%).
//! [`apply_to_display`] handles that: if Windows refuses the requested ramp it
//! raises the floor in 1% steps until Windows accepts it, and reports the level
//! that was actually applied.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null;

use windows_sys::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, EnumDisplayDevicesW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
};
use windows_sys::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};

/// Warm-tint strength presets: how much green and blue are reduced (0..1).
/// Red is left alone, so the screen shifts toward an amber evening colour.
pub fn tint_strength(name: &str) -> (f64, f64) {
    match name {
        "low" => (0.08, 0.25),
        "high" => (0.22, 0.58),
        _ => (0.15, 0.42), // "medium", and anything unknown
    }
}

/// Brightness multiplier for (red, green, blue), each 0..1.
pub fn channel_multipliers(level: f64, tint_on: bool, strength: &str) -> [f64; 3] {
    let (g_cut, b_cut) = if tint_on { tint_strength(strength) } else { (0.0, 0.0) };
    [level, level * (1.0 - g_cut), level * (1.0 - b_cut)]
}

/// Red, green and blue lookup tables, 256 entries each (0..=65535).
pub type Ramp = [[u16; 256]; 3];

/// A display's device name, e.g. `\\.\DISPLAY1`, null-terminated UTF-16.
pub type DisplayName = [u16; 32];

/// All displays attached to the desktop.
pub fn list_displays() -> Vec<DisplayName> {
    let mut names = Vec::new();
    let mut i = 0;
    loop {
        let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
        dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(null(), i, &mut dd, 0) } == 0 {
            return names;
        }
        if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0 {
            names.push(dd.DeviceName);
        }
        i += 1;
    }
}

/// Linear ramp: entry i = i * 257 * multiplier (257 maps 0..255 onto 0..65535).
pub fn build_ramp(mults: [f64; 3]) -> Ramp {
    let mut ramp = [[0u16; 256]; 3];
    for (ch, m) in mults.iter().enumerate() {
        for i in 0..256 {
            ramp[ch][i] = ((i as f64) * 257.0 * m).min(65535.0) as u16;
        }
    }
    ramp
}

/// Opens a device context for one display and closes it when dropped.
struct DisplayDc(*mut c_void);

impl DisplayDc {
    fn open(name: &DisplayName) -> Option<Self> {
        let hdc = unsafe { CreateDCW(null(), name.as_ptr(), null(), null()) };
        if hdc.is_null() { None } else { Some(Self(hdc)) }
    }
}

impl Drop for DisplayDc {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.0) };
    }
}

/// Read the current gamma ramp of one display.
pub fn read_ramp(name: &DisplayName) -> Option<Ramp> {
    let dc = DisplayDc::open(name)?;
    let mut ramp = [[0u16; 256]; 3];
    let ok = unsafe { GetDeviceGammaRamp(dc.0, ramp.as_mut_ptr() as *mut c_void) };
    (ok != 0).then_some(ramp)
}

/// Write a ramp to one display. True if Windows and the driver accepted it.
pub fn set_ramp(name: &DisplayName, ramp: &Ramp) -> bool {
    match DisplayDc::open(name) {
        Some(dc) => unsafe { SetDeviceGammaRamp(dc.0, ramp.as_ptr() as *const c_void) != 0 },
        None => false,
    }
}

/// True if two ramps match (small tolerance in case a driver rounds values).
pub fn ramps_equal(a: &Ramp, b: &Ramp) -> bool {
    const TOLERANCE: i32 = 2;
    let close = |x: u16, y: u16| (x as i32 - y as i32).abs() <= TOLERANCE;
    // Sampling every 5th entry is plenty to detect a reset.
    (0..3).all(|ch| (0..256).step_by(5).all(|i| close(a[ch][i], b[ch][i])))
        && close(a[0][255], b[0][255])
}

/// Apply the dim (level 0..1) and warm tint to one display.
///
/// Returns the ramp that was applied and the level it amounts to, or `None` if
/// nothing was accepted. If Windows rejects the ramp (its safety limit), each
/// channel's multiplier is raised to at least `floor` in 1% steps until it is
/// accepted, so the user gets the darkest result Windows allows instead of nothing.
pub fn apply_to_display(
    name: &DisplayName,
    level: f64,
    tint_on: bool,
    strength: &str,
) -> Option<(Ramp, f64)> {
    let mults = channel_multipliers(level, tint_on, strength);
    let ramp = build_ramp(mults);
    if set_ramp(name, &ramp) {
        return Some((ramp, level));
    }
    let lowest = mults.iter().cloned().fold(f64::INFINITY, f64::min);
    let mut floor_pct = (lowest * 100.0).round() as i32;
    while floor_pct < 100 {
        floor_pct += 1;
        let floor = floor_pct as f64 / 100.0;
        let ramp = build_ramp(mults.map(|m| m.max(floor)));
        if set_ramp(name, &ramp) {
            return Some((ramp, level.max(floor)));
        }
    }
    None
}

/// Put every display back to a normal (identity) ramp. Safe to call any time.
pub fn restore_all() {
    let identity = build_ramp([1.0; 3]);
    for name in list_displays() {
        set_ramp(&name, &identity);
    }
}
