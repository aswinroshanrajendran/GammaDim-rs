//! The Schedule panel: a Windows 11-style panel (same look as the slider panel) for
//! changing the brightness and warm tint automatically at set times of day.
//!
//!     < Schedule                                   Off [switch]
//!     Fades gently at each time. Changes you make by hand stay until the next one.
//!     Scroll on a time: 15 min steps (hold Shift for 5 min).
//!     +----------------------------------------------------------+
//!     |  <  9:00 PM  >    -------o------   70%    [moon]  [bin]  |   one card per time
//!     +----------------------------------------------------------+
//!     [ + Add time ]
//!
//!     < / >, or the mouse wheel over the time   : 15 minutes earlier / later
//!     Shift + mouse wheel over the time         : 5 minutes (fine-tuning)
//!     drag the mini slider, or wheel over it    : brightness (10-100%)
//!     moon button                               : warm tint on/off for that time
//!     bin button                                : remove that time
//!     switch                                    : schedule on/off
//!     back arrow                                : return to the brightness slider
//!     Esc or click elsewhere                    : close
//!
//! Every change is saved and takes effect immediately (no Save button), like Windows quick settings.

use std::ptr::null;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SYSTEMTIME, WPARAM};
use windows_sys::Win32::Globalization::GetTimeFormatEx;
use windows_sys::Win32::Graphics::Gdi::{DT_CENTER, DT_RIGHT, HDC, ScreenToClient};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SetCursor, SetForegroundWindow, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL,
};

use crate::panel::{Font, PAD, Painter, Panel, PanelBase, Rect, WIDTH, handle, inside, xy};
use crate::schedule::{self, MAX_RULES, Rule};
use crate::{MIN_LEVEL, app, app_opt};

const ROW_H: f64 = 48.0;
const ROW_GAP: f64 = 8.0;
const ADD_H: f64 = 36.0;
const HEADER_H: f64 = 100.0;
const GLYPH_BACK: &str = "\u{E72B}";
const GLYPH_LEFT: &str = "\u{E76B}";
const GLYPH_RIGHT: &str = "\u{E76C}";
const GLYPH_MOON: &str = "\u{E708}";
const GLYPH_DELETE: &str = "\u{E74D}";
const GLYPH_ADD: &str = "\u{E710}";
/// Minutes per click / wheel notch.
const TIME_STEP: i32 = 15;
/// Minutes per wheel notch while Shift is held.
const FINE_TIME_STEP: i32 = 5;
/// In WM_MOUSEWHEEL's wParam: Shift is down.
const MK_SHIFT: usize = 0x0004;
pub const CLASS_NAME: &str = "GammaDimSchedulePanel";

/// "23:00" -> "11:00 PM" (or "23:00"), the way the user's clock shows times.
pub fn display_time(hhmm: &str) -> String {
    let (h, m) = (hhmm[..2].parse().unwrap_or(0), hhmm[3..].parse().unwrap_or(0));
    let st = SYSTEMTIME {
        wYear: 2026,
        wMonth: 1,
        wDayOfWeek: 0,
        wDay: 1,
        wHour: h,
        wMinute: m,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut buf = [0u16; 40];
    let n = unsafe { GetTimeFormatEx(null(), 0x2, &st, null(), buf.as_mut_ptr(), 40) }; // TIME_NOSECONDS
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize - 1])
    } else {
        hhmm.to_string()
    }
}

/// "23:50" + 15 -> "00:05" (wraps around midnight).
pub fn shift_time(hhmm: &str, minutes: i32) -> String {
    let (h, m): (i32, i32) = (hhmm[..2].parse().unwrap_or(0), hhmm[3..].parse().unwrap_or(0));
    let total = (h * 60 + m + minutes).rem_euclid(24 * 60);
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Back,
    Switch,
    Add,
    Card,
    Track,
    Prev,
    Time,
    Next,
    Value,
    Tint,
    Delete,
}

struct RowLayout {
    card: Rect,
    prev: Rect,
    time: Rect,
    next: Rect,
    /// x0, x1, centre y
    track: (f64, f64, f64),
    value: Rect,
    tint: Rect,
    delete: Rect,
}

