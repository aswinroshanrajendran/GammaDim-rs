//! GammaDim - dims the whole screen below Windows' minimum brightness by
//! lowering the graphics driver's gamma ramp, with no overlay window, so
//! nothing flickers. A Rust port of the Python GammaDim, feature for feature.
//!
//!     left-click the tray icon        : brightness slider panel
//!     right-click the tray icon       : presets, tint, schedule, settings, quit
//!     mouse wheel over the tray icon  : +/- 5% ("Scroll to dim")
//!     Ctrl+Alt+Up / Ctrl+Alt+Down     : +/- 5%
//!     Ctrl+Alt+T                      : warm tint on/off
//!     Ctrl+Alt+0                      : back to normal instantly (100%, no tint)
//!
//! How it stays light: the app is a hidden window that sleeps in GetMessage()
//! until something happens (a hotkey, a tray click, a display change). A timer
//! wakes it every 2 s to check the gamma ramp is still ours and re-apply it if a
//! game, resolution change or driver reset replaced it.
//!
//! How it never leaves you with a dark screen:
//!  * normal exit, Windows shutdown/log-off and errors all restore gamma;
//!  * a tiny watchdog process waits (0% CPU) for this process to end - however
//!    it ends, even if killed from Task Manager - and then restores gamma.

#![windows_subsystem = "windows"]

mod gamma;
mod icon;
mod icon_pixels;
mod panel;
mod popup;
mod schedule;
mod schedulepanel;
mod settings;
mod traywheel;
mod watchdog;

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, RegisterHotKey, UnregisterHotKey, VK_DOWN, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    ShellExecuteW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, HICON, IDYES, IsWindow, KillTimer, MB_ICONINFORMATION,
    MB_ICONQUESTION, MB_ICONWARNING, MB_YESNO, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MFT_RADIOCHECK, MSG, MessageBoxW, PBT_APMRESUMEAUTOMATIC, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SW_SHOWNORMAL, SetForegroundWindow, SetTimer, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE,
    WNDCLASSW,
};

use crate::panel::Panel;
use crate::popup::SliderPopup;
use crate::schedule::Rule;
use crate::schedulepanel::SchedulePanel;
use crate::settings::{Config, log, py_bool};
use crate::traywheel::{TIMER_HOVER, TrayWheel, WM_TRAY_WHEEL};

// ------------------------------------------------------------------ tuning
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO_URL: &str = "https://github.com/aswinroshanrajendran/GammaDim";
/// Tray menu levels (%).
const PRESETS: [i32; 6] = [100, 80, 60, 40, 30, 20];
/// Safety floor: never darker than this.
pub const MIN_LEVEL: i32 = 10;
/// Hotkey step (%).
const STEP: i32 = 5;
/// How often to check the gamma wasn't reset.
const WATCH_INTERVAL_MS: u32 = 2000;
const TIP_PREFIX: &str = "GammaDim";
const WINDOW_CLASS: &str = "GammaDimWindow";
/// Shared with the Python GammaDim, so the two versions never run at once.
const MUTEX_NAME: &str = "Local\\GammaDimApp";

// hotkey ids
const HK_UP: i32 = 1;
const HK_DOWN: i32 = 2;
const HK_TINT: i32 = 3;
const HK_RESET: i32 = 4;
// timer ids (traywheel::TIMER_HOVER = 3)
const TIMER_WATCH: usize = 1;
const TIMER_REAPPLY_SOON: usize = 2;
/// A scheduled change fading in, 1% per tick.
const TIMER_FADE: usize = 4;
// menu command ids
const CMD_LEVEL: usize = 1000; // + percent
const CMD_TINT: usize = 2000;
const CMD_TINT_STRENGTH: usize = 2100; // + index into TINT_ORDER
const CMD_STARTUP: usize = 3000;
const CMD_RESET: usize = 3001;
const CMD_DARKER: usize = 3002;
const CMD_HELP: usize = 3003;
const CMD_UNINSTALL: usize = 3004;
const CMD_SCROLL: usize = 3005;
const CMD_SCHEDULE: usize = 3006;
const CMD_QUIT: usize = 3999;
const TINT_ORDER: [&str; 3] = ["low", "medium", "high"];
const WM_TRAY: u32 = WM_APP + 1;
/// Test builds only (GAMMADIM_TEST=1): run the schedule check at a made-up time (wparam = seconds).
const WM_TEST_SCHEDULE: u32 = WM_APP + 60;

