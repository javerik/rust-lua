//! The `os` library (`loslib.c`, manual §6.9), with the `std` feature
//! (#13).
//!
//! The calendar is ported rather than taken from the C library: the port
//! has its own `gmtime`, `localtime`, `mktime` and a `strftime` for the C
//! locale with every conversion specifier `loslib.c` accepts for C99,
//! formatting like glibc. Only the offset from UTC, the daylight saving
//! flag and the zone abbreviation of the local time zone come from the
//! `jiff` crate, which reads `TZ`, `/etc/localtime` and the zoneinfo
//! database without `unsafe` in this crate.
//!
//! # Deviations
//!
//! - `os.clock` is the CPU time of the running thread on Linux
//!   (`/proc/thread-self/schedstat`); elsewhere, or if that cannot be read,
//!   the time since the library first measured it.
//! - `os.setlocale` knows only the C locale: it returns `"C"` for `"C"`,
//!   `"POSIX"`, `""` and queries, and `fail` for every other locale.
//! - After the year 9999 the local time zone's offset is the one of the
//!   same date some 400-year cycles earlier (the zone's rule for the
//!   future); before the year -9999 it is the zone's earliest offset. A
//!   zone given as a POSIX rule (`TZ=CET-1CEST,M3.5.0,M10.5.0/3`) has its
//!   daylight saving time in every year; glibc applies it only from 1970.

use alloc::vec::Vec;

use super::iolib::{c_str, create_temp, exec_result, execute, file_result, flush_all, os_string};
use super::lauxlib::truthy;
use super::{LuaError, State, ValueRef};
use crate::number::push_integer;
use crate::table::Table;
use crate::value::{RustFn, Value};

/// The functions of the library (`syslib`).
const SYSLIB: [(&str, RustFn); 11] = [
    ("clock", os_clock),
    ("date", os_date),
    ("difftime", os_difftime),
    ("execute", os_execute),
    ("exit", os_exit),
    ("getenv", os_getenv),
    ("remove", os_remove),
    ("rename", os_rename),
    ("setlocale", os_setlocale),
    ("time", os_time),
    ("tmpname", os_tmpname),
];

/// The conversion specifiers of `os.date` (`LUA_STRFTIMEOPTIONS` for C99):
/// the one-character ones, then the two-character ones.
const STRFTIME_OPTIONS_1: &[u8] = b"aAbBcCdDeFgGhHIjmMnprRStTuUVwWxXyYzZ%";
const STRFTIME_OPTIONS_2: &[&[u8; 2]] = &[
    b"Ec", b"EC", b"Ex", b"EX", b"Ey", b"EY", b"Od", b"Oe", b"OH", b"OI", b"Om", b"OM", b"OS",
    b"Ou", b"OU", b"OV", b"Ow", b"OW", b"Oy",
];

/// Opens the `os` library (`luaopen_os`, `luaL_requiref`).
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots.
    let Ok(lib) = state.new_lib_table(&SYSLIB) else {
        return;
    };
    let _ = state.set_global("os", Value::Table(lib));
    let _ = state.set_loaded("os", Value::Table(lib));
}

// ---------------------------------------------------------------------------
// Processes, files and the environment
// ---------------------------------------------------------------------------

/// `os.execute([command])`: runs `command` with the shell; without one,
/// whether there is a shell (`os_execute`).
fn os_execute(state: &mut State) -> Result<usize, LuaError> {
    match state.opt_string(1, None)? {
        Some(cmd) => {
            let status = execute(state, &cmd);
            exec_result(state, status)
        }
        None => {
            let shell = cfg!(windows) || std::path::Path::new("/bin/sh").exists();
            state.push(Value::Boolean(shell))?;
            Ok(1)
        }
    }
}

/// `os.remove(filename)`: removes a file or an empty directory, as C's
/// `remove` (`os_remove`).
fn os_remove(state: &mut State) -> Result<usize, LuaError> {
    let filename = state.check_string(1)?;
    let path = os_string(&filename);
    let result = match std::fs::remove_file(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::IsADirectory || is_dir(&path) => {
            std::fs::remove_dir(&path)
        }
        r => r,
    };
    file_result(state, result, Some(&filename))
}