struct Layout {
    back: Rect,
    title: Rect,
    state: Rect,
    switch: Rect,
    note: Rect,
    hint: Rect,
    rows: Vec<RowLayout>,
    add: Option<Rect>,
}

pub struct SchedulePanel {
    pub base: PanelBase,
    on: bool,
    rules: Vec<Rule>,
    /// Index of the rule whose brightness slider is being dragged.
    drag_row: Option<usize>,
    hover: (Option<Part>, Option<usize>),
}

fn panel() -> Option<&'static mut SchedulePanel> {
    app_opt().map(|a| &mut a.schedule_panel)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    handle(panel, hwnd, msg, wparam, lparam)
}

impl SchedulePanel {
    pub fn new() -> Self {
        Self { base: PanelBase::new(), on: false, rules: Vec::new(), drag_row: None, hover: (None, None) }
    }

    pub fn create(&mut self) {
        self.base.create(CLASS_NAME, Some(wndproc));
    }

    pub fn show(&mut self, anchor: Option<POINT>) {
        let cfg = &app().cfg;
        self.on = cfg.schedule_on;
        // Only rules in use are shown; first time: suggested times (schedule stays off until switched on)
        let mut rules: Vec<Rule> = cfg.schedule.iter().filter(|r| r.on).cloned().collect();
        if rules.is_empty() {
            rules = schedule::default_rules();
        }
        rules.sort_by(|a, b| a.time.cmp(&b.time));
        self.rules = rules;
        self.base.prepare_show(anchor);
        self.base.place(self.size());
        let hwnd = self.base.hwnd;
        unsafe { SetForegroundWindow(hwnd) };
        if let Some(p) = panel() {
            p.base.refresh();
        }
    }

    /// Save and apply (the rule that's active right now takes effect at once if the schedule is on).
    fn commit(&mut self) {
        let rules: Vec<Rule> = self.rules.iter().map(|r| Rule { on: true, ..r.clone() }).collect();
        app().update_schedule(self.on, rules);
        self.base.refresh();
    }

    fn size(&self) -> (f64, f64) {
        let n = self.rules.len();
        let mut h = HEADER_H + n as f64 * (ROW_H + ROW_GAP);
        if n < MAX_RULES {
            h += ADD_H + ROW_GAP;
        }
        (WIDTH, h - ROW_GAP + PAD)
    }

    fn place(&self) {
        self.base.place(self.size());
    }

    // ------------------------------------------------------------ layout
    fn layout(&self) -> Layout {
        let s = self.base.scale;
        let (w, pad) = (WIDTH * s, PAD * s);
        let mut rows = Vec::new();
        let mut y = HEADER_H * s;
        for _ in &self.rules {
            let (top, bot) = (y, y + ROW_H * s);
            let cy = (top + bot) / 2.0;
            let x = pad + 8.0 * s;
            let delete = (w - pad - 8.0 * s - 32.0 * s, cy - 16.0 * s, w - pad - 8.0 * s, cy + 16.0 * s);
            let tint = (delete.0 - 6.0 * s - 36.0 * s, cy - 16.0 * s, delete.0 - 6.0 * s, cy + 16.0 * s);
            let value = (tint.0 - 10.0 * s - 44.0 * s, top, tint.0 - 10.0 * s, bot);
            rows.push(RowLayout {
                card: (pad, top, w - pad, bot),
                prev: (x, cy - 16.0 * s, x + 28.0 * s, cy + 16.0 * s),
                time: (x + 28.0 * s, top, x + 112.0 * s, bot),
                next: (x + 112.0 * s, cy - 16.0 * s, x + 140.0 * s, cy + 16.0 * s),
                track: (x + 160.0 * s, value.0 - 14.0 * s, cy),
                value,
                tint,
                delete,
            });
            y = bot + ROW_GAP * s;
        }
        Layout {
            back: (pad - 6.0 * s, pad, pad + 26.0 * s, pad + 32.0 * s),
            title: (pad + 30.0 * s, pad, w - pad - 100.0 * s, pad + 32.0 * s),
            state: (w - pad - 96.0 * s, pad, w - pad - 52.0 * s, pad + 32.0 * s),
            switch: (w - pad - 44.0 * s, pad + 6.0 * s, w - pad, pad + 26.0 * s),
            note: (pad, pad + 36.0 * s, w - pad, pad + 54.0 * s),
            hint: (pad, pad + 54.0 * s, w - pad, pad + 72.0 * s),
            rows,
            add: (self.rules.len() < MAX_RULES).then_some((pad, y, w - pad, y + ADD_H * s)),
        }
    }

