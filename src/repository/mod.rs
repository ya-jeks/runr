//! Repository layer: stores service/timer data and computes schedules.
//! Contains shared types/traits and pure functions that do not depend on I/O.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

use crate::config::cgroup::Cgroup;
use crate::config::service::Service;
use crate::config::timer::Timer;

/// Identifier of a service/timer (usually a file name without extension).
pub type UnitName = String;

/// Start promise: at moment `when` a `Start(service_name)` must be sent to Supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceStartPromise {
    pub service_name: UnitName,
    pub when: DateTime<Utc>,
    pub source_timer: UnitName,
}

/// A unit file that could not be loaded during the last `refresh()`.
///
/// Reported instead of silently skipping the file: a typo in a unit file must be
/// visible to the operator (`runr list-units`, `runr daemon-reload`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitLoadError {
    /// Unit name (file name without extension).
    pub name: UnitName,
    /// `service`, `timer` or `cgroup`.
    pub kind: &'static str,
    /// The file the error refers to.
    pub path: PathBuf,
    /// Human-readable reason.
    pub error: String,
    /// The unit was loaded before and its last valid configuration stays in effect.
    pub previous_kept: bool,
}

/// Timer runtime state (runtime flag, not a part of config).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, Serialize, Deserialize)]
#[strum(serialize_all = "PascalCase")]
#[serde(rename_all = "PascalCase")]
pub enum TimerRuntimeState {
    Stopped,
    Started,
}

/// Timer status snapshot (config + runtime state + computed next).
#[derive(Debug, Clone)]
pub struct TimerStatus {
    pub name: UnitName,
    pub state: TimerRuntimeState,
    pub next_run: Option<DateTime<Utc>>,
    pub last_run: Option<DateTime<Utc>>,
    /// Service that will be started by this timer (usually `name + ".service"`).
    pub target_service: UnitName,
}

/// What became of one firing of a timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
pub enum TimerRunOutcome {
    /// The target service was started.
    Started,
    /// Nothing was started: the target service was still running from its
    /// previous start.
    Skipped,
    /// The target service could not be started.
    Failed,
}

/// Record of a single timer run.
///
/// It tells what became of the *start* of the service, not how the service
/// ended: look at the state of the service for that.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerRunRecord {
    pub timer_name: UnitName,
    pub service_name: UnitName,
    pub fired_at: DateTime<Utc>,
    /// No error occurred: the service was started, or the start was skipped
    /// because it was still running.
    pub success: bool,
    /// Error message if service start failed.
    pub error: Option<String>,
    /// What became of this firing. Missing in records of older versions, where
    /// a skipped start was recorded as a successful one.
    #[serde(default)]
    pub outcome: Option<TimerRunOutcome>,
}

impl TimerRunRecord {
    /// What became of the firing, also for a record of an older version.
    pub fn outcome(&self) -> TimerRunOutcome {
        self.outcome.unwrap_or(if self.success {
            TimerRunOutcome::Started
        } else {
            TimerRunOutcome::Failed
        })
    }
}

/// Minimal in-memory data model convenient for repository implementations.
#[derive(Debug, Default, Clone)]
pub struct UnitSnapshot {
    pub services: BTreeMap<UnitName, Service>,
    pub timers: BTreeMap<UnitName, Timer>,
    pub timer_state: BTreeMap<UnitName, TimerRuntimeState>,
    pub timer_target: BTreeMap<UnitName, UnitName>,
    /// Global cgroup configurations loaded from `*.cgroup` files.
    ///
    /// Key is the filename stem (without extension). Cgroup files are treated as
    /// global (not bound to specific unit names).
    pub cgroups: BTreeMap<UnitName, Cgroup>,
    /// When cgroups were last applied.
    pub cgroups_applied_at: BTreeMap<UnitName, DateTime<Utc>>,
    /// When the target service last became inactive (Stopped or Exited).
    /// Used for OnUnitInactiveSec timer trigger.
    pub service_inactive_since: BTreeMap<UnitName, DateTime<Utc>>,
    /// Whether OnStartupSec has already fired for each timer.
    /// This flag is preserved across daemon-reload.
    pub timer_startup_fired: BTreeMap<UnitName, bool>,
}

