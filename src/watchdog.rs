//! A tiny second copy of GammaDim that waits (0% CPU) for the main process to
//! end, however it ends, even if it is killed from Task Manager, and then puts
//! every display back to normal. This is what guarantees the screen is never
//! left dark.

use std::os::windows::process::CommandExt;
use std::process::Command;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, INFINITE, OpenProcess,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

/// Command-line switch that starts a copy in watchdog mode: `--watchdog <pid>`.
pub const ARG: &str = "--watchdog";

/// Watchdog mode: wait for `parent_pid` to exit, then restore normal gamma.
pub fn run(parent_pid: u32) {
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid);
        if !handle.is_null() {
            WaitForSingleObject(handle, INFINITE); // sleeps, uses no CPU
            CloseHandle(handle);
        }
    }
    crate::gamma::restore_all();
}

/// Launch a hidden copy of ourselves in watchdog mode, tied to this process id.
pub fn start() {
    let Ok(exe) = std::env::current_exe() else { return };
    let pid = std::process::id().to_string();
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    // If we run inside a Windows "job" that is killed as a whole, break away from
    // it so the watchdog survives us being killed. Fall back if that isn't allowed.
    for extra in [CREATE_BREAKAWAY_FROM_JOB, 0] {
        let spawned = Command::new(&exe).args([ARG, &pid]).creation_flags(flags | extra).spawn();
        if spawned.is_ok() {
            return;
        }
    }
}