/// Whether `path` is a directory (where unlinking one is another error).
fn is_dir(path: &std::ffi::OsStr) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// `os.rename(oldname, newname)` (`os_rename`).
fn os_rename(state: &mut State) -> Result<usize, LuaError> {
    let from = state.check_string(1)?;
    let to = state.check_string(2)?;
    let result = std::fs::rename(os_string(&from), os_string(&to));
    file_result(state, result, None)
}

/// `os.tmpname()`: the name of a new empty file in the temporary
/// directory, like `mkstemp` (`os_tmpname`).
fn os_tmpname(state: &mut State) -> Result<usize, LuaError> {
    let Ok((_, path)) = create_temp() else {
        return Err(state.l_error(b"unable to generate a unique filename"));
    };
    let name = path_bytes(path.as_os_str());
    let s = state.new_string(&name);
    state.push(s)?;
    Ok(1)
}

/// The bytes of an OS string.
fn path_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        s.as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        s.to_string_lossy().as_bytes().to_vec()
    }
}

/// `os.getenv(varname)`: the value, or `fail` (`os_getenv`).
fn os_getenv(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    let name = c_str(&name);
    let value = if name.is_empty() || name.contains(&b'=') {
        None
    } else {
        std::env::var_os(os_string(name))
    };
    let v = match value {
        Some(value) => state.new_string(&path_bytes(&value)),
        None => Value::Nil,
    };
    state.push(v)?;
    Ok(1)
}

/// `os.exit([code [, close]])`: flushes the files, closes the state if
/// `close` is true and ends the process (`os_exit`).
fn os_exit(state: &mut State) -> Result<usize, LuaError> {
    let status = match state.arg(1) {
        Value::Boolean(b) => i32::from(!b),
        _ => state.opt_integer(1, 0)? as i32,
    };
    if truthy(state.arg(2)) {
        state.close_state();
    }
    // `exit` flushes every C stream.
    flush_all(state);
    std::process::exit(status)
}

/// `os.setlocale([locale [, category]])`: only the C locale exists
/// (`os_setlocale`).
fn os_setlocale(state: &mut State) -> Result<usize, LuaError> {
    let locale = state.opt_string(1, None)?;
    state.check_option(
        2,
        Some("all"),
        &["all", "collate", "ctype", "monetary", "numeric", "time"],
    )?;
    let v = match locale.as_deref().map(c_str) {
        None | Some(b"" | b"C" | b"POSIX") => state.new_string(b"C"),
        Some(_) => Value::Nil,
    };
    state.push(v)?;
    Ok(1)
}

/// `os.clock()`: the processor time used, in seconds (`os_clock`).
fn os_clock(state: &mut State) -> Result<usize, LuaError> {
    state.push(Value::Float(cpu_seconds()))?;
    Ok(1)
}

/// The CPU time of the running thread (see the module documentation).
fn cpu_seconds() -> f64 {
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string("/proc/thread-self/schedstat") {
        if let Some(ns) = stat
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<u64>().ok())
        {
            return ns as f64 / 1e9;
        }
    }
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
}

// ---------------------------------------------------------------------------
// The calendar
// ---------------------------------------------------------------------------

/// A broken-down time (`struct tm`), with the full year.
#[derive(Debug, Clone)]
struct Tm {
    year: i64,
    /// 0..=11.
    mon: i64,
    /// 1..=31.
    mday: i64,
    hour: i64,
    min: i64,
    sec: i64,
    /// 0..=6, Sunday is 0.
    wday: i64,
    /// 0..=365.
    yday: i64,
    /// Positive, zero or negative (unknown), as `tm_isdst`.
    isdst: i32,
    /// The offset from UTC in seconds (`tm_gmtoff`).
    gmtoff: i64,
    /// The zone abbreviation (`tm_zone`).
    zone: Vec<u8>,
}

/// The days from 1970-01-01 to `y-m-d` (`m` 1..=12) in the proleptic
/// Gregorian calendar (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `(y, m, d)` (`m` 1..=12) of day `z` after 1970-01-01
/// (`civil_from_days`).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// The broken-down UTC time of `t` (`gmtime`), or `None` if its year
/// does not fit the `int` of `tm_year`.
fn gmtime(t: i64) -> Option<Tm> {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (year, mon, mday) = civil_from_days(days);
    i32::try_from(year - 1900).ok()?;
    Some(Tm {
        year,
        mon: mon - 1,
        mday,
        hour: secs / 3600,
        min: secs / 60 % 60,
        sec: secs % 60,
        wday: (days + 4).rem_euclid(7),
        yday: days - days_from_civil(year, 1, 1),
        isdst: 0,
        gmtoff: 0,
        zone: b"GMT".to_vec(),
    })
}