/// Repository trait: source of truth for `.service`/`.timer` + timers' runtime state.
#[async_trait::async_trait]
pub trait UnitRepository: Send + Sync {
    /// Rescan underlying source and refresh in-memory snapshot (idempotent).
    async fn refresh(&self) -> Result<()>;

    // -------------------------
    // Services
    // -------------------------

    async fn list_services(&self) -> Result<Vec<UnitName>>;
    async fn get_service(&self, name: &str) -> Result<Option<Service>>;

    // -------------------------
    // Timers
    // -------------------------

    async fn list_timers(&self) -> Result<Vec<UnitName>>;
    async fn get_timer(&self, name: &str) -> Result<Option<Timer>>;
    async fn get_unit_config(&self, name: &str) -> Result<Option<String>>;

    /// Which service unit will be started by the given timer.
    async fn timer_target_service(&self, timer_name: &str) -> Result<Option<UnitName>>;

    // -------------------------
    // Runtime state for timers
    // -------------------------

    async fn timer_state(&self, timer_name: &str) -> Result<Option<TimerRuntimeState>>;
    async fn start_timer(&self, timer_name: &str) -> Result<()>;
    async fn stop_timer(&self, timer_name: &str) -> Result<()>;

    // -------------------------
    // Scheduling (promise generation)
    // -------------------------

