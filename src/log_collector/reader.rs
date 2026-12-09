//! Log reader for tailing and following log files.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, BufReader};
use tokio::sync::mpsc;
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;

/// Reader for service log files.
/// Supports reading last N lines (tail) and following new lines (follow).
pub struct LogReader {
    directory: PathBuf,
}

/// Upper bound of what `tail` reads from one file. A multi-gigabyte log must
/// not be loaded into the supervisor's memory by a single request.
pub const MAX_TAIL_BYTES: u64 = 16 * 1024 * 1024;

impl LogReader {
    /// Create a new LogReader for the given log directory.
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// Get path to the current log file.
    pub fn current_log_path(&self) -> PathBuf {
        self.directory.join("current.log")
    }

    /// Read the last N lines from current.log.
    /// Returns error if the log file cannot be opened for reasons other than non-existence.
    /// If the file doesn't exist, returns an empty string.
    ///
    /// `lines == 0` returns everything that is in the file. Never more than the
    /// last [`MAX_TAIL_BYTES`] are read, so the result may start in the middle of
    /// a line for larger files.
    pub async fn tail(&self, lines: u64) -> Result<String> {
        let path = self.current_log_path();
        let mut file = match File::open(&path).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("failed to open log file: {}", path.display()));
            }
        };

        let metadata = file.metadata().await?;
        let file_size = metadata.len();

        if file_size == 0 {
            return Ok(String::new());
        }

        // Never look further back than this: the tail of a huge log is read, not all of it.
        let floor = file_size.saturating_sub(MAX_TAIL_BYTES);

        if lines == 0 {
            // Everything that is still inside the byte limit
            let mut result = vec![0u8; (file_size - floor) as usize];
            file.seek(SeekFrom::Start(floor)).await?;
            file.read_exact(&mut result).await?;
            return Ok(String::from_utf8_lossy(&result).into_owned());
        }

        let mut pos = file_size;
        let mut lines_found = 0;
        let mut buffer = vec![0u8; 8192];

        // Read backwards to find N+1 newlines (to get N lines)
        while pos > floor && lines_found < lines {
            let read_size = (pos - floor).min(buffer.len() as u64) as usize;
            pos -= read_size as u64;

            file.seek(SeekFrom::Start(pos)).await?;
            file.read_exact(&mut buffer[..read_size]).await?;

            for i in (0..read_size).rev() {
                if buffer[i] == b'\n' {
                    // Ignore the very last newline in the file for counting purposes
                    if pos + i as u64 != file_size - 1 {
                        lines_found += 1;
                        if lines_found >= lines {
                            // Found enough lines, pos + i is the position of the newline BEFORE the lines we want
                            let start_pos = pos + i as u64 + 1;
                            let mut result = vec![0u8; (file_size - start_pos) as usize];
                            file.seek(SeekFrom::Start(start_pos)).await?;
                            file.read_exact(&mut result).await?;
                            return Ok(String::from_utf8_lossy(&result).into_owned());
                        }
                    }
                }
            }
        }

        // If we're here, we reached the start of the file (or of the byte limit)
        // before finding N lines
        file.seek(SeekFrom::Start(pos)).await?;
        let mut result = vec![0u8; (file_size - pos) as usize];
        file.read_exact(&mut result).await?;
        Ok(String::from_utf8_lossy(&result).into_owned())
    }

    /// Follow the log file, streaming new lines as they appear.
    /// First outputs the last `initial_lines` lines, then streams new content.
    pub fn follow(
        &self,
        initial_lines: Option<u64>,
        poll_interval: Duration,
    ) -> impl Stream<Item = Result<String>> + use<> {
        let path = self.current_log_path();
        let initial = initial_lines.unwrap_or(10);

        let (tx, rx) = mpsc::channel::<Result<String>>(100);

        tokio::spawn(async move {
            if let Err(e) = follow_loop(path, initial, poll_interval, tx.clone()).await {
                let _ = tx.send(Err(e)).await;
            }
        });

        ReceiverStream::new(rx)
    }
}

