//! Schedule: change the brightness (and warm tint) automatically at set times of day.
//!
//! A schedule is a list of rules like {"on": true, "time": "22:30", "level": 45, "tint": true}.
//! Each rule repeats every day. At any moment the *active* rule is the one whose time
//! came most recently (looking back into yesterday if needed, so a 22:30 rule is
//! still active at 01:00).
//!
//! How rules are applied (see `App::check_schedule`):
//!  * Each rule fires once per day. We remember which occurrence fired last
//!    ("2026-12-05 22:30"), so if you change the brightness by hand afterwards,
//!    GammaDim leaves your choice alone until the next rule's time.
//!  * If the PC was asleep or off when a rule's time passed, the rule that should
//!    be active now is applied as soon as GammaDim notices (wake-up or login).
//!  * A rule that fires on time fades in gently; a late (catch-up) rule applies at once.
//!
//! Times are plain local wall-clock seconds, so the rule logic can be tested with
//! any made-up clock.

use serde::Serialize;
use serde_json::Value;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::settings::truthy;

pub const MAX_RULES: usize = 6;
pub const MIN_LEVEL: i32 = 10;
/// Fired later than this (seconds) -> apply at once, no fade.
const CATCH_UP_AFTER: i64 = 120;
const DAY: i64 = 86_400;

