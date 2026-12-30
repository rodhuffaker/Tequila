//! The wall clock (TQ58): `GetLocalTime`, `GetSystemTime`, and the
//! `GetDateFormatW`/`GetTimeFormatW` that turn a `SYSTEMTIME` into text.
//!
//! Only the invariant "en-US" formats exist; a locale argument is ignored.

use std::fmt::Write as _;
use std::sync::Arc;

use tequila_host::Host;

use super::guest::read_wide;
use super::state::ProcessState;
use super::win32::*;
use super::window::{encode, fail, read_bytes};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const TIME_GET: &str = "TIME.GET";
pub const TIME_FORMAT: &str = "TIME.FORMAT";

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// A broken-down time: what a `SYSTEMTIME` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Civil {
    pub year: u16,
    pub month: u16,
    /// 0 is Sunday.
    pub weekday: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millisecond: u16,
}

/// The calendar time `seconds` after 1970-01-01 00:00:00 (proleptic
/// Gregorian; Howard Hinnant's days-to-civil).
pub(super) fn civil(seconds: i64, millisecond: u16) -> Civil {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year: year as u16,
        month: month as u16,
        weekday: (days + 4).rem_euclid(7) as u16, // 1970-01-01 was a Thursday
        day: day as u16,
        hour: (rest / 3600) as u16,
        minute: (rest % 3600 / 60) as u16,
        second: (rest % 60) as u16,
        millisecond,
    }
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Expands a date or time picture (`dddd, MMMM d, yyyy`, `h:mm:ss tt`).
/// Letters that are not pattern letters, and text in single quotes, are
/// copied; `''` is a quote.
pub(super) fn picture(pattern: &str, t: &Civil) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        out.push('\'');
                        i += 2;
                        continue;
                    }
                    break;
                }
                out.push(chars[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        let run = chars[i..].iter().take_while(|&&d| d == c).count();
        let hour12 = if t.hour % 12 == 0 { 12 } else { t.hour % 12 };
        // Formats straight into `out` (no per-component `String`/`format!`
        // allocation) -- this runs on every date/time RootsMagic displays,
        // and a live capture found its old per-component allocations the
        // single largest source of futex calls in the whole process (malloc
        // arena contention across concurrent guest threads), ahead of
        // critical-section/SRW emulation itself.
        match (c, run) {
            ('d', 1) => drop(write!(out, "{}", t.day)),
            ('d', 2) => drop(write!(out, "{:02}", t.day)),
            ('d', 3) => out.push_str(&DAYS[usize::from(t.weekday % 7)][..3]),
            ('d', _) => out.push_str(DAYS[usize::from(t.weekday % 7)]),
            ('M', 1) => drop(write!(out, "{}", t.month)),
            ('M', 2) => drop(write!(out, "{:02}", t.month)),
            ('M', 3) => out.push_str(&MONTHS[usize::from((t.month + 11) % 12)][..3]),
            ('M', _) => out.push_str(MONTHS[usize::from((t.month + 11) % 12)]),
            ('y', 1 | 2) => drop(write!(out, "{:02}", t.year % 100)),
            ('y', _) => drop(write!(out, "{:04}", t.year)),
            ('h', 1) => drop(write!(out, "{hour12}")),
            ('h', _) => drop(write!(out, "{hour12:02}")),
            ('H', 1) => drop(write!(out, "{}", t.hour)),
            ('H', _) => drop(write!(out, "{:02}", t.hour)),
            ('m', 1) => drop(write!(out, "{}", t.minute)),
            ('m', _) => drop(write!(out, "{:02}", t.minute)),
            ('s', 1) => drop(write!(out, "{}", t.second)),
            ('s', _) => drop(write!(out, "{:02}", t.second)),
            ('t', 1) => out.push(if t.hour < 12 { 'A' } else { 'P' }),
            ('t', _) => out.push_str(if t.hour < 12 { "AM" } else { "PM" }),
            _ => {
                for _ in 0..run {
                    out.push(c);
                }
            }
        }
        i += run;
    }
    out
}