// ------------------------------------------------------------------ helpers

/// UTF-16, null-terminated, for Windows API strings.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// "medium" -> "Medium"
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// Automated tests set GAMMADIM_TEST=1 to unlock their hooks (fake clock, throwaway task name).
pub fn test_mode() -> bool {
    std::env::var("GAMMADIM_TEST").is_ok_and(|v| v == "1")
}

fn message_box(hwnd: HWND, text: &str, title: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(hwnd, wide(text).as_ptr(), wide(title).as_ptr(), flags) }
}

/// Copy text into a fixed-size UTF-16 field, cut to fit, always null-terminated.
fn copy_wide(dst: &mut [u16], text: &str) {
    let src: Vec<u16> = text.encode_utf16().take(dst.len() - 1).collect();
    dst[..src.len()].copy_from_slice(&src);
    dst[src.len()] = 0;
}

// ------------------------------------------------------------- the app
//
// Windows calls back into the app from inside many API calls (a menu, a message
// box, showing a panel), so the app lives in one place for the whole run and is
// looked up fresh by every handler, the same way the Python version's single app
// object is shared by its windows.

static APP: AtomicPtr<App> = AtomicPtr::new(null_mut());
/// 'Start with Windows' state (checked once in the background, not on every menu open).
static STARTUP_ON: AtomicBool = AtomicBool::new(false);
/// Tests only: a made-up clock is in use, so the real clock no longer drives the schedule.
static FAKE_CLOCK: AtomicBool = AtomicBool::new(false);

pub fn app_opt() -> Option<&'static mut App> {
    unsafe { APP.load(Ordering::Acquire).as_mut() }
}

pub fn app() -> &'static mut App {
    app_opt().expect("GammaDim app not started")
}

pub struct App {
    pub hwnd: HWND,
    pub cfg: Config,
    /// Level a scheduled change is fading towards.
    fade_target: Option<i32>,
    /// Display -> ramp we set (to detect resets).
    applied: Vec<(gamma::DisplayName, gamma::Ramp)>,
    /// Displays seen at the last apply().
    known_displays: Vec<gamma::DisplayName>,
    effective_level: i32,
    limit_warned: bool,
    hicon: HICON,
    msg_taskbar_created: u32,
    wheel: TrayWheel,
    pub popup: SliderPopup,
    pub schedule_panel: SchedulePanel,
}

impl App {
    fn new() -> Self {
        let mut cfg = settings::load();
        cfg.level = cfg.level.clamp(MIN_LEVEL, 100);
        cfg.schedule = schedule::normalize(&cfg.schedule);
        let effective_level = cfg.level;
        Self {
            hwnd: null_mut(),
            cfg,
            fade_target: None,
            applied: Vec::new(),
            known_displays: Vec::new(),
            effective_level,
            limit_warned: false,
            hicon: null_mut(),
            msg_taskbar_created: 0,
            wheel: TrayWheel::new(null_mut(), 1),
            popup: SliderPopup::new(),
            schedule_panel: SchedulePanel::new(),
        }
    }

    // ---------------------------------------------------------- dimming

    /// True when we are changing the screen at all (otherwise we leave gamma alone).
    fn active(&self) -> bool {
        self.cfg.level < 100 || self.cfg.tint
    }

    /// Apply the current level + tint to every display.
    fn apply(&mut self, update_tray: bool) {
        self.applied.clear();
        self.known_displays = gamma::list_displays();
        if !self.active() {
            gamma::restore_all();
            self.effective_level = 100;
        } else {
            let mut effective = Vec::new();
            for name in &self.known_displays {
                let level = self.cfg.level as f64 / 100.0;
                match gamma::apply_to_display(name, level, self.cfg.tint, &self.cfg.tint_strength) {
                    Some((ramp, eff)) => {
                        self.applied.push((*name, ramp));
                        effective.push((eff * 100.0).round() as i32);
                    }
                    None => log(&format!("{}: gamma ramp rejected at every level", display_name(name))),
                }
            }
            self.effective_level = effective.into_iter().max().unwrap_or(100);
            if self.effective_level > self.cfg.level && !self.limit_warned {
                self.limit_warned = true;
                self.balloon(
                    "Windows is limiting the dim",
                    &format!(
                        "Windows won't go darker than {}% by default. Right-click the icon and choose \
                         'Allow dimming below 50%'.",
                        self.effective_level
                    ),
                );
            }
        }
        if update_tray {
            self.update_tray();
        }
    }

