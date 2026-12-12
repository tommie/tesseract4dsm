//! Finds a document's own date (invoice date, letter date) in its OCR text.
//!
//! Documents mention many dates: due dates, periods, birth dates, form
//! versions. Taking the first one found (as synOCR does) often picks an
//! irrelevant one. So only a date right after one of the user's labels for
//! the document date counts (the first such date), never one after a label
//! of other dates, and without a labeled date the caller falls back to the
//! arrival date. Labels are per language and apply only to the languages
//! Tesseract recognized in the document.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::template::Date;

/// Dates before this are assumed to be misreads or birth dates.
const MIN_YEAR: i32 = 1990;
/// How far before a date we look for its label.
const LABEL_WINDOW: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Found {
    /// ISO date, e.g. "2025-03-19".
    pub date: String,
    /// Why this date was picked, for the job log and UI.
    pub reason: String,
}

/// Labels in front of dates, for one language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Labels {
    /// Labels of the document's own date ("invoice date").
    pub document: Vec<String>,
    /// Labels of other dates ("due date", "born"), which are never picked.
    pub other: Vec<String>,
}

/// Built-in labels for the bundled languages, per Tesseract language code.
/// Users can edit them in Settings.
pub fn default_labels() -> BTreeMap<String, Labels> {
    let set = |document: &[&str], other: &[&str]| Labels {
        document: document.iter().map(|s| (*s).to_owned()).collect(),
        other: other.iter().map(|s| (*s).to_owned()).collect(),
    };
    BTreeMap::from([
        (
            "dan".to_owned(),
            set(
                &["fakturadato", "udstedelsesdato", "købsdato", "dato"],
                &[
                    "forfaldsdato",
                    "betalingsfrist",
                    "betales senest",
                    "leveringsdato",
                    "fødselsdato",
                    "født",
                    "gyldig",
                    "periode",
                ],
            ),
        ),
        (
            "nor".to_owned(),
            set(
                &["fakturadato", "utstedelsesdato", "kjøpsdato", "dato"],
                &[
                    "forfallsdato",
                    "forfall",
                    "betalingsfrist",
                    "betales innen",
                    "leveringsdato",
                    "fødselsdato",
                    "født",
                    "gyldig",
                    "periode",
                ],
            ),
        ),
        (
            "fin".to_owned(),
            set(
                &["laskun päivämäärä", "laskun päiväys", "laskupäivä", "päivämäärä", "päiväys", "pvm"],
                &[
                    "eräpäivä",
                    "eräpvm",
                    "maksettava viimeistään",
                    "toimituspäivä",
                    "syntymäaika",
                    "syntynyt",
                    "voimassa",
                    "ajanjakso",
                ],
            ),
        ),
        (
            "fra".to_owned(),
            set(
                &["date de facture", "date de facturation", "date d'émission", "fait le", "date"],
                &[
                    "date d'échéance",
                    "échéance",
                    "à payer avant",
                    "payable avant",
                    "date de livraison",
                    "date de naissance",
                    "né le",
                    "née le",
                    "valable jusqu'au",
                    "période",
                ],
            ),
        ),
        (
            "spa".to_owned(),
            set(
                &["fecha de factura", "fecha de emisión", "fecha de expedición", "fecha"],
                &[
                    "fecha de vencimiento",
                    "vencimiento",
                    "pagar antes de",
                    "fecha de entrega",
                    "fecha de nacimiento",
                    "nacido el",
                    "nacida el",
                    "válido hasta",
                    "periodo",
                    "período",
                ],
            ),
        ),
        (
            "ita".to_owned(),
            set(
                &["data fattura", "data documento", "data di emissione", "data"],
                &[
                    "data di scadenza",
                    "scadenza",
                    "da pagare entro",
                    "data di consegna",
                    "data di nascita",
                    "nato il",
                    "nata il",
                    "valido fino al",
                    "periodo",
                ],
            ),
        ),
        (
            "nld".to_owned(),
            set(
                &["factuurdatum", "uitgiftedatum", "aankoopdatum", "datum"],
                &[
                    "vervaldatum",
                    "te betalen voor",
                    "uiterlijk betalen",
                    "leveringsdatum",
                    "geboortedatum",
                    "geboren",
                    "geldig tot",
                    "periode",
                ],
            ),
        ),
        (
            "swe".to_owned(),
            set(
                &["fakturadatum", "utskriftsdatum", "köpdatum", "kvittodatum", "utfärdad", "datum"],
                &[
                    "leveransdatum",
                    "förfallodatum",
                    "förfallodag",
                    "förfaller",
                    "betala senast",
                    "sista betalningsdag",
                    "född",
                    "födelsedatum",
                    "giltig",
                    "period",
                ],
            ),
        ),
        (
            "deu".to_owned(),
            set(
                &["rechnungsdatum", "ausstellungsdatum", "belegdatum", "kaufdatum", "druckdatum", "datum"],
                &[
                    "lieferdatum",
                    "behandlungsdatum",
                    "fällig",
                    "fälligkeitsdatum",
                    "zahlbar bis",
                    "geboren",
                    "geburtsdatum",
                    "gültig",
                    "leistungszeitraum",
                ],
            ),
        ),
        (
            "eng".to_owned(),
            set(
                &["invoice date", "date of issue", "issue date", "print date", "dated", "date"],
                &[
                    "delivery date",
                    "due date",
                    "date of birth",
                    "birth date",
                    "expiry date",
                    "expiration date",
                    "due",
                    "pay by",
                    "born",
                    "valid",
                    "expires",
                ],
            ),
        ),
    ])
}

