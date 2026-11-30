//! Time as milliseconds since the Unix epoch, with an offset tests can move forward, and the UTC
//! date forms the portal reads and writes.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The relay's clock: the system time, plus an offset only tests change.
#[derive(Debug, Default)]
pub struct Clock {
    offset_ms: AtomicI64,
}

impl Clock {
    pub fn now_ms(&self) -> i64 {
        now_ms().saturating_add(self.offset_ms.load(Ordering::Relaxed))
    }

    /// Moves this clock forward, for tests of expiry.
    pub fn advance(&self, ms: i64) {
        self.offset_ms.fetch_add(ms, Ordering::Relaxed);
    }

    /// Puts this clock at `at_ms`, for tests whose data carry fixed dates.
    pub fn set(&self, at_ms: i64) {
        self.offset_ms
            .store(at_ms.saturating_sub(now_ms()), Ordering::Relaxed);
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// `2026-11-22T20:30`, UTC to the minute: the value of an HTML `datetime-local` input.
pub fn input_value(ms: i64) -> String {
    let (days, rem) = (ms.div_euclid(DAY_MS), ms.rem_euclid(DAY_MS));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}",
        rem / HOUR_MS,
        rem / MINUTE_MS % 60
    )
}

/// `2026-11-22 20:30 UTC`, for people.
pub fn display(ms: i64) -> String {
    format!("{} UTC", input_value(ms).replace('T', " "))
}

/// Reads `YYYY-MM-DDTHH:MM` (seconds allowed and dropped) as UTC.
pub fn parse_input(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, time) = text.split_once(['T', ' '])?;
    let mut d = date.splitn(3, '-').map(str::parse::<i64>);
    let (y, mo, da) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.splitn(3, ':').map(str::parse::<i64>);
    let (h, mi) = (t.next()?.ok()?, t.next()?.ok()?);
    let valid = (1970..=9999).contains(&y)
        && (1..=12).contains(&mo)
        && (1..=31).contains(&da)
        && (0..24).contains(&h)
        && (0..60).contains(&mi);
    if !valid {
        return None;
    }
    let days = days_from_civil(y, mo, da);
    // Refuses dates like 31 February rather than rolling them over.
    (civil_from_days(days) == (y, mo, da)).then(|| days * DAY_MS + h * HOUR_MS + mi * MINUTE_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        // 2026-11-22T20:30:00Z
        let ms = 1_795_379_400_000;
        assert_eq!(input_value(ms), "2026-11-22T20:30");
        assert_eq!(display(ms), "2026-11-22 20:30 UTC");
        assert_eq!(parse_input("2026-11-22T20:30"), Some(ms));
        assert_eq!(parse_input("2026-11-22 20:30:59"), Some(ms));
        assert_eq!(parse_input("2000-02-29T00:00"), Some(951_782_400_000));
        for bad in [
            "",
            "2026-02-31T00:00",
            "2026-13-01T00:00",
            "2026-11-22",
            "x-y-zT1:2",
        ] {
            assert_eq!(parse_input(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_clock_moves_forward_for_tests() {
        let clock = Clock::default();
        let before = clock.now_ms();
        clock.advance(DAY_MS);
        assert!(clock.now_ms() >= before + DAY_MS);
    }
}
