use chrono::{DateTime, Utc};
use std::time::Duration;

/// Safely returns a non-negative duration between two timestamps.
pub fn as_non_negative_duration(from: DateTime<Utc>, to: DateTime<Utc>) -> Duration {
    if to >= from {
        (to - from)
            .to_std()
            .unwrap_or_else(|_| Duration::from_secs(0))
    } else {
        Duration::from_secs(0)
    }
}

/// How long the service has been in the current state.
pub fn compute_in_state_for(last_change_at: DateTime<Utc>, now: DateTime<Utc>) -> Duration {
    as_non_negative_duration(last_change_at, now)
}

/// Uptime if the service is in Running state and the `running_since` timestamp is known.
pub fn compute_uptime(
    state_is_running: bool,
    running_since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Duration> {
    if state_is_running {
        running_since.map(|rs| as_non_negative_duration(rs, now))
    } else {
        None
    }
}

/// Downtime if the service is not Running and the `down_since` timestamp is known.
pub fn compute_downtime(
    state_is_running: bool,
    down_since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Duration> {
    if !state_is_running {
        down_since.map(|ds| as_non_negative_duration(ds, now))
    } else {
        None
    }
}

/// How much time until the restart should happen if it is scheduled in the future.
pub fn compute_next_restart_in(
    next_restart_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Duration> {
    match next_restart_at {
        Some(at) if at > now => Some(as_non_negative_duration(now, at)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn should_return_zero_when_now_before_from() {
        let a = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 1).unwrap();
        let b = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        assert_eq!(as_non_negative_duration(a, b), Duration::from_secs(0));
    }

    #[test]
    fn compute_in_state_and_uptime_downtime() {
        let t0 = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 5).unwrap();
        assert_eq!(compute_in_state_for(t0, t1), Duration::from_secs(5));

        // uptime when running
        assert_eq!(
            compute_uptime(true, Some(t0), t1),
            Some(Duration::from_secs(5))
        );
        // no uptime when not running
        assert_eq!(compute_uptime(false, Some(t0), t1), None);
        // downtime when not running
        assert_eq!(
            compute_downtime(false, Some(t0), t1),
            Some(Duration::from_secs(5))
        );
        // no downtime when running
        assert_eq!(compute_downtime(true, Some(t0), t1), None);
    }

    #[test]
    fn compute_next_restart_only_future() {
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        let past = Utc.with_ymd_and_hms(2023, 12, 31, 23, 59, 59).unwrap();
        let future = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 10).unwrap();
        assert_eq!(compute_next_restart_in(Some(past), now), None);
        assert_eq!(
            compute_next_restart_in(Some(future), now),
            Some(Duration::from_secs(10))
        );
        assert_eq!(compute_next_restart_in(None, now), None);
    }
}
