//! When a file "arrived", for the $YYYY, $MM, $DD and $TIME placeholders.
//!
//! Scanners record the scan time differently: some only through the file's
//! modification time (e.g. Brother MFC-J6920DW, whose PDFs have no metadata),
//! some in the PDF's creation date, some in the file name. Which source is
//! right depends on the device, so each folder chooses one; the others fall
//! back to the modification time, which always exists.

use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lopdf::Document;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::template::Date;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The file's modification time.
    #[default]
    Mtime,
    /// The PDF's /CreationDate.
    Created,
    /// A date (and optional time) in the file name.
    FileName,
}

/// The arrival time and a description of where it came from.
pub fn resolve(source: Source, mtime: SystemTime, pdf_created: Option<SystemTime>, name: &str) -> (Date, String) {
    match source {
        Source::Created => match pdf_created {
            Some(t) => return (Date::local(t), "PDF creation date".into()),
            None => {
                let d = Date::local(mtime);
                return (d, "file modification time (the PDF has no creation date)".into());
            }
        },
        Source::FileName => match from_file_name(name) {
            Some(d) => return (d, "file name".into()),
            None => return (Date::local(mtime), "file modification time (no date in the file name)".into()),
        },
        Source::Mtime => {}
    }
    (Date::local(mtime), "file modification time".into())
}

/// The document info's /CreationDate, if present and valid.
pub fn pdf_creation(doc: &Document) -> Option<SystemTime> {
    let info = doc.trailer.get(b"Info").ok()?;
    let info = doc.dereference(info).ok()?.1.as_dict().ok()?;
    let s = lopdf::decode_text_string(doc.dereference(info.get(b"CreationDate").ok()?).ok()?.1).ok()?;
    parse_pdf_date(&s)
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses a PDF date, "D:YYYYMMDDHHmmSSOHH'mm'" with all but the year
/// optional. Without a time zone the time is taken as local, like viewers do.
fn parse_pdf_date(s: &str) -> Option<SystemTime> {
    let s = s.trim();
    let s = s.strip_prefix("D:").unwrap_or(s);
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() < 4 {
        return None;
    }
    let field = |from: usize, len: usize, default: i64| -> Option<i64> {
        match digits.get(from..from + len) {
            Some(f) => f.parse().ok(),
            None => Some(default),
        }
    };
    let (y, mo, d) = (field(0, 4, 0)?, field(4, 2, 1)?, field(6, 2, 1)?);
    let (h, mi, sec) = (field(8, 2, 0)?, field(10, 2, 0)?, field(12, 2, 0)?);
    if !(1..=12).contains(&mo) || d < 1 || d > crate::dates::days_in_month(y as i32, mo as u32) as i64 {
        return None;
    }
    if h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let local_secs = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec;
    let rest = &s[digits.len()..];
    let offset = match rest.chars().next() {
        Some('Z') => 0,
        Some(sign @ ('+' | '-')) => {
            let tz: String = rest[1..].chars().filter(char::is_ascii_digit).collect();
            let oh: i64 = tz.get(0..2).and_then(|x| x.parse().ok()).unwrap_or(0);
            let om: i64 = tz.get(2..4).and_then(|x| x.parse().ok()).unwrap_or(0);
            let o = oh * 3600 + om * 60;
            if sign == '+' { o } else { -o }
        }
        // No time zone: assume the NAS's.
        _ => local_offset(local_secs),
    };
    let utc = local_secs - offset;
    (utc >= 0).then(|| UNIX_EPOCH + Duration::from_secs(utc as u64))
}

/// The local time zone's UTC offset in seconds around `secs`.
// libc deprecates time_t because it is 32-bit on 32-bit musl targets; on
// x86_64 it is 64-bit already.
#[allow(deprecated)]
fn local_offset(secs: i64) -> i64 {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    tm.tm_gmtoff
}

/// Year, month, day and optional time, as in "Scan_20250319_123045",
/// "2025-03-19 12.30" or "IMG-20250319-WA0001". Day-first forms are not
/// recognized: "03-04-2025" is ambiguous.
static IN_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"((?:19|20)\d\d)[-_.]?(0[1-9]|1[0-2])[-_.]?(0[1-9]|[12]\d|3[01])(?:[ T_-]?([01]\d|2[0-3])[-_.:h]?([0-5]\d)(?:[-_.:m]?([0-5]\d))?)?",
    )
    .unwrap()
});