/// A language counts as present with at least this share of the words.
const LANGUAGE_SHARE: f64 = 0.15;

/// The labels of the languages present in a document. Without language
/// information (text not from Tesseract), all labels apply.
fn active_labels(labels: &BTreeMap<String, Labels>, words: &BTreeMap<String, usize>) -> (Vec<String>, Vec<String>) {
    let total: usize = words.values().sum();
    let present: Vec<&String> = words
        .iter()
        .filter(|(_, n)| total > 0 && **n as f64 / total as f64 >= LANGUAGE_SHARE)
        .map(|(l, _)| l)
        .collect();
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for (lang, l) in labels {
        if present.is_empty() || present.contains(&lang) {
            good.extend(l.document.iter().map(|s| s.to_lowercase()));
            bad.extend(l.other.iter().map(|s| s.to_lowercase()));
        }
    }
    (good, bad)
}

const MONTHS: &[(&str, u32)] = &[
    ("januari", 1),
    ("januar", 1),
    ("january", 1),
    ("jan", 1),
    ("februari", 2),
    ("februar", 2),
    ("february", 2),
    ("feb", 2),
    ("mars", 3),
    ("märz", 3),
    ("march", 3),
    ("mar", 3),
    ("mär", 3),
    ("april", 4),
    ("apr", 4),
    ("maj", 5),
    ("mai", 5),
    ("may", 5),
    ("juni", 6),
    ("june", 6),
    ("jun", 6),
    ("juli", 7),
    ("july", 7),
    ("jul", 7),
    ("augusti", 8),
    ("august", 8),
    ("aug", 8),
    ("september", 9),
    ("sept", 9),
    ("sep", 9),
    ("oktober", 10),
    ("october", 10),
    ("okt", 10),
    ("oct", 10),
    ("november", 11),
    ("nov", 11),
    ("december", 12),
    ("dezember", 12),
    ("dec", 12),
    ("dez", 12),
];

static ISO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b((?:19|20)\d\d)[-./ ](\d{1,2})[-./ ](\d{1,2})\b").unwrap());
static NUMERIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{1,2})[./-](\d{1,2})[./-]((?:19|20)?\d\d)\b").unwrap());
static MONTH_NAMES: LazyLock<String> = LazyLock::new(|| MONTHS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join("|"));
static DAY_MONTH_YEAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)\b(\d{{1,2}})\.?\s+({})\.?\s+((?:19|20)\d\d)\b", *MONTH_NAMES)).unwrap()
});
static MONTH_DAY_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)\b({})\.?\s+(\d{{1,2}}),?\s+((?:19|20)\d\d)\b", *MONTH_NAMES)).unwrap());

pub(crate) fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn valid(year: i32, month: u32, day: u32, today: Date) -> Option<Date> {
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) || year < MIN_YEAR {
        return None;
    }
    let d = Date { year, month, day, ..Default::default() };
    // Future dates are due dates or misreads, not when a scan was made.
    ((year, month, day) <= (today.year, today.month, today.day)).then_some(d)
}

fn month_number(name: &str) -> Option<u32> {
    let name = name.to_lowercase();
    MONTHS.iter().find(|(n, _)| *n == name).map(|(_, m)| *m)
}

