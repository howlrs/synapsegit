//! Suggested starting names for the project Import and Archive export forms.
//!
//! A suggestion is only a starting value that the person can change. It is
//! chosen from data the page has already read (the dashboard Ref snapshot) or
//! from a bounded archive-root probe, and it reserves nothing. The write paths
//! keep their own checks: creator publication still refuses an existing
//! session, and archive export still refuses to replace an existing archive.
//!
//! The server does not know the browser's date, and a client-supplied date is
//! never trusted. It suggests one name for each of the UTC dates yesterday,
//! today, and tomorrow, which cover every time zone, and records a date whose
//! names are all taken as having none. Today's UTC suggestion is the rendered
//! value; the page script swaps in the entry for the device's date.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::app::civil_date_from_unix_days;
use crate::staging::is_session_slug;

/// The slug grammar's byte limit shared by session and archive names.
const MAX_NAME_BYTES: usize = 64;
const SESSION_NAME_PREFIX: &str = "session";
/// Archive-root existence probes allowed for one date. A Maintenance page
/// suggests for three dates, so it makes at most three times this many.
pub(crate) const MAX_ARCHIVE_NAME_PROBES: usize = 100;
const DAY: Duration = Duration::from_secs(86_400);

/// Suggestions keyed by `YYYY-MM-DD`, plus the one for today's UTC date.
#[derive(Debug, Default)]
pub(crate) struct DatedSuggestions {
    /// The suggestion for today's UTC date, rendered as the field's value;
    /// empty when that date has none.
    pub(crate) value: String,
    /// Every checked date, with `None` when all of its names are taken.
    pub(crate) by_date: BTreeMap<String, Option<String>>,
}

impl DatedSuggestions {
    /// Collect `suggest(date)` for yesterday, today, and tomorrow in UTC.
    /// An error leaves out every date, so nothing is suggested.
    pub(crate) fn around<E>(
        now: SystemTime,
        mut suggest: impl FnMut(&str) -> Result<Option<String>, E>,
    ) -> Result<Self, E> {
        let today = utc_date(now);
        let dates = [now.checked_sub(DAY), Some(now), now.checked_add(DAY)];
        let mut suggestions = Self::default();
        for date in dates.into_iter().flatten().filter_map(utc_date) {
            let name = suggest(&date)?;
            if Some(&date) == today.as_ref() {
                suggestions.value = name.clone().unwrap_or_default();
            }
            suggestions.by_date.insert(date, name);
        }
        Ok(suggestions)
    }

    /// The `{"YYYY-MM-DD":"name" or null,...}` map for the page script, or an
    /// empty string when no date was checked.
    pub(crate) fn by_date_json(&self) -> String {
        if self.by_date.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&self.by_date).unwrap_or_default()
        }
    }
}

/// `now` as a UTC `YYYY-MM-DD` date, or `None` outside years 0000–9999.
pub(crate) fn utc_date(now: SystemTime) -> Option<String> {
    let days = i64::try_from(now.duration_since(UNIX_EPOCH).ok()?.as_secs() / 86_400).ok()?;
    let (year, month, day) = civil_date_from_unix_days(days);
    (0..=9999)
        .contains(&year)
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// `<prefix>-<date>` with an optional `-<sequence>`. Only the prefix is
/// shortened, and its trailing hyphens trimmed, so the name fits the slug
/// limit while keeping the date and sequence intact.
fn dated_name(prefix: &str, date: &str, sequence: Option<usize>) -> Option<String> {
    let suffix = match sequence {
        Some(sequence) => format!("-{date}-{sequence}"),
        None => format!("-{date}"),
    };
    let room = MAX_NAME_BYTES.checked_sub(suffix.len())?;
    // A slug is ASCII, so every byte index is a character boundary.
    let prefix = prefix.get(..prefix.len().min(room))?.trim_end_matches('-');
    let name = format!("{prefix}{suffix}");
    is_session_slug(&name).then_some(name)
}

/// The first `session-<date>-<n>` (`n` from 1) that is not in `used`.
pub(crate) fn suggest_session_name(date: &str, used: &BTreeSet<&str>) -> Option<String> {
    // These candidates are distinct, so one of the first `used.len() + 1` is
    // free; the search is bounded by the Ref snapshot the page already read.
    (1..=used.len() + 1)
        .filter_map(|sequence| dated_name(SESSION_NAME_PREFIX, date, Some(sequence)))
        .find(|name| !used.contains(name.as_str()))
}

/// The first of `<project>-<date>`, `<project>-<date>-2`, `-3`, … that
/// `available` accepts, trying at most [`MAX_ARCHIVE_NAME_PROBES`] names.
pub(crate) fn suggest_archive_name<E>(
    project_key: &str,
    date: &str,
    mut available: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<String>, E> {
    let candidates = std::iter::once(None)
        .chain((2..).map(Some))
        .take(MAX_ARCHIVE_NAME_PROBES)
        .filter_map(|sequence| dated_name(project_key, date, sequence));
    for name in candidates {
        if available(&name)? {
            return Ok(Some(name));
        }
    }
    Ok(None)
}
