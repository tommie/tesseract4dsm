//! The statistics users may share, as a GitHub issue they post themselves
//! (the package has no analytics, and never sends anything on its own).
//!
//! The report holds nothing that identifies files, folders or people: the
//! hardware, the settings, and counters since the last share, with the
//! period in months. The counters start over when shared, so reports don't
//! overlap and no device ID is needed to tell them apart.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::template::Date;

/// How often Status offers to share, if the user hasn't since.
pub const OFFER_EVERY: Duration = Duration::from_secs(365 * 86400);

/// Where the hardware details are read from; a parameter for tests.
pub struct System<'a> {
    pub synoinfo: &'a Path,
    pub version: &'a Path,
    pub cpuinfo: &'a Path,
    pub meminfo: &'a Path,
}

/// Where DSM keeps them.
pub fn dsm() -> System<'static> {
    System {
        synoinfo: Path::new("/etc.defaults/synoinfo.conf"),
        version: Path::new("/etc.defaults/VERSION"),
        cpuinfo: Path::new("/proc/cpuinfo"),
        meminfo: Path::new("/proc/meminfo"),
    }
}

/// The value of `key="value"` in a DSM config file.
fn conf_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=').map(|v| v.trim().trim_matches('"').to_owned()))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn unknown(v: Option<String>) -> String {
    v.filter(|v| !v.is_empty()).unwrap_or_else(|| "unknown".into())
}

fn month(secs: i64) -> String {
    let d = Date::local(UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64));
    format!("{}-{:02}", d.year, d.month)
}

/// The report, as posted: one "Name: value" per line.
pub fn report(sys: &System, config: &Config, counters: &BTreeMap<String, i64>, now: SystemTime) -> String {
    let get = |k: &str| counters.get(k).copied().unwrap_or(0);
    let version = read(sys.version);
    let dsm = match (conf_value(&version, "productversion"), conf_value(&version, "buildnumber")) {
        (Some(v), Some(b)) => {
            let update = conf_value(&version, "smallfixnumber").filter(|u| u != "0");
            format!("{v}-{b}{}", update.map(|u| format!(" Update {u}")).unwrap_or_default())
        }
        _ => "unknown".into(),
    };
    let cpu = read(sys.cpuinfo).lines().find_map(|l| {
        l.strip_prefix("model name")?.split_once(':').map(|(_, v)| v.split_whitespace().collect::<Vec<_>>().join(" "))
    });
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let ram_gb = read(sys.meminfo)
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kb| format!("{} GB", (kb as f64 / 1024.0 / 1024.0).round()));
    let pages = get("pages_ocr");
    let speed = if pages > 0 { format!("{:.1}", get("ocr_seconds") as f64 / pages as f64) } else { "-".into() };
    let now_secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let lines = [
        ("Package", env!("CARGO_PKG_VERSION").to_owned()),
        ("DSM", dsm),
        ("Model", unknown(conf_value(&read(sys.synoinfo), "upnpmodelname"))),
        ("CPU", format!("{} ({threads} threads)", unknown(cpu))),
        ("RAM", unknown(ram_gb)),
        ("Languages", config.languages.clone()),
        ("Models", config.models.repo().to_owned()),
        ("Pages in parallel", config.threads.to_string()),
        ("Adjust page orientation", if config.rotate_pages { "yes" } else { "no" }.into()),
        ("Period", format!("{} to {}", month(get("since")), month(now_secs))),
        (
            "Files",
            format!(
                "{} done, {} failed, {} interrupted",
                get("files_done"),
                get("files_failed"),
                get("files_interrupted")
            ),
        ),
        ("Pages OCR'd", pages.to_string()),
        ("Seconds per OCR'd page", speed),
    ];
    lines.iter().map(|(k, v)| format!("{k}: {v}\n")).collect()
}

/// Whether Status should offer to share: a year since the counters started
/// or the offer was last declined, with something to report.
pub fn offer_due(counters: &BTreeMap<String, i64>, now: SystemTime) -> bool {
    let get = |k: &str| counters.get(k).copied().unwrap_or(0);
    let last = get("since").max(get("postponed"));
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    get("files_done") + get("files_failed") > 0 && now - last >= OFFER_EVERY.as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_and_offer() {
        let dir = std::env::temp_dir().join(format!("t4d-stats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, text: &str| {
            let p = dir.join(name);
            std::fs::write(&p, text).unwrap();
            p
        };
        let synoinfo = file("synoinfo", "unique=\"synology_cedarview_1513+\"\nupnpmodelname=\"DS1513+\"\n");
        let version = file("version", "productversion=\"7.1.1\"\nbuildnumber=\"42962\"\nsmallfixnumber=\"9\"\n");
        let cpuinfo = file("cpuinfo", "processor\t: 0\nmodel name\t: Intel(R) Atom(TM) CPU D2701   @ 2.13GHz\n");
        let meminfo = file("meminfo", "MemTotal:        4042088 kB\n");
        let sys = System { synoinfo: &synoinfo, version: &version, cpuinfo: &cpuinfo, meminfo: &meminfo };
        let config = Config { languages: "swe+eng".into(), threads: 3, ..Default::default() };
        let start = 1_765_000_000; // 2025-12-06
        let counters: BTreeMap<String, i64> =
            [("since", start), ("files_done", 10), ("files_failed", 1), ("pages_ocr", 20), ("ocr_seconds", 300)]
                .map(|(k, v)| (k.to_owned(), v))
                .into();
        let now = UNIX_EPOCH + Duration::from_secs(start as u64 + 400 * 86400);
        let r = report(&sys, &config, &counters, now);
        for line in [
            "DSM: 7.1.1-42962 Update 9\n",
            "Model: DS1513+\n",
            "CPU: Intel(R) Atom(TM) CPU D2701 @ 2.13GHz (",
            "RAM: 4 GB\n",
            "Languages: swe+eng\n",
            "Models: tessdata_fast\n",
            "Pages in parallel: 3\n",
            "Files: 10 done, 1 failed, 0 interrupted\n",
            "Seconds per OCR'd page: 15.0\n",
        ] {
            assert!(r.contains(line), "{line:?} missing in:\n{r}");
        }
        assert!(r.contains("Period: 2025-12 to 2027-01"), "{r}");

        assert!(offer_due(&counters, now));
        let mut postponed = counters.clone();
        postponed.insert("postponed".into(), start + 300 * 86400);
        assert!(!offer_due(&postponed, now));
        let empty: BTreeMap<String, i64> = [("since".to_owned(), start)].into();
        assert!(!offer_due(&empty, now), "nothing to report");

        let none = System {
            synoinfo: &dir.join("x"),
            version: &dir.join("x"),
            cpuinfo: &dir.join("x"),
            meminfo: &dir.join("x"),
        };
        assert!(report(&none, &config, &counters, now).contains("Model: unknown\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
