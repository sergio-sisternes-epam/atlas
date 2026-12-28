//! Python `datetime` helpers: `datetime.fromisoformat` (3.13 grammar) and
//! `isoformat()` for timezone-aware values, plus strict base64.

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};

use crate::pyjson::py_repr_str;

/// A parsed `datetime`: aware when the text carried an offset.
#[derive(Clone, Debug, PartialEq)]
pub enum PyDateTime {
    Naive(NaiveDateTime),
    Aware(DateTime<FixedOffset>),
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_date(s: &str) -> Result<NaiveDate, String> {
    let invalid = || "__invalid__".to_string();
    let b = s.as_bytes();
    if b.len() < 7 {
        return Err(invalid());
    }
    let year = digits(&s[..4]).ok_or_else(invalid)? as i32;
    let ext = b[4] == b'-';
    let rest = if ext { &s[5..] } else { &s[4..] };
    if let Some(r) = rest.strip_prefix('W') {
        let (week, day) = if ext {
            match r.len() {
                2 => (digits(r).ok_or_else(invalid)?, 1),
                4 if r.as_bytes()[2] == b'-' => (
                    digits(&r[..2]).ok_or_else(invalid)?,
                    digits(&r[3..]).ok_or_else(invalid)?,
                ),
                _ => return Err(invalid()),
            }
        } else {
            match r.len() {
                2 => (digits(r).ok_or_else(invalid)?, 1),
                3 => (
                    digits(&r[..2]).ok_or_else(invalid)?,
                    digits(&r[2..]).ok_or_else(invalid)?,
                ),
                _ => return Err(invalid()),
            }
        };
        if year < 1 {
            return Err(format!("Year is out of range: {year}"));
        }
        if !(1..=53).contains(&week) {
            return Err(format!("Invalid week: {week}"));
        }
        if !(1..=7).contains(&day) {
            return Err(format!("Invalid weekday: {day} (range is [1, 7])"));
        }
        let wd = chrono::Weekday::try_from((day - 1) as u8).map_err(|_| invalid())?;
        return NaiveDate::from_isoywd_opt(year, week, wd).ok_or_else(|| format!("Invalid week: {week}"));
    }
    let (m, d) = if ext {
        if rest.len() != 5 || rest.as_bytes()[2] != b'-' {
            return Err(invalid());
        }
        (digits(&rest[..2]), digits(&rest[3..]))
    } else {
        if rest.len() != 4 {
            return Err(invalid());
        }
        (digits(&rest[..2]), digits(&rest[2..]))
    };
    let (m, d) = (m.ok_or_else(invalid)?, d.ok_or_else(invalid)?);
    if year < 1 {
        return Err(format!("year {year} is out of range"));
    }
    if !(1..=12).contains(&m) {
        return Err("month must be in 1..12".into());
    }
    NaiveDate::from_ymd_opt(year, m, d).ok_or_else(|| "day is out of range for month".to_string())
}

/// `HH[:MM[:SS[.f+]]]` or `HH[MM[SS[.f+]]]` -> (h, m, s, us).
fn parse_hms(s: &str) -> Option<(u32, u32, u32, u32)> {
    let (main, frac) = match s.find(['.', ',']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let parts: Vec<&str> = if main.contains(':') {
        main.split(':').collect()
    } else {
        if main.len() % 2 != 0 || main.len() > 6 {
            return None;
        }
        (0..main.len() / 2).map(|i| &main[i * 2..i * 2 + 2]).collect()
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let nums: Vec<u32> = parts.iter().map(|p| digits(p)).collect::<Option<_>>()?;
    let mut us = 0;
    if let Some(f) = frac {
        if parts.len() != 3 || f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut f6: String = f.chars().take(6).collect();
        while f6.len() < 6 {
            f6.push('0');
        }
        us = f6.parse().ok()?;
    }
    Some((nums[0], *nums.get(1).unwrap_or(&0), *nums.get(2).unwrap_or(&0), us))
}

/// `datetime.datetime.fromisoformat(text)`; `Err` is the `ValueError` text.
pub fn fromisoformat(text: &str) -> Result<PyDateTime, String> {
    let invalid = || format!("Invalid isoformat string: {}", py_repr_str(text));
    let wrap = |e: String| if e == "__invalid__" { invalid() } else { e };
    if !text.is_ascii() {
        return Err(invalid());
    }
    // Date length: 10 (YYYY-MM-DD / YYYY-Www-D), 8 (YYYYMMDD / YYYY-Www / YYYYWwwD), 7 (YYYYWww).
    let b = text.as_bytes();
    if b.len() < 7 {
        return Err(invalid());
    }
    let date_len = if b[4] == b'-' {
        if b.get(5) == Some(&b'W') && b.get(8) != Some(&b'-') {
            8
        } else {
            10
        }
    } else if b[4] == b'W' {
        if b.get(7).is_some_and(u8::is_ascii_digit) { 8 } else { 7 }
    } else {
        8
    };
    if b.len() < date_len {
        return Err(invalid());
    }
    let date = parse_date(&text[..date_len]).map_err(wrap)?;
    if text.len() == date_len {
        return Ok(PyDateTime::Naive(date.and_time(NaiveTime::MIN)));
    }
    let rest = &text[date_len + 1..];
    let (tpart, tz) = match rest.find(['+', '-', 'Z']) {
        Some(i) => (rest[..i].trim_end_matches(' '), Some(&rest[i..])),
        None => (rest, None),
    };
    let (h, m, s, us) = parse_hms(tpart).ok_or_else(invalid)?;
    if h > 23 {
        return Err("hour must be in 0..23".into());
    }
    if m > 59 {
        return Err("minute must be in 0..59".into());
    }
    if s > 59 {
        return Err("second must be in 0..59".into());
    }
    let naive = date.and_time(NaiveTime::from_hms_micro_opt(h, m, s, us).ok_or_else(invalid)?);
    let Some(tz) = tz else {
        return Ok(PyDateTime::Naive(naive));
    };
    let secs: i32 = if tz == "Z" {
        0
    } else {
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let body = &tz[1..];
        if body.is_empty() {
            return Err(invalid());
        }
        let (oh, om, os, ous) = parse_hms(body).ok_or_else(invalid)?;
        if ous != 0 {
            return Err(invalid());
        }
        let total = (oh * 3600 + om * 60 + os) as i32;
        if total >= 86400 {
            return Err(invalid());
        }
        sign * total
    };
    let off = FixedOffset::east_opt(secs).ok_or_else(invalid)?;
    Ok(PyDateTime::Aware(
        off.from_local_datetime(&naive).single().ok_or_else(invalid)?,
    ))
}

/// `dt.datetime.now(dt.timezone.utc)` (microsecond precision).
pub fn now_utc() -> DateTime<FixedOffset> {
    let n = Utc::now();
    let n = n.with_nanosecond(n.nanosecond() / 1000 * 1000).unwrap_or(n);
    n.fixed_offset()
}

fn fmt_offset(secs: i32) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let a = secs.abs();
    let (h, m, s) = (a / 3600, (a % 3600) / 60, a % 60);
    if s != 0 {
        format!("{sign}{h:02}:{m:02}:{s:02}")
    } else {
        format!("{sign}{h:02}:{m:02}")
    }
}

/// `datetime.isoformat()` of an aware datetime.
pub fn isoformat(t: &DateTime<FixedOffset>) -> String {
    let us = t.nanosecond() / 1000;
    let frac = if us != 0 { format!(".{us:06}") } else { String::new() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{frac}{}",
        t.year(),
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        fmt_offset(t.offset().local_minus_utc())
    )
}

/// `t.astimezone(dt.timezone.utc).isoformat()`.
pub fn utc_isoformat(t: &DateTime<FixedOffset>) -> String {
    isoformat(&t.with_timezone(&Utc).fixed_offset())
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `base64.b64encode(data).decode("ascii")`.
pub fn b64encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `base64.b64decode(text, validate=True)`; `None` on `binascii.Error`.
pub fn b64decode_strict(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (ci, chunk) in b.chunks(4).enumerate() {
        let last = ci == b.len() / 4 - 1;
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n: u32 = 0;
        for &c in &chunk[..4 - pad] {
            let v = B64.iter().position(|&x| x == c)? as u32;
            n = n << 6 | v;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(s: &str) -> String {
        match fromisoformat(s) {
            Ok(PyDateTime::Aware(t)) => isoformat(&t),
            Ok(PyDateTime::Naive(n)) => format!("naive {n}"),
            Err(e) => format!("ERR {e}"),
        }
    }

    #[test]
    fn fromisoformat_matches_python() {
        assert_eq!(iso("2027-06-01 00:00+02:00"), "2027-06-01T00:00:00+02:00");
        assert_eq!(iso("20270601T000000+0200"), "2027-06-01T00:00:00+02:00");
        assert_eq!(iso("2027-06-01T00:00:00.5+02:00"), "2027-06-01T00:00:00.500000+02:00");
        assert_eq!(iso("2027-06-01T00:00:00+02"), "2027-06-01T00:00:00+02:00");
        assert_eq!(iso("2027-06-01X00:00:00+02:00"), "2027-06-01T00:00:00+02:00");
        assert_eq!(iso("2027-W01-1T00:00+00:00"), "2027-01-04T00:00:00+00:00");
        assert_eq!(iso("2027-02-30T00:00:00+00:00"), "ERR day is out of range for month");
        assert_eq!(iso("2027-13-01T00:00:00+00:00"), "ERR month must be in 1..12");
        assert_eq!(iso("x"), "ERR Invalid isoformat string: 'x'");
        assert_eq!(
            iso("2027-06-01T00:00:00.1234567+00:00"),
            "2027-06-01T00:00:00.123456+00:00"
        );
        assert!(iso("2027-06-01T10:00:00").starts_with("naive"));
    }

    #[test]
    fn base64_roundtrip() {
        for s in [&b""[..], b"a", b"ab", b"abc", b"abcd", b"\xff\x00\x10"] {
            assert_eq!(b64decode_strict(&b64encode(s)).unwrap(), s);
        }
        assert_eq!(b64encode(b"ab"), "YWI=");
        assert!(b64decode_strict("YW=I").is_none());
        assert!(b64decode_strict("YWI").is_none());
    }
}
