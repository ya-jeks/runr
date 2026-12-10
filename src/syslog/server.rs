//! Unix socket syslog server.

use std::os::unix::fs::FileTypeExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::UnixDatagram;
use tokio::sync::Notify;
use tracing::{debug, error, info, warn};

use crate::config::syslog::SyslogConfig;
use crate::log_collector::LogStream;
use crate::log_collector::error_throttle::ErrorThrottle;
use crate::log_collector::pool::get_buffer;

use super::parser::{ParsedSyslogMessage, parse_syslog};
use super::router::SyslogRouter;

/// Syslog server that listens on a Unix datagram socket.
pub struct SyslogServer {
    socket_path: PathBuf,
    router: SyslogRouter,
    shutdown: AtomicBool,
    shutdown_notify: Notify,
}

impl SyslogServer {
    /// Create a new syslog server from configuration.
    pub fn new(config: SyslogConfig) -> Result<Self> {
        let router = SyslogRouter::new(&config)?;

        Ok(Self {
            socket_path: config.listen,
            router,
            shutdown: AtomicBool::new(false),
            shutdown_notify: Notify::new(),
        })
    }

    /// Run the syslog server (infinite loop receiving messages).
    pub async fn run(&self) -> Result<()> {
        // A stale socket of a previous run is replaced. Anything else at that path
        // (a regular file, another daemon's live socket) is left alone.
        match std::fs::symlink_metadata(&self.socket_path) {
            Ok(meta) if meta.file_type().is_socket() => {
                std::fs::remove_file(&self.socket_path).with_context(|| {
                    format!("failed to remove old socket: {:?}", self.socket_path)
                })?;
            }
            Ok(_) => anyhow::bail!(
                "refusing to replace {} (not a socket) with the syslog socket",
                self.socket_path.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("failed to inspect {:?}", self.socket_path));
            }
        }

