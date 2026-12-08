//! Saved preferences (%APPDATA%\GammaDim\settings.json, the same file the
//! Python GammaDim uses), the log file, the 'Start with Windows' switch, and the
//! optional Windows setting that allows dimming below 50%.

use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_ANY, RRF_RT_REG_DWORD, RegDeleteKeyValueW,
    RegGetValueW,
};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};

use crate::schedule::{self, Rule};
use crate::{test_mode, wide};

pub const APP_NAME: &str = "GammaDim";
/// Name used before the first public release; migrated automatically.
pub const OLD_APP_NAME: &str = "Dimmer";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const GAMMA_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM";

fn appdata() -> PathBuf {
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn config_dir() -> PathBuf {
    appdata().join(APP_NAME)
}

pub fn old_config_dir() -> PathBuf {
    appdata().join(OLD_APP_NAME)
}

pub fn config_file() -> PathBuf {
    config_dir().join("settings.json")
}

fn log_file() -> PathBuf {
    config_dir().join("gammadim.log")
}

// ------------------------------------------------------------------ log

/// Switched off during uninstall so the settings folder isn't re-created.
static LOGGING: AtomicBool = AtomicBool::new(true);

pub fn stop_logging() {
    LOGGING.store(false, Ordering::Relaxed);
}

/// Append one line to %APPDATA%\GammaDim\gammadim.log (kept under ~200 KB).
pub fn log(msg: &str) {
    if !LOGGING.load(Ordering::Relaxed) {
        return;
    }
    let _ = (|| -> std::io::Result<()> {
        fs::create_dir_all(config_dir())?;
        let path = log_file();
        if fs::metadata(&path).map(|m| m.len() > 200_000).unwrap_or(false) {
            let mut old = path.clone().into_os_string();
            old.push(".old");
            fs::rename(&path, old)?;
        }
        let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
        let t = schedule::local_now_parts();
        writeln!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {msg}",
            t.0, t.1, t.2, t.3, t.4, t.5
        )
    })();
}

/// Python-style True/False, so log lines read the same as the Python version's.
pub fn py_bool(b: bool) -> &'static str {
    if b { "True" } else { "False" }
}

// ------------------------------------------------------------- settings

#[derive(Clone, Debug, Serialize)]
pub struct Config {
    pub level: i32,
    pub tint: bool,
    pub tint_strength: String,
    pub scroll_to_dim: bool,
    pub schedule_on: bool,
    pub schedule: Vec<Rule>,
    pub schedule_last: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            level: 100,
            tint: false,
            tint_strength: "medium".into(),
            scroll_to_dim: true,
            schedule_on: false,
            schedule: Vec::new(),
            schedule_last: String::new(),
        }
    }
}

/// Python's truthiness for a JSON value (used for the on/off settings).
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Load settings, falling back to defaults for anything missing or broken.
pub fn load() -> Config {
    migrate_old_settings();
    let mut cfg = Config::default();
    let Ok(text) = fs::read_to_string(config_file()) else { return cfg };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
    else {
        return cfg;
    };
    if let Some(v) = data.get("level").and_then(Value::as_f64) {
        cfg.level = v as i32;
    }
    if let Some(v) = data.get("tint") {
        cfg.tint = truthy(v);
    }
    if let Some(v) = data.get("tint_strength").and_then(Value::as_str) {
        cfg.tint_strength = v.to_string();
    }
    if let Some(v) = data.get("scroll_to_dim") {
        cfg.scroll_to_dim = truthy(v);
    }
    if let Some(v) = data.get("schedule_on") {
        cfg.schedule_on = truthy(v);
    }
    if let Some(v) = data.get("schedule") {
        cfg.schedule = schedule::normalize_value(v);
    }
    if let Some(v) = data.get("schedule_last").and_then(Value::as_str) {
        cfg.schedule_last = v.to_string();
    }
    cfg
}

/// Save settings atomically (write temp file, then replace).
pub fn save(cfg: &Config) {
    let result = (|| -> std::io::Result<()> {
        fs::create_dir_all(config_dir())?;
        let file = config_file();
        let mut tmp = file.clone().into_os_string();
        tmp.push(".tmp");
        fs::write(&tmp, serde_json::to_string_pretty(cfg).unwrap_or_default())?;
        fs::rename(&tmp, &file)
    })();
    if let Err(e) = result {
        log(&format!("could not save settings: {e}"));
    }
}

/// First run after the rename: copy settings from %APPDATA%\Dimmer if we have none yet.
fn migrate_old_settings() {
    let old = old_config_dir().join("settings.json");
    if !config_file().exists() && old.exists() {
        let _ = fs::create_dir_all(config_dir()).and_then(|_| fs::copy(&old, config_file()));
    }
}

// --------------------------------------------------- start with Windows
// A Task Scheduler "at log on" task is used rather than the registry Run key:
// the task is started by the Task Scheduler service, independently of Explorer,
// which proved more reliable. Creating a task for your own account needs no admin.

pub const AUTOSTART_ARG: &str = "--autostart";

pub fn task_name() -> String {
    // Tests point this at a throwaway task, so they never touch the real one.
    match std::env::var("GAMMADIM_TASK_NAME") {
        Ok(name) if test_mode() && !name.is_empty() => name,
        _ => "GammaDim (start at logon)".into(),
    }
}

