//! Time zones for the portal. Times are stored and sent as UTC; each admin chooses how they are
//! shown (a fixed IANA zone, or the browser's zone, and a 12 or 24 hour clock). Pages carry the
//! UTC instant in `<time datetime>` elements with a server-rendered fallback, and the portal's
//! script rewrites them in the viewer's zone. Times typed into the portal are read in the admin's
//! zone, or in the zone the browser reports when the admin chose Auto.

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone};
use serde::{Deserialize, Serialize};

use crate::clock::{input_value, parse_input};

/// The longest zone name accepted (the longest IANA name is 32 characters).
pub const MAX_ZONE_LEN: usize = 64;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockStyle {
    #[default]
    #[serde(rename = "24h")]
    H24,
    #[serde(rename = "12h")]
    H12,
}

impl ClockStyle {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "24" | "24h" => Some(Self::H24),
            "12" | "12h" => Some(Self::H12),
            _ => None,
        }
    }

    pub fn attr(self) -> &'static str {
        match self {
            Self::H24 => "24",
            Self::H12 => "12",
        }
    }
}

/// A user's time display settings, saved in `users.json`. No zone means Auto: the browser's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimePrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub clock: ClockStyle,
}

impl TimePrefs {
    /// The fixed zone, if one is chosen and still known (a stored name that no longer parses
    /// counts as Auto).
    pub fn zone(&self) -> Option<TimeZone> {
        self.time_zone.as_deref().and_then(parse_zone)
    }
}

/// An IANA zone name from a form or a browser: plain text, capped, and known to the tz database
/// built into the relay (so it works the same in a container without one).
pub fn parse_zone(text: &str) -> Option<TimeZone> {
    let text = text.trim();
    let plain = !text.is_empty()
        && text.len() <= MAX_ZONE_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b));
    if !plain {
        return None;
    }
    TimeZone::get(text).ok().filter(|z| z.iana_name().is_some())
}

/// The zone's IANA name, as shown and saved.
pub fn name(zone: &TimeZone) -> &str {
    zone.iana_name().unwrap_or("UTC")
}

/// Every zone name the relay knows, sorted, for the Account page's list.
pub fn zone_names() -> Vec<String> {
    let mut names: Vec<String> = jiff::tz::db()
        .available()
        .map(|n| n.as_str().to_owned())
        .filter(|n| parse_zone(n).is_some())
        .collect();
    names.sort();
    names
}