    /// (Back | Switch | Add, None) or (part, Some(row)) or (None, None).
    fn hit(&self, x: f64, y: f64) -> (Option<Part>, Option<usize>) {
        let (lay, s) = (self.layout(), self.base.scale);
        let header = [(Part::Back, Some(lay.back)), (Part::Switch, Some(lay.switch)), (Part::Add, lay.add)];
        for (part, r) in header {
            if r.is_some_and(|r| inside(&r, x, y, 2.0 * s)) {
                return (Some(part), None);
            }
        }
        for (i, row) in lay.rows.iter().enumerate() {
            if !inside(&row.card, x, y, 0.0) {
                continue;
            }
            let (x0, x1, cy) = row.track;
            if x0 - 10.0 * s <= x && x <= x1 + 10.0 * s && (y - cy).abs() <= 14.0 * s {
                return (Some(Part::Track), Some(i));
            }
            let parts = [
                (Part::Prev, row.prev),
                (Part::Next, row.next),
                (Part::Time, row.time),
                (Part::Value, row.value),
                (Part::Tint, row.tint),
                (Part::Delete, row.delete),
            ];
            for (part, r) in parts {
                if inside(&r, x, y, 0.0) {
                    return (Some(part), Some(i));
                }
            }
            return (Some(Part::Card), Some(i));
        }
        (None, None)
    }

    fn level_to_x(level: i32, track: (f64, f64, f64)) -> f64 {
        let (x0, x1, _) = track;
        let lo = MIN_LEVEL as f64;
        x0 + (level as f64 - lo) / (100.0 - lo) * (x1 - x0)
    }

    fn x_to_level(x: f64, track: (f64, f64, f64)) -> i32 {
        let (x0, x1, _) = track;
        let lo = MIN_LEVEL as f64;
        (lo + ((x - x0) / (x1 - x0)).clamp(0.0, 1.0) * (100.0 - lo)).round_ties_even() as i32
    }

    // ------------------------------------------------------------ input
    fn drag_to(&mut self, x: f64) {
        let Some(i) = self.drag_row else { return };
        let level = Self::x_to_level(x, self.layout().rows[i].track);
        if level != self.rules[i].level {
            self.rules[i].level = level;
            self.base.refresh();
        }
    }

    fn end_drag(&mut self) {
        self.drag_row = None;
        let hwnd = self.base.hwnd;
        unsafe {
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
        }
        if let Some(p) = panel() {
            p.commit();
        }
    }

    fn click(&mut self, part: Part, i: Option<usize>, x: f64) {
        match (part, i) {
            (Part::Back, _) => {
                let anchor = self.base.anchor;
                self.hide();
                app().popup.show(Some(anchor));
            }
            (Part::Switch, _) => {
                self.on = !self.on;
                self.commit();
            }
            (Part::Add, _) => {
                let last = self.rules.last().map(|r| r.time.clone()).unwrap_or_else(|| "21:00".into());
                self.rules.push(Rule::new(&shift_time(&last, 60), 50, true));
                self.place();
                self.commit();
            }
            (Part::Prev | Part::Next, Some(i)) => {
                let step = if part == Part::Next { TIME_STEP } else { -TIME_STEP };
                self.rules[i].time = shift_time(&self.rules[i].time, step);
                self.commit();
            }
            (Part::Tint, Some(i)) => {
                self.rules[i].tint = !self.rules[i].tint;
                self.commit();
            }
            (Part::Delete, Some(i)) => {
                self.rules.remove(i);
                self.hover = (None, None);
                self.place();
                self.commit();
            }
            (Part::Track, Some(i)) => {
                self.drag_row = Some(i);
                unsafe { SetCapture(self.base.hwnd) };
                if let Some(p) = panel() {
                    p.drag_to(x);
                }
            }
            _ => {}
        }
    }
}