    /// Timer tick: re-apply if something (game, driver, mode change) reset the gamma.
    fn check_still_applied(&mut self) {
        if !self.active() {
            return;
        }
        if gamma::list_displays() != self.known_displays {
            log("display list changed; re-applying");
            self.apply(true);
            return;
        }
        let reset = self.applied.iter().find(|(name, ramp)| {
            gamma::read_ramp(name).is_some_and(|current| !gamma::ramps_equal(&current, ramp))
        });
        if let Some((name, _)) = reset {
            log(&format!("{}: gamma was reset by something else; re-applying", display_name(name)));
            self.apply(true);
        }
    }

    // ---------------------------------------------------------- schedule

    /// Every 2 s (and at start-up): apply a rule whose time has come since the last one.
    fn check_schedule(&mut self, now: Option<schedule::Moment>) {
        if !self.cfg.schedule_on {
            return;
        }
        let now = now.unwrap_or_else(schedule::now);
        let Some((rule, key, fade)) = schedule::due(&self.cfg.schedule, now, &self.cfg.schedule_last) else {
            return;
        };
        log(&format!(
            "schedule: {key} -> {}% tint={} ({})",
            rule.level,
            py_bool(rule.tint),
            if fade { "fade" } else { "catch-up" }
        ));
        self.cfg.schedule_last = key; // fire once: a later manual change is left alone
        self.stop_fade();
        self.cfg.tint = rule.tint;
        if fade && rule.level != self.cfg.level {
            self.fade_target = Some(rule.level);
            let steps = (rule.level - self.cfg.level).abs() as i64;
            let interval = (schedule::fade_seconds() * 1000 / steps).max(30);
            unsafe { SetTimer(self.hwnd, TIMER_FADE, interval as u32, None) };
            self.changed(); // tint now; the level follows 1% per tick
        } else {
            self.cfg.level = rule.level;
            self.changed();
        }
    }

    fn fade_step(&mut self) {
        let Some(target) = self.fade_target else {
            self.stop_fade();
            return;
        };
        self.cfg.level += (target - self.cfg.level).signum();
        if self.cfg.level == target {
            self.stop_fade();
            self.changed(); // final step: update the icon and save
        } else {
            self.apply(true);
            self.popup.refresh();
        }
    }

    fn stop_fade(&mut self) {
        if self.fade_target.take().is_some() {
            unsafe { KillTimer(self.hwnd, TIMER_FADE) };
        }
    }

    /// Called by the Schedule panel on every edit: save, and apply the rule that's active now.
    pub fn update_schedule(&mut self, on: bool, rules: Vec<Rule>) {
        self.cfg.schedule_on = on;
        self.cfg.schedule = schedule::normalize(&rules);
        self.cfg.schedule_last.clear();
        settings::save(&self.cfg);
        let listed: Vec<String> = self
            .cfg
            .schedule
            .iter()
            .map(|r| format!("{} {}% tint={}", r.time, r.level, py_bool(r.tint)))
            .collect();
        log(&format!("schedule changed: on={} rules=[{}]", py_bool(on), listed.join(", ")));
        self.check_schedule(None);
        self.popup.refresh();
    }

    fn schedule_menu_text(&self) -> String {
        if !self.cfg.schedule_on {
            return "Schedule...".into();
        }
        match schedule::next_change(&self.cfg.schedule, schedule::now()) {
            Some((rule, _)) => format!(
                "Schedule...  (next: {}\u{2192} {}%)",
                schedulepanel::display_time(&rule.time),
                rule.level
            ),
            None => "Schedule...".into(),
        }
    }

