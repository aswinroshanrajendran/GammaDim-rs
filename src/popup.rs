//! The brightness slider panel that opens when you left-click the tray icon.
//!
//! Styled like the Windows 11 quick-settings flyout (follows light/dark mode and
//! your accent colour).
//!
//!     drag / click the slider  : set brightness (applied live while dragging)
//!     mouse wheel              : +/- 5%
//!     arrow keys               : +/- 1%     Page Up / Page Down : +/- 10%
//!     Warm tint button         : tint on/off
//!     Strength button          : Low -> Medium -> High
//!     Schedule button          : opens the Schedule panel (schedulepanel.rs)
//!     Esc or click elsewhere   : close

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{DT_CENTER, DT_END_ELLIPSIS, DT_RIGHT, HDC};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR,
    VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SetCursor, WM_CAPTURECHANGED, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL,
};

use crate::panel::{Font, PAD, Painter, Panel, PanelBase, Rect, WIDTH, handle, inside, xy};
use crate::{MIN_LEVEL, app, app_opt, capitalize};

const HEIGHT: f64 = 120.0;
const GLYPH_SUN: &str = "\u{E706}";
const GLYPH_MOON: &str = "\u{E708}";
const GLYPH_WARM: &str = "\u{E790}";
const GLYPH_CLOCK: &str = "\u{E823}";
pub const CLASS_NAME: &str = "GammaDimSliderPopup";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Track,
    Thumb,
    Tint,
    Strength,
    Schedule,
}

struct Layout {
    icon: Rect,
    value: Rect,
    /// x0, x1, centre y
    track: (f64, f64, f64),
    tint: Rect,
    strength: Rect,
    schedule: Rect,
}

pub struct SliderPopup {
    pub base: PanelBase,
    dragging: bool,
    hover: Option<Part>,
}

fn popup() -> Option<&'static mut SliderPopup> {
    app_opt().map(|a| &mut a.popup)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    handle(popup, hwnd, msg, wparam, lparam)
}

impl SliderPopup {
    pub fn new() -> Self {
        Self { base: PanelBase::new(), dragging: false, hover: None }
    }

    pub fn create(&mut self) {
        self.base.create(CLASS_NAME, Some(wndproc));
    }

    pub fn toggle(&mut self) {
        if self.base.visible {
            self.hide();
        } else if !self.base.hidden_recently() {
            self.show(None);
        }
    }

    pub fn show(&mut self, anchor: Option<POINT>) {
        self.base.prepare_show(anchor);
        self.base.place((WIDTH, HEIGHT));
        let hwnd = self.base.hwnd;
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd) };
        if let Some(p) = popup() {
            p.base.refresh();
        }
    }

    pub fn refresh(&self) {
        self.base.refresh();
    }

    // ------------------------------------------------------------ layout
    fn layout(&self) -> Layout {
        let s = self.base.scale;
        let pad = PAD * s;
        let (row1_top, row1_h) = (pad, 32.0 * s);
        let cy = row1_top + row1_h / 2.0;
        let (track_x0, track_x1) = (pad + 36.0 * s, WIDTH * s - pad - 56.0 * s);
        let (row2_top, row2_h) = (row1_top + row1_h + 12.0 * s, 40.0 * s);
        let tile_w = (WIDTH * s - 2.0 * pad - 16.0 * s) / 3.0;
        Layout {
            icon: (pad, row1_top, pad + 24.0 * s, row1_top + row1_h),
            value: (WIDTH * s - pad - 48.0 * s, row1_top, WIDTH * s - pad, row1_top + row1_h),
            track: (track_x0, track_x1, cy),
            tint: (pad, row2_top, pad + tile_w, row2_top + row2_h),
            strength: (pad + tile_w + 8.0 * s, row2_top, pad + 2.0 * tile_w + 8.0 * s, row2_top + row2_h),
            schedule: (pad + 2.0 * tile_w + 16.0 * s, row2_top, WIDTH * s - pad, row2_top + row2_h),
        }
    }

    fn level_to_x(level: i32, lay: &Layout) -> f64 {
        let (x0, x1, _) = lay.track;
        let lo = MIN_LEVEL as f64;
        x0 + (level as f64 - lo) / (100.0 - lo) * (x1 - x0)
    }

    fn x_to_level(x: f64, lay: &Layout) -> i32 {
        let (x0, x1, _) = lay.track;
        let lo = MIN_LEVEL as f64;
        let frac = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        (lo + frac * (100.0 - lo)).round_ties_even() as i32
    }

    fn hit(&self, x: f64, y: f64) -> Option<Part> {
        let (lay, s) = (self.layout(), self.base.scale);
        let (x0, x1, cy) = lay.track;
        if x0 - 12.0 * s <= x && x <= x1 + 12.0 * s && (y - cy).abs() <= 14.0 * s {
            return Some(Part::Track);
        }
        [(Part::Tint, lay.tint), (Part::Strength, lay.strength), (Part::Schedule, lay.schedule)]
            .into_iter()
            .find(|(_, r)| inside(r, x, y, 0.0))
            .map(|(p, _)| p)
    }

    // ------------------------------------------------------------ input
    fn drag_to(&mut self, x: f64) {
        let level = Self::x_to_level(x, &self.layout());
        if level != app().cfg.level {
            app().preview_level(level); // applies gamma live, saves on release
        }
        self.base.refresh();
    }

    fn end_drag(&mut self) {
        self.dragging = false;
        let hwnd = self.base.hwnd;
        unsafe {
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
        }
        app().commit_level();
        if let Some(p) = popup() {
            p.base.refresh();
        }
    }

    fn update_hover(&mut self, x: f64, y: f64) {
        let mut hit = self.hit(x, y);
        if hit == Some(Part::Track) {
            let lay = self.layout();
            let near_thumb = (x - Self::level_to_x(app().cfg.level, &lay)).abs() <= 12.0 * self.base.scale;
            hit = near_thumb.then_some(Part::Thumb);
        }
        if hit != self.hover {
            self.hover = hit;
            self.base.refresh();
        }
        self.base.track_leave();
    }
}

