use runr::http_client::RunrClient;
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;
use tokio::time::sleep;

/// Global atomic counter for unique port allocation.
/// Starts at 32000 to avoid conflicts with common system services.
static PORT_COUNTER: AtomicU16 = AtomicU16::new(32000);

#[allow(dead_code)]
pub mod runr {
    pub use runr::*;
}

/// Returns the path to the compiled `runr` binary.
/// In embedded mode (Docker), returns the installed binary path.
pub fn runr_bin() -> &'static str {
    if std::env::var("RUNR_MODE_EMBEDDED").is_ok() {
        "/usr/local/bin/runr"
    } else {
        env!("CARGO_BIN_EXE_runr")
    }
}

/// Returns a unique port for testing by using an atomic counter.
/// This avoids race conditions that occur when using port 0 binding,
/// where the port can be taken by another process between release and use.
pub fn get_free_port() -> String {
    loop {
        let port = PORT_COUNTER.fetch_add(1, Ordering::SeqCst);
        // Wrap around if we exceed the safe port range
        if port > 60000 {
            PORT_COUNTER.store(32000, Ordering::SeqCst);
            continue;
        }
        let addr = format!("127.0.0.1:{}", port);
        // Verify the port is actually available before returning
        if TcpListener::bind(&addr).is_ok() {
            return addr;
        }
    }
}

/// Writes content to a file at the given path (overwrites if it exists).
pub fn write_file(path: &Path, content: &str) {
    std::fs::write(path, content).expect("Failed to write file");
}

/// Waits for the HTTP API to become ready by polling the `healthz` endpoint with retries.
pub async fn wait_api_ready(client: &RunrClient, attempts: usize, delay_ms: u64) -> bool {
    for _ in 0..attempts {
        if client.healthz().await.is_ok() {
            return true;
        }
        sleep(Duration::from_millis(delay_ms)).await;
    }
    false
}