    // ---------------------------------------------------------- changes

    /// Move by whole 5% steps (hotkeys and the mouse wheel): +1 brighter, -1 dimmer.
    fn step_level(&mut self, steps: i32) {
        if steps > 0 {
            // step up from what is actually showing, so a Windows-limited level responds at once
            let from = self.cfg.level.max(self.effective_level);
            self.set_level((from.div_euclid(STEP) + steps) * STEP);
        } else if steps < 0 {
            let ceil = -((-self.cfg.level).div_euclid(STEP)) * STEP;
            self.set_level(ceil + steps * STEP);
        }
    }

    pub fn set_level(&mut self, level: i32) {
        self.stop_fade(); // anything you do by hand wins over a fading scheduled change
        self.cfg.level = level.clamp(MIN_LEVEL, 100);
        self.changed();
    }

    /// While dragging the slider: change the gamma live, but don't redraw the icon or save yet.
    pub fn preview_level(&mut self, level: i32) {
        self.stop_fade();
        self.cfg.level = level.clamp(MIN_LEVEL, 100);
        self.apply(false);
    }

    /// Slider released: update the tray icon and save the level.
    pub fn commit_level(&mut self) {
        self.changed();
    }

    /// Low -> Medium -> High -> Low (and make sure the tint is on).
    pub fn cycle_strength(&mut self) {
        self.stop_fade();
        let i = TINT_ORDER.iter().position(|s| *s == self.cfg.tint_strength).unwrap_or(0);
        self.cfg.tint_strength = TINT_ORDER[(i + 1) % TINT_ORDER.len()].into();
        self.cfg.tint = true;
        self.changed();
    }

    pub fn toggle_tint(&mut self) {
        self.stop_fade();
        self.cfg.tint = !self.cfg.tint;
        self.changed();
    }

    fn reset(&mut self) {
        self.stop_fade();
        self.cfg.level = 100;
        self.cfg.tint = false;
        self.changed();
    }

    fn changed(&mut self) {
        self.apply(true);
        settings::save(&self.cfg);
        self.popup.refresh();
    }

    // ---------------------------------------------------------- hotkeys

    fn register_hotkeys(&mut self) {
        let keys = [
            (HK_UP, VK_UP as u32, "Ctrl+Alt+Up"),
            (HK_DOWN, VK_DOWN as u32, "Ctrl+Alt+Down"),
            (HK_TINT, b'T' as u32, "Ctrl+Alt+T"),
            (HK_RESET, b'0' as u32, "Ctrl+Alt+0"),
        ];
        let failed: Vec<&str> = keys
            .iter()
            .filter(|(id, vk, _)| unsafe { RegisterHotKey(self.hwnd, *id, MOD_CONTROL | MOD_ALT, *vk) } == 0)
            .map(|(_, _, name)| *name)
            .collect();
        if !failed.is_empty() {
            let text = failed.join(", ");
            log(&format!("hotkeys already in use by another app: {text}"));
            self.balloon("Some hotkeys are unavailable", &format!("Already used by another app: {text}"));
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        match id {
            HK_UP => self.step_level(1),
            HK_DOWN => self.step_level(-1),
            HK_TINT => self.toggle_tint(),
            HK_RESET => self.reset(),
            _ => {}
        }
    }

    // ---------------------------------------------------------- tray

    fn tooltip(&self) -> String {
        let mut text = format!("{TIP_PREFIX}: {}%", self.cfg.level);
        if self.effective_level > self.cfg.level {
            text += &format!(" (Windows limit: {}%)", self.effective_level);
        }
        if self.cfg.tint {
            text += &format!(" \u{00b7} warm ({})", self.cfg.tint_strength);
        }
        text
    }

    fn nid(&self) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid
    }

    fn tray(&mut self, action: u32) {
        let mut nid = self.nid();
        if action == NIM_ADD {
            self.refresh_icon();
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = self.hicon;
            copy_wide(&mut nid.szTip, &self.tooltip());
        }
        unsafe { Shell_NotifyIconW(action, &nid) };
    }

