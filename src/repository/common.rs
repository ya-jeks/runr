//! Common utility functions for repository implementations.
//!
//! Provides shared logic that is reused across different repository implementations
//! (FsUnitRepository, InMemoryUnitRepository, etc.) to avoid code duplication.

use anyhow::Result;
use chrono::{DateTime, Utc};

use super::{
    NextRunCalculator, RandomSource, ServiceStartPromise, TimerRuntimeState, UnitName,
    UnitSnapshot, apply_randomized_jitter,
};

/// Resolve target service name for a timer with fallback logic.
///
/// Rules:
/// 1. If `timer_target` map contains explicit target → use it
/// 2. If timer exists but no explicit target → use timer name itself
/// 3. Otherwise → None
pub fn resolve_timer_target(snapshot: &UnitSnapshot, timer_name: &str) -> Option<UnitName> {
    if let Some(target) = snapshot.timer_target.get(timer_name) {
        return Some(target.clone());
    }
    if snapshot.timers.contains_key(timer_name) {
        return Some(timer_name.to_string());
    }
    None
}

/// Generate service start promises from all STARTED timers in snapshot.
///
/// For each started timer:
/// - Compute base next_run via calculator (considering OnCalendar, OnStartupSec, and OnUnitInactiveSec)
/// - Apply randomized jitter (half-open interval [0, randomized_delay))
/// - Create promise with target service name and final `when` timestamp
///
/// Returns promises sorted by `when` for consumer convenience.
pub async fn generate_promises<R: RandomSource + ?Sized>(
    snapshot: &UnitSnapshot,
    now: DateTime<Utc>,
    process_started_at: DateTime<Utc>,
    calc: &dyn NextRunCalculator,
    rng: &R,
) -> Result<Vec<ServiceStartPromise>> {
    let mut promises = Vec::new();

    for (name, timer) in &snapshot.timers {
        // Skip if timer is not started
        if snapshot.timer_state.get(name) != Some(&TimerRuntimeState::Started) {
            continue;
        }

        // Resolve target service first (needed for service_inactive_since lookup)
        let Some(service_name) = resolve_timer_target(snapshot, name) else {
            continue;
        };

        // Get service_inactive_since for target service (for OnUnitInactiveSec)
        let service_inactive_since = snapshot.service_inactive_since.get(&service_name).copied();

        // Get on_startup_sec_fired flag for this timer
        let on_startup_sec_fired = snapshot
            .timer_startup_fired
            .get(name)
            .copied()
            .unwrap_or(false);

        // Compute base next_run using extended calculator with inactive support
        let Some(base) = calc
            .compute_with_inactive(
                timer,
                now,
                process_started_at,
                service_inactive_since,
                on_startup_sec_fired,
            )
            .await
        else {
            continue;
        };

        // Apply randomized delay (jitter) if configured
        let when = match apply_randomized_jitter(base, timer.timer.randomized_delay, rng) {
            Ok(w) => w,
            Err(_) => base, // Fallback to base on error
        };

        promises.push(ServiceStartPromise {
            service_name,
            when,
            source_timer: name.clone(),
        });
    }

    // Sort by when for predictable ordering
    promises.sort_by_key(|p| p.when);
    Ok(promises)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::timer::{CalendarSpec, Timer, TimerSection};
    use crate::repository::{DefaultNextRunCalculator, RealRandomSource};
    use chrono::TimeZone;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn make_snapshot() -> UnitSnapshot {
        let mut timers = BTreeMap::new();
        let spec = CalendarSpec {
            weekdays: None,
            day_range: None,
            hour: Some(10),
            minute: Some(0),
            minute_interval: None,
            second: 0,
            second_interval: None,
            months: None,
            cron_every_minute: false,
        };
        timers.insert(
            "test".to_string(),
            Timer {
                timer: TimerSection {
                    on_calendar: Some(spec),
                    on_startup_sec: None,
                    on_unit_inactive_sec: None,
                    randomized_delay: None,
                    unit: None,
                    autostart: None,
                },
            },
        );

        let mut timer_state = BTreeMap::new();
        timer_state.insert("test".to_string(), TimerRuntimeState::Started);

        UnitSnapshot {
            services: BTreeMap::new(),
            timers,
            timer_state,
            timer_target: BTreeMap::new(),
            cgroups: BTreeMap::new(),
            cgroups_applied_at: BTreeMap::new(),
            service_inactive_since: BTreeMap::new(),
            timer_startup_fired: BTreeMap::new(),
        }
    }

    #[test]
    fn should_resolve_timer_target_from_map() {
        let mut snapshot = UnitSnapshot::default();
        snapshot
            .timer_target
            .insert("t1".to_string(), "svc1".to_string());
        assert_eq!(
            resolve_timer_target(&snapshot, "t1"),
            Some("svc1".to_string())
        );
    }

    #[test]
    fn should_resolve_timer_target_fallback_to_name() {
        let mut snapshot = UnitSnapshot::default();
        snapshot.timers.insert(
            "t1".to_string(),
            Timer {
                timer: TimerSection {
                    on_calendar: Some(CalendarSpec {
                        weekdays: None,
                        day_range: None,
                        hour: Some(10),
                        minute: Some(0),
                        minute_interval: None,
                        second: 0,
                        second_interval: None,
                        months: None,
                        cron_every_minute: false,
                    }),
                    on_startup_sec: None,
                    on_unit_inactive_sec: None,
                    randomized_delay: None,
                    unit: None,
                    autostart: None,
                },
            },
        );
        assert_eq!(
            resolve_timer_target(&snapshot, "t1"),
            Some("t1".to_string())
        );
    }

    #[test]
    fn should_return_none_for_non_existing_timer() {
        let snapshot = UnitSnapshot::default();
        assert_eq!(resolve_timer_target(&snapshot, "nonexistent"), None);
    }

    #[tokio::test]
    async fn should_generate_promises_for_started_timers() {
        let snapshot = make_snapshot();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap();
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 8, 0, 0).unwrap();
        let calc = DefaultNextRunCalculator;
        let rng = RealRandomSource;

        let promises = generate_promises(&snapshot, now, process_started_at, &calc, &rng)
            .await
            .unwrap();
        assert_eq!(promises.len(), 1);
        assert_eq!(promises[0].service_name, "test");
        assert_eq!(promises[0].source_timer, "test");
        assert_eq!(
            promises[0].when,
            Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap()
        );
    }

    #[tokio::test]
    async fn should_skip_stopped_timers() {
        let mut snapshot = make_snapshot();
        snapshot
            .timer_state
            .insert("test".to_string(), TimerRuntimeState::Stopped);

        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap();
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 8, 0, 0).unwrap();
        let calc = DefaultNextRunCalculator;
        let rng = RealRandomSource;

        let promises = generate_promises(&snapshot, now, process_started_at, &calc, &rng)
            .await
            .unwrap();
        assert_eq!(promises.len(), 0);
    }

    #[tokio::test]
    async fn should_apply_randomized_delay() {
        let mut snapshot = make_snapshot();
        // Add 1 hour randomized delay
        if let Some(timer) = snapshot.timers.get_mut("test") {
            timer.timer.randomized_delay = Some(Duration::from_secs(3600));
        }

        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap();
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 8, 0, 0).unwrap();
        let calc = DefaultNextRunCalculator;
        let rng = RealRandomSource;

        let promises = generate_promises(&snapshot, now, process_started_at, &calc, &rng)
            .await
            .unwrap();
        assert_eq!(promises.len(), 1);
        // When should be between 10:00 and 11:00 (base + [0, 1h))
        let base = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let max = Utc.with_ymd_and_hms(2024, 1, 1, 11, 0, 0).unwrap();
        assert!(promises[0].when >= base);
        assert!(promises[0].when < max);
    }
}
