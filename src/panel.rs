//! The shared base of GammaDim's two panels (brightness slider and Schedule):
//! a borderless Windows 11-style panel near the tray with rounded corners,
//! light/dark theme, accent colour, per-monitor DPI and double-buffered drawing.
//! It closes on Esc or a click elsewhere.
//!
//! Everything is drawn onto an off-screen bitmap and copied to the window in
//! one go, so the panel itself never flickers either.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW,
    EndPaint, GetMonitorInfoW, HDC, HFONT, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDrawEllipse, GdipDrawPath, GdipFillEllipse, GdipFillPath, GdipFillRectangle,
    GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdiplusStartup, GdiplusStartupInput,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetCursorPos, HCURSOR, HWND_TOPMOST, IDC_ARROW,
    IDC_HAND, LoadCursorW, RegisterClassW, SW_HIDE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow,
    WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WNDCLASSW, WNDPROC,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::wide;

/// Panel width and padding in device-independent pixels (scaled by the monitor's DPI).
pub const WIDTH: f64 = 520.0;
pub const PAD: f64 = 16.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const ICON_FONT: &str = "Segoe Fluent Icons";
const TEXT_FONT: &str = "Segoe UI";

pub type Rgb = (u8, u8, u8);
/// left, top, right, bottom
pub type Rect = (f64, f64, f64, f64);

// ---------------------------------------------------------------- theme

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Rgb,
    pub text: Rgb,
    pub subtext: Rgb,
    pub rail: Rgb,
    pub thumb: Rgb,
    pub thumb_border: Rgb,
    pub tile: Rgb,
    pub tile_hover: Rgb,
    pub tile_border: Rgb,
    pub on_accent: Rgb,
    pub accent: Rgb,
}

const DARK: Theme = Theme {
    bg: (44, 44, 44),
    text: (255, 255, 255),
    subtext: (200, 200, 200),
    rail: (138, 138, 138),
    thumb: (69, 69, 69),
    thumb_border: (88, 88, 88),
    tile: (58, 58, 58),
    tile_hover: (66, 66, 66),
    tile_border: (76, 76, 76),
    on_accent: (0, 0, 0),
    accent: (76, 194, 255),
};

const LIGHT: Theme = Theme {
    bg: (243, 243, 243),
    text: (0, 0, 0),
    subtext: (80, 80, 80),
    rail: (134, 134, 134),
    thumb: (255, 255, 255),
    thumb_border: (214, 214, 214),
    tile: (251, 251, 251),
    tile_hover: (245, 245, 245),
    tile_border: (225, 225, 225),
    on_accent: (255, 255, 255),
    accent: (0, 95, 184),
};

/// Pick light/dark like the taskbar does, and use the Windows accent colour.
fn read_theme() -> Theme {
    let mut light: u32 = 0;
    let mut size = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut light as *mut u32).cast(),
            &mut size,
        )
    } == 0;
    let light = ok && light == 1;
    let mut theme = if light { LIGHT } else { DARK };
    // AccentPalette = 8 RGBA colours, light shades first; Windows uses a light shade in dark mode
    let mut pal = [0u8; 64];
    let mut size = pal.len() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent").as_ptr(),
            wide("AccentPalette").as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            pal.as_mut_ptr().cast(),
            &mut size,
        )
    } == 0;
    let i = if light { 4 } else { 1 };
    if ok && size as usize >= i * 4 + 3 {
        theme.accent = (pal[i * 4], pal[i * 4 + 1], pal[i * 4 + 2]);
    }
    theme
}

fn argb(c: Rgb) -> u32 {
    0xFF00_0000 | (c.0 as u32) << 16 | (c.1 as u32) << 8 | c.2 as u32
}

fn colorref(c: Rgb) -> u32 {
    c.0 as u32 | (c.1 as u32) << 8 | (c.2 as u32) << 16
}

/// Signed mouse coordinates from lParam.
pub fn xy(lparam: LPARAM) -> (f64, f64) {
    ((lparam & 0xFFFF) as u16 as i16 as f64, ((lparam >> 16) & 0xFFFF) as u16 as i16 as f64)
}

pub fn inside(r: &Rect, x: f64, y: f64, grow: f64) -> bool {
    r.0 - grow <= x && x <= r.2 + grow && r.1 - grow <= y && y <= r.3 + grow
}

// --------------------------------------------------------------- painter

/// Small helper around GDI+ for anti-aliased shapes.
pub struct Painter {
    g: *mut windows_sys::Win32::Graphics::GdiPlus::GpGraphics,
}

impl Painter {
    pub fn new(hdc: HDC) -> Self {
        let mut g = null_mut();
        unsafe {
            GdipCreateFromHDC(hdc, &mut g);
            GdipSetSmoothingMode(g, 4); // anti-alias
            GdipSetPixelOffsetMode(g, 4); // half-pixel accurate
        }
        Self { g }
    }