    fn refresh_icon(&mut self) {
        let old = self.hicon;
        self.hicon = icon::make_hicon(self.cfg.level as f64 / 100.0, self.cfg.tint);
        if !old.is_null() {
            unsafe { DestroyIcon(old) };
        }
    }

    fn update_tray(&mut self) {
        self.refresh_icon();
        let mut nid = self.nid();
        nid.uFlags = NIF_ICON | NIF_TIP;
        nid.hIcon = self.hicon;
        copy_wide(&mut nid.szTip, &self.tooltip());
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    fn balloon(&self, title: &str, text: &str) {
        let mut nid = self.nid();
        nid.uFlags = NIF_INFO;
        copy_wide(&mut nid.szInfoTitle, title);
        copy_wide(&mut nid.szInfo, text);
        nid.dwInfoFlags = NIIF_INFO;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    /// Restore gamma and remove the tray icon / hotkeys.
    fn shutdown(&mut self) {
        self.wheel.stop();
        gamma::restore_all();
        self.applied.clear();
        for hk in [HK_UP, HK_DOWN, HK_TINT, HK_RESET] {
            unsafe { UnregisterHotKey(self.hwnd, hk) };
        }
        self.tray(NIM_DELETE);
        log("stopped; gamma restored");
    }
}

fn display_name(name: &gamma::DisplayName) -> String {
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..end])
}

// ------------------------------------------------- menu, dialogs, panels
// These call into Windows in ways that pump messages (menus, message boxes,
// showing windows), so they look the app up fresh around those calls.

/// Schedule button in the slider panel, or Schedule... in the menu.
pub fn open_schedule(anchor: Option<POINT>) {
    app().popup.hide();
    app().schedule_panel.show(anchor);
}

fn show_menu() {
    let a = app();
    let level = a.cfg.level;
    unsafe {
        let menu = CreatePopupMenu();
        let tint_menu = CreatePopupMenu();
        let add = |m, flags: u32, id: usize, text: &str| {
            AppendMenuW(m, flags, id, wide(text).as_ptr());
        };
        let mut header = format!("Brightness: {level}%");
        if a.effective_level > level {
            header += &format!("  (Windows limit {}%)", a.effective_level);
        }
        add(menu, MF_STRING | MF_GRAYED, 0, &header);
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let mut levels: Vec<i32> = PRESETS.to_vec();
        if !levels.contains(&level) {
            levels.push(level);
        }
        levels.sort_unstable_by(|x, y| y.cmp(x));
        for pct in levels {
            let flags = MF_STRING | MFT_RADIOCHECK | if pct == level { MF_CHECKED } else { 0 };
            let label = if pct == 100 { "100%  (normal)".to_string() } else { format!("{pct}%") };
            add(menu, flags, CMD_LEVEL + pct as usize, &label);
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let checked = |on: bool| if on { MF_CHECKED } else { 0 };
        add(menu, MF_STRING | checked(a.cfg.tint), CMD_TINT, "Warm tint\tCtrl+Alt+T");
        for (i, name) in TINT_ORDER.iter().enumerate() {
            let flags = MF_STRING | MFT_RADIOCHECK | checked(*name == a.cfg.tint_strength);
            add(tint_menu, flags, CMD_TINT_STRENGTH + i, &capitalize(name));
        }
        add(menu, MF_POPUP, tint_menu as usize, "Tint strength");
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(menu, MF_STRING, CMD_RESET, "Reset to normal\tCtrl+Alt+0");
        add(menu, MF_STRING | checked(STARTUP_ON.load(Ordering::Relaxed)), CMD_STARTUP, "Start with Windows");
        add(menu, MF_STRING | checked(a.cfg.schedule_on), CMD_SCHEDULE, &a.schedule_menu_text());
        add(menu, MF_STRING | checked(a.cfg.scroll_to_dim), CMD_SCROLL, "Scroll on icon to change brightness");
        let darker = settings::extended_gamma_range_enabled();
        add(menu, MF_STRING | checked(darker), CMD_DARKER, "Allow dimming below 50% (admin, restart)");
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(menu, MF_STRING, CMD_HELP, &format!("Help && updates (GammaDim {VERSION})"));
        add(menu, MF_STRING, CMD_UNINSTALL, "Uninstall GammaDim...");
        add(menu, MF_STRING, CMD_QUIT, "Quit (restores normal screen)");

        let hwnd = a.hwnd;
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd); // required so the menu closes when clicking away
        let cmd = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, null());
        DestroyMenu(menu); // also destroys the attached submenu
        if cmd != 0 {
            on_command(cmd as usize);
        }
    }
}