    /// Compute the next timer run relative to `now`.
    async fn next_timer_run(
        &self,
        timer_name: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>>;

    /// Generate start promises for all STARTED timers.
    async fn promises(&self, now: DateTime<Utc>) -> Result<Vec<ServiceStartPromise>>;

    /// Snapshot of timer statuses (for diagnostics).
    async fn list_timer_statuses(&self, now: DateTime<Utc>) -> Result<Vec<TimerStatus>>;

    // -------------------------
    // Cgroups
    // -------------------------

    /// List global cgroup configurations loaded from repository.
    async fn list_cgroups(&self) -> Result<Vec<(UnitName, Cgroup)>>;

    /// Update the timestamp when a cgroup was applied.
    async fn set_cgroup_applied_at(&self, _name: &str, _at: DateTime<Utc>) -> Result<()> {
        Ok(())
    }

    /// Get the timestamp when a cgroup was last applied.
    async fn get_cgroup_applied_at(&self, _name: &str) -> Result<Option<DateTime<Utc>>> {
        Ok(None)
    }

    // -------------------------
    // OnUnitInactiveSec support
    // -------------------------

    /// Get the timestamp when a service last became inactive (Stopped or Exited).
    async fn get_service_inactive_since(
        &self,
        _service_name: &str,
    ) -> Result<Option<DateTime<Utc>>> {
        Ok(None)
    }

    /// Update the timestamp when a service becomes inactive.
    async fn set_service_inactive_since(
        &self,
        _service_name: &str,
        _at: DateTime<Utc>,
    ) -> Result<()> {
        Ok(())
    }

    /// Clear the service_inactive_since timestamp (when service starts running).
    async fn clear_service_inactive_since(&self, _service_name: &str) -> Result<()> {
        Ok(())
    }

    /// Check if OnStartupSec has already fired for a timer.
    async fn get_timer_startup_fired(&self, _timer_name: &str) -> Result<bool> {
        Ok(false)
    }

    /// Mark OnStartupSec as fired for a timer.
    async fn set_timer_startup_fired(&self, _timer_name: &str, _fired: bool) -> Result<()> {
        Ok(())
    }

    // -------------------------
    // Timer History
    // -------------------------

    /// Record a timer firing event.
    async fn record_timer_run(&self, _record: TimerRunRecord) -> Result<()> {
        Ok(())
    }

    /// Get history of timer runs.
    async fn get_timer_history(&self, _timer_name: &str) -> Result<Vec<TimerRunRecord>> {
        Ok(vec![])
    }

    /// Unit files that could not be loaded by the last `refresh()`.
    ///
    /// For a unit that had been loaded before, the last valid configuration stays
    /// in effect (`UnitLoadError::previous_kept`).
    async fn load_errors(&self) -> Result<Vec<UnitLoadError>> {
        Ok(Vec::new())
    }

    /// Set the Autostart field for a unit file on disk.
    /// `unit_name` must include the extension (e.g., "myapp.service").
    async fn set_unit_autostart(&self, _unit_name: &str, _enabled: bool) -> Result<()> {
        Err(anyhow!("set_unit_autostart not supported"))
    }
}

/// Randomness source for jitter. Allows RNG injection for tests.
pub trait RandomSource: Send + Sync {
    /// Return a uniformly distributed duration within half-open range [0, max) with nanosecond precision.
    fn gen_range_duration(&self, max: Duration) -> Result<Duration>;
}

/// RNG source implementation based on `rand`.
pub struct RealRandomSource;

impl RandomSource for RealRandomSource {
    fn gen_range_duration(&self, max: Duration) -> Result<Duration> {
        // Half-open [0, max). If max == 0, return 0.
        if max.is_zero() {
            return Ok(Duration::from_nanos(0));
        }

        // Convert to total nanoseconds carefully, without i128/u128 overflows.
        let nanos_total: u128 = (max.as_secs() as u128)
            .checked_mul(1_000_000_000u128)
            .and_then(|v| v.checked_add(max.subsec_nanos() as u128))
            .ok_or_else(|| anyhow!("duration overflow when computing total nanoseconds"))?;

        // Sample r in [0, nanos_total). Then convert back to Duration.
        let mut rng = rand::thread_rng();
        use rand::Rng;
        let r: u128 = rng.gen_range(0..nanos_total);
        // r is < 2^128, but Duration::from_nanos takes u64 — split into secs+nanos manually.
        let secs = (r / 1_000_000_000u128) as u64;
        let sub = (r % 1_000_000_000u128) as u32;
        Ok(Duration::new(secs, sub))
    }
}

/// Pure function: compute jitter in half-open [0, max) with ns precision using provided RNG.
pub fn jitter_duration<R: RandomSource + ?Sized>(max: Duration, rng: &R) -> Result<Duration> {
    rng.gen_range_duration(max)
}

/// Apply randomized delay (half-open [0, d)) to a base time.
pub fn apply_randomized_jitter<R: RandomSource + ?Sized>(
    base: DateTime<Utc>,
    randomized_delay: Option<Duration>,
    rng: &R,
) -> Result<DateTime<Utc>> {
    match randomized_delay {
        None => Ok(base),
        Some(max) => {
            let j = jitter_duration(max, rng)?;
            let add = chrono::Duration::from_std(j)
                .map_err(|_| anyhow!("chrono duration conversion failed"))?;
            Ok(base + add)
        }
    }
}

/// Compute base `next_run` for a timer from `OnCalendar` and/or `OnStartupSec` (WITHOUT randomized delay).
///
/// Note: randomized delay is applied only during promise generation
/// (`UnitRepository::promises(now)`) to keep `next_run` statuses deterministic.
///
/// For `OnStartupSec`, the `process_started_at` parameter is required to compute the trigger time.
/// If not provided, only `OnCalendar` will be considered.
pub fn compute_next_run(timer: &Timer, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    timer
        .timer
        .on_calendar
        .as_ref()
        .and_then(|cal| cal.next_after(now))
}

/// Compute base `next_run` considering both `OnCalendar` and `OnStartupSec`.
/// Returns the earliest trigger time from either source.
pub fn compute_next_run_with_startup(
    timer: &Timer,
    now: DateTime<Utc>,
    process_started_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let mut candidates: Vec<DateTime<Utc>> = Vec::new();

    // OnCalendar trigger
    if let Some(ref calendar) = timer.timer.on_calendar
        && let Some(next) = calendar.next_after(now)
    {
        candidates.push(next);
    }

    // OnStartupSec trigger (fires once after process_started_at + delay)
    if let Some(startup_delay) = timer.timer.on_startup_sec
        && let Ok(chrono_delay) = chrono::Duration::from_std(startup_delay)
    {
        let startup_trigger = process_started_at + chrono_delay;
        // Only include if the trigger time is in the future
        if startup_trigger > now {
            candidates.push(startup_trigger);
        }
    }

    // Return the earliest trigger time
    candidates.into_iter().min()
}

/// Compute base `next_run` considering `OnCalendar`, `OnStartupSec`, and `OnUnitInactiveSec`.
///
/// - `OnCalendar`: calendar-based trigger (incompatible with OnUnitInactiveSec - validated at parse time)
/// - `OnStartupSec`: fires once after process start (tracked by `on_startup_sec_fired`)
/// - `OnUnitInactiveSec`: fires after target service becomes inactive (Stopped or Exited),
///   only after OnStartupSec has fired. Triggers repeatedly after each service stop.
///
/// Returns the earliest trigger time from available sources.
pub fn compute_next_run_with_startup_and_inactive(
    timer: &Timer,
    now: DateTime<Utc>,
    process_started_at: DateTime<Utc>,
    service_inactive_since: Option<DateTime<Utc>>,
    on_startup_sec_fired: bool,
) -> Option<DateTime<Utc>> {
    let mut candidates: Vec<DateTime<Utc>> = Vec::new();

    // OnCalendar trigger (incompatible with OnUnitInactiveSec - checked at parse time)
    if let Some(ref calendar) = timer.timer.on_calendar
        && let Some(next) = calendar.next_after(now)
    {
        candidates.push(next);
    }

    // OnStartupSec trigger (fires once)
    // If not yet fired, schedule for startup_trigger time or immediately if time has passed
    if !on_startup_sec_fired
        && let Some(startup_delay) = timer.timer.on_startup_sec
        && let Ok(chrono_delay) = chrono::Duration::from_std(startup_delay)
    {
        let startup_trigger = process_started_at + chrono_delay;
        if startup_trigger > now {
            candidates.push(startup_trigger);
        } else {
            // Time has passed but not fired yet - fire immediately
            candidates.push(now);
        }
    }

    // OnUnitInactiveSec trigger (fires after service stops, only if OnStartupSec already fired)
    // Triggers repeatedly after each service stop
    if on_startup_sec_fired
        && let Some(inactive_delay) = timer.timer.on_unit_inactive_sec
        && let Some(inactive_since) = service_inactive_since
        && let Ok(chrono_delay) = chrono::Duration::from_std(inactive_delay)
    {
        let inactive_trigger = inactive_since + chrono_delay;
        // Always include the trigger - if it's in the past, it will fire immediately
        candidates.push(inactive_trigger);
    }

    candidates.into_iter().min()
}

/// Strategy to compute `next_run` — allows logic injection (useful for tests/mocks).
#[async_trait::async_trait]
pub trait NextRunCalculator: Send + Sync {
    async fn compute(
        &self,
        timer: &Timer,
        now: DateTime<Utc>,
        process_started_at: DateTime<Utc>,
    ) -> Option<DateTime<Utc>>;

