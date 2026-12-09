use crate::helpers::common::{get_free_port, runr_bin, wait_api_ready, write_file};
use crate::helpers::tester::{SupervisorResult, SupervisorTester};
use async_trait::async_trait;
use runr::http_client::RunrClient;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use std::fmt::Debug;
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, process::{Child, Command}, time::sleep};

pub struct LocalSupervisor {
    process: Option<Child>,
    client: Option<RunrClient>,
    root_dir: TempDir,
    cgroup_dir: TempDir,
    proc_dir: TempDir,
    log_dir: TempDir,
    addr: String,
    output: Arc<Mutex<String>>,
    // Syslog support
    syslog_conf_path: Option<PathBuf>,
    syslog_socket_path: Option<PathBuf>,
    syslog_default_dir: Option<TempDir>,
    syslog_app_dirs: HashMap<String, TempDir>,
}

impl LocalSupervisor {
    pub async fn new() -> Self {
        let addr = get_free_port();
        Self {
            process: None,
            client: None,
            root_dir: TempDir::new().expect("Failed to create root temp dir"),
            cgroup_dir: TempDir::new().expect("Failed to create cgroup temp dir"),
            proc_dir: TempDir::new().expect("Failed to create proc temp dir"),
            log_dir: TempDir::new().expect("Failed to create log temp dir"),
            addr,
            output: Arc::new(Mutex::new(String::new())),
            syslog_conf_path: None,
            syslog_socket_path: None,
            syslog_default_dir: None,
            syslog_app_dirs: HashMap::new(),
        }
    }

    async fn spawn_and_wait(
        &mut self,
        mut cmd: Command,
        desc: &str,
    ) -> SupervisorResult<(Child, RunrClient)> {
        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("Failed to spawn {}: {}", desc, e))?;

        let stdout = child.stdout.take().expect("Failed to capture stdout");
        let stderr = child.stderr.take().expect("Failed to capture stderr");
        let output_clone = Arc::clone(&self.output);

        let is_debug = std::env::args().any(|arg| arg == "debug");

        tokio::spawn(async move {
            let mut stdout_reader = tokio::io::BufReader::new(stdout);
            let mut stderr_reader = tokio::io::BufReader::new(stderr);
            let mut stdout_buf = [0; 1024];
            let mut stderr_buf = [0; 1024];

            // Stop reading a stream once it reached EOF: `read()` returns Ok(0)
            // immediately at EOF, and looping over it spun a worker thread at
            // 100% CPU for the rest of every scenario.
            let (mut stdout_open, mut stderr_open) = (true, true);
            while stdout_open || stderr_open {
                tokio::select! {
                    res = stdout_reader.read(&mut stdout_buf), if stdout_open => {
                        stdout_open =
                            handle_io_result(res, &stdout_buf, is_debug, &output_clone, false)
                                .is_ok();
                    }
                    res = stderr_reader.read(&mut stderr_buf), if stderr_open => {
                        stderr_open =
                            handle_io_result(res, &stderr_buf, is_debug, &output_clone, true)
                                .is_ok();
                    }
                }
            }
        });

        let client = RunrClient::new(format!("http://{}", self.addr))?;
        if !wait_api_ready(&client, 40, 200).await {
            let logs = self.output.lock().unwrap().clone();
            let _ = child.kill().await;
            return Err(anyhow::anyhow!(
                "API not ready on {} ({}). Logs:\n{}",
                self.addr,
                desc,
                logs
            ));
        }

        Ok((child, client))
    }

    fn build_command(&self, syslog_conf: Option<&Path>) -> Command {
        let mut cmd = Command::new(runr_bin());
        cmd.current_dir(self.root_dir.path());
        cmd.arg("--http-listen-api")
            .arg(&self.addr)
            .arg("supervisor")
            .arg(self.root_dir.path())
            .arg("--cgroup-dir")
            .arg(self.cgroup_dir.path())
            .arg("--proc-dir")
            .arg(self.proc_dir.path())
            .arg("--log-dir")
            .arg(self.log_dir.path());

        if let Some(conf) = syslog_conf {
            cmd.arg("--syslog-conf").arg(conf);
        }
        cmd
    }

    fn syslog_conf_path(&self) -> Option<&Path> {
        self.syslog_conf_path.as_deref()
    }
}

impl Debug for LocalSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSupervisor")
            .field("addr", &self.addr)
            .field("root_dir", &self.root_dir.path())
            // можно добавить другие поля, но НЕ Child или Arc<Mutex<...>>
            .finish()
    }
}