fn on_command(cmd: usize) {
    match cmd {
        c if (CMD_LEVEL..=CMD_LEVEL + 100).contains(&c) => app().set_level((c - CMD_LEVEL) as i32),
        CMD_TINT => app().toggle_tint(),
        c if (CMD_TINT_STRENGTH..CMD_TINT_STRENGTH + TINT_ORDER.len()).contains(&c) => {
            let a = app();
            a.cfg.tint_strength = TINT_ORDER[c - CMD_TINT_STRENGTH].into();
            a.cfg.tint = true; // picking a strength implies you want the tint on
            a.changed();
        }
        CMD_RESET => app().reset(),
        CMD_STARTUP => {
            let want = !STARTUP_ON.load(Ordering::Relaxed);
            if settings::set_startup(want) {
                STARTUP_ON.store(want, Ordering::Relaxed);
                log(&format!("start with Windows set to {}", py_bool(want)));
            } else {
                app().balloon(
                    "Couldn't change Start with Windows",
                    "Task Scheduler refused the change. See gammadim.log for details.",
                );
            }
            STARTUP_ON.store(settings::startup_enabled(), Ordering::Relaxed);
        }
        CMD_SCHEDULE => open_schedule(None),
        CMD_SCROLL => {
            let a = app();
            a.cfg.scroll_to_dim = !a.cfg.scroll_to_dim;
            if !a.cfg.scroll_to_dim {
                a.wheel.stop();
            }
            settings::save(&a.cfg);
        }
        CMD_UNINSTALL => uninstall(),
        CMD_HELP => unsafe {
            // opens the project page in the default browser
            ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(REPO_URL).as_ptr(), null(), null(), SW_SHOWNORMAL);
        },
        CMD_DARKER => toggle_darker(),
        CMD_QUIT => unsafe {
            DestroyWindow(app().hwnd);
        },
        _ => {}
    }
}

/// One-click removal: normal screen, no startup task, no settings, optionally Windows'
/// normal 50% limit back. Then open the .exe's folder so the user can delete the file.
fn uninstall() {
    const TITLE: &str = "Uninstall GammaDim";
    let hwnd = app().hwnd;
    let text = "Uninstall GammaDim?\n\nThis will:\n  \u{2022} put your screen back to normal\n  \u{2022} remove \
                'Start with Windows'\n  \u{2022} delete GammaDim's settings\n  \u{2022} close GammaDim\n\n\
                Afterwards the folder with GammaDim.exe opens so you can delete the file.";
    if message_box(hwnd, text, TITLE, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }

    // 1. normal screen first, and stop re-applying
    {
        let a = app();
        a.cfg.level = 100;
        a.cfg.tint = false;
        unsafe { KillTimer(hwnd, TIMER_WATCH) };
        gamma::restore_all();
        a.applied.clear();
    }

    // 2. the Windows 'below 50%' setting (only if it's on; needs admin, so ask)
    if settings::extended_gamma_range_enabled() {
        let ask = "Also put back Windows' normal 50% dimming limit?\n\nChoose No if other apps you use need it. \
                   If Yes, Windows asks for admin permission, and it takes effect after a restart.";
        if message_box(hwnd, ask, TITLE, MB_YESNO | MB_ICONQUESTION) == IDYES
            && !settings::set_extended_gamma_range(false, hwnd)
        {
            message_box(
                hwnd,
                "The 50% limit wasn't changed (the admin prompt was cancelled). You can remove it later; see the README.",
                TITLE,
                MB_ICONWARNING,
            );
        }
    }

    // 3. startup task + settings folder (stop logging so the folder stays deleted)
    settings::stop_logging();
    let problems = settings::remove_everything();
    STARTUP_ON.store(false, Ordering::Relaxed);

    // 4. show the .exe so the user can delete it, then quit
    let mut exe_note = "";
    if !test_mode() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new("explorer").arg(format!("/select,{}", exe.display())).spawn();
            exe_note = "\n\nTo finish, delete GammaDim.exe in the folder that just opened.";
        }
    }
    let body = if problems.is_empty() {
        "GammaDim has been removed. Thanks for trying it!".to_string()
    } else {
        let list: Vec<String> = problems.iter().map(|p| format!("\u{2022} {p}")).collect();
        format!("GammaDim is mostly removed, but:\n\n{}", list.join("\n"))
    };
    message_box(hwnd, &(body + exe_note), TITLE, MB_ICONINFORMATION);
    unsafe { DestroyWindow(hwnd) };
}