/// All plausible dates with their byte offsets in `text`.
fn candidates(text: &str, today: Date) -> Vec<(usize, Date)> {
    let mut out = Vec::new();
    let num = |s: &str| s.parse::<u32>().ok();
    for c in ISO.captures_iter(text) {
        let (Some(y), Some(m), Some(d)) = (num(&c[1]), num(&c[2]), num(&c[3])) else { continue };
        if let Some(date) = valid(y as i32, m, d, today) {
            out.push((c.get(0).unwrap().start(), date));
        }
    }
    for c in NUMERIC.captures_iter(text) {
        let (Some(a), Some(b), Some(y)) = (num(&c[1]), num(&c[2]), num(&c[3])) else { continue };
        let y = if c[3].len() == 2 { 2000 + y as i32 } else { y as i32 };
        // Day first (European) unless that's impossible and month first works.
        let date = valid(y, b, a, today).or_else(|| (a <= 12 && b > 12).then(|| valid(y, a, b, today)).flatten());
        if let Some(date) = date {
            out.push((c.get(0).unwrap().start(), date));
        }
    }
    for c in DAY_MONTH_YEAR.captures_iter(text) {
        let (Some(d), Some(m), Some(y)) = (num(&c[1]), month_number(&c[2]), num(&c[3])) else { continue };
        if let Some(date) = valid(y as i32, m, d, today) {
            out.push((c.get(0).unwrap().start(), date));
        }
    }
    for c in MONTH_DAY_YEAR.captures_iter(text) {
        let (Some(m), Some(d), Some(y)) = (month_number(&c[1]), num(&c[2]), num(&c[3])) else { continue };
        if let Some(date) = valid(y as i32, m, d, today) {
            out.push((c.get(0).unwrap().start(), date));
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out.dedup_by_key(|(start, _)| *start);
    out
}

/// The last whole-word occurrence of `word` in `text`. Labels must not match
/// inside longer words: "datum" in "Behandlungsdatum" (treatment date), or
/// "date" in "Datenschutz".
fn rfind_word(text: &str, word: &str) -> Option<usize> {
    let is_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    text.rmatch_indices(word)
        .map(|(i, _)| i)
        .find(|&i| !is_word(text[..i].chars().next_back()) && !is_word(text[i + word.len()..].chars().next()))
}

/// The label in front of the date at `pos`: the closest known label within
/// `LABEL_WINDOW` bytes. On an equal end position the longer label wins, so
/// "due date" beats "date".
fn label_before<'a>(text: &str, pos: usize, good: &'a [String], bad: &'a [String]) -> Option<(&'a str, bool)> {
    let mut start = pos.saturating_sub(LABEL_WINDOW);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let before = text[start..pos].to_lowercase();
    let mut best: Option<(usize, &str, bool)> = None;
    for (labels, is_good) in [(good, true), (bad, false)] {
        for l in labels.iter().map(String::as_str).filter(|l| !l.is_empty()) {
            if let Some(i) = rfind_word(&before, l) {
                // Prefer the nearest label; on a tie the longer (more specific) one.
                let end = i + l.len();
                if best.is_none_or(|(e, bl, _)| end > e || (end == e && l.len() > bl.len())) {
                    best = Some((end, l, is_good));
                }
            }
        }
    }
    best.map(|(_, l, good)| (l, good))
}

/// Picks the document date from its pages' text, or None if there is no
/// plausible date. `words` counts recognized words per language, to choose
/// which languages' labels apply.
pub fn find(
    pages: &[&str],
    words: &BTreeMap<String, usize>,
    labels: &BTreeMap<String, Labels>,
    today: Date,
) -> Option<(Date, Found)> {
    let text = pages.join("\n");
    let (good, bad) = active_labels(labels, words);
    let cands = candidates(&text, today);
    let mut best: Option<(i32, usize, Date, String)> = None;
    for (pos, date) in cands {
        let (score, reason) = match label_before(&text, pos, &good, &bad) {
            Some((label, true)) => (1, format!("labeled \"{label}\"")),
            Some((label, false)) => (-1, format!("labeled \"{label}\"")),
            None => (0, String::new()),
        };
        // Strictly greater: on equal scores the earliest date wins.
        if best.as_ref().is_none_or(|(s, ..)| score > *s) {
            best = Some((score, pos, date, reason));
        }
    }
    let (score, _, date, reason) = best?;
    // Unlabeled dates are too often irrelevant (dates of birth, periods,
    // references); without a labeled date the caller uses the arrival date.
    if score < 1 {
        return None;
    }
    let iso = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
    Some((date, Found { date: iso, reason }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: Date = Date { year: 2026, month: 12, day: 12, hour: 0, minute: 0, second: 0 };

    fn find_in(text: &str) -> Option<Found> {
        find(&[text], &BTreeMap::new(), &default_labels(), TODAY).map(|(_, f)| f)
    }

    fn pick(text: &str) -> Option<String> {
        find_in(text).map(|f| f.date)
    }

    #[test]
    fn formats() {
        assert_eq!(pick("Datum 2025-03-19 12:30"), Some("2025-03-19".into()));
        assert_eq!(pick("Datum: 06.03.25"), Some("2025-03-06".into()));
        assert_eq!(pick("Invoice date 03/19/2025"), Some("2025-03-19".into()));
        assert_eq!(pick("Datum 7 mars 2025"), Some("2025-03-07".into()));
        assert_eq!(pick("Datum: 1. März 2024"), Some("2024-03-01".into()));
        assert_eq!(pick("Date: March 19, 2025"), Some("2025-03-19".into()));
    }

    #[test]
    fn rejects_implausible() {
        assert_eq!(pick("Datum 2025-02-30"), None);
        assert_eq!(pick("Datum 1975-05-01"), None, "before 1990");
        assert_eq!(pick("Datum 2027-01-01"), None, "in the future");
        assert_eq!(pick("Datum 13.13.2025"), None, "neither day nor month first is valid");
        assert_eq!(pick("Datum 12.13.2025"), Some("2025-12-13".into()), "month first");
    }

    #[test]
    fn only_labeled_dates() {
        let invoice = "Förfallodatum 2025-01-31\nKundnummer 1234\nFakturadatum 2025-01-08\n";
        let f = find_in(invoice).unwrap();
        assert_eq!((f.date.as_str(), f.reason.as_str()), ("2025-01-08", "labeled \"fakturadatum\""));

        assert_eq!(pick("Betala senast 2025-01-31"), None, "only another date's label");
        assert_eq!(pick("Due date: 2025-01-31"), None, "longer label wins on an equal end");
        assert_eq!(pick("Ref 2024-12-01 ... 2025-01-02"), None, "unlabeled");
        // The nearest label applies, not one further back on the line.
        assert_eq!(pick("Datum 2025-01-02 förfallodatum 2025-01-30"), Some("2025-01-02".into()));
        // The first labeled date wins.
        assert_eq!(pick("Datum 2025-01-02\nDatum 2025-01-05"), Some("2025-01-02".into()));
    }

    #[test]
    fn defaults_cover_bundled_languages() {
        // Keep in sync with LANGS in build/spk.sh.
        let defaults = default_labels();
        for lang in ["eng", "swe", "deu", "dan", "nor", "fin", "fra", "spa", "ita", "nld"] {
            let l = defaults.get(lang).unwrap_or_else(|| panic!("no labels for {lang}"));
            assert!(!l.document.is_empty() && !l.other.is_empty(), "{lang}");
        }
        // Longer labels of other dates beat shorter document-date labels.
        let fr = BTreeMap::from([("fra".to_owned(), 100)]);
        let pick = |t: &str| find(&[t], &fr, &defaults, TODAY).map(|(_, f)| f.date);
        assert_eq!(pick("Date d'échéance : 12/03/2025"), None);
        assert_eq!(pick("Date de facture : 02/03/2025"), Some("2025-03-02".into()));
    }

    #[test]
    fn labels_are_whole_words() {
        assert_eq!(pick("Behandlungsdatum 17.12.2024"), None);
        assert_eq!(pick("Datenschutzgesetz ab 01.09.2023"), None);
    }

    #[test]
    fn labels_follow_detected_languages() {
        // A label that marks the document date in one language and other
        // dates in another.
        let mut labels = BTreeMap::new();
        labels.insert("aaa".to_owned(), Labels { document: vec!["stamp".into()], other: vec![] });
        labels.insert("bbb".to_owned(), Labels { document: vec![], other: vec!["stamp".into()] });
        let words = |l: &str| BTreeMap::from([(l.to_owned(), 100)]);
        let pick = |w| find(&["Stamp 2025-01-02"], &w, &labels, TODAY).map(|(_, f)| f.reason);
        assert_eq!(pick(words("aaa")), Some("labeled \"stamp\"".into()));
        assert_eq!(pick(words("bbb")), None);
    }
}