    /// Extended compute with OnUnitInactiveSec support.
    /// Default implementation falls back to basic compute for backward compatibility.
    async fn compute_with_inactive(
        &self,
        timer: &Timer,
        now: DateTime<Utc>,
        process_started_at: DateTime<Utc>,
        _service_inactive_since: Option<DateTime<Utc>>,
        _on_startup_sec_fired: bool,
    ) -> Option<DateTime<Utc>> {
        // Default: ignore inactive state, use basic compute
        self.compute(timer, now, process_started_at).await
    }
}

/// Default calculator: returns BASE time from calendar, OnStartupSec, and OnUnitInactiveSec (no randomized delay).
/// Randomized delay is applied in repository `promises(now)` implementations.
pub struct DefaultNextRunCalculator;

#[async_trait::async_trait]
impl NextRunCalculator for DefaultNextRunCalculator {
    async fn compute(
        &self,
        timer: &Timer,
        now: DateTime<Utc>,
        process_started_at: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        compute_next_run_with_startup(timer, now, process_started_at)
    }

    async fn compute_with_inactive(
        &self,
        timer: &Timer,
        now: DateTime<Utc>,
        process_started_at: DateTime<Utc>,
        service_inactive_since: Option<DateTime<Utc>>,
        on_startup_sec_fired: bool,
    ) -> Option<DateTime<Utc>> {
        compute_next_run_with_startup_and_inactive(
            timer,
            now,
            process_started_at,
            service_inactive_since,
            on_startup_sec_fired,
        )
    }
}

pub mod background_store;
pub mod common;
pub mod fs;
pub mod in_memory;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::timer::{CalendarSpec, Timer, TimerSection};
    use chrono::{TimeZone, Utc};