fn instant(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// `2026-11-22T20:30:00Z`, for a `<time datetime>` attribute.
pub fn iso_utc(ms: i64) -> String {
    instant(ms).strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// `22 Nov 2026, 13:30 MST` (or `1:30 pm MST` on a 12 hour clock): the same form the portal's
/// script writes, so a page reads the same with or without it.
pub fn format(ms: i64, zone: &TimeZone, clock: ClockStyle) -> String {
    let pattern = match clock {
        ClockStyle::H24 => "%-d %b %Y, %H:%M %Z",
        ClockStyle::H12 => "%-d %b %Y, %-I:%M %P %Z",
    };
    instant(ms)
        .to_zoned_datetime(zone.clone())
        .strftime(pattern)
        .to_string()
}

/// The clock time an event that starts at `start_ms` ends, `16:00` (or `4:00 pm`), with
/// ` next day` or ` on 24 Nov` when that is not the start's date in `zone`. The portal's script
/// writes the same.
pub fn end_time(start_ms: i64, end_ms: i64, zone: &TimeZone, clock: ClockStyle) -> String {
    let pattern = match clock {
        ClockStyle::H24 => "%H:%M",
        ClockStyle::H12 => "%-I:%M %P",
    };
    let start = instant(start_ms).to_zoned_datetime(zone.clone()).date();
    let end = instant(end_ms).to_zoned_datetime(zone.clone());
    let time = end.strftime(pattern).to_string();
    if end.date() == start {
        time
    } else if start.tomorrow().is_ok_and(|d| d == end.date()) {
        format!("{time} next day")
    } else {
        format!("{time} on {}", end.strftime("%-d %b"))
    }
}

/// The value of a `datetime-local` input showing `ms` in `zone`.
pub fn input_in(ms: i64, zone: &TimeZone) -> String {
    instant(ms)
        .to_zoned_datetime(zone.clone())
        .strftime("%Y-%m-%dT%H:%M")
        .to_string()
}

/// A local time read as UTC, and a note when the reading needed a choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub ms: i64,
    pub note: Option<String>,
}

/// Reads a `datetime-local` value as a time in `zone`. A time the clocks skip (a DST gap) is
/// refused; a time that happens twice (a DST overlap) is taken as the earlier one, with a note.
pub fn local_to_utc(text: &str, zone: &TimeZone, what: &str) -> Result<Read, String> {
    let bad = || format!("The {what} is not a date and time.");
    let naive_ms = parse_input(text).ok_or_else(bad)?;
    let civil: DateTime = instant(naive_ms)
        .to_zoned_datetime(TimeZone::UTC)
        .datetime();
    let shown = input_value(naive_ms).replace('T', " ");
    let zone_name = name(zone);
    let local = zone.to_ambiguous_zoned_datetime(civil);
    let offset = local.offset();
    let first = local.earlier().map_err(|_| bad())?;
    let note = match offset {
        AmbiguousOffset::Unambiguous { .. } => None,
        AmbiguousOffset::Gap { .. } => {
            return Err(format!(
                "The {what}, {shown}, does not exist in {zone_name}: the clocks skip it as they go forward. Choose another time."
            ));
        }
        AmbiguousOffset::Fold { .. } => Some(format!(
            "The {what}, {shown}, happens twice in {zone_name} as the clocks go back; the earlier one ({}) was used.",
            first.strftime("%Z")
        )),
    };
    Ok(Read {
        ms: first.timestamp().as_millisecond(),
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(name: &str) -> TimeZone {
        parse_zone(name).unwrap()
    }
    // 2026-11-22T20:30:00Z
    const MS: i64 = 1_795_379_400_000;

    #[test]
    fn formats_in_a_zone_with_its_abbreviation() {
        assert_eq!(
            format(MS, &TimeZone::UTC, ClockStyle::H24),
            "22 Nov 2026, 20:30 UTC"
        );
        assert_eq!(
            format(MS, &zone("America/Denver"), ClockStyle::H24),
            "22 Nov 2026, 13:30 MST"
        );
        assert_eq!(
            format(MS, &zone("America/Denver"), ClockStyle::H12),
            "22 Nov 2026, 1:30 pm MST"
        );
        assert_eq!(
            format(
                MS - 14 * 3_600_000,
                &zone("America/Denver"),
                ClockStyle::H12
            ),
            "21 Nov 2026, 11:30 pm MST"
        );
        assert_eq!(iso_utc(MS), "2026-11-22T20:30:00Z");
        assert_eq!(input_in(MS, &zone("America/Denver")), "2026-11-22T13:30");
    }

    #[test]
    fn end_times_are_clock_times_with_the_day_when_it_changes() {
        let denver = zone("America/Denver");
        let h = 3_600_000;
        // 13:30 MST.
        assert_eq!(end_time(MS, MS + 3 * h, &denver, ClockStyle::H24), "16:30");
        assert_eq!(
            end_time(MS, MS + 3 * h, &denver, ClockStyle::H12),
            "4:30 pm"
        );
        assert_eq!(
            end_time(MS, MS + 11 * h, &denver, ClockStyle::H24),
            "00:30 next day"
        );
        assert_eq!(
            end_time(MS, MS + 3 * h, &TimeZone::UTC, ClockStyle::H24),
            "23:30"
        );
        assert_eq!(
            end_time(MS, MS + 48 * h, &TimeZone::UTC, ClockStyle::H24),
            "20:30 on 24 Nov"
        );
    }

    #[test]
    fn zones_are_validated() {
        let named = |text: &str| parse_zone(text).map(|z| name(&z).to_owned());
        assert_eq!(named("America/Denver").as_deref(), Some("America/Denver"));
        assert_eq!(named(" Europe/London ").as_deref(), Some("Europe/London"));
        assert_eq!(named("UTC").as_deref(), Some("UTC"));
        assert_eq!(named("Etc/GMT+7").as_deref(), Some("Etc/GMT+7"));
        let long = "A/".repeat(40);
        for bad in [
            "",
            "auto",
            "Mars/Olympus",
            "America/Denver<",
            "../etc",
            long.as_str(),
        ] {
            assert_eq!(parse_zone(bad), None, "{bad}");
        }
        let names = zone_names();
        assert!(names.len() > 300, "{}", names.len());
        assert!(names.iter().any(|z| z == "America/Denver"));
    }

    #[test]
    fn local_times_become_utc() {
        let r = local_to_utc("2026-11-22T13:30", &zone("America/Denver"), "start").unwrap();
        assert_eq!(r, Read { ms: MS, note: None });
        let r = local_to_utc("2026-11-22T20:30", &TimeZone::UTC, "start").unwrap();
        assert_eq!(r.ms, MS);
        assert!(local_to_utc("2026-02-30T10:00", &zone("America/Denver"), "end").is_err());
    }

    #[test]
    fn a_skipped_local_time_is_refused() {
        // Denver springs forward at 02:00 on 8 March 2026.
        let e = local_to_utc("2026-03-08T02:30", &zone("America/Denver"), "start").unwrap_err();
        assert!(e.contains("does not exist in America/Denver"), "{e}");
        let r = local_to_utc("2026-03-08T03:00", &zone("America/Denver"), "start").unwrap();
        assert_eq!(iso_utc(r.ms), "2026-03-08T09:00:00Z");
    }

    #[test]
    fn a_repeated_local_time_takes_the_earlier() {
        // Denver falls back at 02:00 on 1 November 2026: 01:30 happens in MDT, then in MST.
        let r = local_to_utc("2026-11-01T01:30", &zone("America/Denver"), "end").unwrap();
        assert_eq!(iso_utc(r.ms), "2026-11-01T07:30:00Z");
        let note = r.note.unwrap();
        assert!(
            note.contains("happens twice") && note.contains("(MDT)"),
            "{note}"
        );
        // London falls back at 02:00 BST on 25 October 2026.
        let r = local_to_utc("2026-10-25T01:30", &zone("Europe/London"), "end").unwrap();
        assert_eq!(iso_utc(r.ms), "2026-10-25T00:30:00Z");
    }

    #[test]
    fn prefs_default_to_auto_and_24_hours() {
        let p: TimePrefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p, TimePrefs::default());
        assert_eq!(p.zone(), None);
        assert_eq!(p.clock, ClockStyle::H24);
        let p = TimePrefs {
            time_zone: Some("America/Denver".into()),
            clock: ClockStyle::H12,
        };
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, r#"{"timeZone":"America/Denver","clock":"12h"}"#);
        assert_eq!(serde_json::from_str::<TimePrefs>(&json).unwrap(), p);
        let stale = TimePrefs {
            time_zone: Some("Gone/Away".into()),
            ..p
        };
        assert_eq!(stale.zone(), None);
    }
}
