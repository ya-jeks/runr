use crate::helpers::common::get_free_port;
use crate::helpers::tester::{SupervisorResult, SupervisorTester};
use async_trait::async_trait;
use runr::http_client::RunrClient;
use std::fmt::Debug;
use std::io::Write;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    time::sleep,
};
use uuid::Uuid;

pub struct ContainerSupervisor {
    container_name: String,
    process: Option<Child>,
    client: Option<RunrClient>,
    addr: String,
    root_dir: TempDir,
    cgroup_dir: PathBuf,
    log_dir: PathBuf,
    output: Arc<Mutex<String>>,
    // Syslog support
    syslog_socket_path: Option<PathBuf>,
    syslog_default_dir: Option<PathBuf>,
    syslog_app_dirs: HashMap<String, PathBuf>,
}

impl ContainerSupervisor {
    pub async fn new() -> Self {
        let addr = get_free_port();
        let container_name = format!("runr-test-{}", Uuid::new_v4());
        let root_dir = TempDir::new().expect("Failed to create root temp dir");

        Self {
            container_name,
            process: None,
            client: None,
            root_dir,
            cgroup_dir: "/tmp/runr-cgroup-mock".into(),
            log_dir: "/var/log/runr".into(),
            addr,
            output: Arc::new(Mutex::new(String::new())),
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
        let is_debug = std::env::args().any(|arg| arg == "debug");
        if is_debug {
            println!("Spawning {}: {:?}", desc, cmd);
        }

        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("Failed to spawn {}: {}", desc, e))?;

        let stdout = child.stdout.take().expect("Failed to capture stdout");
        let stderr = child.stderr.take().expect("Failed to capture stderr");
        let output_clone = Arc::clone(&self.output);

        tokio::spawn(async move {
            let mut stdout_reader = tokio::io::BufReader::new(stdout);
            let mut stderr_reader = tokio::io::BufReader::new(stderr);
            let mut stdout_buf = [0; 1024];
            let mut stderr_buf = [0; 1024];

            loop {
                tokio::select! {
                    res = stdout_reader.read(&mut stdout_buf) => {
                        match res {
                            Ok(0) => break,
                            Ok(n) => {
                                let s = String::from_utf8_lossy(&stdout_buf[..n]);
                                if is_debug {
                                    print!("{}", s);
                                }
                                output_clone.lock().unwrap().push_str(&s);
                            }
                            Err(_) => break,
                        }
                    }
                    res = stderr_reader.read(&mut stderr_buf) => {
                        match res {
                            Ok(0) => break,
                            Ok(n) => {
                                let s = String::from_utf8_lossy(&stderr_buf[..n]);
                                if is_debug {
                                    eprint!("{}", s);
                                }
                                output_clone.lock().unwrap().push_str(&s);
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        let client = RunrClient::new(format!("http://{}", self.addr))?;

        let mut ready = false;
        for _ in 0..120 {
            // 60 seconds
            if client.healthz().await.is_ok() {
                ready = true;
                break;
            }

            if let Ok(Some(status)) = child.try_wait() {
                let logs = self.output.lock().unwrap().clone();
                return Err(anyhow::anyhow!(
                    "{} exited prematurely with status {}. Logs:\n{}",
                    desc,
                    status,
                    logs
                ));
            }

            sleep(Duration::from_millis(500)).await;
        }

        if !ready {
            let logs = self.output.lock().unwrap().clone();
            let _ = child.kill().await;
            let _ = std::process::Command::new("docker")
                .arg("kill")
                .arg(&self.container_name)
                .output();
            return Err(anyhow::anyhow!(
                "API not ready on {} ({}). Logs:\n{}",
                self.addr,
                desc,
                logs
            ));
        }

        Ok((child, client))
    }
}

impl Debug for ContainerSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerSupervisor")
            .field("container_name", &self.container_name)
            .field("addr", &self.addr)
            .finish()
    }
}

#[async_trait]
impl SupervisorTester for ContainerSupervisor {
    async fn start(&mut self) -> SupervisorResult<()> {
        let port = self.addr.split(':').next_back().unwrap();
        let image = std::env::var("RUNR_TEST_IMAGE").unwrap_or_else(|_| "runr:latest".to_string());
        let cgroup_dir = self.cgroup_dir.to_string_lossy();

        // 1. Create container
        let status = std::process::Command::new("docker")
            .arg("create")
            .arg("--name")
            .arg(&self.container_name)
            .arg("--privileged")
            .arg("-p")
            .arg(format!("{}:{}", port, port))
            .arg("-e")
            .arg(format!(
                "RUST_LOG={}",
                std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string())
            ))
            .arg(image)
            .arg("--http-listen-api")
            .arg(format!("0.0.0.0:{}", port))
            .arg("supervisor")
            .arg("/etc/runr")
            .arg("--cgroup-dir")
            .arg(&*cgroup_dir)
            .arg("--proc-dir")
            .arg("/run/runr")
            .arg("--log-dir")
            .arg("/var/log/runr")
            .status()?;

        if !status.success() {
            return Err(anyhow::anyhow!("Failed to create container"));
        }

        // 1.2 Prepare directories in local cache
        let local_cgroup_dir = self.root_dir.path().join(cgroup_dir.trim_start_matches('/'));
        std::fs::create_dir_all(local_cgroup_dir)?;

        // 1.5 Sync artifacts from local cache
        let _ = std::process::Command::new("docker")
            .arg("cp")
            .arg(format!("{}/.", self.root_dir.path().to_string_lossy()))
            .arg(format!("{}:/", self.container_name))
            .status();

        // 2. Start container (attached)
        let mut cmd = Command::new("docker");
        cmd.arg("start").arg("-a").arg(&self.container_name);

        let (child, client) = self.spawn_and_wait(cmd, "supervisor").await?;
        self.process = Some(child);
        self.client = Some(client);
        Ok(())
    }

    async fn start_with_syslog(&mut self, config_content: &str) -> SupervisorResult<()> {
        let port = self.addr.split(':').next_back().unwrap();
        let image = std::env::var("RUNR_TEST_IMAGE").unwrap_or_else(|_| "runr:latest".to_string());
        let cgroup_dir = self.cgroup_dir.to_string_lossy();

        // 1. Create container
        let status = std::process::Command::new("docker")
            .arg("create")
            .arg("--name")
            .arg(&self.container_name)
            .arg("--privileged")
            .arg("-p")
            .arg(format!("{}:{}", port, port))
            .arg("-e")
            .arg(format!(
                "RUST_LOG={}",
                std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string())
            ))
            .arg(image)
            .arg("--http-listen-api")
            .arg(format!("0.0.0.0:{}", port))
            .arg("supervisor")
            .arg("/etc/runr")
            .arg("--cgroup-dir")
            .arg(&*cgroup_dir)
            .arg("--proc-dir")
            .arg("/run/runr")
            .arg("--log-dir")
            .arg("/var/log/runr")
            .arg("--syslog-conf")
            .arg("/etc/runr/syslog.conf")
            .status()?;

        if !status.success() {
            return Err(anyhow::anyhow!("Failed to create container for syslog"));
        }

        // 1.2 Prepare directories in local cache
        let local_cgroup_dir = self.root_dir.path().join(cgroup_dir.trim_start_matches('/'));
        std::fs::create_dir_all(local_cgroup_dir)?;

        // 1.5 Sync artifacts from local cache
        let _ = std::process::Command::new("docker")
            .arg("cp")
            .arg(format!("{}/.", self.root_dir.path().to_string_lossy()))
            .arg(format!("{}:/", self.container_name))
            .status();

        // 2. Prepare syslog config
        let mut config = config_content.to_string();
        config = config.replace("{syslog_socket}", "/etc/runr/syslog.sock");
        config = config.replace("{syslog_default_dir}", "/var/log/runr/syslog_default");

        let mut app_dirs = HashMap::new();
        for line in config_content.lines() {
            if let (Some(start_idx), Some(end)) = (line.find("{syslog_"), line.find("_dir}")) {
                let start = start_idx + 8;
                let app_name = &line[start..end];
                let in_container_path = format!("/var/log/runr/syslog_{}", app_name);
                let placeholder = format!("{{syslog_{}_dir}}", app_name);
                config = config.replace(&placeholder, &in_container_path);
                app_dirs.insert(app_name.to_string(), PathBuf::from(in_container_path));
            }
        }

        // 3. Copy syslog config to container
        self.artifact_write("/etc/runr/syslog.conf", &config)?;

        // Setup internal paths for syslog verification
        self.syslog_socket_path = Some(PathBuf::from("/etc/runr/syslog.sock"));
        self.syslog_default_dir = Some(PathBuf::from("/var/log/runr/syslog_default"));
        self.syslog_app_dirs = app_dirs;

        // 4. Start container (attached)
        let mut cmd = tokio::process::Command::new("docker");
        cmd.arg("start").arg("-a").arg(&self.container_name);

        let (child, client) = self.spawn_and_wait(cmd, "supervisor with syslog").await?;
        self.process = Some(child);
        self.client = Some(client);
        Ok(())
    }

    async fn stop(&mut self) -> SupervisorResult<()> {
        let _ = std::process::Command::new("docker")
            .arg("stop")
            .arg("-t")
            .arg("2")
            .arg(&self.container_name)
            .output();

        if let Some(mut child) = self.process.take() {
            let _ = child.kill().await;
        }

        // Container removal is handled by Drop to allow inspection after stop
        Ok(())
    }

    fn get_client(&self) -> &RunrClient {
        self.client.as_ref().expect("Supervisor not started")
    }

    fn write_unit(&self, name: &str, content: &str) {
        let filename = if name.contains('.') {
            name.to_string()
        } else {
            format!("{}.service", name)
        };
        let path = format!("/etc/runr/{}", filename);
        self.artifact_write(&path, content)
            .expect("Failed to write unit file");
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
            if self.get_client().list_units().await.is_ok_and(|units| {
                units.iter().any(|u| u.name == name && u.state == expected_state)
            }) {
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
        // 1. Check local cache first (for pre-prepared files or recent writes)
        let rel_path = path.trim_start_matches('/');
        let local_path = self.root_dir.path().join(rel_path);
        if local_path.exists() {
            return true;
        }

        // 2. Try docker exec
        let out = std::process::Command::new("docker")
            .arg("exec")
            .arg(&self.container_name)
            .arg("ls")
            .arg(path)
            .output();
        if out.is_ok_and(|o| o.status.success()) {
            return true;
        }
        // Fallback for stopped container
        let out = std::process::Command::new("docker")
            .arg("cp")
            .arg(format!("{}:{}", self.container_name, path))
            .arg("-")
            .output();
        out.map(|o| o.status.success()).unwrap_or(false)
    }

    fn artifact_delete(&self, path: &str) {
        // 1. Delete from local cache
        let rel_path = path.trim_start_matches('/');
        let local_path = self.root_dir.path().join(rel_path);
        if local_path.exists() {
            if local_path.is_dir() {
                let _ = std::fs::remove_dir_all(local_path);
            } else {
                let _ = std::fs::remove_file(local_path);
            }
        }

        // 2. Delete from container
        let _ = std::process::Command::new("docker")
            .arg("exec")
            .arg(&self.container_name)
            .arg("rm")
            .arg("-rf")
            .arg(path)
            .output();
    }

    fn artifact_write(&self, path: &str, content: &str) -> anyhow::Result<()> {
        // 1. Always write to local cache
        let rel_path = path.trim_start_matches('/');
        let local_path = self.root_dir.path().join(rel_path);
        if let Some(parent) = local_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&local_path, content)?;

        // 2. Try docker exec (if container is running)
        let child = std::process::Command::new("docker")
            .arg("exec")
            .arg("-i")
            .arg(&self.container_name)
            .arg("sh")
            .arg("-c")
            .arg(format!("mkdir -p $(dirname {}) && cat > {}", path, path))
            .stdin(std::process::Stdio::piped())
            .spawn();

        if let Ok(mut c) = child {
            if let Some(mut stdin) = c.stdin.take() {
                let _ = stdin.write_all(content.as_bytes());
            }
            if c.wait().is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }

        // 3. Fallback to docker cp for stopped/created container
        let status = std::process::Command::new("docker")
            .arg("cp")
            .arg(&local_path)
            .arg(format!("{}:{}", self.container_name, path))
            .status();

        match status {
            Ok(s) if s.success() => Ok(()),
            _ => {
                // If it fails here, it might be because the container doesn't exist yet.
                // In that case, we rely on the synchronization during start().
                Ok(())
            }
        }
    }

    fn artifact_read(&self, path: &str) -> SupervisorResult<String> {
        // 1. Try docker exec first (to get the most recent version from running container)
        let out = std::process::Command::new("docker")
            .arg("exec")
            .arg(&self.container_name)
            .arg("cat")
            .arg(path)
            .output();
        if let Some(o) = out.ok().filter(|o| o.status.success()) {
            return Ok(String::from_utf8_lossy(&o.stdout).to_string());
        }

        // 2. Try local cache
        let rel_path = path.trim_start_matches('/');
        let local_path = self.root_dir.path().join(rel_path);
        if local_path.exists() {
            return Ok(std::fs::read_to_string(local_path)?);
        }

        // 3. Fallback for stopped container
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "docker cp {}:{} - | tar xO",
                self.container_name, path
            ))
            .output();

        if let Some(o) = out.ok().filter(|o| o.status.success()) {
            return Ok(String::from_utf8_lossy(&o.stdout).to_string());
        }
        Err(anyhow::anyhow!("Failed to read artifact {}", path))
    }

    async fn artifact_ls(&self, path: &str) -> SupervisorResult<Vec<String>> {
        // 1. Try docker exec
        let out = tokio::process::Command::new("docker")
            .arg("exec")
            .arg(&self.container_name)
            .arg("ls")
            .arg("-1")
            .arg(path)
            .output()
            .await;

        if let Some(o) = out.ok().filter(|o| o.status.success()) {
            let s = String::from_utf8_lossy(&o.stdout);
            return Ok(s
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect());
        }

        // 2. Try local cache
        let rel_path = path.trim_start_matches('/');
        let local_path = self.root_dir.path().join(rel_path);
        if local_path.exists() && local_path.is_dir() {
            let mut entries = Vec::new();
            if let Ok(dir) = std::fs::read_dir(local_path) {
                for entry in dir.flatten() {
                    entries.push(entry.file_name().to_string_lossy().to_string());
                }
            }
            return Ok(entries);
        }

        // 3. Fallback for stopped container
        let out = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "docker cp {}:{} - | tar tf -",
                self.container_name, path
            ))
            .output();

