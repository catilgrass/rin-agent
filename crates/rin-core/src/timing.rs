//! Wall-clock and elapsed timing helpers shared by the backend and frontends.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};

/// Wall-clock timestamp with optional elapsed and duration records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timing {
    /// Wall-clock time in milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// Milliseconds since the previous command or context element, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Milliseconds the recorded command took, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
}

impl Timing {
    /// Builds timing at `at_ms` relative to an optional previous timestamp.
    #[must_use]
    pub const fn at(at_ms: u64, since_ms: Option<u64>) -> Self {
        Self {
            at_ms,
            since_ms,
            took_ms: None,
        }
    }

    /// Records how long the command took.
    #[must_use]
    pub const fn with_took(mut self, took_ms: u64) -> Self {
        self.took_ms = Some(took_ms);
        self
    }

    /// Appends the timing annotation to model-visible text.
    #[must_use]
    pub fn append_to(&self, text: &str, since_label: &str) -> String {
        let note = self.note(since_label);
        if text.trim().is_empty() {
            note
        } else {
            format!("{text}\n\n{note}")
        }
    }

    /// Formats the timing as one bracketed annotation.
    #[must_use]
    pub fn note(&self, since_label: &str) -> String {
        let since = self
            .since_ms
            .map_or_else(|| "none".to_string(), format_elapsed_ms);
        let took = self.took_ms.map_or_else(String::new, |ms| {
            format!(", took {}", format_elapsed_ms(ms))
        });
        format!(
            "[at {}, since {since_label}: {since}{took}]",
            format_local(self.at_ms)
        )
    }
}

/// Returns the current wall-clock time in milliseconds since the Unix epoch.
#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Formats milliseconds since the Unix epoch as a local timestamp.
#[must_use]
pub fn format_local(at_ms: u64) -> String {
    let Ok(at_ms) = i64::try_from(at_ms) else {
        return at_ms.to_string();
    };
    Local.timestamp_millis_opt(at_ms).single().map_or_else(
        || at_ms.to_string(),
        |time| time.format("%Y-%m-%d %H:%M:%S %:z").to_string(),
    )
}

/// Formats milliseconds since the Unix epoch as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn format_utc(at_ms: u64) -> String {
    let seconds = at_ms / 1_000;
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3_600;
    let minute = day_seconds % 3_600 / 60;
    let second = day_seconds % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Formats elapsed milliseconds as a compact duration.
#[must_use]
pub fn format_elapsed_ms(ms: u64) -> String {
    let seconds = ms / 1_000;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3_600, seconds % 3_600 / 60)
    }
}

/// Formats elapsed milliseconds for the compact element header label.
#[must_use]
pub fn format_since_ms(ms: u64) -> String {
    let seconds = ms / 1_000;
    let minutes = seconds % 3_600 / 60;
    let hours = seconds / 3_600;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{:02}", seconds % 60)
    } else if minutes > 0 {
        format!("{minutes:02}:{:02}", seconds % 60)
    } else {
        format!("{:02}s", seconds % 60)
    }
}

/// Converts days since the Unix epoch to a civil UTC date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use super::{Timing, format_elapsed_ms, format_since_ms, format_utc};

    #[test]
    fn formats_epoch_timestamps_in_utc() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc(1_735_689_599_000), "2024-12-31T23:59:59Z");
    }

    #[test]
    fn formats_elapsed_and_timing_notes() {
        assert_eq!(format_elapsed_ms(0), "0s");
        assert_eq!(format_elapsed_ms(65_000), "1m 5s");
        assert_eq!(format_elapsed_ms(3_661_000), "1h 1m");
        assert_eq!(format_since_ms(5_000), "05s");
        assert_eq!(format_since_ms(65_000), "01:05");
        assert_eq!(format_since_ms(3_665_000), "01:01:05");
        let timing = Timing::at(1_700_000_000_000, Some(12_000)).with_took(3_500);
        let note = timing.note("last command");
        assert!(note.starts_with("[at "));
        assert!(note.ends_with(", since last command: 12s, took 3s]"));
    }
}