impl Panel for SliderPopup {
    fn base(&mut self) -> &mut PanelBase {
        &mut self.base
    }

    fn hide(&mut self) {
        if self.dragging {
            self.end_drag();
        }
        self.hover = None;
        self.base.hide();
    }

    fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn draw(&mut self, hdc: HDC, w: i32, h: i32) {
        let (t, s, lay) = (self.base.theme, self.base.scale, self.layout());
        let cfg = &app().cfg;
        let active = |p: Part| match p {
            Part::Tint => cfg.tint,
            Part::Schedule => cfg.schedule_on,
            _ => false,
        };
        let tiles = [(Part::Tint, lay.tint), (Part::Strength, lay.strength), (Part::Schedule, lay.schedule)];

        // --- shapes (GDI+, anti-aliased)
        {
            let p = Painter::new(hdc);
            p.rect(0.0, 0.0, w as f64, h as f64, t.bg);
            let (x0, x1, cy) = lay.track;
            let tx = Self::level_to_x(cfg.level, &lay);
            let rail_h = 4.0 * s;
            p.round_rect(x0, cy - rail_h / 2.0, x1 - x0, rail_h, rail_h / 2.0, t.rail, None, 1.0);
            p.round_rect(x0, cy - rail_h / 2.0, rail_h.max(tx - x0), rail_h, rail_h / 2.0, t.accent, None, 1.0);
            p.circle(tx, cy, 10.0 * s, t.thumb, Some(t.thumb_border), s.max(1.0));
            let inner = if self.dragging {
                5.0 * s
            } else if self.hover == Some(Part::Thumb) {
                7.0 * s
            } else {
                6.0 * s
            };
            p.circle(tx, cy, inner, t.accent, None, 1.0);
            for (part, (l, tp, r, b)) in tiles {
                let on = active(part);
                let fill = if on {
                    t.accent
                } else if self.hover == Some(part) {
                    t.tile_hover
                } else {
                    t.tile
                };
                let border = if on { None } else { Some(t.tile_border) };
                p.round_rect(l + 0.5, tp + 0.5, r - l - 1.0, b - tp - 1.0, 6.0 * s, fill, border, s.max(1.0));
            }
        }

        // --- text (GDI, ClearType)
        let base = &self.base;
        base.text(hdc, lay.icon, GLYPH_SUN, Font::Icon, t.text, DT_CENTER);
        base.text(hdc, lay.value, &format!("{}%", cfg.level), Font::Value, t.text, DT_RIGHT);
        let labels = [
            (Part::Tint, GLYPH_MOON, format!("Warm tint {}", if cfg.tint { "on" } else { "off" })),
            (Part::Strength, GLYPH_WARM, format!("Strength: {}", capitalize(&cfg.tint_strength))),
            (Part::Schedule, GLYPH_CLOCK, format!("Schedule {}", if cfg.schedule_on { "on" } else { "off" })),
        ];
        for ((part, glyph, label), (_, (l, tp, r, b))) in labels.iter().zip(tiles) {
            let on = active(*part);
            let fg = if on { t.on_accent } else { t.text };
            let icon_fg = if on || *part != Part::Strength { fg } else { t.subtext };
            base.text(hdc, (l + 12.0 * s, tp, l + 34.0 * s, b), glyph, Font::IconSmall, icon_fg, 0);
            base.text(hdc, (l + 38.0 * s, tp, r - 4.0 * s, b), label, Font::Text, fg, DT_END_ELLIPSIS);
        }
    }

    fn input(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        match msg {
            WM_LBUTTONDOWN => {
                let (x, y) = xy(lparam);
                match self.hit(x, y) {
                    Some(Part::Track) => {
                        self.dragging = true;
                        unsafe { SetCapture(self.base.hwnd) };
                        if let Some(p) = popup() {
                            p.drag_to(x);
                        }
                    }
                    Some(Part::Tint) => app().toggle_tint(),
                    Some(Part::Strength) => app().cycle_strength(),
                    Some(Part::Schedule) => {
                        let anchor = self.base.anchor;
                        crate::open_schedule(Some(anchor));
                    }
                    _ => {}
                }
                true
            }
            WM_MOUSEMOVE => {
                let (x, y) = xy(lparam);
                if self.dragging {
                    self.drag_to(x);
                } else {
                    self.update_hover(x, y);
                    let clickable = matches!(self.hit(x, y), Some(Part::Tint | Part::Strength | Part::Schedule));
                    unsafe { SetCursor(if clickable { self.base.cursor_hand } else { self.base.cursor_arrow }) };
                }
                true
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if self.dragging {
                    self.end_drag();
                }
                true
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16;
                let level = app().cfg.level;
                app().set_level(level + if delta > 0 { 5 } else { -5 });
                true
            }
            WM_KEYDOWN => {
                let step = match wparam as u16 {
                    VK_RIGHT | VK_UP => Some(1),
                    VK_LEFT | VK_DOWN => Some(-1),
                    VK_PRIOR => Some(10),
                    VK_NEXT => Some(-10),
                    VK_HOME => Some(100),
                    VK_END => Some(-100),
                    _ => None,
                };
                if let Some(step) = step {
                    let level = app().cfg.level;
                    app().set_level(level + step);
                }
                true
            }
            _ => false,
        }
    }
}
