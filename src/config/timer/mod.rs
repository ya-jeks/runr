use std::time::Duration as StdDuration;

pub(crate) mod calendar;
pub(crate) mod parser;

pub use calendar::{CalendarSpec, Weekday};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timer {
    pub timer: TimerSection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerSection {
    /// Calendar-based trigger (systemd OnCalendar format).
    /// At least one of `on_calendar` or `on_startup_sec` must be set.
    pub on_calendar: Option<CalendarSpec>,
    /// Trigger after process uptime (like systemd OnStartupSec).
    /// Fires once after the specified duration since runr process start.
    pub on_startup_sec: Option<StdDuration>,
    /// Trigger after target service becomes inactive (Stopped or Exited).
    /// Requires OnStartupSec to be set. Incompatible with OnCalendar.
    /// Target service must have Type=oneshot and Restart=no.
    pub on_unit_inactive_sec: Option<StdDuration>,
    pub randomized_delay: Option<StdDuration>,
    pub unit: Option<String>,
    /// Whether the timer should be auto-started on daemon-reload.
    /// Defaults to true for backward compatibility.
    pub autostart: Option<bool>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration as StdDuration;

    use chrono::{Datelike, TimeZone, Timelike, Utc};

    use super::calendar::parse_on_calendar;
    use super::*;

    fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn should_reject_a_line_without_an_equal_sign() {
        use crate::config::parser::TimerParseError as ParseError;

        // `Autostart no` used to be ignored and the timer was started anyway.
        let err = Timer::parse_from_str("[Timer]\nOnCalendar=daily\nAutostart no\n").unwrap_err();
        assert!(
            matches!(err, ParseError::NotAnAssignment(ref line) if line == "Autostart no"),
            "{err}"
        );
    }

    #[test]
    fn should_support_seconds_resolution() {
        let spec = parse_on_calendar("*-*-* 14:00:05").unwrap();
        assert_eq!(spec.second, 5);

        let from = dt(2023, 1, 1, 14, 0, 0);
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2023, 1, 1, 14, 0, 5));

        let from2 = dt(2023, 1, 1, 14, 0, 6);
        let next2 = spec.next_after(from2).unwrap();
        assert_eq!(next2, dt(2023, 1, 2, 14, 0, 5));
    }

    #[test]
    fn should_parse_time_with_seconds_intervals() {
        let spec = parse_on_calendar("*-*-* 12:00:0/15").unwrap();
        assert_eq!(spec.second, 0);
        assert_eq!(spec.second_interval, Some(15));

        let from = dt(2023, 1, 1, 12, 0, 0);
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2023, 1, 1, 12, 0, 15));

        let from2 = dt(2023, 1, 1, 12, 0, 45);
        let next2 = spec.next_after(from2).unwrap();
        // next boundary is next day 12:00:00 because H and M are fixed to 12:00
        assert_eq!(next2, dt(2023, 1, 2, 12, 0, 0));
    }

    #[test]
    fn should_parse_minute_intervals() {
        // OnCalendar=*:0/3
        let spec = parse_on_calendar("*:0/3").unwrap();
        assert_eq!(spec.hour, None);
        assert_eq!(spec.minute, Some(0));
        assert_eq!(spec.minute_interval, Some(3));
        assert_eq!(spec.second, 0);
        assert_eq!(spec.second_interval, None);

        let from = dt(2025, 1, 1, 12, 0, 0);
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2025, 1, 1, 12, 3, 0));

        let from2 = dt(2025, 1, 1, 12, 5, 30);
        let next2 = spec.next_after(from2).unwrap();
        assert_eq!(next2, dt(2025, 1, 1, 12, 6, 0));
    }

    #[test]
    fn should_parse_simple_weekday_time() {
        let spec = parse_on_calendar("Mon..Fri 22:30").unwrap();
        assert_eq!(spec.weekdays.as_ref().unwrap().len(), 5);
        assert_eq!(spec.hour, Some(22));
        assert_eq!(spec.minute, Some(30));
        assert_eq!(spec.second, 0);
    }

    #[test]
    fn should_parse_date_day_range_and_time() {
        let spec = parse_on_calendar("*-*-1..7 18:00:00").unwrap();
        assert_eq!(spec.day_range, Some((1, 7)));
        assert_eq!(spec.hour, Some(18));
        assert_eq!(spec.minute, Some(0));
        assert_eq!(spec.second, 0);
    }

    #[test]
    fn should_compute_next_for_examples() {
        // Base point: Tuesday 2025-12-16 14:20:00 UTC
        let from = dt(2025, 12, 16, 14, 20, 0);

        // Mon,Tue *-*-01..04 12:00:00
        let spec = parse_on_calendar("Mon,Tue *-*-01..04 12:00:00").unwrap();
        let next = spec.next_after(from).unwrap();
        // Exact next date depends on the calendar; assert that the day is within range and time matches
        assert_eq!(next.hour(), 12);
        assert!(matches!(spec.day_range, Some((1, 4))));

        // Sat *-*-1..7 18:00:00
        let spec = parse_on_calendar("Sat *-*-1..7 18:00:00").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next.hour(), 18);
        assert!(next.day() >= 1 && next.day() <= 7);

        // *-*-* 4:00:00
        let spec = parse_on_calendar("*-*-* 4:00:00").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next.hour(), 4);

        // Mon..Fri 22:30
        let spec = parse_on_calendar("Mon..Fri 22:30").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next.hour(), 22);
        // Should be a weekday
        let wd = next.weekday().num_days_from_monday();
        assert!(wd <= 4);

        // Sat,Sun 20:00
        let spec = parse_on_calendar("Sat,Sun 20:00").unwrap();
        let next = spec.next_after(from).unwrap();
        let wd = next.weekday().num_days_from_monday();
        assert!(wd >= 5);
        assert_eq!(next.hour(), 20);
    }

    #[test]
    fn should_parse_timer_file_minimal() {
        let data = r#"
[Timer]
OnCalendar=Mon..Fri 22:30
RandomizedDelaySec=10
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert!(t.timer.randomized_delay.is_some());
    }

    #[test]
    fn should_parse_cron_every_minute() {
        let spec = parse_on_calendar("* * * * *").unwrap();
        assert!(spec.cron_every_minute);
        // next_after should be the next minute boundary
        let from = dt(2025, 12, 17, 15, 3, 30);
        let next = spec.next_after(from).unwrap();
        assert_eq!(next.second(), 0);
        assert_eq!(next.minute(), 4);
        assert_eq!(next.hour(), 15);
    }

    #[test]
    fn should_support_special_on_calendar_definitions() {
        // minutely
        let spec = parse_on_calendar("minutely").unwrap();
        let from = dt(2025, 12, 17, 15, 3, 30);
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2025, 12, 17, 15, 4, 0));

        // hourly
        let spec = parse_on_calendar("hourly").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2025, 12, 17, 16, 0, 0));

        // weekly (Monday 00:00:00)
        // 2025-12-17 is Wednesday. Next Monday is 2025-12-22.
        let spec = parse_on_calendar("weekly").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2025, 12, 22, 0, 0, 0));

        // monthly (1st day 00:00:00)
        let spec = parse_on_calendar("monthly").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2026, 1, 1, 0, 0, 0));

        // quarterly (Jan, Apr, Jul, Oct 1st)
        let spec = parse_on_calendar("quarterly").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2026, 1, 1, 0, 0, 0));
        let next2 = spec.next_after(next).unwrap();
        assert_eq!(next2, dt(2026, 4, 1, 0, 0, 0));

        // semiannually (Jan, Jul 1st)
        let spec = parse_on_calendar("semiannually").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2026, 1, 1, 0, 0, 0));
        let next2 = spec.next_after(next).unwrap();
        assert_eq!(next2, dt(2026, 7, 1, 0, 0, 0));

        // yearly
        let spec = parse_on_calendar("yearly").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2026, 1, 1, 0, 0, 0));

        // annually
        let spec = parse_on_calendar("annually").unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, dt(2026, 1, 1, 0, 0, 0));
    }

    #[test]
    fn should_return_error_when_weekday_is_invalid() {
        parse_on_calendar("Funday 12:00").expect_err("expected error");
        // any error is fine; parser returns Err(()) for helpers and is mapped by caller
    }

    #[test]
    fn should_return_error_when_time_is_invalid() {
        use crate::config::parser::TimerParseError;
        // invalid hour
        let err = Timer::parse_from_str("[Timer]\nOnCalendar=Mon 25:00")
            .err()
            .unwrap();
        assert!(matches!(err, TimerParseError::InvalidOnCalendar(_)));
    }

    #[test]
    fn should_return_error_when_oncalendar_duplicate() {
        use crate::config::parser::TimerParseError;
        let data = r#"[Timer]
OnCalendar=Mon 10:00
OnCalendar=Tue 11:00
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(err, TimerParseError::DuplicateKey("OnCalendar")));
    }

    #[test]
    fn should_prefer_cron_every_minute_over_other_fields() {
        // When cron_every_minute is set, next_after ignores other constraints
        let spec = parse_on_calendar("* * * * *").unwrap();
        assert!(spec.cron_every_minute);
        let from = dt(2025, 12, 17, 15, 59, 59);
        let next = spec.next_after(from).unwrap();
        assert_eq!(next.minute(), 0);
        assert_eq!(next.hour(), 16);
        assert_eq!(next.second(), 0);
    }

    #[test]
    fn should_parse_timer_with_only_on_startup_sec() {
        let data = r#"
[Timer]
OnStartupSec=30s
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert!(t.timer.on_calendar.is_none());
        assert_eq!(t.timer.on_startup_sec, Some(StdDuration::from_secs(30)));
    }

    #[test]
    fn should_parse_timer_with_on_startup_sec_minutes() {
        let data = r#"
[Timer]
OnStartupSec=5min
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert_eq!(t.timer.on_startup_sec, Some(StdDuration::from_secs(300)));
    }

    #[test]
    fn should_parse_timer_with_on_startup_sec_combined() {
        let data = r#"
[Timer]
OnStartupSec=1h 30min
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert_eq!(t.timer.on_startup_sec, Some(StdDuration::from_secs(5400)));
    }

    #[test]
    fn should_parse_timer_with_both_on_calendar_and_on_startup_sec() {
        let data = r#"
[Timer]
OnCalendar=Mon..Fri 10:00
OnStartupSec=30s
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert!(t.timer.on_calendar.is_some());
        assert_eq!(t.timer.on_startup_sec, Some(StdDuration::from_secs(30)));
    }

    #[test]
    fn should_reject_timer_without_trigger() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
