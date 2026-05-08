#![cfg(unix)]

use std::time::Duration;
use tempfile::TempDir;
use tokio::fs;

use runr::log_collector::{LogConfig, MirrorTo, build_sink_from_log_config};

// Помощник: посчитать количество файлов (без current.log)
async fn list_history(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut rd = fs::read_dir(dir).await.unwrap();
    while let Ok(Some(ent)) = rd.next_entry().await {
        let p = ent.path();
        if p.file_name().and_then(|s| s.to_str()) == Some("current.log") {
            continue;
        }
        out.push(p);
    }
    out
}

#[tokio::test]
async fn rotating_file_sink_should_compress_in_background() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    // Маленький порог размера, чтобы спровоцировать ротацию
    let cfg = LogConfig::new(Some(dir.clone()), 64, 10, None, MirrorTo::None);
    let sink = build_sink_from_log_config(&cfg).unwrap();

    // Запишем блоки так, чтобы ротация сработала до записи третьего блока (rotate проверяется ДО записи)
    let block = vec![b'a'; 48];
    sink.write(runr::log_collector::LogStream::Stdout, &block)
        .await
        .unwrap(); // size=48
    sink.write(runr::log_collector::LogStream::Stderr, &block)
        .await
        .unwrap(); // size=96 после записи, но rotate проверяется перед записью, поэтому не сработал на второй
    // Третий блок инициирует rotate (size>=64 перед записью)
    sink.write(runr::log_collector::LogStream::Stdout, b"more")
        .await
        .unwrap();
    sink.flush().await.unwrap();

    // Сразу после ротации ожидаем, что current.log существует, а .log (без .gz) может ещё быть
    // Дадим немного времени фоновой компрессии
    tokio::time::sleep(Duration::from_millis(400)).await;

    let history = list_history(&dir).await;
    assert!(
        history
            .iter()
            .any(|p| p.extension().map(|e| e == "gz").unwrap_or(false)),
        "ожидаем как минимум один .log.gz после фоновой компрессии, files={:?}",
        history
    );

    // current.log должен существовать
    let current = dir.join("current.log");
    assert!(current.exists(), "current.log должен существовать");
}

#[tokio::test]
async fn rotating_file_sink_should_rotate_by_time() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    // Принудительная ротация раз в 100мс
    let cfg = LogConfig::new(
        Some(dir.clone()),
        1024,
        10,
        Some(Duration::from_millis(100)),
        MirrorTo::None,
    );
    let sink = build_sink_from_log_config(&cfg).unwrap();

    sink.write(runr::log_collector::LogStream::Stdout, b"one")
        .await
        .unwrap();
    sink.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await; // переждём RotateEvery
    sink.write(runr::log_collector::LogStream::Stdout, b"two")
        .await
        .unwrap();
    sink.flush().await.unwrap();

    // Дадим время фоновой компрессии
    tokio::time::sleep(Duration::from_millis(200)).await;
    let history = list_history(&dir).await;
    // Ожидаем как минимум один исторический файл (log или gz)
    assert!(
        !history.is_empty(),
        "ожидаем как минимум один ротационный файл"
    );
}