/// The seconds of 400 Gregorian years, after which the calendar (and
/// a time zone's rule for the future) repeats.
const CYCLE: i64 = 146_097 * 86_400;

/// `t` in `min..=max`: a later time moved back by whole [`CYCLE`]s, an
/// earlier one clamped to `min` (where a zone has its earliest offset).
fn into_range(t: i64, min: i64, max: i64) -> i64 {
    if t > max {
        t - ((t - max) / CYCLE + 1) * CYCLE
    } else {
        t.max(min)
    }
}

/// The local time zone: the system's, or in tests the one a test chose.
fn local_zone() -> jiff::tz::TimeZone {
    #[cfg(test)]
    if let Some(tz) = TEST_ZONE.with(|z| z.borrow().clone()) {
        return tz;
    }
    jiff::tz::TimeZone::system()
}

#[cfg(test)]
std::thread_local! {
    /// The local time zone of the tests on this thread (`TZ` cannot be set
    /// without `unsafe`).
    pub(crate) static TEST_ZONE: core::cell::RefCell<Option<jiff::tz::TimeZone>> =
        const { core::cell::RefCell::new(None) };
}

/// The local time zone's offset, daylight saving flag and abbreviation at
/// `t`. After the years `jiff` knows (-9999..=9999), the zone's rule for
/// the future is taken at the same date some 400-year cycles earlier;
/// before them, the zone's earliest offset.
fn zone_info(t: i64) -> (i64, bool, Vec<u8>) {
    let t = into_range(
        t,
        jiff::Timestamp::MIN.as_second() + 86_400,
        jiff::Timestamp::MAX.as_second() - 86_400,
    );
    let ts = jiff::Timestamp::from_second(t).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let zone = local_zone();
    let info = zone.to_offset_info(ts);
    (
        i64::from(info.offset().seconds()),
        info.dst().is_dst(),
        info.abbreviation().as_bytes().to_vec(),
    )
}

/// The broken-down local time of `t` (`localtime`).
fn localtime(t: i64) -> Option<Tm> {
    let (offset, dst, zone) = zone_info(t);
    let mut tm = gmtime(t.checked_add(offset)?)?;
    tm.isdst = i32::from(dst);
    tm.gmtoff = offset;
    tm.zone = zone;
    Some(tm)
}

/// The time of the local date and time `local` (seconds from 1970-01-01
/// as if it were UTC), as glibc's `mktime` finds it: with an unknown
/// `isdst` (negative), the offset in effect, the one before a skipped
/// time and the one after a repeated time; otherwise an offset whose
/// daylight saving flag is `isdst`.
fn local_to_time(local: i64, isdst: i32) -> Option<i64> {
    use jiff::tz::AmbiguousOffset;
    // Beyond the years `jiff` knows, as in `zone_info`.
    let near = into_range(
        local,
        jiff::Timestamp::MIN.as_second() + 2 * 86_400,
        jiff::Timestamp::MAX.as_second() - 2 * 86_400,
    );
    let days = near.div_euclid(86_400);
    let secs = near.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let dt = jiff::civil::DateTime::new(
        i16::try_from(y).ok()?,
        m as i8,
        d as i8,
        (secs / 3600) as i8,
        (secs / 60 % 60) as i8,
        (secs % 60) as i8,
        0,
    )
    .ok()?;
    let seconds = |o: jiff::tz::Offset| i64::from(o.seconds());
    // The candidate offsets, the default (for an unknown `isdst`) first:
    // the one before a gap, the one after a fold.
    let candidates = match local_zone().to_ambiguous_timestamp(dt).offset() {
        AmbiguousOffset::Unambiguous { offset } => [seconds(offset), seconds(offset)],
        AmbiguousOffset::Gap { before, after } => [seconds(before), seconds(after)],
        AmbiguousOffset::Fold { before, after } => [seconds(after), seconds(before)],
    };
    let default = candidates[0];
    if isdst < 0 {
        return local.checked_sub(default);
    }
    let want = isdst > 0;
    // The daylight saving flag of a candidate: that of the instant where
    // the zone has that offset, on one side of the transition.
    for &offset in &candidates {
        for &probe in &candidates {
            let (off, dst, _) = zone_info(near.checked_sub(probe)?);
            if off == offset && dst == want {
                return local.checked_sub(offset);
            }
        }
    }
    // No candidate has the requested flag: like glibc's `mktime`, use the
    // offset of the nearest time (in steps of about a week, up to about
    // eight years away) that has it.
    const STRIDE: i64 = 601_200;
    const DELTA_BOUND: i64 = 536_454_000 / 2 + STRIDE;
    let t = near.checked_sub(default)?;
    let mut delta = STRIDE;
    while delta < DELTA_BOUND {
        for probe in [t - delta, t + delta] {
            let (off, dst, _) = zone_info(probe);
            if dst == want {
                return local.checked_sub(off);
            }
        }
        delta += STRIDE;
    }
    local.checked_sub(default)
}