/// Turn Windows' 'gamma below 50%' setting on/off (asks for admin, needs a restart).
fn toggle_darker() {
    let hwnd = app().hwnd;
    let enable = !settings::extended_gamma_range_enabled();
    let text = if enable {
        "Windows normally won't let gamma dimming go below 50%.\n\nGammaDim can change that Windows setting \
         (GdiIcmGammaRange) for you. Windows will ask for admin permission, and the change works after you \
         restart the PC.\n\nThe screen still can't go fully black: GammaDim never goes below 10%. You can turn \
         this off again from the same menu.\n\nContinue?"
    } else {
        "Put back Windows' normal 50% limit?\n\nWindows will ask for admin permission, and the change works after \
         you restart the PC."
    };
    if message_box(hwnd, text, "GammaDim", MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    if settings::set_extended_gamma_range(enable, hwnd) {
        log(&format!("GdiIcmGammaRange set to {}", if enable { "256" } else { "default" }));
        message_box(hwnd, "Done. Restart your PC for the change to take effect.", "GammaDim", MB_ICONINFORMATION);
    } else {
        message_box(
            hwnd,
            "The setting wasn't changed (the admin prompt was cancelled or refused).",
            "GammaDim",
            MB_ICONWARNING,
        );
    }
}

// ---------------------------------------------------------------- messages

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(a) = app_opt() else { return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) } };
    if a.hwnd.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }; // still being created
    }
    let event = lparam as u32;
    match msg {
        WM_TRAY if event == WM_LBUTTONUP => {
            // left click: brightness slider panel (or close the Schedule panel if that was open;
            // clicking the icon has already hidden it, so check how recently)
            let sp = &mut app().schedule_panel;
            if sp.base.visible || sp.base.hidden_recently() {
                sp.hide();
            } else {
                app().popup.toggle();
            }
            0
        }
        WM_TRAY if event == WM_RBUTTONUP => {
            app().popup.hide();
            app().schedule_panel.hide();
            show_menu(); // right click: full menu
            0
        }
        WM_TRAY if event == WM_MOUSEMOVE => {
            if a.cfg.scroll_to_dim {
                a.wheel.on_hover(); // pointer on the icon: listen to the wheel until it leaves
            }
            0
        }
        WM_TRAY => 0,
        WM_TRAY_WHEEL => {
            let notches = wparam as i32;
            a.step_level(if lparam != 0 { notches } else { -notches });
            0
        }
        WM_HOTKEY => {
            a.on_hotkey(wparam as i32);
            0
        }
        WM_TIMER => {
            match wparam {
                TIMER_HOVER => a.wheel.on_timer(),
                TIMER_FADE => a.fade_step(),
                _ => {
                    if wparam == TIMER_REAPPLY_SOON {
                        unsafe { KillTimer(hwnd, TIMER_REAPPLY_SOON) };
                    }
                    a.check_still_applied(); // only re-writes gamma if it actually changed
                    if wparam == TIMER_WATCH && !FAKE_CLOCK.load(Ordering::Relaxed) {
                        app().check_schedule(None); // a scheduled time has come (or we just woke up)
                    }
                }
            }
            0
        }
        WM_DISPLAYCHANGE | WM_DEVICECHANGE | WM_WTSSESSION_CHANGE | WM_SETTINGCHANGE | WM_POWERBROADCAST => {
            if msg != WM_POWERBROADCAST || wparam == PBT_APMRESUMEAUTOMATIC as usize {
                // Drivers often reset gamma shortly *after* these events: re-apply in 0.5 s.
                unsafe { SetTimer(hwnd, TIMER_REAPPLY_SOON, 500, None) };
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        m if m == a.msg_taskbar_created && m != 0 => {
            a.tray(NIM_ADD); // Explorer restarted: put the tray icon back
            0
        }
        WM_QUERYENDSESSION => {
            gamma::restore_all(); // Windows is shutting down / logging off
            1
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                a.shutdown();
            }
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            a.shutdown();
            unsafe { PostQuitMessage(0) };
            0
        }
        // Test hooks (GAMMADIM_TEST=1 only): menu commands and a made-up clock.
        WM_COMMAND if test_mode() => {
            on_command(wparam & 0xFFFF);
            0
        }
        WM_TEST_SCHEDULE if test_mode() => {
            FAKE_CLOCK.store(true, Ordering::Relaxed);
            a.check_schedule(Some(wparam as i64));
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Start the app: windows, tray icon, hotkeys, timers. Returns when the app quits.
fn run_app() {
    let app_box = Box::new(App::new());
    let ptr = Box::into_raw(app_box);
    APP.store(ptr, Ordering::Release);

    unsafe {
        let a = app();
        let hinst = GetModuleHandleW(null());
        let class = wide(WINDOW_CLASS);
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: class.as_ptr(), ..zeroed() };
        RegisterClassW(&wc);
        // Set before the window exists: CreateWindowEx already sends messages.
        a.msg_taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        // A normal (never shown) top-level window, so we also receive broadcasts
        // like WM_DISPLAYCHANGE and WM_QUERYENDSESSION.
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("GammaDim").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        app().hwnd = hwnd;
        app().wheel = TrayWheel::new(hwnd, 1); // "Scroll to dim" on the tray icon (uID 1)
        app().popup.create(); // the slider panel (left-click on the tray icon)
        app().schedule_panel.create(); // opened from the panel or the menu

        app().tray(NIM_ADD);
        app().register_hotkeys();
        WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        app().apply(true);
        app().check_schedule(None); // apply the rule that should be active now (e.g. after a restart)
        SetTimer(hwnd, TIMER_WATCH, WATCH_INTERVAL_MS, None);

        // Task Scheduler housekeeping runs in the background (it starts schtasks.exe a few
        // times), so hotkeys and the tray respond immediately after start-up.
        let started = Instant::now();
        let (level, tint) = (app().cfg.level, app().cfg.tint);
        std::thread::spawn(move || {
            // Keep the logon task pointing at wherever this .exe lives now.
            if !settings::migrate_startup() {
                log("could not update the start-with-Windows task");
            }
            let on = settings::startup_enabled();
            STARTUP_ON.store(on, Ordering::Relaxed);
            let autostart = std::env::args().any(|a| a == settings::AUTOSTART_ARG);
            log(&format!(
                "started; level={level} tint={} start_with_windows={} autostart={} ({} ms)",
                py_bool(tint),
                py_bool(on),
                py_bool(autostart),
                started.elapsed().as_millis()
            ));
        });

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
}

/// The value after a command-line switch, e.g. `--watchdog 1234`.
fn arg_value(switch: &str) -> Option<u32> {
    let args: Vec<String> = std::env::args().collect();
    let i = args.iter().position(|a| a == switch)?;
    args.get(i + 1)?.parse().ok()
}

fn main() {
    if let Some(parent_pid) = arg_value(watchdog::ARG) {
        watchdog::run(parent_pid);
        return;
    }

    // Only one copy at a time (two copies would fight over the gamma ramp).
    // The handle stays open until the process ends.
    let _mutex = unsafe { CreateMutexW(null(), 0, wide(MUTEX_NAME).as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if std::env::args().any(|a| a == settings::AUTOSTART_ARG) {
            return; // started at logon but already running: exit quietly, no popup
        }
        message_box(
            null_mut(),
            "GammaDim is already running - look for its icon in the tray.",
            "GammaDim",
            MB_ICONINFORMATION,
        );
        return;
    }

    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    watchdog::start();
    run_app();
    gamma::restore_all(); // belt and braces: whatever happened, the screen goes back to normal
}
