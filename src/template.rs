//! Placeholders in output and backup folder paths and output file names.
//!
//! E.g. "/volume1/documents/$YYYY-$MM" files a scan from March 2026 under
//! "/volume1/documents/2026-03", instead of a hard-coded year folder that
//! must be edited every January. "$$" is a literal "$".
//!
//! - $YYYY, $YY, $MM, $DD: the date the file arrived (its mtime).
//! - $TIME: the time it arrived, HHMMSS, for scanners that don't put a
//!   timestamp in the file name.
//! - $DOC_YYYY, $DOC_YY, $DOC_MM, $DOC_DD: the date found in the document
//!   (see `dates`), or the arrival date if none was found.
//! - $NAME: the original file name without ".pdf".

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Result, bail};

/// A date and time in the NAS's local time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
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
        Date {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
            hour: tm.tm_hour as u32,
            minute: tm.tm_min as u32,
            second: tm.tm_sec as u32,
        }
    }
}

/// What placeholders are filled in from.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub arrival: Date,
    pub document: Option<Date>,
    pub name: &'a str,
}

/// The placeholders, longest first where one is a prefix of another.
const PLACEHOLDERS: &[&str] = &["DOC_YYYY", "DOC_YY", "DOC_MM", "DOC_DD", "YYYY", "YY", "MM", "DD", "TIME", "NAME"];

fn render(template: &str, ctx: Option<&Context>) -> Result<String> {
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
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            bail!(
                "unknown placeholder ${name} (use $YYYY, $YY, $MM, $DD, $TIME, $DOC_YYYY, $DOC_YY, $DOC_MM, \
                 $DOC_DD, $NAME, or $$ for a literal $)"
            );
        };
        if let Some(ctx) = ctx {
            let (key, d) = match p.strip_prefix("DOC_") {
                Some(k) => (k, ctx.document.unwrap_or(ctx.arrival)),
                None => (*p, ctx.arrival),
            };
            match key {
                "YYYY" => out.push_str(&format!("{:04}", d.year)),
                "YY" => out.push_str(&format!("{:02}", d.year.rem_euclid(100))),
                "MM" => out.push_str(&format!("{:02}", d.month)),
                "DD" => out.push_str(&format!("{:02}", d.day)),
                "TIME" => out.push_str(&format!("{:02}{:02}{:02}", d.hour, d.minute, d.second)),
                _ => out.push_str(ctx.name),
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

/// Checks a file name template: known placeholders, and no folders.
pub fn validate_name(template: &str) -> Result<()> {
    if template.contains('/') {
        bail!("a file name cannot contain \"/\"");
    }
    render(template, None).map(|_| ())
}

/// Fills in the placeholders of a path template.
pub fn expand(template: &Path, ctx: &Context) -> Result<PathBuf> {
    Ok(PathBuf::from(render(&template.to_string_lossy(), Some(ctx))?))
}

/// Fills in a file name template, adding ".pdf" if it doesn't end with it.
pub fn expand_name(template: &str, ctx: &Context) -> Result<String> {
    let name = render(template, Some(ctx))?;
    let name = name.trim();
    if name.is_empty() || name.starts_with('.') {
        bail!("file name template {template:?} gives an empty or hidden name");
    }
    Ok(if name.to_ascii_lowercase().ends_with(".pdf") { name.to_owned() } else { format!("{name}.pdf") })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARRIVAL: Date = Date { year: 2026, month: 3, day: 7, hour: 9, minute: 5, second: 3 };
    const DOC: Date = Date { year: 2025, month: 12, day: 30, hour: 0, minute: 0, second: 0 };

    fn ctx(document: Option<Date>) -> Context<'static> {
        Context { arrival: ARRIVAL, document, name: "scan_001" }
    }

    #[test]
    fn expands() {
        let e = |s: &str| expand(Path::new(s), &ctx(None)).unwrap().display().to_string();
        assert_eq!(e("/docs/$YYYY-$MM"), "/docs/2026-03");
        assert_eq!(e("/docs/$YYYY/$MM/$DD"), "/docs/2026/03/07");
        assert_eq!(e("/docs/$YY$MM"), "/docs/2603");
        assert_eq!(e("/docs/2026"), "/docs/2026");
        assert_eq!(e("/a$$b/$$YYYY"), "/a$b/$YYYY");
    }

    #[test]
    fn document_date_falls_back_to_arrival() {
        let n = |s: &str, d| expand_name(s, &ctx(d)).unwrap();
        assert_eq!(n("$DOC_YYYY-$DOC_MM-$DOC_DD__$NAME", Some(DOC)), "2025-12-30__scan_001.pdf");
        assert_eq!(n("$DOC_YYYY-$DOC_MM-$DOC_DD__$NAME", None), "2026-03-07__scan_001.pdf");
        assert_eq!(n("$YYYY$MM$DD-$TIME.PDF", None), "20260307-090503.PDF");
    }

    #[test]
    fn rejects_bad_templates() {
        assert!(validate(Path::new("/docs/$YYYY")).is_ok());
        assert!(validate(Path::new("/docs/$Y")).is_err());
        assert!(validate(Path::new("/docs/$")).is_err());
        assert!(validate(Path::new("/docs/$mm")).is_err());
        assert!(validate_name("$DOC_YYYY_$NAME").is_ok());
        assert!(validate_name("$YYYY/$NAME").is_err());
        assert!(expand_name("  ", &ctx(None)).is_err());
    }

    #[test]
    fn local_date_is_sane() {
        let d = Date::local(SystemTime::now());
        assert!(d.year >= 2024 && (1..=12).contains(&d.month) && (1..=31).contains(&d.day));
        assert!(d.hour < 24 && d.minute < 60 && d.second < 61);
    }
}