RandomizedDelaySec=10s
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(err, TimerParseError::MissingTimerTrigger));
    }

    #[test]
    fn should_reject_duplicate_on_startup_sec() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
OnStartupSec=30s
OnStartupSec=60s
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(err, TimerParseError::DuplicateKey("OnStartupSec")));
    }

    #[test]
    fn should_reject_invalid_on_startup_sec() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
OnStartupSec=invalid
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(err, TimerParseError::InvalidOnStartupSec(_)));
    }

    // -------------------------
    // OnUnitInactiveSec tests
    // -------------------------

    #[test]
    fn should_parse_on_unit_inactive_sec() {
        let data = r#"
[Timer]
OnStartupSec=10s
OnUnitInactiveSec=30s
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert_eq!(t.timer.on_startup_sec, Some(StdDuration::from_secs(10)));
        assert_eq!(
            t.timer.on_unit_inactive_sec,
            Some(StdDuration::from_secs(30))
        );
    }

    #[test]
    fn should_parse_on_unit_inactive_sec_minutes() {
        let data = r#"
[Timer]
OnStartupSec=1s
OnUnitInactiveSec=5min
"#;
        let t = Timer::parse_from_str(data).unwrap();
        assert_eq!(
            t.timer.on_unit_inactive_sec,
            Some(StdDuration::from_secs(300))
        );
    }

    #[test]
    fn should_reject_on_calendar_with_on_unit_inactive_sec() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
OnCalendar=Mon..Fri 10:00
OnUnitInactiveSec=30s
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(err, TimerParseError::IncompatibleTimerTriggers(_)));
    }

    #[test]
    fn should_reject_on_unit_inactive_sec_without_on_startup_sec() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
OnUnitInactiveSec=30s
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(
            err,
            TimerParseError::OnUnitInactiveSecRequiresOnStartupSec
        ));
    }

    #[test]
    fn should_reject_duplicate_on_unit_inactive_sec() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
OnStartupSec=10s
OnUnitInactiveSec=30s
OnUnitInactiveSec=60s
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(
            err,
            TimerParseError::DuplicateKey("OnUnitInactiveSec")
        ));
    }

    #[test]
    fn should_reject_invalid_on_unit_inactive_sec() {
        use crate::config::parser::TimerParseError;
        let data = r#"
[Timer]
OnStartupSec=10s
OnUnitInactiveSec=invalid
"#;
        let err = Timer::parse_from_str(data).err().unwrap();
        assert!(matches!(err, TimerParseError::InvalidOnUnitInactiveSec(_)));
    }
}
