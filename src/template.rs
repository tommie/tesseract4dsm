//! Date placeholders in output and backup folder paths.
//!
//! E.g. "/volume1/documents/$YYYY-$MM" files a scan from March 2026 under
//! "/volume1/documents/2026-03", instead of a hard-coded year folder that
//! must be edited every January. "$$" is a literal "$".

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Result, bail};

/// A calendar date in the NAS's local time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    /// Converts using the system time zone (/etc/localtime on DSM; musl
    /// also honors $TZ).
    // libc deprecates time_t because it is 32-bit on 32-bit musl targets; on
    // x86_64 it is 64-bit already.
    #[allow(deprecated)]
    pub fn local(t: SystemTime) -> Date {
        let secs = match t.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => d.as_secs() as libc::time_t,
            Err(e) => -(e.duration().as_secs() as libc::time_t),
        };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // localtime_r only fails for absurd times; the zeroed tm then gives
        // 1900-01-00, which is visibly wrong rather than silently plausible.
        unsafe { libc::localtime_r(&secs, &mut tm) };
        Date { year: tm.tm_year + 1900, month: (tm.tm_mon + 1) as u32, day: tm.tm_mday as u32 }
    }
}

/// The placeholders, longest first so "$YYYY" isn't read as "$YY" + "YY".
const PLACEHOLDERS: &[&str] = &["YYYY", "YY", "MM", "DD"];

fn render(template: &str, date: Option<Date>) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix('$') {
            out.push('$');
            rest = r;
            continue;
        }
        let Some(p) = PLACEHOLDERS.iter().find(|p| rest.starts_with(**p)) else {
            let name: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
            bail!("unknown placeholder ${name} (use $YYYY, $YY, $MM, $DD, or $$ for a literal $)");
        };
        if let Some(d) = date {
            match *p {
                "YYYY" => out.push_str(&format!("{:04}", d.year)),
                "YY" => out.push_str(&format!("{:02}", d.year.rem_euclid(100))),
                "MM" => out.push_str(&format!("{:02}", d.month)),
                _ => out.push_str(&format!("{:02}", d.day)),
            }
        }
        rest = &rest[p.len()..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Checks that a path template only uses known placeholders.
pub fn validate(template: &Path) -> Result<()> {
    render(&template.to_string_lossy(), None).map(|_| ())
}

/// Fills in the placeholders of a path template.
pub fn expand(template: &Path, date: Date) -> Result<PathBuf> {
    Ok(PathBuf::from(render(&template.to_string_lossy(), Some(date))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: Date = Date { year: 2026, month: 3, day: 7 };

    #[test]
    fn expands() {
        let e = |s: &str| expand(Path::new(s), D).unwrap().display().to_string();
        assert_eq!(e("/docs/$YYYY-$MM"), "/docs/2026-03");
        assert_eq!(e("/docs/$YYYY/$MM/$DD"), "/docs/2026/03/07");
        assert_eq!(e("/docs/$YY$MM"), "/docs/2603");
        assert_eq!(e("/docs/2026"), "/docs/2026");
        assert_eq!(e("/a$$b/$$YYYY"), "/a$b/$YYYY");
    }

    #[test]
    fn rejects_unknown() {
        assert!(validate(Path::new("/docs/$YYYY")).is_ok());
        assert!(validate(Path::new("/docs/$Y")).is_err());
        assert!(validate(Path::new("/docs/$")).is_err());
        assert!(validate(Path::new("/docs/$mm")).is_err());
    }

    #[test]
    fn local_date_is_sane() {
        let d = Date::local(SystemTime::now());
        assert!(d.year >= 2024 && (1..=12).contains(&d.month) && (1..=31).contains(&d.day));
    }
}
