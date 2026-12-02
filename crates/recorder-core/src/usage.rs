//! Usage counters: one bucket per calendar day, 30 days kept.
//!
//! The app has no database, so the counters live in a JSON file. They are buffered in memory and
//! written by the caller (every 60 s and on Stop); a write that fails is the caller's to log, never
//! a reason to stop a recording.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use chrono::{Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Daily buckets kept, today included.
pub const RETENTION_DAYS: i64 = 30;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// `YYYY-MM-DD` (local date) → counter name → value.
    days: BTreeMap<String, BTreeMap<String, u64>>,
    #[serde(skip)]
    dirty: bool,
}

impl Usage {
    /// A missing file is an empty `Usage`; an unreadable or malformed one is an error.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::io(path, e)),
        }
    }

    /// Adds `n` to `counter` for today, and drops buckets older than the retention window.
    pub fn record(&mut self, counter: &str, n: u64) {
        self.record_on(Local::now().date_naive(), counter, n);
    }

    /// [`Usage::record`] with the date injected, for tests.
    pub fn record_on(&mut self, today: NaiveDate, counter: &str, n: u64) {
        let oldest = today - Duration::days(RETENTION_DAYS - 1);
        self.days.retain(|day, _| {
            NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok_and(|d| d >= oldest)
        });
        let slot = self
            .days
            .entry(today.format("%Y-%m-%d").to_string())
            .or_default()
            .entry(counter.to_string())
            .or_insert(0);
        *slot = slot.saturating_add(n);
        self.dirty = true;
    }

    /// The sum of `counter` over the kept buckets.
    pub fn total(&self, counter: &str) -> u64 {
        self.days.values().filter_map(|d| d.get(counter)).sum()
    }

    pub fn buckets(&self) -> usize {
        self.days.len()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Writes to `<path>.tmp`, syncs, then renames over `path`.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        let json = serde_json::to_vec(self)?;
        let mut file = File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
        file.write_all(&json).map_err(|e| Error::io(&tmp, e))?;
        file.sync_all().map_err(|e| Error::io(&tmp, e))?;
        drop(file);
        fs::rename(&tmp, path).map_err(|e| Error::io(path, e))?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-usage-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn counters_add_up_within_a_day() {
        let mut u = Usage::default();
        u.record_on(day(2026, 12, 1), "recordings_started", 1);
        u.record_on(day(2026, 12, 1), "recordings_started", 2);
        assert_eq!(u.total("recordings_started"), 3);
        assert_eq!(u.buckets(), 1);
    }

    #[test]
    fn a_bucket_31_days_old_is_dropped_by_the_next_record() {
        let mut u = Usage::default();
        u.record_on(day(2026, 11, 1), "old", 5);
        u.record_on(day(2026, 11, 3), "edge", 1);
        u.record_on(day(2026, 12, 2), "now", 1);
        assert_eq!(u.total("old"), 0, "31 days old is gone");
        assert_eq!(u.total("edge"), 1, "29 days old stays");
        assert_eq!(u.buckets(), 2);
    }

    #[test]
    fn thirty_days_is_the_most_buckets_kept() {
        let mut u = Usage::default();
        for offset in 0..45 {
            u.record_on(day(2026, 11, 1) + Duration::days(offset), "x", 1);
        }
        assert_eq!(u.buckets(), RETENTION_DAYS as usize);
    }

    #[test]
    fn save_then_load_round_trips_and_leaves_no_temp_file() {
        let dir = temp_dir();
        let path = dir.join("usage.json");
        let mut u = Usage::default();
        u.record_on(day(2026, 12, 1), "upload_bytes", 42);
        assert!(u.is_dirty());
        u.save(&path).unwrap();
        assert!(!u.is_dirty());
        let back = Usage::load(&path).unwrap();
        assert_eq!(back.total("upload_bytes"), 42);
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec!["usage.json".to_string()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_file_loads_empty_and_a_corrupt_one_is_an_error() {
        let dir = temp_dir();
        assert_eq!(Usage::load(&dir.join("none.json")).unwrap().buckets(), 0);
        let bad = dir.join("bad.json");
        fs::write(&bad, b"{not json").unwrap();
        assert!(matches!(Usage::load(&bad), Err(Error::Json(_))));
        fs::remove_dir_all(&dir).unwrap();
    }
}
