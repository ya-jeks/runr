//! EmbeddedSupervisor - for running BDD tests inside the same container where runr is PID 1.
//!
//! This supervisor implementation is used when tests run inside a Docker container
//! where runr is already running as PID 1. It connects to the already-running
//! supervisor via HTTP API and works directly with the filesystem.

use crate::helpers::tester::{SupervisorResult, SupervisorTester};
use async_trait::async_trait;
use runr::http_client::RunrClient;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::sleep;

pub struct EmbeddedSupervisor {
    client: RunrClient,
    units_dir: PathBuf,
    /// Address for CLI (e.g., "127.0.0.1:8080")
    http_addr: String,
    cgroup_dir: PathBuf,
    proc_dir: PathBuf,
    log_dir: PathBuf,
}

impl EmbeddedSupervisor {
    pub async fn new() -> Self {
        // Get HTTP API address from environment or use default
        // RUNR_HTTP_API contains full URL like "http://0.0.0.0:8080"
        let http_url = std::env::var("RUNR_HTTP_API")
            .unwrap_or_else(|_| "http://127.0.0.1:8080".to_string());
        
        // Extract host:port for CLI usage
        let http_addr = http_url
            .strip_prefix("http://")
            .or_else(|| http_url.strip_prefix("https://"))
            .unwrap_or(&http_url)
            .to_string();
        
        let client = RunrClient::new(http_url.clone())
            .expect("Failed to create RunrClient");
        
        Self {
            client,
            units_dir: PathBuf::from("/etc/runr"),
            http_addr,
            cgroup_dir: PathBuf::from("/sys/fs/cgroup"),
            proc_dir: PathBuf::from("/proc"),
            log_dir: PathBuf::from("/var/log/runr"),
        }
    }
}

impl Debug for EmbeddedSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddedSupervisor")
            .field("http_addr", &self.http_addr)
            .field("units_dir", &self.units_dir)
            .finish()
    }
}

#[async_trait]
impl SupervisorTester for EmbeddedSupervisor {
    async fn start(&mut self) -> SupervisorResult<()> {
        // Supervisor is already running as PID 1, just verify it's accessible
        let max_retries = 30;
        for i in 0..max_retries {
            match self.client.healthz().await {
                Ok(_) => {
                    tracing::info!("Connected to embedded supervisor");
                    return Ok(());
                }
                Err(e) => {
                    if i == max_retries - 1 {
                        return Err(anyhow::anyhow!(
                            "Failed to connect to embedded supervisor after {} retries: {}",
                            max_retries,
                            e
                        ));
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            }
        }
        Ok(())
    }

    async fn start_with_syslog(&mut self, _config_content: &str) -> SupervisorResult<()> {
        // Syslog configuration should be done at container startup
        // For embedded mode, we just verify the supervisor is running
        self.start().await
    }

    async fn stop(&mut self) -> SupervisorResult<()> {
        // In embedded mode, we don't stop the supervisor - it's PID 1
        // Just clean up any test artifacts
        Ok(())
    }

    fn get_client(&self) -> &RunrClient {
        &self.client
    }

    fn write_unit(&self, name: &str, content: &str) {
        let path = self.units_dir.join(name);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, content).expect("Failed to write unit file");
    }

    async fn refresh_units(&self) -> SupervisorResult<()> {
        self.client.reload_units().await?;
        Ok(())
    }

    async fn wait_for_service_state(
        &self,
        name: &str,
        expected_state: &str,
        timeout: Duration,
    ) -> SupervisorResult<()> {
        let start = std::time::Instant::now();
        loop {
            if start.elapsed() >= timeout {
                return Err(anyhow::anyhow!(
                    "Timeout waiting for service {} to reach state {}",
                    name,
                    expected_state
                ));
            }

            match self.client.service_status(name).await {
                Ok(status) => {
                    let current_state = format!("{:?}", status.state);
                    if current_state.to_lowercase() == expected_state.to_lowercase() {
                        return Ok(());
                    }
                }
                Err(_) => {
                    // Service might not exist yet, keep waiting
                }
            }

            sleep(Duration::from_millis(100)).await;
        }
    }

    fn artifact_exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn artifact_delete(&self, path: &str) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(path);
    }

    fn artifact_write(&self, path: &str, content: &str) -> anyhow::Result<()> {
        let path = Path::new(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
        Ok(())
    }

    fn artifact_read(&self, path: &str) -> SupervisorResult<String> {
        std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("Failed to read {}: {}", path, e))
    }

    async fn artifact_ls(&self, path: &str) -> SupervisorResult<Vec<String>> {
        let mut entries = Vec::new();
        let dir = std::fs::read_dir(path)?;
        for entry in dir.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                entries.push(name.to_string());
            }
        }
        Ok(entries)
    }

    fn remove_unit(&self, name: &str) {
        let path = self.units_dir.join(name);
        let _ = std::fs::remove_file(&path);
    }

    async fn is_unit_present(&self, name: &str) -> SupervisorResult<bool> {
        let path = self.units_dir.join(name);
        Ok(path.exists())
    }

    fn syslog_socket_path(&self) -> Option<&Path> {
        // Syslog socket path in embedded mode
        None
    }

    fn syslog_default_dir(&self) -> Option<&Path> {
        None
    }

    fn syslog_app_dir(&self, _app_name: &str) -> Option<&Path> {
        None
    }

    fn get_output(&self) -> String {
        // In embedded mode, logs go to container stdout/stderr
        String::new()
    }

    fn get_cgroup_dir(&self) -> &Path {
        &self.cgroup_dir
    }

    fn get_http_listen_api(&self) -> &str {
        &self.http_addr
    }

    fn get_proc_dir(&self) -> &Path {
        &self.proc_dir
    }

    fn get_log_dir(&self) -> &Path {
        &self.log_dir
    }

    fn get_pid(&self) -> Option<u32> {
        // In embedded mode, supervisor is PID 1
        Some(1)
    }

    fn find_zombies(&self, cmd: &str) -> Vec<i32> {
        // Read /proc to find zombie processes
        let mut zombies = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                if let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() {
                    let stat_path = format!("/proc/{}/stat", pid);
                    if let Ok(stat) = std::fs::read_to_string(&stat_path) {
                        // Format: pid (comm) state ...
                        // State 'Z' means zombie
                        if stat.contains(") Z ") && stat.contains(cmd) {
                            zombies.push(pid);
                        }
                    }
                }
            }
        }
        zombies
    }

    async fn send_syslog_message(&self, _message: &str) -> SupervisorResult<()> {
        // Syslog not supported in basic embedded mode
        Err(anyhow::anyhow!("Syslog not supported in embedded mode"))
    }

    async fn kill(&mut self) -> SupervisorResult<()> {
        // Cannot kill PID 1 from inside the container
        Err(anyhow::anyhow!("Cannot kill embedded supervisor (PID 1)"))
    }
}