/// `mktime`: the time of the (unnormalized) local fields, which are
/// normalized in `tm`; `None` if the result is not representable.
fn mktime(fields: &Fields) -> Option<(i64, Tm)> {
    let months = i64::from(fields.year) * 12 + i64::from(fields.mon);
    let year = months.div_euclid(12) + 1900;
    let mon = months.rem_euclid(12);
    let days = days_from_civil(year, mon + 1, 1) + i64::from(fields.mday) - 1;
    // Like glibc (`LEAP_SECONDS_POSSIBLE`), seconds out of 0..=59 are
    // added after the conversion, as elapsed time.
    let sec = fields.sec.clamp(0, 59);
    let local =
        days * 86_400 + i64::from(fields.hour) * 3600 + i64::from(fields.min) * 60 + i64::from(sec);
    let t = local_to_time(local, fields.isdst)?.checked_add(i64::from(fields.sec - sec))?;
    let tm = localtime(t)?;
    Some((t, tm))
}

/// The fields of a date table as `int`s (`struct tm` before `mktime`),
/// with the year from 1900 and the month from 0.
struct Fields {
    year: i32,
    mon: i32,
    mday: i32,
    hour: i32,
    min: i32,
    sec: i32,
    isdst: i32,
}

// ---------------------------------------------------------------------------
// `os.date`, `os.time` and `os.difftime`
// ---------------------------------------------------------------------------

/// Argument `arg` as a time (`l_checktime`).
fn check_time(state: &mut State, arg: usize) -> Result<i64, LuaError> {
    state.check_integer(arg)
}

/// The current time (`time(NULL)`).
fn now() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs_f64().ceil() as i64),
    }
}

