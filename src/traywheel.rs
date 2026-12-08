//! "Scroll to dim": roll the mouse wheel over the tray icon to change brightness.
//!
//! Windows tells a tray app when the pointer moves over its icon, but it never
//! passes on the mouse wheel. So while - and only while - the pointer is on our
//! icon, we listen to the wheel with a low-level mouse hook. A short timer notices
//! when the pointer leaves the icon and removes the hook again. The rest of the
//! time nothing extra runs, so the app still uses 0% CPU when idle.
//!
//! The hook only looks at wheel events that happen over the icon; it swallows
//! those (so nothing else scrolls) and passes every other mouse event straight on.

use std::cell::Cell;
use std::mem::size_of;
use std::ptr::null;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetSystemMetrics, HC_ACTION, HHOOK, KillTimer, MSLLHOOKSTRUCT,
    PostMessageW, SM_CXSMICON, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_APP, WM_MOUSEWHEEL,
};

/// Wheel delta of one "click" of a normal mouse wheel.
const NOTCH: i32 = 120;
/// How often to check the pointer is still on the icon.
const LEAVE_CHECK_MS: u32 = 150;
/// Timer id (must not clash with the app's other timers).
pub const TIMER_HOVER: usize = 3;
/// Posted to the app window: wparam = notches, lparam = 1 up / 0 down.
pub const WM_TRAY_WHEEL: u32 = WM_APP + 2;

// The hook runs on the app's own thread (inside its message loop), so plain
// thread-local cells are enough to share state with it.
thread_local! {
    static HOOK: Cell<HHOOK> = const { Cell::new(std::ptr::null_mut()) };
    static TARGET: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    static RECT_NOW: Cell<Option<RECT>> = const { Cell::new(None) };
    static REMAINDER: Cell<i32> = const { Cell::new(0) };
}

fn inside(rect: &RECT, pt: &POINT) -> bool {
    rect.left <= pt.x && pt.x < rect.right && rect.top <= pt.y && pt.y < rect.bottom
}

fn cursor() -> POINT {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    pt
}

pub struct TrayWheel {
    hwnd: HWND,
    icon_id: u32,
}

impl TrayWheel {
    pub fn new(hwnd: HWND, icon_id: u32) -> Self {
        Self { hwnd, icon_id }
    }

    /// Screen rectangle of our tray icon, or None if Windows can't tell us.
    fn icon_rect(&self) -> Option<RECT> {
        let mut ident: NOTIFYICONIDENTIFIER = unsafe { std::mem::zeroed() };
        ident.cbSize = size_of::<NOTIFYICONIDENTIFIER>() as u32;
        ident.hWnd = self.hwnd;
        ident.uID = self.icon_id;
        let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        let ok = unsafe { Shell_NotifyIconGetRect(&ident, &mut rc) } == 0;
        (ok && rc.right > rc.left).then_some(rc)
    }

    /// Fallback when Windows won't give the icon's position: a small box around the pointer.
    fn rect_around_cursor() -> RECT {
        let pt = cursor();
        let half = unsafe { GetSystemMetrics(SM_CXSMICON) }; // about one icon in every direction
        RECT { left: pt.x - half, top: pt.y - half, right: pt.x + half, bottom: pt.y + half }
    }

    /// The tray told us the pointer is over the icon: start listening to the wheel.
    pub fn on_hover(&self) {
        if !HOOK.get().is_null() {
            return;
        }
        RECT_NOW.set(Some(self.icon_rect().unwrap_or_else(Self::rect_around_cursor)));
        REMAINDER.set(0);
        TARGET.set(self.hwnd);
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), GetModuleHandleW(null()), 0) };
        HOOK.set(hook);
        if !hook.is_null() {
            unsafe { SetTimer(self.hwnd, TIMER_HOVER, LEAVE_CHECK_MS, None) };
        }
    }

    /// Every 150 ms while listening: stop as soon as the pointer has left the icon.
    pub fn on_timer(&self) {
        let pt = cursor();
        // the icon can move (taskbar resized, icons added)
        match self.icon_rect().or(RECT_NOW.get()) {
            Some(rect) if inside(&rect, &pt) => RECT_NOW.set(Some(rect)),
            _ => self.stop(),
        }
    }

    pub fn stop(&self) {
        unsafe { KillTimer(self.hwnd, TIMER_HOVER) };
        let hook = HOOK.replace(std::ptr::null_mut());
        if !hook.is_null() {
            unsafe { UnhookWindowsHookEx(hook) };
        }
        REMAINDER.set(0);
    }
}

/// Keep this quick: Windows waits for it on every mouse event. The actual
/// brightness change happens later, in the app's normal message handling.
unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wparam == WM_MOUSEWHEEL as usize {
        if let Some(rect) = RECT_NOW.get() {
            let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
            if inside(&rect, &info.pt) {
                let remainder = REMAINDER.get() + ((info.mouseData >> 16) & 0xFFFF) as u16 as i16 as i32;
                let notches = remainder / NOTCH; // rounds toward zero
                REMAINDER.set(remainder - notches * NOTCH);
                if notches != 0 {
                    unsafe {
                        PostMessageW(
                            TARGET.get(),
                            WM_TRAY_WHEEL,
                            notches.unsigned_abs() as usize,
                            (notches > 0) as isize,
                        )
                    };
                }
                return 1; // handled: don't scroll whatever is under the taskbar
            }
        }
    }
    unsafe { CallNextHookEx(HOOK.get(), code, wparam, lparam) }
}