/// Finds a date (and time) in a file name. A match must not be part of a
/// longer number, so counters like "005314" or "1234202503191" never match.
pub fn from_file_name(name: &str) -> Option<Date> {
    let this_year = Date::local(SystemTime::now()).year;
    for c in IN_NAME.captures_iter(name) {
        let m = c.get(0).unwrap();
        let digit_at = |s: &str| s.chars().next().is_some_and(|c| c.is_ascii_digit());
        if name[..m.start()].chars().next_back().is_some_and(|c| c.is_ascii_digit()) || digit_at(&name[m.end()..]) {
            continue;
        }
        let n = |i: usize| c.get(i).map_or(0, |g| g.as_str().parse::<u32>().unwrap_or(0));
        let (year, month, day) = (n(1) as i32, n(2), n(3));
        if year < 1990 || year > this_year + 1 || day > crate::dates::days_in_month(year, month) {
            continue;
        }
        return Some(Date { year, month, day, hour: n(4), minute: n(5), second: n(6) });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymdhms(d: Date) -> (i32, u32, u32, u32, u32, u32) {
        (d.year, d.month, d.day, d.hour, d.minute, d.second)
    }

    #[test]
    fn file_names() {
        let f = |s: &str| from_file_name(s).map(ymdhms);
        assert_eq!(f("Scan_20250319_123045.pdf"), Some((2025, 3, 19, 12, 30, 45)));
        assert_eq!(f("2025-03-19 12.30 Rechnung.pdf"), Some((2025, 3, 19, 12, 30, 0)));
        assert_eq!(f("2025-03-19__br-mfc-j6920dw_004259.pdf"), Some((2025, 3, 19, 0, 0, 0)));
        assert_eq!(f("IMG-20250319-WA0001.pdf"), Some((2025, 3, 19, 0, 0, 0)));
        assert_eq!(f("br-mfc0-j6920dw_005314.pdf"), None);
        assert_eq!(f("invoice 1234202503191.pdf"), None, "part of a longer number");
        assert_eq!(f("2025-02-30.pdf"), None);
        assert_eq!(f("03-04-2025.pdf"), None, "day first is ambiguous");
    }

    #[test]
    fn pdf_dates() {
        let secs = |s: &str| parse_pdf_date(s).map(|t| t.duration_since(UNIX_EPOCH).unwrap().as_secs());
        assert_eq!(secs("D:20250319123045Z"), Some(1_742_387_445));
        assert_eq!(secs("D:20250319133045+01'00'"), Some(1_742_387_445));
        assert_eq!(secs("D:20250319063045-06'00"), Some(1_742_387_445));
        assert_eq!(secs("D:2025Z"), Some(1_735_689_600), "only the year");
        assert_eq!(secs("D:20251399"), None);
        assert_eq!(secs("garbage"), None);
    }

    #[test]
    fn resolve_falls_back_to_mtime() {
        let mtime = UNIX_EPOCH + Duration::from_secs(1_742_387_445);
        let (_, why) = resolve(Source::Created, mtime, None, "x.pdf");
        assert_eq!(why, "file modification time (the PDF has no creation date)");
        let (d, why) = resolve(Source::FileName, mtime, None, "Scan_20240101_080000.pdf");
        assert_eq!((ymdhms(d), why.as_str()), ((2024, 1, 1, 8, 0, 0), "file name"));
        let (_, why) = resolve(Source::FileName, mtime, None, "x.pdf");
        assert_eq!(why, "file modification time (no date in the file name)");
    }
}