        if let Some(o) = out.await.ok().filter(|o| o.status.success()) {
            let s = String::from_utf8_lossy(&o.stdout);
            return Ok(s
                .lines()
                .map(|l| l.trim_start_matches("./").trim_end_matches('/'))
                .filter(|l| !l.is_empty() && !l.contains('/'))
                .map(|l| l.to_string())
                .collect());
        }
        Ok(Vec::new())
    }

    fn remove_unit(&self, name: &str) {
        let filename = if name.contains('.') {
            name.to_string()
        } else {
            format!("{}.service", name)
        };
        let path = format!("/etc/runr/{}", filename);
        self.artifact_delete(&path);
    }

    async fn is_unit_present(&self, name: &str) -> SupervisorResult<bool> {
        let units = self.get_client().list_units().await?;
        Ok(units.iter().any(|u| u.name == name))
    }

    fn syslog_socket_path(&self) -> Option<&Path> {
        self.syslog_socket_path.as_deref()
    }

    fn syslog_default_dir(&self) -> Option<&Path> {
        self.syslog_default_dir.as_deref()
    }

    fn syslog_app_dir(&self, app_name: &str) -> Option<&Path> {
        self.syslog_app_dirs.get(app_name).map(|p| p.as_path())
    }

    fn get_output(&self) -> String {
        self.output.lock().unwrap().clone()
    }

    fn get_cgroup_dir(&self) -> &Path {
        &self.cgroup_dir
    }

    fn get_http_listen_api(&self) -> &str {
        &self.addr
    }

    fn get_proc_dir(&self) -> &Path {
        Path::new("/run/runr")
    }

    fn get_log_dir(&self) -> &Path {
        &self.log_dir
    }

    fn get_pid(&self) -> Option<u32> {
        self.process.as_ref().and_then(|p| p.id())
    }

    fn find_zombies(&self, cmd: &str) -> Vec<i32> {
        let out = std::process::Command::new("docker")
            .arg("exec")
            .arg(&self.container_name)
            .arg("sh")
            .arg("-c")
            .arg("for f in /proc/[0-9]*/stat; do cat $f 2>/dev/null; done")
            .output();

        let mut zombies = Vec::new();
        if let Some(o) = out.ok().filter(|o| o.status.success()) {
            let stdout = String::from_utf8_lossy(&o.stdout);
            for content in stdout.lines() {
                if let Some(last_paren) = content.rfind(')') {
                    let name_part = &content[content.find('(').unwrap_or(0) + 1..last_paren];
                    let state_part = &content[last_paren + 1..];
                    let mut fields = state_part.split_whitespace();
                    if let Some(state) = fields.next()
                        && state == "Z"
                        && name_part.contains(cmd)
                    {
                        let pid_part = &content[..content.find('(').unwrap_or(0)].trim();
                        if let Ok(pid) = pid_part.parse::<i32>() {
                            zombies.push(pid);
                        }
                    }
                }
            }
        }
        zombies
    }

    async fn send_syslog_message(&self, message: &str) -> SupervisorResult<()> {
        let mut child = Command::new("docker")
            .arg("exec")
            .arg("-i")
            .arg(&self.container_name)
            .arg("socat")
            .arg("-")
            .arg("UNIX-SENDTO:/etc/runr/syslog.sock")
            .stdin(std::process::Stdio::piped())
            .spawn()?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(message.as_bytes()).await?;
            stdin.flush().await?;
        }

        let status = child.wait().await?;
        if status.success() {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Failed to send syslog message via socat in container"
            ))
        }
    }

    async fn kill(&mut self) -> SupervisorResult<()> {
        self.stop().await
    }
}

impl Drop for ContainerSupervisor {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .arg("rm")
            .arg("-f")
            .arg(&self.container_name)
            .output();
    }
}