    struct FixedRng(Duration);
    impl RandomSource for FixedRng {
        fn gen_range_duration(&self, max: Duration) -> Result<Duration> {
            // Return min(self.0, max.saturating_sub(1ns)) for half-open interval; if max==0 -> 0
            if max.is_zero() {
                return Ok(Duration::from_nanos(0));
            }
            let cap = max
                .checked_sub(Duration::from_nanos(1))
                .unwrap_or(Duration::from_nanos(0));
            let want = if self.0 > cap { cap } else { self.0 };
            Ok(want)
        }
    }

    #[test]
    fn should_apply_randomized_jitter_none() -> Result<()> {
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let later = apply_randomized_jitter(now, None, &FixedRng(Duration::from_secs(5)))?;
        assert_eq!(later, now);
        Ok(())
    }

    #[test]
    fn should_apply_randomized_jitter_half_open() -> Result<()> {
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let rng = FixedRng(Duration::from_nanos(123));
        let max = Duration::from_nanos(124);
        let later = apply_randomized_jitter(now, Some(max), &rng)?;
        assert_eq!(later, now + chrono::Duration::nanoseconds(123));
        Ok(())
    }

    #[test]
    fn should_compute_next_run_basic() {
        // Simple spec: every day at 10:00 UTC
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
        let timer = Timer {
            timer: TimerSection {
                on_calendar: Some(spec),
                on_startup_sec: None,
                on_unit_inactive_sec: None,
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap();
        let next = compute_next_run(&timer, now).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap());
    }

    // -------------------------
    // compute_next_run_with_startup tests
    // -------------------------

    #[test]
    fn should_compute_next_run_with_only_on_startup_sec() {
        // Timer with only OnStartupSec=30s
        let timer = Timer {
            timer: TimerSection {
                on_calendar: None,
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: None,
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 10).unwrap(); // 10 seconds after start

        let next = compute_next_run_with_startup(&timer, now, process_started_at).unwrap();
        // Should trigger at process_started_at + 30s = 10:00:30
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 30).unwrap());
    }

    #[test]
    fn should_return_none_when_on_startup_sec_already_passed() {
        // Timer with OnStartupSec=30s, but we're already past that time
        let timer = Timer {
            timer: TimerSection {
                on_calendar: None,
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: None,
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 1, 0).unwrap(); // 60 seconds after start

        let next = compute_next_run_with_startup(&timer, now, process_started_at);
        // OnStartupSec already passed, no OnCalendar, so None
        assert!(next.is_none());
    }

    #[test]
    fn should_compute_next_run_with_both_triggers_startup_first() {
        // Timer with both OnCalendar and OnStartupSec, startup fires first
        let spec = CalendarSpec {
            weekdays: None,
            day_range: None,
            hour: Some(11),
            minute: Some(0),
            minute_interval: None,
            second: 0,
            second_interval: None,
            months: None,
            cron_every_minute: false,
        };
        let timer = Timer {
            timer: TimerSection {
                on_calendar: Some(spec),
                on_startup_sec: Some(Duration::from_secs(60)), // 1 minute
                on_unit_inactive_sec: None,
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 30).unwrap(); // 30 seconds after start

        let next = compute_next_run_with_startup(&timer, now, process_started_at).unwrap();
        // OnStartupSec triggers at 10:01:00, OnCalendar at 11:00:00
        // Should return the earlier one: 10:01:00
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 1, 0).unwrap());
    }