/// A rule that fires on time slides to its level over this many seconds.
pub fn fade_seconds() -> i64 {
    if crate::test_mode() {
        if let Some(s) = std::env::var("GAMMADIM_FADE_SECONDS").ok().and_then(|s| s.parse().ok()) {
            return s;
        }
    }
    60
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Rule {
    pub on: bool,
    pub time: String, // "HH:MM"
    pub level: i32,
    pub tint: bool,
}

impl Rule {
    pub fn new(time: &str, level: i32, tint: bool) -> Self {
        Self { on: true, time: time.into(), level, tint }
    }

    fn minutes(&self) -> i64 {
        parse_time(&self.time).map(|(h, m)| h as i64 * 60 + m as i64).unwrap_or(0)
    }
}

/// Suggested rules shown the first time the editor opens (the schedule itself starts off).
pub fn default_rules() -> Vec<Rule> {
    vec![Rule::new("21:00", 70, true), Rule::new("23:00", 45, true), Rule::new("07:00", 100, false)]
}

/// "H:MM" or "HH:MM" (00:00..23:59) -> (hours, minutes).
fn parse_time(s: &str) -> Option<(u32, u32)> {
    let (h, m) = s.split_once(':')?;
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(h) || h.len() > 2 || !digits(m) || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// A JSON number or numeric string -> whole number, like Python's int(). None if it isn't one.
fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_f64().map(|f| f.trunc() as i64),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// A clean list of at most MAX_RULES rules from saved JSON; drops anything malformed.
pub fn normalize_value(rules: &Value) -> Vec<Rule> {
    let Value::Array(items) = rules else { return Vec::new() };
    let mut clean = Vec::new();
    for r in items.iter().take(MAX_RULES) {
        let Value::Object(r) = r else { continue };
        let time = match r.get("time") {
            Some(Value::String(s)) => s.clone(),
            _ => continue,
        };
        let Some((h, m)) = parse_time(&time) else { continue };
        let level = match r.get("level") {
            None => 100,
            Some(v) => match as_int(v) {
                Some(l) => l.clamp(MIN_LEVEL as i64, 100) as i32,
                None => continue,
            },
        };
        clean.push(Rule {
            on: r.get("on").map(truthy).unwrap_or(true),
            time: format!("{h:02}:{m:02}"),
            level,
            tint: r.get("tint").map(truthy).unwrap_or(false),
        });
    }
    clean
}

/// The same clean-up for rules that are already typed (from the Schedule panel).
pub fn normalize(rules: &[Rule]) -> Vec<Rule> {
    normalize_value(&serde_json::to_value(rules).unwrap_or(Value::Null))
}

// ---------------------------------------------------------------- time

/// Local wall-clock time as seconds since 1970-01-01 00:00 (no time zone maths needed).
pub type Moment = i64;

/// Days since 1970-01-01 for a calendar date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Calendar date for days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

pub fn moment(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Moment {
    days_from_civil(y, mo, d) * DAY + h * 3600 + mi * 60 + s
}

/// (year, month, day, hour, minute, second) of the local clock right now.
pub fn local_now_parts() -> (i64, i64, i64, i64, i64, i64) {
    let st = unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    };
    (
        st.wYear as i64,
        st.wMonth as i64,
        st.wDay as i64,
        st.wHour as i64,
        st.wMinute as i64,
        st.wSecond as i64,
    )
}

pub fn now() -> Moment {
    let (y, mo, d, h, mi, s) = local_now_parts();
    moment(y, mo, d, h, mi, s)
}

// ---------------------------------------------------------------- rules

/// The most recent moment (<= now) at which this daily rule fired.
pub fn last_occurrence(rule: &Rule, now: Moment) -> Moment {
    let at = now.div_euclid(DAY) * DAY + rule.minutes() * 60;
    if at <= now { at } else { at - DAY }
}

/// (rule, occurrence) for the rule that should be in effect at `now`.
pub fn active(rules: &[Rule], now: Moment) -> Option<(&Rule, Moment)> {
    let mut best: Option<(&Rule, Moment)> = None;
    for r in rules.iter().filter(|r| r.on) {
        let at = last_occurrence(r, now);
        if best.is_none_or(|(_, b)| at > b) {
            best = Some((r, at));
        }
    }
    best
}

/// (rule, moment) of the next rule to fire after `now`.
pub fn next_change(rules: &[Rule], now: Moment) -> Option<(&Rule, Moment)> {
    let mut best: Option<(&Rule, Moment)> = None;
    for r in rules.iter().filter(|r| r.on) {
        let at = last_occurrence(r, now) + DAY;
        if best.is_none_or(|(_, b)| at < b) {
            best = Some((r, at));
        }
    }
    best
}

/// "2026-12-05 22:30"
pub fn occurrence_key(at: Moment) -> String {
    let (y, m, d) = civil_from_days(at.div_euclid(DAY));
    let secs = at.rem_euclid(DAY);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

/// The rule to apply now, if one has fired since we last applied one.
/// Returns (rule, key, fade). `fade` is false for catch-ups.
pub fn due(rules: &[Rule], now: Moment, last_key: &str) -> Option<(Rule, String, bool)> {
    let (rule, at) = active(rules, now)?;
    let key = occurrence_key(at);
    if key == last_key {
        return None;
    }
    Some((rule.clone(), key, now - at <= CATCH_UP_AFTER))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(day: i64, hhmm: &str, sec: i64) -> Moment {
        let (h, m) = parse_time(hhmm).unwrap();
        moment(2026, 12, day, h as i64, m as i64, sec)
    }

    fn rules() -> Vec<Rule> {
        normalize_value(&json!([
            {"on": true, "time": "21:00", "level": 70, "tint": true},
            {"on": true, "time": "23:00", "level": 45, "tint": true},
            {"on": true, "time": "07:00", "level": 100, "tint": false},
            {"on": false, "time": "12:00", "level": 20, "tint": false},
        ]))
    }

    #[test]
    fn normalize_drops_bad_rules_pads_and_clamps() {
        let bad = normalize_value(&json!([{"time": "25:00"}, {"time": "9:05", "level": 3}, "x",
            {"time": "10:00", "level": "abc"}, {"time": "22:15", "level": 150}]));
        assert_eq!(bad, vec![
            Rule { on: true, time: "09:05".into(), level: 10, tint: false },
            Rule { on: true, time: "22:15".into(), level: 100, tint: false },
        ]);
    }

    #[test]
    fn active_rule_logic() {
        let r = rules();
        let (rule, at) = active(&r, t(6, "01:00", 0)).unwrap();
        assert!(rule.time == "23:00" && at == t(5, "23:00", 0), "yesterday's 23:00 at 01:00");
        assert_eq!(active(&r, t(6, "07:00", 0)).unwrap().0.time, "07:00");
        assert_eq!(active(&r, t(6, "12:30", 0)).unwrap().0.time, "07:00", "disabled 12:00 ignored");
        let off: Vec<Rule> = r.iter().map(|x| Rule { on: false, ..x.clone() }).collect();
        assert!(active(&off, t(6, "12:00", 0)).is_none());
        assert_eq!(next_change(&r, t(6, "22:00", 0)).unwrap().1, t(6, "23:00", 0));
    }

    #[test]
    fn due_fires_once_and_catches_up() {
        let r = rules();
        let d = due(&r, t(6, "21:00", 30), "").unwrap();
        assert!(d.1 == "2026-12-06 21:00" && d.2, "on time -> fade");
        assert!(due(&r, t(6, "22:59", 0), "2026-12-06 21:00").is_none(), "doesn't fire twice");
        let d = due(&r, t(7, "09:30", 0), "2026-12-06 23:00").unwrap();
        assert!(d.0.time == "07:00" && !d.2, "woke at 09:30 -> catch up at once");
    }

    #[test]
    fn calendar_round_trip() {
        for days in [-1, 0, 59, 365, 19_000, 20_793, 30_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(occurrence_key(moment(2026, 12, 31, 23, 59, 59) + 1), "2027-01-01 00:00");
    }
}