#[async_trait]
impl SupervisorTester for LocalSupervisor {
    async fn start(&mut self) -> SupervisorResult<()> {
        if self.process.is_some() {
            return Ok(());
        }

        for attempt in 1..=5 {
            let cmd = self.build_command(None);
            match self.spawn_and_wait(cmd, "local supervisor").await {
                Ok((process, client)) => {
                    self.process = Some(process);
                    self.client = Some(client);
                    return Ok(());
                }
                Err(e) => {
                    if attempt == 5 {
                        return Err(e);
                    }
                    eprintln!("Attempt {} failed: {}", attempt, e);
                    self.addr = get_free_port();
                }
            }
        }
        unreachable!("Loop should return before this point");
    }

    async fn start_with_syslog(&mut self, config_content: &str) -> SupervisorResult<()> {
        self.setup_syslog_config(config_content);
        if self.process.is_some() {
            return Ok(());
        }

        let syslog_conf_ref = self
            .syslog_conf_path()
            .ok_or_else(|| anyhow::anyhow!("Syslog config not set up"))?;

        let syslog_conf = syslog_conf_ref.to_path_buf();

        for attempt in 1..=5 {
            let cmd = self.build_command(Some(&syslog_conf));
            match self
                .spawn_and_wait(cmd, "local supervisor with syslog")
                .await
            {
                Ok((process, client)) => {
                    self.process = Some(process);
                    self.client = Some(client);
                    return Ok(());
                }
                Err(e) => {
                    if attempt == 5 {
                        return Err(e);
                    }
                    eprintln!("Attempt {} failed: {}", attempt, e);
                    self.addr = get_free_port();
                }
            }
        }
        unreachable!("Loop should return before this point");
    }

    async fn stop(&mut self) -> SupervisorResult<()> {
        if let Some(mut process) = self.process.take() {
            // Graceful shutdown via API
            if let Some(client) = &self.client {
                let _ = client.shutdown().await;
            }

            // Wait for graceful shutdown
            let _ = tokio::time::timeout(Duration::from_secs(5), process.wait()).await;

            // Force kill if still running
            let _ = process.kill().await;
        }
        Ok(())
    }

    fn get_client(&self) -> &RunrClient {
        self.client.as_ref().expect("Client not initialized")
    }

    fn write_unit(&self, name: &str, content: &str) {
        let filename = if name.contains('.') {
            name.to_string()
        } else {
            format!("{}.service", name)
        };
        let path = self.root_dir.path().join(filename);
        write_file(&path, content);
    }

    async fn refresh_units(&self) -> SupervisorResult<()> {
        let ack = self.get_client().reload_units().await?;
        self.get_client().wait_action(&ack.action_id).await?;
        Ok(())
    }

    async fn wait_for_service_state(
        &self,
        name: &str,
        expected_state: &str,
        timeout: Duration,
    ) -> SupervisorResult<()> {
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            if self
                .get_client()
                .list_units()
                .await?
                .iter()
                .any(|u| u.name == name && u.state == expected_state)
            {
                return Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err(anyhow::anyhow!(
            "Service {} did not reach state {} within {:?}",
            name,
            expected_state,
            timeout
        ))
    }

    fn artifact_exists(&self, path: &str) -> bool {
        let full_path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.root_dir.path().join(path)
        };
        full_path.exists()
    }