impl Panel for SchedulePanel {
    fn base(&mut self) -> &mut PanelBase {
        &mut self.base
    }

    fn hide(&mut self) {
        if self.drag_row.is_some() {
            self.end_drag();
        }
        self.hover = (None, None);
        self.base.hide();
    }

    fn clear_hover(&mut self) -> bool {
        let had = self.hover.0.is_some();
        self.hover = (None, None);
        had
    }

    fn draw(&mut self, hdc: HDC, w: i32, h: i32) {
        let (t, s, lay) = (self.base.theme, self.base.scale, self.layout());
        let hover = self.hover;
        let lw = s.max(1.0);
        {
            let p = Painter::new(hdc);
            p.rect(0.0, 0.0, w as f64, h as f64, t.bg);
            if hover.0 == Some(Part::Back) {
                let (l, tp, r, b) = lay.back;
                p.round_rect(l, tp, r - l, b - tp, 4.0 * s, t.tile_hover, None, 1.0);
            }
            // on/off switch (Windows 11 toggle)
            let (l, tp, r, b) = lay.switch;
            let rad = (b - tp) / 2.0;
            if self.on {
                p.round_rect(l, tp, r - l, b - tp, rad, t.accent, None, 1.0);
                p.circle(r - rad, tp + rad, 6.0 * s, t.on_accent, None, 1.0);
            } else {
                p.round_rect(l + 0.5, tp + 0.5, r - l - 1.0, b - tp - 1.0, rad, t.bg, Some(t.subtext), lw);
                p.circle(l + rad, tp + rad, 5.0 * s, t.subtext, None, 1.0);
            }
            for (i, row) in lay.rows.iter().enumerate() {
                let rule = &self.rules[i];
                let (l, tp, r, b) = row.card;
                p.round_rect(l + 0.5, tp + 0.5, r - l - 1.0, b - tp - 1.0, 6.0 * s, t.tile, Some(t.tile_border), lw);
                for (part, rect) in [(Part::Prev, row.prev), (Part::Next, row.next), (Part::Delete, row.delete)] {
                    if hover == (Some(part), Some(i)) {
                        let (l, tp, r, b) = rect;
                        p.round_rect(l, tp, r - l, b - tp, 4.0 * s, t.tile_hover, None, 1.0);
                    }
                }
                let (l, tp, r, b) = row.tint;
                if rule.tint {
                    p.round_rect(l, tp, r - l, b - tp, 4.0 * s, t.accent, None, 1.0);
                } else {
                    let fill = if hover == (Some(Part::Tint), Some(i)) { t.tile_hover } else { t.tile };
                    p.round_rect(l + 0.5, tp + 0.5, r - l - 1.0, b - tp - 1.0, 4.0 * s, fill, Some(t.tile_border), lw);
                }
                let (x0, x1, cy) = row.track;
                let tx = Self::level_to_x(rule.level, row.track);
                let rail = 4.0 * s;
                p.round_rect(x0, cy - rail / 2.0, x1 - x0, rail, rail / 2.0, t.rail, None, 1.0);
                p.round_rect(x0, cy - rail / 2.0, rail.max(tx - x0), rail, rail / 2.0, t.accent, None, 1.0);
                p.circle(tx, cy, 8.0 * s, t.thumb, Some(t.thumb_border), lw);
                let inner = if self.drag_row == Some(i) {
                    4.0
                } else if hover == (Some(Part::Track), Some(i)) {
                    6.0
                } else {
                    5.0
                };
                p.circle(tx, cy, inner * s, t.accent, None, 1.0);
            }
            if let Some((l, tp, r, b)) = lay.add {
                let fill = if hover.0 == Some(Part::Add) { t.tile_hover } else { t.tile };
                p.round_rect(l + 0.5, tp + 0.5, r - l - 1.0, b - tp - 1.0, 6.0 * s, fill, Some(t.tile_border), lw);
            }
        }

        let base = &self.base;
        base.text(hdc, lay.back, GLYPH_BACK, Font::IconSmall, t.text, DT_CENTER);
        base.text(hdc, lay.title, "Schedule", Font::Title, t.text, 0);
        base.text(hdc, lay.state, if self.on { "On" } else { "Off" }, Font::Text, t.text, DT_RIGHT);
        base.text(hdc, lay.hint, "Scroll on a time to move it 15 minutes (hold Shift for 5).", Font::Small, t.subtext, 0);
        base.text(
            hdc,
            lay.note,
            "Fades gently at each time. A change you make by hand stays until the next one.",
            Font::Small,
            t.subtext,
            0,
        );
        for (i, row) in lay.rows.iter().enumerate() {
            let rule = &self.rules[i];
            base.text(hdc, row.prev, GLYPH_LEFT, Font::IconSmall, t.subtext, DT_CENTER);
            base.text(hdc, row.time, &display_time(&rule.time), Font::Value, t.text, DT_CENTER);
            base.text(hdc, row.next, GLYPH_RIGHT, Font::IconSmall, t.subtext, DT_CENTER);
            base.text(hdc, row.value, &format!("{}%", rule.level), Font::Value, t.text, DT_RIGHT);
            let moon = if rule.tint { t.on_accent } else { t.text };
            base.text(hdc, row.tint, GLYPH_MOON, Font::IconSmall, moon, DT_CENTER);
            base.text(hdc, row.delete, GLYPH_DELETE, Font::IconSmall, t.subtext, DT_CENTER);
        }
        if let Some((l, tp, r, b)) = lay.add {
            let cx = (l + r) / 2.0;
            base.text(hdc, (cx - 48.0 * s, tp, cx - 26.0 * s, b), GLYPH_ADD, Font::IconSmall, t.text, DT_CENTER);
            base.text(hdc, (cx - 20.0 * s, tp, r, b), "Add time", Font::Text, t.text, 0);
        }
    }

