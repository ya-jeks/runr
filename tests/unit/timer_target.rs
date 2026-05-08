#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use runr::orchestration::core::manager::UnitManager;
use runr::orchestration::core::scheduler::DefaultTimerScheduler;
use runr::orchestration::time::provider::SystemTimeProvider;
use runr::repository::UnitRepository;
use runr::repository::fs::FsUnitRepository;

fn write(root: &Path, name: &str, body: &str) {
    let p = root.join(name);
    fs::write(&p, body).expect("write file");
}

#[tokio::test]
async fn should_use_short_service_name_as_default_timer_target() {
    // Подготовим временный каталог с минимальными конфигами
    let tmp = tempfile::tempdir().expect("tmpdir");
    let root = tmp.path().to_path_buf();

    // Минимальный сервис
    write(&root, "test.service", "[Service]\nExecStart=/bin/true\n");
    // Минимальный таймер (любое валидное расписание)
    write(&root, "test.timer", "[Timer]\nOnCalendar=Mon..Fri 22:30\n");

    // Репозиторий и расписатель
    let repo = Arc::new(FsUnitRepository::try_new(&root).await.expect("repo"));
    repo.refresh().await.expect("refresh");

    // Проверим, что fallback и snapshot возвращают короткое имя цели
    let target = repo
        .timer_target_service("test")
        .await
        .expect("timer_target_service")
        .expect("some target");
    assert_eq!(target, "test");

    // Поднимем bootstrap с дефолтным планировщиком (системное время)
    let scheduler = Arc::new(DefaultTimerScheduler::new(Arc::new(
        SystemTimeProvider::new(),
    )));
    let _manager = UnitManager::bootstrap(repo.clone(), scheduler)
        .await
        .expect("bootstrap");

    // Дополнительно убеждаемся, что список известных сервисов содержит короткое имя
    let services = repo.list_services().await.expect("list_services");
    assert!(services.contains(&"test".to_string()));
}
