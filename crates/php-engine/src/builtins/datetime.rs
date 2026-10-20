//! ext/date (UTC subset: date, gmdate, strtotime, mktime, time).

use crate::func::BuiltinFn;
use crate::object::Extra;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::{BuiltinClass, arg};

/// days since epoch from civil (year, month, day).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// civil (y, m, d) from days since epoch.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (sec, min, hour, month, day, year) for timestamp in UTC.
fn php_localtime(ts: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = ts.div_euclid(86400);
    let secs = ts.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    (secs % 60, (secs / 60) % 60, secs / 3600, m, d, y)
}

fn php_weekday(ts: i64) -> i64 {
    (ts.div_euclid(86400) + 4).rem_euclid(7)
}

fn php_mktime(h: i64, m: i64, s: i64, mon: i64, d: i64, y: i64) -> i64 {
    let y = if y < 70 {
        y + 2000
    } else if y < 100 {
        y + 1900
    } else {
        y
    };
    days_from_civil(y, mon, d) * 86400 + h * 3600 + m * 60 + s
}

fn php_date_impl(fmt: &[u8], ts: i64) -> Vec<u8> {
    let (s, mi, h, mon, d, y) = php_localtime(ts);
    let wd = php_weekday(ts);
    let yday = days_from_civil(y, mon, d) - days_from_civil(y, 1, 1);
    const MONTHS: [&[u8]; 12] = [
        b"January",
        b"February",
        b"March",
        b"April",
        b"May",
        b"June",
        b"July",
        b"August",
        b"September",
        b"October",
        b"November",
        b"December",
    ];
    const DAYS: [&[u8]; 7] = [
        b"Sunday",
        b"Monday",
        b"Tuesday",
        b"Wednesday",
        b"Thursday",
        b"Friday",
        b"Saturday",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < fmt.len() {
        let spec = fmt[i];
        i += 1;
        if spec == b'\\' {
            if i < fmt.len() {
                out.push(fmt[i]);
                i += 1;
            }
            continue;
        }
        let piece: Vec<u8> = match spec {
            c if !c.is_ascii_alphabetic() => vec![c],
            b'S' => {
                let suffix = match (d % 100, d % 10) {
                    (11..=13, _) => "th",
                    (_, 1) => "st",
                    (_, 2) => "nd",
                    (_, 3) => "rd",
                    _ => "th",
                };
                suffix.as_bytes().to_vec()
            }
            b'Y' => format!("{y:04}").into_bytes(),
            b'y' => format!("{:02}", y % 100).into_bytes(),
            b'm' => format!("{mon:02}").into_bytes(),
            b'n' => mon.to_string().into_bytes(),
            b'd' => format!("{d:02}").into_bytes(),
            b'j' => d.to_string().into_bytes(),
            b'H' => format!("{h:02}").into_bytes(),
            b'G' => h.to_string().into_bytes(),
            b'h' => format!("{:02}", if h % 12 == 0 { 12 } else { h % 12 }).into_bytes(),
            b'g' => (if h % 12 == 0 { 12 } else { h % 12 })
                .to_string()
                .into_bytes(),
            b'i' => format!("{mi:02}").into_bytes(),
            b's' => format!("{s:02}").into_bytes(),
            b'A' => {
                if h < 12 {
                    b"AM".to_vec()
                } else {
                    b"PM".to_vec()
                }
            }
            b'a' => {
                if h < 12 {
                    b"am".to_vec()
                } else {
                    b"pm".to_vec()
                }
            }
            b'D' => DAYS[wd as usize][..3].to_vec(),
            b'l' => DAYS[wd as usize].to_vec(),
            b'N' => (if wd == 0 { 7 } else { wd }).to_string().into_bytes(),
            b'w' => wd.to_string().into_bytes(),
            b'M' => MONTHS[(mon - 1) as usize][..3].to_vec(),
            b'F' => MONTHS[(mon - 1) as usize].to_vec(),
            b't' => {
                let (ny, nm) = if mon == 12 { (y + 1, 1) } else { (y, mon + 1) };
                (days_from_civil(ny, nm, 1) - days_from_civil(y, mon, 1))
                    .to_string()
                    .into_bytes()
            }
            b'z' => yday.to_string().into_bytes(),
            b'L' => {
                let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
                if leap { b"1".to_vec() } else { b"0".to_vec() }
            }
            b'U' => ts.to_string().into_bytes(),
            b'c' => format!("{y:04}-{mon:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00").into_bytes(),
            b'r' => format!(
                "{}, {d:02} {} {y:04} {h:02}:{mi:02}:{s:02} +0000",
                String::from_utf8_lossy(&DAYS[wd as usize][..3]),
                String::from_utf8_lossy(&MONTHS[(mon - 1) as usize][..3]),
            )
            .into_bytes(),
            b'e' | b'T' => b"UTC".to_vec(),
            b'P' | b'O' => b"+00:00".to_vec(),
            other => vec![other],
        };
        out.extend_from_slice(&piece);
    }
    out
}

fn parse_datetime(t: &str) -> Option<i64> {
    let t = t.trim();
    let (date, time) = match t.split_once([' ', 'T']) {
        Some((d, rest)) => (d, Some(rest)),
        None => (t, None),
    };
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    let (mut h, mut mi, mut s) = (0i64, 0i64, 0i64);
    if let Some(time) = time {
        let tp: Vec<&str> = time.split(':').collect();
        h = tp.first()?.parse().ok()?;
        if let Some(x) = tp.get(1) {
            mi = x.parse().ok()?;
        }
        if let Some(x) = tp.get(2) {
            let x = x.split('.').next()?;
            s = x.parse().ok()?;
        }
    }
    Some(php_mktime(h, mi, s, m, d, y))
}

fn date(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        let ts = match a.get(1) {
            Some(v) => to_long(v),
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        };
        Zval::Str(ZStr::new(php_date_impl(s.as_bytes(), ts)))
    } else {
        Zval::Str(ZStr::new(Vec::new()))
    }
}

fn gmdate(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        let ts = match a.get(1) {
            Some(v) => to_long(v),
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        };
        Zval::Str(ZStr::new(php_date_impl(s.as_bytes(), ts)))
    } else {
        Zval::Str(ZStr::new(Vec::new()))
    }
}

fn strtotime(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        if let Ok(t) = std::str::from_utf8(s.as_bytes()) {
            if let Some(ts) = parse_datetime(t) {
                return Zval::Long(ts);
            }
        }
    }
    Zval::Bool(false)
}

fn date_default_timezone_set(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(true)
}

fn datetime_construct(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

pub static DATETIME: BuiltinClass = BuiltinClass {
    name: "datetime",
    methods: &[("__construct", datetime_construct)],
    create: Some(|_, _| Extra::None),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};

fn mktime(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let h = to_long(&arg(a, 0));
    let m = a.get(1).map(to_long).unwrap_or(0);
    let s = a.get(2).map(to_long).unwrap_or(0);
    let mon = a.get(3).map(to_long).unwrap_or(1);
    let d = a.get(4).map(to_long).unwrap_or(1);
    let y = a.get(5).map(to_long).unwrap_or(1970);
    Zval::Long(php_mktime(h, m, s, mon, d, y))
}

pub const FUNCS: &[(&str, BuiltinFn)] = &[
    ("date", date),
    ("gmdate", gmdate),
    ("strtotime", strtotime),
    ("date_default_timezone_set", date_default_timezone_set),
    ("mktime", mktime),
];
