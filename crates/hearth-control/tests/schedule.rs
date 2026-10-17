//! Routine schedules (T-D16): five-field cron in a named zone.

use hearth_control::schedule::Schedule;
use jiff::Timestamp;

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn next(expression: &str, zone: &str, after: &str) -> String {
    Schedule::parse(expression, zone)
        .unwrap()
        .next_after(at(after))
        .map(|t| t.to_string())
        .unwrap_or_default()
}

fn upcoming(expression: &str, zone: &str, after: &str, n: usize) -> Vec<String> {
    Schedule::parse(expression, zone)
        .unwrap()
        .upcoming(at(after), n)
        .iter()
        .map(|t| t.to_string())
        .collect()
}

#[test]
fn weekday_mornings_in_a_zone() {
    // Friday 2026-10-16 10:00 in New York: the next is Monday at 09:00 EDT.
    assert_eq!(
        next("0 9 * * 1-5", "America/New_York", "2026-10-16T14:00:00Z"),
        "2026-10-19T13:00:00Z"
    );
}

#[test]
fn steps_fire_strictly_after() {
    assert_eq!(
        next("*/15 * * * *", "UTC", "2026-10-17T10:07:30Z"),
        "2026-10-17T10:15:00Z"
    );
    assert_eq!(
        next("*/15 * * * *", "UTC", "2026-10-17T10:15:00Z"),
        "2026-10-17T10:30:00Z",
        "a firing at `after` itself is not next"
    );
    assert_eq!(
        upcoming("10-40/15 3 * * *", "UTC", "2026-10-17T00:00:00Z", 4),
        [
            "2026-10-17T03:10:00Z",
            "2026-10-17T03:25:00Z",
            "2026-10-17T03:40:00Z",
            "2026-10-18T03:10:00Z"
        ]
    );
}

#[test]
fn restricted_day_fields_match_either() {
    // Fridays and the 13th (a Tuesday in October 2026), as in Vixie cron.
    assert_eq!(
        upcoming("0 0 13 * 5", "UTC", "2026-10-01T00:00:00Z", 4),
        [
            "2026-10-02T00:00:00Z",
            "2026-10-09T00:00:00Z",
            "2026-10-13T00:00:00Z",
            "2026-10-16T00:00:00Z"
        ]
    );
    // With either written as `*`, both must match.
    assert_eq!(
        next("0 0 13 * *", "UTC", "2026-10-01T00:00:00Z"),
        "2026-10-13T00:00:00Z"
    );
}

#[test]
fn short_months_are_skipped_and_impossible_dates_refused() {
    assert_eq!(
        upcoming("0 0 31 * *", "UTC", "2026-09-01T00:00:00Z", 2),
        ["2026-10-31T00:00:00Z", "2026-12-31T00:00:00Z"]
    );
    let error = Schedule::parse("0 0 30 2 *", "UTC").unwrap_err();
    assert!(error.contains("never fires"), "{error}");
}

#[test]
fn daylight_saving_gaps_and_repeats() {
    // 2026-03-08: New York skips 02:00-03:00. 02:30 fires at 03:30 EDT.
    assert_eq!(
        upcoming("30 2 * * *", "America/New_York", "2026-03-08T05:00:00Z", 2),
        ["2026-03-08T07:30:00Z", "2026-03-09T06:30:00Z"]
    );
    // 2026-11-01: 01:00-02:00 happens twice. 01:30 fires the first time only.
    assert_eq!(
        upcoming("30 1 * * *", "America/New_York", "2026-11-01T04:00:00Z", 2),
        ["2026-11-01T05:30:00Z", "2026-11-02T06:30:00Z"]
    );
    // From inside the repeated hour (01:10 EST), 01:30 already happened:
    // the next is tomorrow's, never a time in the past.
    assert_eq!(
        next("30 1 * * *", "America/New_York", "2026-11-01T06:10:00Z"),
        "2026-11-02T06:30:00Z"
    );
}

#[test]
fn shorthands_names_and_sunday_as_seven() {
    assert_eq!(
        next("@daily", "UTC", "2026-10-17T10:00:00Z"),
        "2026-10-18T00:00:00Z"
    );
    assert_eq!(
        next("@hourly", "UTC", "2026-10-17T10:00:00Z"),
        "2026-10-17T11:00:00Z"
    );
    assert_eq!(
        next("0 12 * jan,JUL sun", "UTC", "2026-10-17T00:00:00Z"),
        "2027-01-03T12:00:00Z"
    );
    assert_eq!(
        next("0 0 * * 7", "UTC", "2026-10-17T00:00:00Z"),
        "2026-10-18T00:00:00Z"
    );
    let s = Schedule::parse(" @weekly ", "Europe/Paris").unwrap();
    assert_eq!((s.expression(), s.zone()), ("@weekly", "Europe/Paris"));
}

#[test]
fn malformed_schedules_say_what_is_wrong() {
    for (expression, zone, says) in [
        ("60 * * * *", "UTC", "minute 60 is outside 0-59"),
        ("* * * *", "UTC", "five fields"),
        ("*/0 * * * *", "UTC", "a step"),
        ("5-1 * * * *", "UTC", "low to high"),
        ("0 0 * foo *", "UTC", "not a month"),
        ("@reboot", "UTC", "unknown schedule"),
        ("", "UTC", "1 to 200"),
        ("0 9 * * *", "Mars/Base", "unknown time zone"),
        ("0 9 * * *", "", "name a time zone"),
    ] {
        let error = Schedule::parse(expression, zone).unwrap_err();
        assert!(error.contains(says), "{expression:?} in {zone:?}: {error}");
    }
}
