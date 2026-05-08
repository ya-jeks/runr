use std::sync::Arc;

use anyhow::Result;

use runr::repository::{
    UnitRepository, UnitSnapshot, fs::FsUnitRepository, in_memory::InMemoryUnitRepository,
};

fn mk_service() -> String {
    "[Service]\nExecStart=/bin/true\nRestart=always\n".to_string()
}
fn mk_timer() -> String {
    "[Timer]\nOnCalendar=Mon..Sun 10:00:00\nRandomizedDelaySec=0s\n".to_string()
}

#[tokio::test]
async fn fs_and_memory_should_behave_consistently_for_basic_ops() -> Result<()> {
    // Prepare FS repo with one service+timer pair
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    tokio::fs::write(root.join("web.service"), mk_service()).await?;
    tokio::fs::write(root.join("web.timer"), mk_timer()).await?;

    let fs_repo = Arc::new(FsUnitRepository::try_new(root).await?);
    fs_repo.refresh().await?;

    // Prepare in-memory repo with equivalent snapshot
    let mut snap = UnitSnapshot::default();
    let svc = runr::config::service::Service::parse_from_str(&mk_service())?;
    let tmr = runr::config::timer::Timer::parse_from_str(&mk_timer())?;
    snap.services.insert("web".to_string(), svc.clone());
    snap.timers.insert("web".to_string(), tmr.clone());
    // defaults mirror fs implementation
    snap.timer_state.insert(
        "web".to_string(),
        runr::repository::TimerRuntimeState::Stopped,
    );
    snap.timer_target
        .insert("web".to_string(), "web".to_string());
    let mem_repo = Arc::new(InMemoryUnitRepository::new(snap));

    // Assertions
    let mut fs_svcs = fs_repo.list_services().await?;
    fs_svcs.sort();
    let mut mem_svcs = mem_repo.list_services().await?;
    mem_svcs.sort();
    assert_eq!(fs_svcs, mem_svcs);

    let mut fs_timers = fs_repo.list_timers().await?;
    fs_timers.sort();
    let mut mem_timers = mem_repo.list_timers().await?;
    mem_timers.sort();
    assert_eq!(fs_timers, mem_timers);

    assert!(fs_repo.get_service("web").await?.is_some());
    assert!(mem_repo.get_service("web").await?.is_some());
    assert!(fs_repo.get_timer("web").await?.is_some());
    assert!(mem_repo.get_timer("web").await?.is_some());

    assert_eq!(
        fs_repo.timer_target_service("web").await?,
        Some("web".to_string())
    );
    assert_eq!(
        mem_repo.timer_target_service("web").await?,
        Some("web".to_string())
    );

    Ok(())
}