    fn artifact_delete(&self, path: &str) {
        let full_path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.root_dir.path().join(path)
        };
        if full_path.is_dir() {
            let _ = std::fs::remove_dir_all(full_path);
        } else {
            let _ = std::fs::remove_file(full_path);
        }
    }

    fn artifact_write(&self, path: &str, content: &str) -> anyhow::Result<()> {
        let full_path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.root_dir.path().join(path)
        };
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(full_path, content).map_err(anyhow::Error::from)
    }

    fn artifact_read(&self, path: &str) -> SupervisorResult<String> {
        let full_path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.root_dir.path().join(path)
        };
        std::fs::read_to_string(full_path).map_err(anyhow::Error::from)
    }

    async fn artifact_ls(&self, path: &str) -> SupervisorResult<Vec<String>> {
        let full_path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.root_dir.path().join(path)
        };
        let mut entries = Vec::new();
        if let Ok(dir) = std::fs::read_dir(full_path) {
            for entry in dir.flatten() {
                entries.push(entry.file_name().to_string_lossy().to_string());
            }
        }
        Ok(entries)
    }

    fn remove_unit(&self, name: &str) {
        let filename = if name.contains('.') {
            name.to_string()
        } else {
            format!("{}.service", name)
        };
        let path = self.root_dir.path().join(filename);
        let _ = std::fs::remove_file(path);
    }

    async fn is_unit_present(&self, name: &str) -> SupervisorResult<bool> {
        let units = self.get_client().list_units().await?;
        Ok(units.iter().any(|u| u.name == name))
    }

    fn syslog_socket_path(&self) -> Option<&Path> {
        self.syslog_socket_path.as_deref()
    }

    fn syslog_default_dir(&self) -> Option<&Path> {
        self.syslog_default_dir.as_ref().map(|d| d.path())
    }

    fn syslog_app_dir(&self, app_name: &str) -> Option<&Path> {
        self.syslog_app_dirs.get(app_name).map(|d| d.path())
    }

    fn get_output(&self) -> String {
        self.output.lock().unwrap().clone()
    }

    fn get_cgroup_dir(&self) -> &Path {
        self.cgroup_dir.path()
    }

    fn get_http_listen_api(&self) -> &str {
        self.addr.as_str()
    }

    fn get_proc_dir(&self) -> &Path {
        self.proc_dir.path()
    }

    fn get_log_dir(&self) -> &Path {
        self.log_dir.path()
    }

    fn get_pid(&self) -> Option<u32> {
        self.process.as_ref().and_then(|p| p.id())
    }

    fn find_zombies(&self, cmd: &str) -> Vec<i32> {
        let mut zombies = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                if let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() {
                    let stat_path = format!("/proc/{}/stat", pid);
                    if let Ok(content) = std::fs::read_to_string(stat_path)
                        && let Some(last_paren) = content.rfind(')')
                    {
                        let name_part =
                            &content[content.find('(').unwrap_or(0) + 1..last_paren];
                        let state_part = &content[last_paren + 1..];
                        let mut fields = state_part.split_whitespace();
                        if let Some(state) = fields.next()
                            && state == "Z"
                            && name_part.contains(cmd)
                        {
                            zombies.push(pid);
                        }
                    }
                }
            }
        }
        zombies
    }

    async fn send_syslog_message(&self, message: &str) -> SupervisorResult<()> {
        use std::os::unix::net::UnixDatagram;
        let socket_path = self.syslog_socket_path().ok_or_else(|| anyhow::anyhow!("Syslog socket path not available"))?;
        let client = UnixDatagram::unbound()?;
        client.send_to(message.as_bytes(), socket_path)?;
        Ok(())
    }

    async fn kill(&mut self) -> SupervisorResult<()> {
        if let Some(mut p) = self.process.take() {
            p.kill().await?;
        }
        Ok(())
    }
}

impl LocalSupervisor {
    /// Setup syslog configuration for testing.
    /// Creates temp directories for syslog logs and writes the config file.
    fn setup_syslog_config(&mut self, config_content: &str) {
        // Create syslog socket path in temp directory
        let socket_path = self.root_dir.path().join("syslog.sock");
        self.syslog_socket_path = Some(socket_path.clone());

        // Create default syslog log directory
        let default_dir = TempDir::new().expect("Failed to create syslog default dir");
        let default_dir_path = default_dir.path().to_path_buf();
        self.syslog_default_dir = Some(default_dir);

        // Replace placeholders in config
        let mut config = config_content.to_string();
        config = config.replace("{syslog_socket}", socket_path.to_str().unwrap());
        config = config.replace("{syslog_default_dir}", default_dir_path.to_str().unwrap());

        // Handle app-specific directories
        let app_names: Vec<String> = config
            .lines()
            .filter(|line| line.contains("{syslog_") && line.contains("_dir}"))
            .filter_map(|line| {
                let start = line.find("{syslog_")? + 8;
                let end = line.find("_dir}")?;
                let name = &line[start..end];
                if name != "default" {
                    Some(name.to_string())
                } else {
                    None
                }
            })
            .collect();

        for app_name in app_names {
            self.syslog_app_dirs.entry(app_name).or_insert_with_key(|name| {
                let app_dir = TempDir::new().unwrap_or_else(|_| {
                    panic!("Failed to create syslog dir for {}", name)
                });
                let placeholder = format!("{{syslog_{}_dir}}", name);
                config = config.replace(&placeholder, app_dir.path().to_str().unwrap());
                app_dir
            });
        }

        // Write config file
        let conf_path = self.root_dir.path().join("syslog.ini");
        write_file(&conf_path, &config);
        self.syslog_conf_path = Some(conf_path);
    }
}

/// Helper function to handle IO reads from stdout/stderr
fn handle_io_result(
    res: std::io::Result<usize>,
    buf: &[u8],
    is_debug: bool,
    output: &Arc<Mutex<String>>,
    is_stderr: bool,
) -> anyhow::Result<()> {
    match res {
        Ok(0) => Err(anyhow::anyhow!("EOF reached")),
        Ok(n) => {
            let s = String::from_utf8_lossy(&buf[..n]);
            if is_debug {
                if is_stderr {
                    eprint!("{}", s);
                } else {
                    print!("{}", s);
                }
            }
            output.lock().unwrap().push_str(&s);
            Ok(())
        }
        Err(e) => Err(anyhow::anyhow!("IO error: {}", e)),
    }
}