fn systemtime_bytes(t: &Civil) -> Vec<u8> {
    [
        t.year,
        t.month,
        t.weekday,
        t.day,
        t.hour,
        t.minute,
        t.second,
        t.millisecond,
    ]
    .iter()
    .flat_map(|v| v.to_le_bytes())
    .collect()
}

fn now<H: Host>(state: &ProcessState<'_, H>, local: bool) -> Civil {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = elapsed.as_secs() as i64;
    let offset = if local {
        i64::from(state.host.utc_offset_seconds(seconds))
    } else {
        0
    };
    civil(seconds + offset, elapsed.subsec_millis() as u16)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "TIME.FILETIME.TO.SYSTEMTIME",
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "FileTimeToSystemTime",
        2,
        move |call| {
            let (input, output) = (call.u64(0) as usize, call.u64(1) as usize);
            let mut raw = [0u8; 8];
            if input == 0 || output == 0 || s.host.read(input, &mut raw).is_err() {
                return call.set_return_u64(0);
            }
            const UNIX_EPOCH_FILETIME_SECONDS: i64 = 11_644_473_600;
            let ticks = u64::from_le_bytes(raw);
            let seconds = (ticks / 10_000_000) as i64 - UNIX_EPOCH_FILETIME_SECONDS;
            let millis = ((ticks % 10_000_000) / 10_000) as u16;
            let bytes = systemtime_bytes(&civil(seconds, millis));
            call.set_return_u64(u64::from(s.host.write(output, &bytes).is_ok()));
        },
    );

    // BOOL FileTimeToDosDateTime(const FILETIME *, LPWORD date, LPWORD time).
    // DOS timestamps use local civil time and have a two-second resolution.
    let s = state.clone();
    registry.register(
        "TIME.FILETIME.TO.DOS",
        Evidence::Documented,
        DLLS,
        "FileTimeToDosDateTime",
        3,
        move |call| {
            let (input, date_out, time_out) = (
                call.u64(0) as usize,
                call.u64(1) as usize,
                call.u64(2) as usize,
            );
            let mut raw = [0u8; 8];
            if input == 0 || date_out == 0 || time_out == 0 || s.host.read(input, &mut raw).is_err()
            {
                return call.set_return_u64(0);
            }
            const UNIX_EPOCH_FILETIME_SECONDS: i64 = 11_644_473_600;
            let ticks = u64::from_le_bytes(raw);
            let utc_seconds = (ticks / 10_000_000) as i64 - UNIX_EPOCH_FILETIME_SECONDS;
            let local_seconds = utc_seconds + i64::from(s.host.utc_offset_seconds(utc_seconds));
            let local = civil(local_seconds, 0);
            if !(1980..=2107).contains(&local.year) {
                return call.set_return_u64(0);
            }
            let dos_date = ((local.year - 1980) << 9) | (local.month << 5) | local.day;
            let dos_time = (local.hour << 11) | (local.minute << 5) | (local.second / 2);
            if s.host.write(date_out, &dos_date.to_le_bytes()).is_err()
                || s.host.write(time_out, &dos_time.to_le_bytes()).is_err()
            {
                return call.set_return_u64(0);
            }
            call.set_return_u64(1);
        },
    );

    // BOOL FileTimeToLocalFileTime(const FILETIME *, LPFILETIME); the
    // inverse of the SystemTime pair above, but on the raw 100ns-tick
    // FILETIME rather than a broken-down SYSTEMTIME.
    let s = state.clone();
    registry.register(
        "TIME.FILETIME.TO.LOCAL",
        Evidence::Documented,
        DLLS,
        "FileTimeToLocalFileTime",
        2,
        move |call| {
            let (input, output) = (call.u64(0) as usize, call.u64(1) as usize);
            let mut raw = [0u8; 8];
            if input == 0 || output == 0 || s.host.read(input, &mut raw).is_err() {
                return call.set_return_u64(0);
            }
            const UNIX_EPOCH_FILETIME_SECONDS: i64 = 11_644_473_600;
            let ticks = u64::from_le_bytes(raw);
            let utc_seconds = (ticks / 10_000_000) as i64 - UNIX_EPOCH_FILETIME_SECONDS;
            let offset = i64::from(s.host.utc_offset_seconds(utc_seconds));
            let local_ticks = ticks.wrapping_add_signed(offset * 10_000_000);
            call.set_return_u64(u64::from(
                s.host.write(output, &local_ticks.to_le_bytes()).is_ok(),
            ));
        },
    );

    // void GetLocalTime(SYSTEMTIME *); void GetSystemTime(SYSTEMTIME *)
    for (function, local) in [("GetLocalTime", true), ("GetSystemTime", false)] {
        let s = state.clone();
        registry.register(
            TIME_GET,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let bytes = systemtime_bytes(&now(&s, local));
                if s.host.write(call.u64(0) as usize, &bytes).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                }
            },
        );
    }
    for function in ["GetSystemTimeAsFileTime", "GetSystemTimePreciseAsFileTime"] {
        let s = state.clone();
        registry.register(
            TIME_GET,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                let ticks = (now.as_secs() + 11_644_473_600) * 10_000_000
                    + u64::from(now.subsec_nanos() / 100);
                if s.host
                    .write(call.u64(0) as usize, &ticks.to_le_bytes())
                    .is_err()
                {
                    s.set_last_error(ERROR_NOACCESS);
                }
            },
        );
    }
    // BOOL GetSystemTimes(LPFILETIME idle, LPFILETIME kernel, LPFILETIME user):
    // cumulative-since-boot times in 100ns units; any pointer may be NULL.
    // Callers (FamilySearch's background sync among them) sample it twice and
    // divide the deltas to estimate CPU load, so the only hard requirements are
    // that each value advances monotonically and that kernel (which on Windows
    // includes idle) stays >= idle. Values derived from the wall clock satisfy
    // both; exact ratios are not observable beyond a plausible, non-degenerate
    // load. Returns nonzero on success.
    {
        let s = state.clone();
        registry.register(
            TIME_GET,
            Evidence::Inferred,
            DLLS,
            "GetSystemTimes",
            3,
            move |call| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                let ticks = (now.as_secs() + 11_644_473_600) * 10_000_000
                    + u64::from(now.subsec_nanos() / 100);
                // kernel includes idle; keep user + busy-kernel non-degenerate.
                for (index, value) in [ticks / 2, ticks, ticks / 4].into_iter().enumerate() {
                    let ptr = call.u64(index) as usize;
                    if ptr != 0 && s.host.write(ptr, &value.to_le_bytes()).is_err() {
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                }
                call.set_return_u64(1);
            },
        );
    }
    for function in [
        "SystemTimeToTzSpecificLocalTime",
        "TzSpecificLocalTimeToSystemTime",
    ] {
        let s = state.clone();
        registry.register(
            TIME_GET,
            Evidence::Inferred,
            DLLS,
            function,
            3,
            move |call| {
                let (source, destination) = (call.u64(1) as usize, call.u64(2) as usize);
                let mut bytes = [0u8; 16];
                if source == 0 || destination == 0 || s.host.read(source, &mut bytes).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    call.set_return_u64(0);
                } else if s.host.write(destination, &bytes).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(1);
                }
            },
        );
    }

    // int GetDateFormatW(LCID, DWORD flags, const SYSTEMTIME *, LPCWSTR format,
    // LPWSTR buffer, int cch); int GetTimeFormatW(...) likewise. The size
    // (with the terminator) if cch is 0; the characters written (with the
    // terminator) otherwise; 0 and ERROR_INSUFFICIENT_BUFFER if it does not fit.
    for (function, date) in [("GetDateFormatW", true), ("GetTimeFormatW", false)] {
        let s = state.clone();
        registry.register(
            TIME_FORMAT,
            Evidence::Inferred,
            DLLS,
            function,
            6,
            move |call| {
                let (flags, time_ptr, format_ptr, buffer, cch) = (
                    call.u64(1) as u32,
                    call.u64(2),
                    call.u64(3),
                    call.u64(4),
                    call.u64(5) as i32,
                );
                let t = if time_ptr == 0 {
                    now(&s, true)
                } else {
                    let Some(b) = read_bytes(&s, time_ptr, 16) else {
                        return fail(&s, call, 0, ERROR_NOACCESS);
                    };
                    let f = |i: usize| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
                    Civil {
                        year: f(0),
                        month: f(1),
                        weekday: f(2),
                        day: f(3),
                        hour: f(4),
                        minute: f(5),
                        second: f(6),
                        millisecond: f(7),
                    }
                };
                let pattern = if format_ptr != 0 {
                    match read_wide(s.host, format_ptr as usize, 256) {
                        Ok(p) => p,
                        Err(_) => return fail(&s, call, 0, ERROR_NOACCESS),
                    }
                } else if date {
                    // DATE_LONGDATE 2; DATE_SHORTDATE 1 and 0 are the short form.
                    if flags & 2 != 0 {
                        "dddd, MMMM d, yyyy"
                    } else {
                        "M/d/yyyy"
                    }
                    .to_string()
                } else {
                    // TIME_NOMINUTESORSECONDS 1, TIME_NOSECONDS 2, TIME_FORCE24HOURFORMAT 8.
                    let hour = if flags & 8 != 0 { "HH" } else { "h" };
                    let tail = if flags & 8 != 0 { "" } else { " tt" };
                    if flags & 1 != 0 {
                        format!("{hour}{tail}")
                    } else if flags & 2 != 0 {
                        format!("{hour}:mm{tail}")
                    } else {
                        format!("{hour}:mm:ss{tail}")
                    }
                };
                let mut bytes = encode(&picture(&pattern, &t), true);
                bytes.extend([0, 0]);
                let units = (bytes.len() / 2) as u64;
                if cch <= 0 {
                    return call.set_return_u64(units);
                }
                if units > cch as u64 || s.host.write(buffer as usize, &bytes).is_err() {
                    return fail(&s, call, 0, ERROR_INSUFFICIENT_BUFFER);
                }
                call.set_return_u64(units);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_become_the_calendar_time() {
        let t = civil(0, 0);
        assert_eq!(
            (t.year, t.month, t.day, t.weekday, t.hour),
            (1970, 1, 1, 4, 0),
            "a Thursday"
        );
        // 2000-02-29 12:34:56 UTC, a leap day (a Tuesday).
        let t = civil(951_827_696, 7);
        assert_eq!((t.year, t.month, t.day, t.weekday), (2000, 2, 29, 2));
        assert_eq!((t.hour, t.minute, t.second, t.millisecond), (12, 34, 56, 7));
        assert_eq!(civil(-1, 0).year, 1969, "before the epoch");
    }

    #[test]
    fn pictures_expand_as_the_format_language_says() {
        let t = civil(951_827_696, 0);
        assert_eq!(picture("M/d/yyyy", &t), "2/29/2000");
        assert_eq!(
            picture("dddd, MMMM d, yyyy", &t),
            "Tuesday, February 29, 2000"
        );
        assert_eq!(picture("ddd MMM dd yy", &t), "Tue Feb 29 00");
        assert_eq!(picture("h:mm:ss tt", &t), "12:34:56 PM", "noon is 12 PM");
        assert_eq!(picture("HH:mm", &civil(3600 * 5 + 60 * 7, 0)), "05:07");
        assert_eq!(picture("h tt", &civil(0, 0)), "12 AM", "midnight is 12 AM");
        assert_eq!(
            picture("'at' H 'o''clock'", &t),
            "at 12 o'clock",
            "quotes make literals"
        );
    }
}