    #[test]
    fn should_compute_next_run_with_both_triggers_calendar_first() {
        // Timer with both OnCalendar and OnStartupSec, calendar fires first
        let spec = CalendarSpec {
            weekdays: None,
            day_range: None,
            hour: Some(10),
            minute: Some(5),
            minute_interval: None,
            second: 0,
            second_interval: None,
            months: None,
            cron_every_minute: false,
        };
        let timer = Timer {
            timer: TimerSection {
                on_calendar: Some(spec),
                on_startup_sec: Some(Duration::from_secs(3600)), // 1 hour
                on_unit_inactive_sec: None,
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 30).unwrap();

        let next = compute_next_run_with_startup(&timer, now, process_started_at).unwrap();
        // OnStartupSec triggers at 11:00:00, OnCalendar at 10:05:00
        // Should return the earlier one: 10:05:00
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 5, 0).unwrap());
    }

    #[test]
    fn should_fallback_to_calendar_when_startup_passed() {
        // Timer with both, but OnStartupSec already passed
        let spec = CalendarSpec {
            weekdays: None,
            day_range: None,
            hour: Some(12),
            minute: Some(0),
            minute_interval: None,
            second: 0,
            second_interval: None,
            months: None,
            cron_every_minute: false,
        };
        let timer = Timer {
            timer: TimerSection {
                on_calendar: Some(spec),
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: None,
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 11, 0, 0).unwrap(); // 1 hour after start

        let next = compute_next_run_with_startup(&timer, now, process_started_at).unwrap();
        // OnStartupSec already passed, should use OnCalendar: 12:00:00
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 12, 0, 0).unwrap());
    }

    // -------------------------
    // compute_next_run_with_startup_and_inactive tests
    // -------------------------

    #[test]
    fn should_return_startup_sec_when_not_fired() {
        // Timer with OnStartupSec + OnUnitInactiveSec, startup not yet fired
        let timer = Timer {
            timer: TimerSection {
                on_calendar: None,
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: Some(Duration::from_secs(60)),
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 10).unwrap();
        let service_inactive_since = Some(Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap());

        let next = compute_next_run_with_startup_and_inactive(
            &timer,
            now,
            process_started_at,
            service_inactive_since,
            false, // on_startup_sec_fired = false
        )
        .unwrap();

        // Should return OnStartupSec time (10:00:30), not OnUnitInactiveSec
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 30).unwrap());
    }

    #[test]
    fn should_return_inactive_sec_when_startup_fired() {
        // Timer with OnStartupSec + OnUnitInactiveSec, startup already fired
        let timer = Timer {
            timer: TimerSection {
                on_calendar: None,
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: Some(Duration::from_secs(60)),
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 1, 0).unwrap();
        let service_inactive_since = Some(Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 45).unwrap());

        let next = compute_next_run_with_startup_and_inactive(
            &timer,
            now,
            process_started_at,
            service_inactive_since,
            true, // on_startup_sec_fired = true
        )
        .unwrap();

        // Should return OnUnitInactiveSec time (10:00:45 + 60s = 10:01:45)
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 1, 45).unwrap());
    }

    #[test]
    fn should_return_none_when_startup_fired_but_no_inactive_since() {
        // Timer with OnStartupSec + OnUnitInactiveSec, startup fired but service never stopped
        let timer = Timer {
            timer: TimerSection {
                on_calendar: None,
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: Some(Duration::from_secs(60)),
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 1, 0).unwrap();

        let next = compute_next_run_with_startup_and_inactive(
            &timer,
            now,
            process_started_at,
            None, // service never stopped
            true, // on_startup_sec_fired = true
        );

        // No inactive_since, so None
        assert!(next.is_none());
    }

    #[test]
    fn should_return_past_trigger_when_inactive_trigger_already_passed() {
        // Timer with OnUnitInactiveSec, trigger time already passed - should return it for immediate firing
        let timer = Timer {
            timer: TimerSection {
                on_calendar: None,
                on_startup_sec: Some(Duration::from_secs(30)),
                on_unit_inactive_sec: Some(Duration::from_secs(60)),
                randomized_delay: None,
                unit: None,
                autostart: None,
            },
        };
        let process_started_at = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 10, 5, 0).unwrap();
        let service_inactive_since = Some(Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap());

        let next = compute_next_run_with_startup_and_inactive(
            &timer,
            now,
            process_started_at,
            service_inactive_since,
            true, // on_startup_sec_fired = true
        );

        // inactive_since + 60s = 10:01:00, even though now is 10:05:00,
        // the past trigger is returned so it fires immediately
        assert_eq!(
            next,
            Some(Utc.with_ymd_and_hms(2024, 1, 1, 10, 1, 0).unwrap())
        );
    }
}