    fn input(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        match msg {
            WM_LBUTTONDOWN => {
                let (x, y) = xy(lparam);
                if let (Some(part), i) = self.hit(x, y) {
                    self.click(part, i, x);
                }
                true
            }
            WM_MOUSEMOVE => {
                let (x, y) = xy(lparam);
                if self.drag_row.is_some() {
                    self.drag_to(x);
                    return true;
                }
                let hit = self.hit(x, y);
                if hit != self.hover {
                    self.hover = hit;
                    self.base.refresh();
                }
                self.base.track_leave();
                let clickable = !matches!(hit.0, None | Some(Part::Card | Part::Time | Part::Value));
                unsafe { SetCursor(if clickable { self.base.cursor_hand } else { self.base.cursor_arrow }) };
                true
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if self.drag_row.is_some() {
                    self.end_drag();
                }
                true
            }
            WM_MOUSEWHEEL => {
                // wheel positions are screen coordinates
                let (sx, sy) = xy(lparam);
                let mut pt = POINT { x: sx as i32, y: sy as i32 };
                unsafe { ScreenToClient(self.base.hwnd, &mut pt) };
                let (part, i) = self.hit(pt.x as f64, pt.y as f64);
                let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
                let notches = if delta > 0 { 1 } else { -1 } * (delta.abs() / 120).max(1);
                match (part, i) {
                    (Some(Part::Prev | Part::Time | Part::Next), Some(i)) => {
                        let step = if wparam & MK_SHIFT != 0 { FINE_TIME_STEP } else { TIME_STEP };
                        self.rules[i].time = shift_time(&self.rules[i].time, notches * step);
                        self.commit();
                    }
                    (Some(Part::Track | Part::Value), Some(i)) => {
                        self.rules[i].level = (self.rules[i].level + notches * 5).clamp(MIN_LEVEL, 100);
                        self.commit();
                    }
                    _ => {}
                }
                true
            }
            _ => false,
        }
    }
}