async fn follow_loop(
    path: PathBuf,
    initial_lines: u64,
    poll_interval: Duration,
    tx: mpsc::Sender<Result<String>>,
) -> Result<()> {
    // Wait for file to exist
    let mut attempts = 0;
    while !path.exists() {
        attempts += 1;
        if attempts > 50 {
            // 50 * poll_interval timeout
            anyhow::bail!("log file not found: {}", path.display());
        }
        tokio::time::sleep(poll_interval).await;
    }

    let file = File::open(&path)
        .await
        .with_context(|| format!("failed to open log file: {}", path.display()))?;

    let mut reader = BufReader::new(file);
    let metadata = tokio::fs::metadata(&path).await?;
    let file_size = metadata.len();

    // Read initial lines using tail logic
    if initial_lines > 0 && file_size > 0 {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let log_reader = LogReader::new(dir.to_path_buf());
        match log_reader.tail(initial_lines).await {
            Ok(content) => {
                if !content.is_empty() {
                    for line in content.lines() {
                        let mut l = line.to_string();
                        l.push('\n');
                        if tx.send(Ok(l)).await.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e)).await;
                return Ok(());
            }
        }
    }

    // Seek to end for following
    reader.seek(SeekFrom::End(0)).await?;

    let mut line_buf = String::new();

    loop {
        line_buf.clear();
        match reader.read_line(&mut line_buf).await {
            Ok(0) => {
                // No new data, wait and retry
                tokio::time::sleep(poll_interval).await;

                // Check if file was rotated (size decreased or inode changed)
                if let Ok(new_meta) = tokio::fs::metadata(&path).await {
                    let current_pos = reader.stream_position().await.unwrap_or(0);
                    if new_meta.len() < current_pos {
                        // File was truncated/rotated, reopen from start
                        drop(reader);
                        let new_file = File::open(&path).await?;
                        reader = BufReader::new(new_file);
                    }
                }
            }
            Ok(_) => {
                if tx.send(Ok(line_buf.clone())).await.is_err() {
                    return Ok(()); // Receiver dropped
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e.into())).await;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[tokio::test]
    async fn should_tail_last_n_lines() {
        let dir = TempDir::new().unwrap();
        let log_path = dir.path().join("current.log");

        // Write test content
        {
            let mut file = std::fs::File::create(&log_path).unwrap();
            writeln!(file, "line 1").unwrap();
            writeln!(file, "line 2").unwrap();
            writeln!(file, "line 3").unwrap();
            writeln!(file, "line 4").unwrap();
            writeln!(file, "line 5").unwrap();
        }

        let reader = LogReader::new(dir.path().to_path_buf());

        // Test tail 3 lines
        let result = reader.tail(3).await.unwrap();
        assert_eq!(result, "line 3\nline 4\nline 5\n");
    }

    #[tokio::test]
    async fn should_tail_with_chunk_boundaries() {
        let dir = TempDir::new().unwrap();
        let log_path = dir.path().join("current.log");

        // We want to test chunk boundaries.
        let line = "A".repeat(100); // 100 bytes + \n = 101 bytes
        let num_lines = 200; // ~20KB total
        {
            let mut file = std::fs::File::create(&log_path).unwrap();
            for i in 0..num_lines {
                writeln!(file, "{:03}: {}", i, line).unwrap();
            }
        }

        let reader = LogReader::new(dir.path().to_path_buf());

        // Tail all lines to see if any are corrupted
        let result = reader.tail(num_lines as u64).await.unwrap();
        let lines: Vec<&str> = result.lines().collect();

        assert_eq!(lines.len(), num_lines);
        for (i, line) in lines.iter().enumerate() {
            let expected_prefix = format!("{:03}:", i);
            assert_eq!(
                &line[0..4],
                &expected_prefix,
                "Line {} is corrupted: {}",
                i,
                line
            );
        }
    }

    #[tokio::test]
    async fn should_return_empty_string_when_log_file_missing() {
        let dir = TempDir::new().unwrap();
        let reader = LogReader::new(dir.path().to_path_buf());

        let result = reader.tail(10).await.unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn should_handle_empty_log_file() {
        let dir = TempDir::new().unwrap();
        let log_path = dir.path().join("current.log");

        // Create empty file
        std::fs::File::create(&log_path).unwrap();

        let reader = LogReader::new(dir.path().to_path_buf());
        let result = reader.tail(10).await.unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn should_never_read_more_than_the_byte_limit() {
        let dir = TempDir::new().unwrap();
        let log_path = dir.path().join("current.log");
        let line = "x".repeat(1000) + "\n";
        let total_lines = (MAX_TAIL_BYTES / line.len() as u64) * 2;
        {
            let mut file = std::fs::File::create(&log_path).unwrap();
            for _ in 0..total_lines {
                file.write_all(line.as_bytes()).unwrap();
            }
        }

        let reader = LogReader::new(dir.path().to_path_buf());
        // More lines than the file has and lines=0 both used to load the whole file.
        for lines in [0, u64::MAX] {
            let result = reader.tail(lines).await.unwrap();
            assert!(
                result.len() as u64 <= MAX_TAIL_BYTES,
                "read {} bytes for lines={lines}",
                result.len()
            );
            // The most recent line is always there.
            assert!(result.ends_with(&line));
        }
    }

    #[tokio::test]
    async fn should_tail_all_lines_when_n_exceeds_file_lines() {
        let dir = TempDir::new().unwrap();
        let log_path = dir.path().join("current.log");

        {
            let mut file = std::fs::File::create(&log_path).unwrap();
            writeln!(file, "line 1").unwrap();
            writeln!(file, "line 2").unwrap();
        }

        let reader = LogReader::new(dir.path().to_path_buf());
        let result = reader.tail(100).await.unwrap();
        assert!(result.contains("line 1"));
        assert!(result.contains("line 2"));
    }
}