        // Create parent directory if needed
        if let Some(parent) = self.socket_path.parent()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create socket directory: {:?}", parent))?;
        }

        let socket = UnixDatagram::bind(&self.socket_path)
            .with_context(|| format!("failed to bind socket: {:?}", self.socket_path))?;

        // Same as /dev/log of a regular syslog daemon: writable for every user in
        // the container, so that services running as `User=` can send their logs.
        // A socket created with the default umask (0755) would reject them.
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) =
                std::fs::set_permissions(&self.socket_path, std::fs::Permissions::from_mode(0o666))
            {
                warn!(
                    path = %self.socket_path.display(),
                    error = %e,
                    "cannot make the syslog socket writable for every user; services running as another user may fail to log"
                );
            }
        }

        info!(path = %self.socket_path.display(), "syslog server started");

        // Error throttling for write failures
        let mut write_throttle = ErrorThrottle::new(Duration::from_secs(5));
        let buffer_size = crate::log_collector::pool::get_log_buffer_size();

        loop {
            // Check for shutdown
            if self.shutdown.load(Ordering::Relaxed) {
                info!("syslog server shutting down");
                break;
            }

            // Use pooled buffer for receiving
            let mut buf = get_buffer();
            buf.resize(buffer_size, 0);

            // Use select to allow shutdown during recv
            tokio::select! {
                result = socket.recv(&mut buf) => {
                    match result {
                        Ok(n) => {
                            if n == 0 {
                                continue;
                            }

                            // Parse the syslog message
                            let msg = parse_syslog(&buf[..n]);

                            // Get the appropriate sink
                            let sink = self.router.get_sink(msg.appname.as_deref());

                            // Format the message for output
                            let formatted = self.format_message(&msg, &buf[..n]);

                            // Write to sink (best-effort, drop if fails)
                            if let Err(e) = sink.write(LogStream::Stdout, formatted.as_bytes()).await {
                                write_throttle.record_dropped(formatted.len() as u64);
                                if write_throttle.should_log() {
                                    let dropped = write_throttle.take_dropped();
                                    error!(
                                        error = %e,
                                        dropped_bytes = dropped,
                                        "syslog sink write failed; dropping messages (throttled)"
                                    );
                                }
                            } else {
                                debug!(
                                    appname = ?msg.appname,
                                    len = n,
                                    "processed syslog message"
                                );
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "syslog recv error");
                            // Brief pause before retrying on error
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                }
                _ = self.shutdown_notify.notified() => {
                    info!("syslog server received shutdown signal");
                    break;
                }
            }
        }

        // Cleanup socket file
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }

        Ok(())
    }

    /// Signal the server to shut down gracefully.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.shutdown_notify.notify_one();
    }

    /// Format a parsed syslog message for output.
    fn format_message(&self, msg: &ParsedSyslogMessage, raw: &[u8]) -> String {
        // If we have structured data, format it nicely
        if msg.timestamp.is_some() || msg.hostname.is_some() || msg.appname.is_some() {
            let timestamp = msg
                .timestamp
                .map(|t| t.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
                .unwrap_or_else(|| {
                    chrono::Utc::now()
                        .format("%Y-%m-%d %H:%M:%S%.3f")
                        .to_string()
                });

            let hostname = msg.hostname.as_deref().unwrap_or("-");
            let appname = msg.appname.as_deref().unwrap_or("-");

            // Format facility.severity if available (e.g., "4.2" for auth.crit)
            let priority = match (msg.facility, msg.severity) {
                (Some(f), Some(s)) => format!("<{}.{}>", f, s),
                _ => String::new(),
            };

            if priority.is_empty() {
                format!("{} {} {}: {}\n", timestamp, hostname, appname, msg.message)
            } else {
                format!(
                    "{} {} {} {}: {}\n",
                    timestamp, priority, hostname, appname, msg.message
                )
            }
        } else {
            // Fall back to raw message with newline
            let raw_str = String::from_utf8_lossy(raw);
            if raw_str.ends_with('\n') {
                raw_str.to_string()
            } else {
                format!("{}\n", raw_str)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::syslog::{SyslogDefault, SyslogRule};
    use std::sync::Arc;
    use tempfile::TempDir;

    fn create_test_config(temp_dir: &TempDir) -> SyslogConfig {
        let socket_path = temp_dir.path().join("test.sock");
        let default_dir = temp_dir.path().join("logs");

        SyslogConfig {
            listen: socket_path,
            rules: vec![],
            default: SyslogDefault {
                directory: default_dir,
                max_size: 10 * 1024 * 1024,
                max_count: 7,
                max_age: Duration::from_secs(86400),
            },
        }
    }

    #[test]
    fn should_create_server_from_config() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);

        let server = SyslogServer::new(config);
        assert!(server.is_ok());
    }

    #[tokio::test]
    async fn should_start_and_shutdown_server() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);

        let server = Arc::new(SyslogServer::new(config).expect("should create server"));
        let server_clone = server.clone();

        // Start server in background
        let handle = tokio::spawn(async move { server_clone.run().await });

        // Give server time to start
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Shutdown
        server.shutdown();

        // Wait for server to stop
        let result = tokio::time::timeout(Duration::from_secs(2), handle).await;
        assert!(result.is_ok(), "server should shutdown within timeout");
    }

    #[tokio::test]
    async fn should_replace_stale_socket_and_make_it_writable_for_everyone() {
        use std::os::unix::fs::PermissionsExt;

        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);
        let socket_path = config.listen.clone();

        // A regular file at the socket path must not be deleted.
        std::fs::write(&socket_path, b"not a socket").expect("write file");
        let server = SyslogServer::new(config).expect("should create server");
        let err = server
            .run()
            .await
            .expect_err("must refuse to replace a regular file");
        assert!(err.to_string().contains("refusing to replace"), "{err}");
        assert_eq!(std::fs::read(&socket_path).unwrap(), b"not a socket");
        std::fs::remove_file(&socket_path).unwrap();

        // A stale socket of a previous run is replaced.
        let stale = UnixDatagram::bind(&socket_path).expect("bind stale socket");
        drop(stale);

        let config = create_test_config(&temp_dir);
        let server = Arc::new(SyslogServer::new(config).expect("should create server"));
        let server_clone = server.clone();
        let handle = tokio::spawn(async move { server_clone.run().await });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mode = std::fs::metadata(&socket_path)
            .expect("socket exists")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o666, "services of other users must be able to write");

        server.shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }

    #[tokio::test]
    async fn should_receive_and_route_message() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let socket_path = temp_dir.path().join("test.sock");
        let default_dir = temp_dir.path().join("logs");

        let config = SyslogConfig {
            listen: socket_path.clone(),
            rules: vec![SyslogRule {
                name: "myapp".to_string(),
                appname: "myapp".to_string(),
                directory: temp_dir.path().join("myapp"),
                max_size: 10 * 1024 * 1024,
                max_count: 5,
                max_age: Duration::from_secs(86400),
            }],
            default: SyslogDefault {
                directory: default_dir,
                max_size: 10 * 1024 * 1024,
                max_count: 7,
                max_age: Duration::from_secs(86400),
            },
        };

        let server = Arc::new(SyslogServer::new(config).expect("should create server"));
        let server_clone = server.clone();

        // Start server in background
        let handle = tokio::spawn(async move { server_clone.run().await });

        // Give server time to start
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Send a test message
        let client = UnixDatagram::unbound().expect("failed to create client socket");
        let msg = b"<13>Oct 11 22:14:15 localhost myapp: test message";
        client
            .send_to(msg, &socket_path)
            .await
            .expect("failed to send");

        // Give server time to process
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Shutdown
        server.shutdown();

        // Wait for server to stop
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }
}
