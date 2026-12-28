//! `ZoneInfo("Europe/Madrid")` UTC offsets, read from the host TZif data the
//! way Python's `zoneinfo` does (`PYTHONTZPATH` or the default TZPATH; the
//! `tzdata` wheel is not consulted). `None` stands for the `KeyError` or
//! `ValueError` Python raises when the zone cannot be loaded.

use chrono::{Datelike, NaiveDate};

const KEY: &str = "Europe/Madrid";
const DEFAULT_TZPATH: [&str; 4] = [
    "/usr/share/zoneinfo",
    "/usr/lib/zoneinfo",
    "/usr/share/lib/zoneinfo",
    "/etc/zoneinfo",
];

struct Zone {
    transitions: Vec<i64>,
    /// UTC offset (seconds) in effect from each transition.
    offsets: Vec<i64>,
    before: i64,
    after: Option<Rule>,
    last: i64,
}

/// A `Mm.w.d[/t]` transition date: month, week, weekday and wall time (seconds).
type DateRule = (u32, u32, u32, i64);

/// A POSIX TZ footer `STDoff[DST[off],Mm.w.d[/t],Mm.w.d[/t]]`.
#[derive(Clone)]
struct Rule {
    std: i64,
    dst: Option<(i64, DateRule, DateRule)>,
}

fn tzpath() -> Vec<String> {
    match std::env::var("PYTHONTZPATH") {
        Ok(v) => {
            let parts: Vec<String> = v.split(':').filter(|p| !p.is_empty()).map(String::from).collect();
            if parts.iter().any(|p| !p.starts_with('/')) {
                parts.into_iter().filter(|p| p.starts_with('/')).collect()
            } else {
                parts
            }
        }
        Err(_) => DEFAULT_TZPATH.iter().map(|s| s.to_string()).collect(),
    }
}

fn be(b: &[u8], at: usize, n: usize) -> Option<i64> {
    let s = b.get(at..at + n)?;
    Some(match n {
        4 => i32::from_be_bytes(s.try_into().ok()?) as i64,
        8 => i64::from_be_bytes(s.try_into().ok()?),
        _ => return None,
    })
}

fn count(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn parse(b: &[u8]) -> Option<Zone> {
    if b.get(..4)? != b"TZif" {
        return None;
    }
    let version = *b.get(4)?;
    let header = |at: usize| -> Option<[usize; 6]> {
        Some([
            count(b, at + 20)?,
            count(b, at + 24)?,
            count(b, at + 28)?,
            count(b, at + 32)?,
            count(b, at + 36)?,
            count(b, at + 40)?,
        ])
    };
    let [isut, isstd, leap, time, typ, chars] = header(0)?;
    let (mut at, size) = (44usize, if version == 0 { 4 } else { 8 });
    let [isut, isstd, leap, time, typ, chars] = if size == 8 {
        at += time * 5 + typ * 6 + chars + leap * 8 + isstd + isut;
        if b.get(at..at + 4)? != b"TZif" {
            return None;
        }
        let h = header(at)?;
        at += 44;
        h
    } else {
        [isut, isstd, leap, time, typ, chars]
    };
    let mut transitions = Vec::with_capacity(time);
    for i in 0..time {
        transitions.push(be(b, at + i * size, size)?);
    }
    at += time * size;
    let idx: Vec<usize> = b.get(at..at + time)?.iter().map(|&i| i as usize).collect();
    at += time;
    let mut types = Vec::with_capacity(typ);
    for i in 0..typ {
        let off = be(b, at + i * 6, 4)?;
        let isdst = *b.get(at + i * 6 + 4)? != 0;
        types.push((off, isdst));
    }
    at += typ * 6 + chars + leap * (size + 4) + isstd + isut;
    let offsets = idx
        .iter()
        .map(|&i| types.get(i).map(|t| t.0))
        .collect::<Option<Vec<i64>>>()?;
    let before = types.iter().find(|t| !t.1).or(types.first()).map(|t| t.0).unwrap_or(0);
    let after = if size == 8 && b.get(at) == Some(&b'\n') {
        let rest = b.get(at + 1..)?;
        let end = rest.iter().position(|&c| c == b'\n')?;
        let text = std::str::from_utf8(&rest[..end]).ok()?;
        if text.is_empty() { None } else { Some(parse_rule(text)?) }
    } else {
        None
    };
    if types.is_empty() && after.is_none() {
        return None;
    }
    let last = offsets.last().copied().unwrap_or(before);
    Some(Zone {
        transitions,
        offsets,
        before,
        after,
        last,
    })
}

/// A POSIX zone name: alphabetic, or `<...>` quoted.
fn skip_name(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix('<') {
        let end = rest.find('>')?;
        return Some(&rest[end + 1..]);
    }
    let n = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    (n >= 3).then(|| &s[n..])
}

/// `[+-]hh[:mm[:ss]]` in seconds, and the rest.
fn hms(s: &str) -> Option<(i64, &str)> {
    let (sign, s) = match s.as_bytes().first()? {
        b'-' => (-1, &s[1..]),
        b'+' => (1, &s[1..]),
        _ => (1, s),
    };
    let mut total = 0i64;
    let mut rest = s;
    for (i, scale) in [3600i64, 60, 1].iter().enumerate() {
        if i > 0 {
            match rest.strip_prefix(':') {
                Some(r) => rest = r,
                None => break,
            }
        }
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return None;
        }
        total += rest[..n].parse::<i64>().ok()? * scale;
        rest = &rest[n..];
    }
    Some((sign * total, rest))
}

