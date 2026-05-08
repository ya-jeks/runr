//! Tests for the unit repository and timer scheduling logic.
//!
//! This test suite verifies the behavior of the in-memory unit repository, including:
//! - Timer promise generation and sorting
//! - Randomized delay application to prevent simultaneous timer execution
//! - State management (Started/Stopped timers)
//! - Next run calculation and scheduling
//! - Proper handling of edge cases (missing timers, None values, etc.)

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use mockall::predicate::*;
use runr::config::service::{RestartPolicy, Service, ServiceSection};
use runr::config::timer::{CalendarSpec, Timer, TimerSection};
use runr::repository::in_memory::InMemoryUnitRepository;
use runr::repository::{NextRunCalculator, TimerRuntimeState, UnitRepository, UnitSnapshot};
use tracing_subscriber::{Registry, layer::SubscriberExt}; // for `.with_filter(...)`

// ---- Helpers ----

fn example_service(name: &str) -> (String, Service) {
    (
        format!("{name}.service"),
        Service {
            service: ServiceSection {
                exec_start: "/bin/true".into(),
                restart: RestartPolicy::Always,
                ..Default::default()
            },
            log: None,
        },
    )
}

fn example_timer(name: &str, randomized: Option<std::time::Duration>) -> (String, Timer) {
    let spec = CalendarSpec {
        weekdays: None,
        day_range: None,
        hour: None,
        minute: None,
        minute_interval: None,
        second_interval: None,
        months: None,
        cron_every_minute: false,
        second: 0,
    };
    (
        name.to_string(),
        Timer {
            timer: TimerSection {
                on_calendar: Some(spec),
                on_startup_sec: None,
                on_unit_inactive_sec: None,
                randomized_delay: randomized,
                unit: None,
                autostart: None,
            },
        },
    )
}

fn snapshot_two_started(
    random1: Option<std::time::Duration>,
    random2: Option<std::time::Duration>,
) -> UnitSnapshot {
    let (s1n, s1) = example_service("alpha");
    let (s2n, s2) = example_service("beta");
    let (t1n, t1) = example_timer("alpha", random1);
    let (t2n, t2) = example_timer("beta", random2);

    let mut services = BTreeMap::new();
    services.insert(s1n.clone(), s1);
    services.insert(s2n.clone(), s2);

    let mut timers = BTreeMap::new();
    timers.insert(t1n.clone(), t1);
    timers.insert(t2n.clone(), t2);

    let mut timer_state = BTreeMap::new();
    timer_state.insert(t1n.clone(), TimerRuntimeState::Started);
    timer_state.insert(t2n.clone(), TimerRuntimeState::Started);

    let mut timer_target = BTreeMap::new();
    timer_target.insert(t1n.clone(), s1n.clone());
    timer_target.insert(t2n.clone(), s2n.clone());

    UnitSnapshot {
        services,
        timers,
        timer_state,
        timer_target,
        cgroups: BTreeMap::new(),
        cgroups_applied_at: BTreeMap::new(),
        service_inactive_since: BTreeMap::new(),
        timer_startup_fired: BTreeMap::new(),
    }
}

// ---- Custom writer to capture tracing output ----

struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut g = self.0.lock().unwrap();
        g.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct MakeBufWriter(Arc<Mutex<Vec<u8>>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for MakeBufWriter {
    type Writer = BufWriter;
    fn make_writer(&'a self) -> Self::Writer {
        BufWriter(self.0.clone())
    }
}

// ---- Mocks ----

mockall::mock! {
    pub Calc {}
    #[async_trait::async_trait]
    impl NextRunCalculator for Calc {
        async fn compute(&self, timer: &Timer, now: DateTime<Utc>, process_started_at: DateTime<Utc>) -> Option<DateTime<Utc>>;
    }
}

#[tokio::test]
async fn should_not_schedule_simultaneously_due_to_randomize() -> anyhow::Result<()> {
    // Different randomized_delay values ensure staggered "when" times
    let snapshot = snapshot_two_started(
        Some(std::time::Duration::from_secs(10)),
        Some(std::time::Duration::from_secs(20)),
    );
    let repo = InMemoryUnitRepository::new(snapshot);
    let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 59, 0).unwrap();
    let ps = repo.promises(now).await?;
    assert_eq!(ps.len(), 2);
    assert_ne!(ps[0].when, ps[1].when, "promises must be staggered in time");
    // Sorted by time in ascending order
    assert!(ps[0].when < ps[1].when);
    Ok(())
}

#[tokio::test]
async fn should_stagger_via_mocked_calculator() -> anyhow::Result<()> {
    // Both timers have identical parameters, but the mock will return different times
    let snapshot = snapshot_two_started(None, None);

    let mut mock = MockCalc::new();
    let t1 = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 5).unwrap();
    let t2 = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 17).unwrap();

    // Calls will be in timer key order ("alpha", then "beta")
    let mut seq = mockall::Sequence::new();
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| Some(t1));
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| Some(t2));

    let repo = InMemoryUnitRepository::new_with_calculator(snapshot, Arc::new(mock));
    let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 59, 0).unwrap();
    let ps = repo.promises(now).await?;
    assert_eq!(ps.len(), 2);
    assert_eq!(ps[0].when, t1);
    assert_eq!(ps[1].when, t2);
    Ok(())
}