fn old_task_name() -> String {
    if test_mode() && std::env::var("GAMMADIM_TASK_NAME").is_ok() {
        return format!("{} (old)", task_name());
    }
    "Dimmer (start at logon)".into()
}

/// Escape text for the task XML.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Run schtasks.exe hidden; true on success.
fn schtasks(args: &[&str]) -> bool {
    Command::new("schtasks")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn task_xml() -> String {
    let user = format!(
        "{}\\{}",
        std::env::var("USERDOMAIN").unwrap_or_default(),
        std::env::var("USERNAME").unwrap_or_default()
    );
    let program = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let (user, program, arguments) = (escape(&user), escape(&program), escape(AUTOSTART_ARG));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts the GammaDim screen dimmer when you log on.</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId><Delay>PT5S</Delay></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author"><Exec><Command>{program}</Command><Arguments>{arguments}</Arguments></Exec></Actions>
</Task>
"#
    )
}

/// Remove registry Run entries left by earlier versions.
fn remove_run_key_entries() {
    for name in [APP_NAME, OLD_APP_NAME] {
        unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(name).as_ptr());
        }
    }
}

fn run_key_entry_exists() -> bool {
    [APP_NAME, OLD_APP_NAME].iter().any(|name| unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_ANY,
            null_mut(),
            null_mut(),
            null_mut(),
        ) == 0
    })
}

pub fn startup_enabled() -> bool {
    schtasks(&["/Query", "/TN", &task_name()])
}

/// Create or delete the logon task. Returns true on success.
pub fn set_startup(enabled: bool) -> bool {
    remove_run_key_entries();
    let name = task_name();
    if !enabled {
        return schtasks(&["/Delete", "/TN", &name, "/F"]) || !startup_enabled();
    }
    if fs::create_dir_all(config_dir()).is_err() {
        return false;
    }
    let xml_path = config_dir().join("startup_task.xml");
    // UTF-16 with a byte-order mark, as the XML header says.
    let mut bytes = vec![0xFF, 0xFE];
    for unit in task_xml().encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    if fs::write(&xml_path, bytes).is_err() {
        return false;
    }
    let ok = schtasks(&["/Create", "/TN", &name, "/XML", &xml_path.display().to_string(), "/F"]);
    let _ = fs::remove_file(&xml_path);
    ok
}

/// Called at every app start:
///  * an old Run-key entry or an old 'Dimmer' task is switched over to the GammaDim task;
///  * if the task exists, it is re-created so it always points at where the .exe is now.
pub fn migrate_startup() -> bool {
    let old = old_task_name();
    let had_old_task = schtasks(&["/Query", "/TN", &old]);
    if had_old_task {
        schtasks(&["/Delete", "/TN", &old, "/F"]);
    }
    if had_old_task || run_key_entry_exists() || startup_enabled() {
        return set_startup(true);
    }
    true
}

// ------------------------------------------------------------ uninstall

/// Remove what GammaDim created for this user: the startup task (current and old
/// name), any old Run-key entries, and the settings/log folders. Returns a list of
/// problems (empty if all went well). The Windows 'below 50%' setting is handled
/// separately because it needs an admin prompt and the user's agreement.
pub fn remove_everything() -> Vec<String> {
    let mut problems = Vec::new();
    remove_run_key_entries();
    for task in [task_name(), old_task_name()] {
        if schtasks(&["/Query", "/TN", &task]) && !schtasks(&["/Delete", "/TN", &task, "/F"]) {
            problems.push(format!("couldn't remove the startup task '{task}'"));
        }
    }
    for folder in [config_dir(), old_config_dir()] {
        if folder.is_dir() {
            let _ = fs::remove_dir_all(&folder);
            if folder.is_dir() {
                problems.push(format!("couldn't delete {}", folder.display()));
            }
        }
    }
    problems
}

// ---------------------------------------------- allow dimming below 50%
// Windows rejects gamma ramps darker than about 50% unless the machine-wide value
// HKLM\...\ICM\GdiIcmGammaRange = 256 is set. Changing HKLM needs admin, so we run
// reg.exe through the normal Windows admin prompt (UAC). It takes effect after a restart.

/// True if GdiIcmGammaRange=256 is set, i.e. Windows' 50% darkness limit is lifted.
pub fn extended_gamma_range_enabled() -> bool {
    let mut value: u32 = 0;
    let mut size = 4u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(GAMMA_KEY).as_ptr(),
            wide("GdiIcmGammaRange").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && value == 256
}

/// Turn the 'allow dimming below 50%' Windows setting on or off.
/// Shows the Windows admin prompt; returns true if the setting now matches `enabled`.
pub fn set_extended_gamma_range(enabled: bool, hwnd: HWND) -> bool {
    let key = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM";
    let params = if enabled {
        format!(r#"add "{key}" /v GdiIcmGammaRange /t REG_DWORD /d 256 /f"#)
    } else {
        format!(r#"delete "{key}" /v GdiIcmGammaRange /f"#)
    };
    let (verb, file, params) = (wide("runas"), wide("reg.exe"), wide(&params));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.hwnd = hwnd;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.lpDirectory = null();
    info.nShow = 0;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return false; // the user said No at the admin prompt
    }
    if !info.hProcess.is_null() {
        unsafe {
            WaitForSingleObject(info.hProcess, 30_000);
            CloseHandle(info.hProcess);
        }
    }
    extended_gamma_range_enabled() == enabled
}