/// `os.date([format [, time]])` (`os_date`).
fn os_date(state: &mut State) -> Result<usize, LuaError> {
    let format = state.opt_string(1, Some(b"%c"))?.unwrap_or_default();
    let t = if state.arg(2).is_nil() {
        now()
    } else {
        check_time(state, 2)?
    };
    let (utc, s) = match format.strip_prefix(b"!") {
        Some(rest) => (true, rest),
        None => (false, &format[..]),
    };
    let tm = if utc { gmtime(t) } else { localtime(t) };
    let Some(tm) = tm else {
        return Err(state.l_error(b"date result cannot be represented in this installation"));
    };
    if c_str(s) == b"*t" {
        let table = state.heap.alloc(Table::with_capacity(0, 9));
        state.push(Value::Table(table))?;
        set_all_fields(state, Value::Table(table), &tm)?;
        return Ok(1);
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'%' {
            out.push(s[i]);
            i += 1;
            continue;
        }
        let conv = &s[i + 1..];
        let len = if conv.first().is_some_and(|c| STRFTIME_OPTIONS_1.contains(c)) {
            1
        } else if conv.len() >= 2 && STRFTIME_OPTIONS_2.iter().any(|o| o[..] == conv[..2]) {
            2
        } else {
            let mut msg = b"invalid conversion specifier '%".to_vec();
            msg.extend_from_slice(c_str(conv));
            msg.push(b'\'');
            return Err(state.arg_error(1, &msg));
        };
        // The `E` and `O` modifiers change nothing in the C locale.
        strftime_item(&mut out, conv[len - 1], &tm);
        i += 1 + len;
    }
    let v = state.new_string(&out);
    state.push(v)?;
    Ok(1)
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

/// Appends `n` with at least `width` digits, padded with `pad`.
fn push_padded(out: &mut Vec<u8>, n: i64, width: usize, pad: u8) {
    let mut digits = Vec::new();
    push_integer(&mut digits, n.abs());
    if n < 0 {
        out.push(b'-');
    }
    for _ in digits.len()..width {
        out.push(pad);
    }
    out.extend_from_slice(&digits);
}

/// The days of the year from the start of the ISO week year containing
/// `yday` (`iso_week_days` in glibc's `strftime`).
fn iso_week_days(yday: i64, wday: i64) -> i64 {
    const BIG_ENOUGH_MULTIPLE_OF_7: i64 = (366 / 7 + 2) * 7;
    yday - (yday - wday + 4 + BIG_ENOUGH_MULTIPLE_OF_7) % 7 + 4 - 1
}

/// The ISO 8601 week-based year and the days into it.
fn iso_year(tm: &Tm) -> (i64, i64) {
    let mut year = tm.year;
    let mut days = iso_week_days(tm.yday, tm.wday);
    if days < 0 {
        year -= 1;
        days = iso_week_days(tm.yday + 365 + i64::from(is_leap(year)), tm.wday);
    } else {
        let d = iso_week_days(tm.yday - (365 + i64::from(is_leap(year))), tm.wday);
        if d >= 0 {
            year += 1;
            days = d;
        }
    }
    (year, days)
}

/// Appends conversion `%<c>` of `tm` in the C locale, as glibc's
/// `strftime` formats it.
fn strftime_item(out: &mut Vec<u8>, c: u8, tm: &Tm) {
    let day = DAYS[tm.wday as usize];
    let month = MONTHS[tm.mon as usize];
    let hour12 = match tm.hour % 12 {
        0 => 12,
        h => h,
    };
    match c {
        b'a' => out.extend_from_slice(&day.as_bytes()[..3]),
        b'A' => out.extend_from_slice(day.as_bytes()),
        b'b' | b'h' => out.extend_from_slice(&month.as_bytes()[..3]),
        b'B' => out.extend_from_slice(month.as_bytes()),
        b'c' => {
            for &c in b"a b e H:M:S Y" {
                match c {
                    b' ' | b':' => out.push(c),
                    c => strftime_item(out, c, tm),
                }
            }
        }
        b'C' => push_padded(out, tm.year.div_euclid(100), 1, b'0'),
        b'd' => push_padded(out, tm.mday, 2, b'0'),
        b'D' | b'x' => {
            push_padded(out, tm.mon + 1, 2, b'0');
            out.push(b'/');
            push_padded(out, tm.mday, 2, b'0');
            out.push(b'/');
            push_padded(out, tm.year.rem_euclid(100), 2, b'0');
        }
        b'e' => push_padded(out, tm.mday, 2, b' '),
        b'F' => {
            push_padded(out, tm.year, 1, b'0');
            out.push(b'-');
            push_padded(out, tm.mon + 1, 2, b'0');
            out.push(b'-');
            push_padded(out, tm.mday, 2, b'0');
        }
        b'g' => push_padded(out, iso_year(tm).0.rem_euclid(100), 2, b'0'),
        b'G' => push_padded(out, iso_year(tm).0, 1, b'0'),
        b'H' => push_padded(out, tm.hour, 2, b'0'),
        b'I' => push_padded(out, hour12, 2, b'0'),
        b'j' => push_padded(out, tm.yday + 1, 3, b'0'),
        b'm' => push_padded(out, tm.mon + 1, 2, b'0'),
        b'M' => push_padded(out, tm.min, 2, b'0'),
        b'n' => out.push(b'\n'),
        b'p' => out.extend_from_slice(if tm.hour < 12 { b"AM" } else { b"PM" }),
        b'r' => {
            for &c in b"I:M:S p" {
                match c {
                    b' ' | b':' => out.push(c),
                    c => strftime_item(out, c, tm),
                }
            }
        }
        b'R' => {
            push_padded(out, tm.hour, 2, b'0');
            out.push(b':');
            push_padded(out, tm.min, 2, b'0');
        }
        b'S' => push_padded(out, tm.sec, 2, b'0'),
        b't' => out.push(b'\t'),
        b'T' | b'X' => {
            push_padded(out, tm.hour, 2, b'0');
            out.push(b':');
            push_padded(out, tm.min, 2, b'0');
            out.push(b':');
            push_padded(out, tm.sec, 2, b'0');
        }
        b'u' => push_padded(out, if tm.wday == 0 { 7 } else { tm.wday }, 1, b'0'),
        b'U' => push_padded(out, (tm.yday + 7 - tm.wday) / 7, 2, b'0'),
        b'V' => push_padded(out, iso_year(tm).1 / 7 + 1, 2, b'0'),
        b'w' => push_padded(out, tm.wday, 1, b'0'),
        b'W' => push_padded(out, (tm.yday + 7 - (tm.wday + 6) % 7) / 7, 2, b'0'),
        b'y' => push_padded(out, tm.year.rem_euclid(100), 2, b'0'),
        b'Y' => push_padded(out, tm.year, 1, b'0'),
        b'z' => {
            let minutes = tm.gmtoff / 60;
            out.push(if minutes < 0 { b'-' } else { b'+' });
            let minutes = minutes.abs();
            push_padded(out, minutes / 60 * 100 + minutes % 60, 4, b'0');
        }
        b'Z' => out.extend_from_slice(&tm.zone),
        _ => out.push(b'%'),
    }
}

/// Sets the fields of the date table `t` from `tm` (`setallfields`).
/// `__newindex` can call `os.time` again from here; see [`get_field`].
fn set_all_fields(state: &mut State, t: Value, tm: &Tm) -> Result<(), LuaError> {
    let mut i = 0;
    while let Some((key, v)) = tm_field(tm, i) {
        set_field(state, t, key, v)?;
        i += 1;
    }
    Ok(())
}

/// Field `i` of the date table for `tm`, in the reference's order;
/// `isdst` only if it is known (`setboolfield`).
#[inline(never)]
fn tm_field(tm: &Tm, i: usize) -> Option<(&'static str, Value)> {
    let (key, v) = match i {
        0 => ("year", tm.year),
        1 => ("month", tm.mon + 1),
        2 => ("day", tm.mday),
        3 => ("hour", tm.hour),
        4 => ("min", tm.min),
        5 => ("sec", tm.sec),
        6 => ("yday", tm.yday + 1),
        7 => ("wday", tm.wday + 1),
        8 if tm.isdst >= 0 => return Some(("isdst", Value::Boolean(tm.isdst > 0))),
        _ => return None,
    };
    Some((key, Value::Integer(v)))
}

/// `t[key] = v` with `__newindex` (`lua_setfield`), without the frame of
/// [`State::set_index`]: `__newindex` can call `os.time` again from here
/// (see [`get_field`]).
fn set_field(state: &mut State, t: Value, key: &str, v: Value) -> Result<(), LuaError> {
    let k = state.new_string(key.as_bytes());
    if let Value::Table(h) = t {
        if state.heap.table_set_existing(h, k, None, v)? {
            return Ok(());
        }
    }
    state.finish_set(t, ValueRef::Other, k, v, None)
}

/// The fields `os.time` reads from a date table, in order: the key, the
/// default (negative: required; [`BOOL_FIELD`]: a boolean) and the value
/// subtracted (`getfield`, `getboolfield`).
const FIELDS: [(&str, i32, i64); 7] = [
    ("year", -1, 1900),
    ("month", -1, 1),
    ("day", -1, 0),
    ("hour", 12, 0),
    ("min", 0, 0),
    ("sec", 0, 0),
    ("isdst", BOOL_FIELD, 0),
];

/// The default of a boolean field in [`FIELDS`].
const BOOL_FIELD: i32 = i32::MIN;

/// `os.time([table])`: the current time, or the time of a date table,
/// whose fields are normalized (`os_time`).
///
/// `__index` and `__newindex` of the date table can call `os.time` again,
/// so the frames on that recursion ([`table_time`], [`get_field`],
/// [`store_time`], [`set_all_fields`]) hold only what they need while the
/// metamethod runs; everything else is done in separate functions. The
/// recursion must end in `C stack overflow` within a 2 MiB stack in a
/// debug build (`vm/tests/depth.rs`).
fn os_time(state: &mut State) -> Result<usize, LuaError> {
    let t = if state.arg(1).is_nil() {
        Some(now())
    } else {
        table_time(state)?
    };
    // `mktime` returns -1 for an error, so that time is one too.
    match t {
        Some(t) if t != -1 => {
            state.push(Value::Integer(t))?;
            Ok(1)
        }
        _ => Err(time_error(state)),
    }
}

/// The time of the date table at argument 1, whose fields are then
/// normalized, or `None` if it is not representable.
fn table_time(state: &mut State) -> Result<Option<i64>, LuaError> {
    let table = Value::Table(state.check_table(1)?);
    let mut f = [0; FIELDS.len()];
    let mut i = 0;
    while i < FIELDS.len() {
        f[i] = get_field(state, table, i)?;
        i += 1;
    }
    store_time(state, table, &f)
}

/// Field `i` of [`FIELDS`] of the date table `t` (`lua_getfield` and
/// `getfield`/`getboolfield`).
fn get_field(state: &mut State, t: Value, i: usize) -> Result<i32, LuaError> {
    let k = state.new_string(FIELDS[i].0.as_bytes());
    let mut v = Value::Nil;
    if let Value::Table(h) = t {
        v = state.heap.table_get(h, k)?;
    }
    if v.is_nil() {
        v = state.finish_get(t, ValueRef::Other, k, None)?;
    }
    convert_field(state, v, i)
}

/// The value `v` of field `i` as `getfield` (an `int` minus the delta,
/// the default if absent) or `getboolfield` (-1 if absent) returns it.
#[inline(never)]
fn convert_field(state: &mut State, v: Value, i: usize) -> Result<i32, LuaError> {
    let (key, d, delta) = FIELDS[i];
    if d == BOOL_FIELD {
        return Ok(if v.is_nil() { -1 } else { i32::from(truthy(v)) });
    }
    let Some(res) = state.tointegerx(v)? else {
        if v.is_nil() && d >= 0 {
            return Ok(d);
        }
        let what = if v.is_nil() {
            "' missing in date table"
        } else {
            "' is not an integer"
        };
        return Err(field_error(state, key, what));
    };
    let fits = if res >= 0 {
        res - delta <= i64::from(i32::MAX)
    } else {
        i64::from(i32::MIN) + delta <= res
    };
    if !fits {
        return Err(field_error(state, key, "' is out-of-bound"));
    }
    Ok((res - delta) as i32)
}

/// The error `field '<key><what>`.
#[inline(never)]
fn field_error(state: &mut State, key: &str, what: &str) -> LuaError {
    let mut msg = b"field '".to_vec();
    msg.extend_from_slice(key.as_bytes());
    msg.extend_from_slice(what.as_bytes());
    state.l_error(&msg)
}

/// `mktime` of the fields `f` (in [`FIELDS`] order), storing the
/// normalized fields into the date table `table` (`setallfields`).
#[inline(never)]
fn store_time(
    state: &mut State,
    table: Value,
    f: &[i32; FIELDS.len()],
) -> Result<Option<i64>, LuaError> {
    let fields = Fields {
        year: f[0],
        mon: f[1],
        mday: f[2],
        hour: f[3],
        min: f[4],
        sec: f[5],
        isdst: f[6],
    };
    let Some((t, tm)) = mktime(&fields) else {
        return Ok(None);
    };
    set_all_fields(state, table, &tm)?;
    Ok(Some(t))
}

/// `time result cannot be represented in this installation`.
#[inline(never)]
fn time_error(state: &mut State) -> LuaError {
    state.l_error(b"time result cannot be represented in this installation")
}

/// `os.difftime(t2, t1)`: `t2 - t1` in seconds, as a float
/// (`os_difftime`).
fn os_difftime(state: &mut State) -> Result<usize, LuaError> {
    let t1 = check_time(state, 1)?;
    let t2 = check_time(state, 2)?;
    state.push(Value::Float((i128::from(t1) - i128::from(t2)) as f64))?;
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::super::iolib::error_parts;
    use super::*;

    #[test]
    fn civil_round_trip() {
        for z in [
            -800_000_000_000i64,
            -719_468,
            -1,
            0,
            1,
            10_957,
            2_932_896,
            9_000_000_000,
        ] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn error_parts_strip_the_os_suffix() {
        let e = std::io::Error::from_raw_os_error(2);
        let (text, code) = error_parts(&e);
        assert_eq!(code, 2);
        assert!(
            !text.ends_with(b")"),
            "{:?}",
            alloc::string::String::from_utf8_lossy(&text)
        );
    }
}