fn date_rule(s: &str) -> Option<(DateRule, &str)> {
    let s = s.strip_prefix('M')?;
    let mut parts = s.splitn(3, '.');
    let m: u32 = parts.next()?.parse().ok()?;
    let w: u32 = parts.next()?.parse().ok()?;
    let tail = parts.next()?;
    let n = tail.bytes().take_while(u8::is_ascii_digit).count();
    let d: u32 = tail[..n].parse().ok()?;
    let mut rest = &tail[n..];
    let mut time = 7200;
    if let Some(r) = rest.strip_prefix('/') {
        let (t, r) = hms(r)?;
        time = t;
        rest = r;
    }
    ((1..=12).contains(&m) && (1..=5).contains(&w) && d <= 6).then_some(((m, w, d, time), rest))
}

fn parse_rule(text: &str) -> Option<Rule> {
    let rest = skip_name(text)?;
    let (std, rest) = hms(rest)?;
    let std = -std;
    if rest.is_empty() {
        return Some(Rule { std, dst: None });
    }
    let rest = skip_name(rest)?;
    let (dst, rest) = if rest.starts_with(',') {
        (std + 3600, rest)
    } else {
        let (d, r) = hms(rest)?;
        (-d, r)
    };
    let rest = rest.strip_prefix(',')?;
    let (start, rest) = date_rule(rest)?;
    let rest = rest.strip_prefix(',')?;
    let (end, rest) = date_rule(rest)?;
    rest.is_empty().then_some(Rule {
        std,
        dst: Some((dst, start, end)),
    })
}

/// The local wall-clock timestamp of a `Mm.w.d/t` transition in `year`.
fn wall(year: i32, (m, w, d, t): DateRule) -> Option<i64> {
    let first = NaiveDate::from_ymd_opt(year, m, 1)?;
    let first_wd = first.weekday().num_days_from_sunday();
    let mut day = 1 + (d + 7 - first_wd) % 7 + 7 * (w - 1);
    let days_in_month =
        (NaiveDate::from_ymd_opt(if m == 12 { year + 1 } else { year }, m % 12 + 1, 1)? - first).num_days() as u32;
    while day > days_in_month {
        day -= 7;
    }
    let date = NaiveDate::from_ymd_opt(year, m, day)?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp() + t)
}

impl Rule {
    fn offset(&self, ts: i64, year: i32) -> Option<i64> {
        let Some((dst, start, end)) = self.dst else {
            return Some(self.std);
        };
        let start = wall(year, start)? - self.std;
        let end = wall(year, end)? - dst;
        let isdst = if start < end {
            start <= ts && ts < end
        } else {
            !(end <= ts && ts < start)
        };
        Some(if isdst { dst } else { self.std })
    }
}

/// The Madrid UTC offset (seconds) at UTC timestamp `ts` (`fromutc`).
pub fn utc_offset(ts: i64, utc_year: i32) -> Option<i64> {
    let file = tzpath()
        .into_iter()
        .map(|dir| std::path::Path::new(&dir).join(KEY))
        .find(|p| p.is_file())?;
    let zone = parse(&std::fs::read(file).ok()?)?;
    let n = zone.transitions.len();
    if n > 0 && ts >= zone.transitions[n - 1] {
        return match &zone.after {
            Some(rule) => rule.offset(ts, utc_year),
            None => Some(zone.last),
        };
    }
    if n == 0 || ts < zone.transitions[0] {
        return Some(zone.before);
    }
    let idx = zone.transitions.partition_point(|&t| t <= ts);
    Some(zone.offsets[idx - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eu_footer_rule() {
        let rule = parse_rule("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        // 2090-03-26 is the last Sunday of March; DST starts at 01:00 UTC.
        let start = NaiveDate::from_ymd_opt(2090, 3, 26)
            .unwrap()
            .and_hms_opt(1, 0, 0)
            .unwrap();
        let ts = start.and_utc().timestamp();
        assert_eq!(rule.offset(ts - 1, 2090), Some(3600));
        assert_eq!(rule.offset(ts, 2090), Some(7200));
    }
}