    pub fn rect(&self, x: f64, y: f64, w: f64, h: f64, color: Rgb) {
        unsafe {
            let mut b = null_mut();
            GdipCreateSolidFill(argb(color), &mut b);
            GdipFillRectangle(self.g, b.cast(), x as f32, y as f32, w as f32, h as f32);
            GdipDeleteBrush(b.cast());
        }
    }

    pub fn circle(&self, cx: f64, cy: f64, r: f64, fill: Rgb, border: Option<Rgb>, width: f64) {
        let (x, y, d) = ((cx - r) as f32, (cy - r) as f32, (2.0 * r) as f32);
        unsafe {
            let mut b = null_mut();
            GdipCreateSolidFill(argb(fill), &mut b);
            GdipFillEllipse(self.g, b.cast(), x, y, d, d);
            GdipDeleteBrush(b.cast());
            if let Some(border) = border {
                let mut p = null_mut();
                GdipCreatePen1(argb(border), width as f32, 2, &mut p);
                GdipDrawEllipse(self.g, p, x, y, d, d);
                GdipDeletePen(p);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn round_rect(&self, x: f64, y: f64, w: f64, h: f64, r: f64, fill: Rgb, border: Option<Rgb>, width: f64) {
        let (x, y, w, h, d) = (x as f32, y as f32, w as f32, h as f32, (2.0 * r) as f32);
        unsafe {
            let mut path = null_mut();
            GdipCreatePath(0, &mut path);
            GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
            let mut b = null_mut();
            GdipCreateSolidFill(argb(fill), &mut b);
            GdipFillPath(self.g, b.cast(), path);
            GdipDeleteBrush(b.cast());
            if let Some(border) = border {
                let mut p = null_mut();
                GdipCreatePen1(argb(border), width as f32, 2, &mut p);
                GdipDrawPath(self.g, p, path);
                GdipDeletePen(p);
            }
            GdipDeletePath(path);
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe { GdipDeleteGraphics(self.g) };
    }
}

// ----------------------------------------------------------------- fonts

#[derive(Clone, Copy)]
pub enum Font {
    Icon = 0,
    IconSmall,
    Text,
    Value,
    Title,
    Small,
}

// ------------------------------------------------------------------ base

pub struct PanelBase {
    pub hwnd: HWND,
    pub visible: bool,
    pub hidden_at: Option<Instant>,
    pub tracking_leave: bool,
    pub scale: f64,
    fonts: Vec<HFONT>,
    /// Screen point the panel sits above (the tray icon / cursor).
    pub anchor: POINT,
    pub theme: Theme,
    pub cursor_arrow: HCURSOR,
    pub cursor_hand: HCURSOR,
}

static GDIPLUS: Once = Once::new();

impl PanelBase {
    pub fn new() -> Self {
        Self {
            hwnd: null_mut(),
            visible: false,
            hidden_at: None,
            tracking_leave: false,
            scale: 1.0,
            fonts: Vec::new(),
            anchor: POINT { x: 0, y: 0 },
            theme: read_theme(),
            cursor_arrow: null_mut(),
            cursor_hand: null_mut(),
        }
    }

    /// Create the (hidden) window. Messages go to `wndproc`.
    pub fn create(&mut self, class_name: &str, wndproc: WNDPROC) {
        GDIPLUS.call_once(|| unsafe {
            let mut token = 0usize;
            let mut input: GdiplusStartupInput = zeroed();
            input.GdiplusVersion = 1;
            GdiplusStartup(&mut token, &input, null_mut());
        });
        unsafe {
            let hinst = GetModuleHandleW(null());
            self.cursor_arrow = LoadCursorW(null_mut(), IDC_ARROW);
            self.cursor_hand = LoadCursorW(null_mut(), IDC_HAND);
            let class = wide(class_name);
            let wc = WNDCLASSW {
                lpfnWndProc: wndproc,
                hInstance: hinst,
                hCursor: self.cursor_arrow,
                lpszClassName: class.as_ptr(),
                ..zeroed()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class.as_ptr(),
                wide("GammaDim").as_ptr(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            self.hwnd = hwnd;
            let pref: i32 = 2; // DWMWCP_ROUND: Windows 11 rounded corners + shadow
            DwmSetWindowAttribute(hwnd, 33, (&pref as *const i32).cast(), 4);
        }
    }

    /// The click that closed it shouldn't reopen it.
    pub fn hidden_recently(&self) -> bool {
        self.hidden_at.is_some_and(|t| t.elapsed() < Duration::from_millis(300))
    }

    /// Before showing: remember where, and pick up the monitor's DPI and the theme.
    pub fn prepare_show(&mut self, anchor: Option<POINT>) {
        self.anchor = anchor.unwrap_or_else(|| {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            pt
        });
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        unsafe {
            let mon = MonitorFromPoint(self.anchor, MONITOR_DEFAULTTONEAREST);
            GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        }
        self.set_scale(dpi_x as f64 / 96.0);
        self.theme = read_theme();
        self.visible = true;
    }

    /// Size and position: just above the taskbar near the anchor, fully inside the screen.
    pub fn place(&self, size: (f64, f64)) {
        let mut info: MONITORINFO = unsafe { zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        unsafe { GetMonitorInfoW(MonitorFromPoint(self.anchor, MONITOR_DEFAULTTONEAREST), &mut info) };
        let (s, work, pt) = (self.scale, info.rcWork, self.anchor);
        let (w, h, m) = ((size.0 * s).round() as i32, (size.1 * s).round() as i32, (12.0 * s).round() as i32);
        let x = (work.left + m).max((pt.x - w.div_euclid(2)).min(work.right - w - m));
        let y = (work.top + m).max((pt.y - h - m).min(work.bottom - h - m));
        let flags = if self.visible { SWP_SHOWWINDOW } else { 0 };
        unsafe { SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w, h, flags) };
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.hidden_at = Some(Instant::now());
        let hwnd = self.hwnd;
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }

    /// Redraw (when level/tint/schedule change elsewhere).
    pub fn refresh(&self) {
        if self.visible {
            unsafe { InvalidateRect(self.hwnd, null(), 0) };
        }
    }

    fn set_scale(&mut self, scale: f64) {
        if scale != self.scale || self.fonts.is_empty() {
            for f in self.fonts.drain(..) {
                unsafe { DeleteObject(f) };
            }
            self.scale = scale;
            let font = |face: &str, size: f64, weight: i32| unsafe {
                CreateFontW(
                    -((size * scale).round() as i32),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    wide(face).as_ptr(),
                )
            };
            // in the order of `Font`
            self.fonts = vec![
                font(ICON_FONT, 16.0, 400),
                font(ICON_FONT, 14.0, 400),
                font(TEXT_FONT, 14.0, 400),
                font(TEXT_FONT, 14.0, 600),
                font(TEXT_FONT, 16.0, 600),
                font(TEXT_FONT, 12.0, 400),
            ];
        }
    }

    /// Paint with double buffering: `draw` paints onto an off-screen bitmap of (w, h).
    pub fn paint(&self, draw: impl FnOnce(HDC, i32, i32)) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(self.hwnd, &mut rc);
            let (w, h) = (rc.right, rc.bottom);
            let mem = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, w, h);
            let old = SelectObject(mem, bmp);
            draw(mem, w, h);
            BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY); // one copy = no flicker
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(self.hwnd, &ps);
        }
    }

    pub fn text(&self, hdc: HDC, rect: Rect, string: &str, font: Font, color: Rgb, flags: u32) {
        let Some(&f) = self.fonts.get(font as usize) else { return };
        unsafe {
            SetBkMode(hdc, TRANSPARENT as _);
            SelectObject(hdc, f);
            SetTextColor(hdc, colorref(color));
            let mut r = RECT {
                left: rect.0.round() as i32,
                top: rect.1.round() as i32,
                right: rect.2.round() as i32,
                bottom: rect.3.round() as i32,
            };
            let mut s: Vec<u16> = string.encode_utf16().collect();
            DrawTextW(hdc, s.as_mut_ptr(), s.len() as i32, &mut r, flags | DT_NOPREFIX | DT_VCENTER | DT_SINGLELINE);
        }
    }

    #[allow(dead_code)]
    pub fn text_wrapped(&self, hdc: HDC, rect: Rect, string: &str, font: Font, color: Rgb) {
        self.text(hdc, rect, string, font, color, DT_WORDBREAK);
    }

    /// Ask for WM_MOUSELEAVE so hover clears when the mouse leaves.
    pub fn track_leave(&mut self) {
        if !self.tracking_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            self.tracking_leave = unsafe { TrackMouseEvent(&mut tme) } != 0;
        }
    }
}

/// What each panel adds to the base.
pub trait Panel {
    fn base(&mut self) -> &mut PanelBase;
    fn draw(&mut self, hdc: HDC, w: i32, h: i32);
    /// Mouse/keyboard; true if handled.
    fn input(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool;
    fn hide(&mut self);
    /// Clear the hover highlight; true if there was one.
    fn clear_hover(&mut self) -> bool;
}

/// The message handling both panels share. `get` returns the panel (looked up
/// fresh each time, because these messages can arrive while another handler runs).
pub fn handle<P: Panel + 'static>(
    get: fn() -> Option<&'static mut P>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(panel) = get() else { return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) } };
    match msg {
        WM_PAINT => {
            let base: *const PanelBase = panel.base();
            // draw() needs the panel itself, so paint through a raw pointer to the base
            unsafe { &*base }.paint(|hdc, w, h| panel.draw(hdc, w, h));
            0
        }
        WM_ERASEBKGND => 1, // we paint the whole window ourselves
        WM_ACTIVATE if wparam & 0xFFFF == 0 => {
            panel.hide(); // clicked somewhere else
            0
        }
        WM_MOUSELEAVE => {
            panel.base().tracking_leave = false;
            if panel.clear_hover() {
                panel.base().refresh();
            }
            0
        }
        WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
            panel.hide();
            0
        }
        _ => {
            if panel.input(msg, wparam, lparam) {
                0
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }
}
