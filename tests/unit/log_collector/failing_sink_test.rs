#![cfg(unix)]

use nix::libc;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncWriteExt, duplex};

use runr::log_collector::sink::LogSink;
use runr::log_collector::{LogCollector, LogStream};

struct FailingSink;

#[async_trait::async_trait]
impl LogSink for FailingSink {
    async fn write(&self, _stream: LogStream, _bytes: &[u8]) -> anyhow::Result<()> {
        let e = io::Error::from_raw_os_error(libc::ENOSPC);
        Err(anyhow::Error::from(e))
    }
}

#[tokio::test]
async fn collector_should_drop_chunks_on_write_errors_and_continue() {
    // Подготавливаем источник байтов через duplex и пишем в него несколько чанков
    let (mut writer, reader) = duplex(1024);
    let stdout: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = Some(Box::new(reader));
    let stderr: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = None;

    // Пишем три чанка и закрываем запись
    writer.write_all(b"chunk1\n").await.unwrap();
    writer.write_all(b"chunk2\n").await.unwrap();
    writer.write_all(b"chunk3\n").await.unwrap();
    writer.shutdown().await.unwrap();

    let sink = Arc::new(FailingSink);
    let collector = LogCollector::new();
    // Ожидаем, что коллектор НЕ упадёт, несмотря на ошибки write (дропает чанки)
    let res = collector.run(stdout, stderr, sink).await;
    assert!(res.is_ok(), "collector should not fail on ENOSPC writes");
}