#[tokio::test]
async fn should_skip_timer_when_calculator_returns_none() -> anyhow::Result<()> {
    // Two timers, but one doesn't have next_run (None) — it should be skipped
    let snapshot = snapshot_two_started(None, None);

    let mut mock = MockCalc::new();
    let t1 = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 5).unwrap();
    let mut seq = mockall::Sequence::new();
    // First timer returns a time, second returns None
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| Some(t1));
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| None);

    let repo = InMemoryUnitRepository::new_with_calculator(snapshot, Arc::new(mock));
    let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 59, 0).unwrap();
    let ps = repo.promises(now).await?;
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].when, t1);
    Ok(())
}

#[tokio::test]
async fn should_log_warn_on_start_non_existing_timer() -> anyhow::Result<()> {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let make = MakeBufWriter(buf.clone());
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(make)
        .with_target(false)
        .without_time();
    let subscriber = Registry::default().with(layer);
    let _guard = tracing::subscriber::set_default(subscriber);

    let snapshot = UnitSnapshot::default();
    let repo = InMemoryUnitRepository::new(snapshot);
    // Attempt to start a non-existing timer → warn
    repo.start_timer("no_such_timer").await?;

    // Verify that the log contains the expected warning
    let s = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert!(
        s.contains("attempt to start non-existing timer"),
        "logs: {s}"
    );
    Ok(())
}

#[tokio::test]
async fn should_sort_promises_for_three_timers() -> anyhow::Result<()> {
    // Prepare a snapshot with three timers a,b,c → all Started
    let mut services = BTreeMap::new();
    let mut timers = BTreeMap::new();
    let mut timer_state = BTreeMap::new();
    let mut timer_target = BTreeMap::new();

    for name in ["a", "b", "c"] {
        let (svc_name, svc) = example_service(name);
        let (tmr_name, tmr) = example_timer(name, None);
        services.insert(svc_name.clone(), svc);
        timers.insert(tmr_name.clone(), tmr);
        timer_state.insert(tmr_name.clone(), TimerRuntimeState::Started);
        timer_target.insert(tmr_name.clone(), svc_name.clone());
    }

    let snapshot = UnitSnapshot {
        services,
        timers,
        timer_state,
        timer_target,
        cgroups: BTreeMap::new(),
        cgroups_applied_at: BTreeMap::new(),
        service_inactive_since: BTreeMap::new(),
        timer_startup_fired: BTreeMap::new(),
    };

    // Mock calculator will return times out of order to verify sorting
    let mut mock = MockCalc::new();
    let t1 = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 1).unwrap();
    let t2 = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 5).unwrap();
    let t3 = Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 9).unwrap();
    // Calls will be in BTreeMap timer key order: a, b, c
    let mut seq = mockall::Sequence::new();
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| Some(t2)); // a → t2
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| Some(t1)); // b → t1
    mock.expect_compute()
        .times(1)
        .in_sequence(&mut seq)
        .returning(move |_, _, _| Some(t3)); // c → t3

    let repo = InMemoryUnitRepository::new_with_calculator(snapshot, Arc::new(mock));
    let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 59, 0).unwrap();
    let ps = repo.promises(now).await?;
    assert_eq!(ps.len(), 3);
    // Should be sorted by when: t1 < t2 < t3
    assert_eq!(ps[0].when, t1);
    assert_eq!(ps[1].when, t2);
    assert_eq!(ps[2].when, t3);
    // Verify that service_name corresponds to source_timer
    for p in &ps {
        assert!(p.service_name == format!("{}.service", p.source_timer));
    }
    Ok(())
}

#[tokio::test]
async fn should_exclude_stopped_timer_from_promises_and_next_run() -> anyhow::Result<()> {
    // Snapshot: x=Started, y=Stopped
    let (sx_name, sx) = example_service("x");
    let (sy_name, sy) = example_service("y");
    let (tx_name, tx) = example_timer("x", None);
    let (ty_name, ty) = example_timer("y", None);

    let mut services = BTreeMap::new();
    services.insert(sx_name.clone(), sx);
    services.insert(sy_name.clone(), sy);

    let mut timers = BTreeMap::new();
    timers.insert(tx_name.clone(), tx);
    timers.insert(ty_name.clone(), ty);

    let mut timer_state = BTreeMap::new();
    timer_state.insert(tx_name.clone(), TimerRuntimeState::Started);
    timer_state.insert(ty_name.clone(), TimerRuntimeState::Stopped);

    let mut timer_target = BTreeMap::new();
    timer_target.insert(tx_name.clone(), sx_name.clone());
    timer_target.insert(ty_name.clone(), sy_name.clone());

    let snapshot = UnitSnapshot {
        services,
        timers,
        timer_state,
        timer_target,
        cgroups: BTreeMap::new(),
        cgroups_applied_at: BTreeMap::new(),
        service_inactive_since: BTreeMap::new(),
        timer_startup_fired: BTreeMap::new(),
    };
    let repo = InMemoryUnitRepository::new(snapshot);

    let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 59, 0).unwrap();

    // promises should contain only x
    let ps = repo.promises(now).await?;
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].source_timer, "x");
    assert_eq!(ps[0].service_name, "x.service");

    // next_run for stopped timer y is None
    let next_y = repo.next_timer_run("y", now).await?;
    assert!(next_y.is_none());

    // Statuses: y has Stopped state and next_run None
    let statuses = repo.list_timer_statuses(now).await?;
    let st_y = statuses
        .into_iter()
        .find(|s| s.name == "y")
        .expect("status y");
    assert_eq!(st_y.state, TimerRuntimeState::Stopped);
    assert!(st_y.next_run.is_none());

    Ok(())
}
