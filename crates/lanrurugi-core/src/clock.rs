//! The current time, one way. Unix seconds and milliseconds as `i64`, the shape Redis scores and
//! JSON fields hold them in; a caller wanting `u64` converts (the clock is never before 1970).

/// Unix seconds now.
pub fn now_secs() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Unix milliseconds now.
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The time zone named in Settings (`Asia/Tokyo`), or UTC for an empty or unknown name.
pub fn time_zone(name: &str) -> jiff::tz::TimeZone {
    let name = name.trim();
    if name.is_empty() {
        return jiff::tz::TimeZone::UTC;
    }
    jiff::tz::TimeZone::get(name).unwrap_or(jiff::tz::TimeZone::UTC)
}

/// A wall-clock time in `tz` as an instant. One skipped by a daylight-saving jump becomes the
/// instant after the gap; one that happens twice takes the earlier ("compatible", as RFC 5545 and
/// Temporal resolve them), so a day with no midnight still has a start.
pub fn instant_at(tz: &jiff::tz::TimeZone, at: jiff::civil::DateTime) -> Option<jiff::Timestamp> {
    tz.to_ambiguous_timestamp(at).compatible().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn a_midnight_skipped_by_daylight_saving_starts_after_the_gap() {
        // Chile moved its clocks from 00:00 to 01:00 on 2026-09-06.
        let tz = time_zone("America/Santiago");
        let start = instant_at(&tz, date(2026, 9, 6).at(0, 0, 0, 0)).unwrap();
        let one_am = instant_at(&tz, date(2026, 9, 6).at(1, 0, 0, 0)).unwrap();
        assert_eq!(start, one_am);
    }

    #[test]
    fn an_hour_that_happens_twice_takes_the_earlier() {
        let tz = time_zone("America/New_York");
        let at = instant_at(&tz, date(2026, 11, 1).at(1, 30, 0, 0)).unwrap();
        assert_eq!(at.as_second(), 1793511000); // 05:30 UTC, still on daylight time
    }

    #[test]
    fn an_unknown_zone_is_utc() {
        assert_eq!(time_zone("Not/AZone"), jiff::tz::TimeZone::UTC);
        assert_eq!(time_zone(""), jiff::tz::TimeZone::UTC);
    }
}
