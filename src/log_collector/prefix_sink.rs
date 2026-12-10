use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use anyhow::Result;
use chrono::Timelike;
use tokio::sync::Mutex;

use crate::log_collector::LogStream;
use crate::log_collector::sink::LogSink;

// Default maximum line length before forced flush (8 KiB)
const DEFAULT_MAX_LINE_LENGTH: usize = 8192;

/// Shared mutable state for dynamic prefix placeholders (%p, %R).
///
/// PID is unknown at sink creation time, and both PID and restart count
/// change on restart. Uses lock-free atomics for zero-overhead reads.
pub struct DynamicPrefixContext {
    /// Process PID. 0 = not yet spawned (renders as "?").
    pub pid: AtomicI32,
    /// Restart counter. 0 on first run.
    pub restarts: AtomicU64,
}

impl DynamicPrefixContext {
    pub fn new() -> Self {
        Self {
            pid: AtomicI32::new(0),
            restarts: AtomicU64::new(0),
        }
    }
}

impl Default for DynamicPrefixContext {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for DynamicPrefixContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicPrefixContext")
            .field("pid", &self.pid.load(Ordering::Relaxed))
            .field("restarts", &self.restarts.load(Ordering::Relaxed))
            .finish()
    }
}

/// Parsed prefix pattern component.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PrefixPart {
    Literal(Vec<u8>),
    ServiceName,
    Time,
    Date,
    IsoTimestamp,
    UnixEpoch,
    Pid,
    Stream,
    RestartCount,
}

/// Pre-parsed prefix template. Rendering allocates only for the scratch buffer.
#[derive(Debug, Clone)]
pub struct PrefixTemplate {
    parts: Vec<PrefixPart>,
    /// Service name pre-encoded as bytes (zero-copy at render time).
    service_name: Vec<u8>,
    /// Shared dynamic context for %p and %R placeholders.
    context: Option<Arc<DynamicPrefixContext>>,
    /// Whether any part requires current time (computed at parse time).
    needs_time: bool,
}

impl PrefixTemplate {
    /// Parse a prefix pattern string.
    ///
    /// Supported placeholders:
    /// - `%s` — service name
    /// - `%T` — timestamp HH:MM:SS.mmm
    /// - `%d` — date YYYY-MM-DD
    /// - `%I` — ISO 8601 timestamp with timezone
    /// - `%U` — Unix epoch seconds.milliseconds
    /// - `%S` — stream indicator (O=stdout, E=stderr)
    /// - `%p` — process PID (or "?" if not yet spawned)
    /// - `%R` — restart count
    /// - `%%` — literal `%`
    pub fn parse(pattern: &str, service_name: &str) -> Result<Self> {
        Self::parse_with_context(pattern, service_name, None)
    }

    /// Parse with an optional dynamic context for %p and %R placeholders.
    pub fn parse_with_context(
        pattern: &str,
        service_name: &str,
        context: Option<Arc<DynamicPrefixContext>>,
    ) -> Result<Self> {
        let mut parts = Vec::new();
        let bytes = pattern.as_bytes();
        let mut i = 0;
        let mut literal = Vec::new();

        while i < bytes.len() {
            if bytes[i] == b'%' {
                if i + 1 >= bytes.len() {
                    return Err(anyhow::anyhow!(
                        "invalid prefix pattern: trailing '%' at end"
                    ));
                }
                match bytes[i + 1] {
                    b's' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::ServiceName);
                        i += 2;
                    }
                    b'T' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::Time);
                        i += 2;
                    }
                    b'd' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::Date);
                        i += 2;
                    }
                    b'I' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::IsoTimestamp);
                        i += 2;
                    }
                    b'U' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::UnixEpoch);
                        i += 2;
                    }
                    b'S' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::Stream);
                        i += 2;
                    }
                    b'p' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::Pid);
                        i += 2;
                    }
                    b'R' => {
                        if !literal.is_empty() {
                            parts.push(PrefixPart::Literal(std::mem::take(&mut literal)));
                        }
                        parts.push(PrefixPart::RestartCount);
                        i += 2;
                    }
                    b'%' => {
                        literal.push(b'%');
                        i += 2;
                    }
                    ch => {
                        return Err(anyhow::anyhow!(
                            "invalid prefix pattern: unknown placeholder '%{}'",
                            ch as char
                        ));
                    }
                }
            } else {
                literal.push(bytes[i]);
                i += 1;
            }
        }
        if !literal.is_empty() {
            parts.push(PrefixPart::Literal(literal));
        }

        let needs_time = parts.iter().any(|p| {
            matches!(
                p,
                PrefixPart::Time
                    | PrefixPart::Date
                    | PrefixPart::IsoTimestamp
                    | PrefixPart::UnixEpoch
            )
        });

        Ok(Self {
            parts,
            service_name: service_name.as_bytes().to_vec(),
            context,
            needs_time,
        })
    }

    /// Render the prefix into a byte vector.
    ///
    /// Time is computed once per render call (not per placeholder).
    fn render(&self, buf: &mut Vec<u8>, stream: LogStream) {
        // Single syscall for all time-based placeholders
        let now = if self.needs_time {
            Some(chrono::Local::now())
        } else {
            None
        };

        for part in &self.parts {
            match part {
                PrefixPart::Literal(lit) => buf.extend_from_slice(lit),
                PrefixPart::ServiceName => buf.extend_from_slice(&self.service_name),
                PrefixPart::Time => {
                    let now = now.as_ref().unwrap();
                    let _ = std::fmt::Write::write_fmt(
                        &mut WriteToBuf(buf),
                        format_args!(
                            "{:02}:{:02}:{:02}.{:03}",
                            now.hour(),
                            now.minute(),
                            now.second(),
                            now.nanosecond() / 1_000_000
                        ),
                    );
                }
                PrefixPart::Date => {
                    let now = now.as_ref().unwrap();
                    let _ = std::fmt::Write::write_fmt(
                        &mut WriteToBuf(buf),
                        format_args!("{}", now.format("%Y-%m-%d")),
                    );
                }
                PrefixPart::IsoTimestamp => {
                    let now = now.as_ref().unwrap();
                    let _ = std::fmt::Write::write_fmt(
                        &mut WriteToBuf(buf),
                        format_args!("{}", now.format("%Y-%m-%dT%H:%M:%S%.3f%:z")),
                    );
                }
                PrefixPart::UnixEpoch => {
                    let now = now.as_ref().unwrap();
                    let ts = now.timestamp();
                    let ms = now.nanosecond() / 1_000_000;
                    let _ = std::fmt::Write::write_fmt(
                        &mut WriteToBuf(buf),
                        format_args!("{}.{:03}", ts, ms),
                    );
                }
                PrefixPart::Stream => {
                    buf.push(match stream {
                        LogStream::Stdout => b'O',
                        LogStream::Stderr => b'E',
                    });
                }
                PrefixPart::Pid => {
                    if let Some(ctx) = &self.context {
                        let pid = ctx.pid.load(Ordering::Relaxed);
                        if pid == 0 {
                            buf.push(b'?');
                        } else {
                            let _ = std::fmt::Write::write_fmt(
                                &mut WriteToBuf(buf),
                                format_args!("{}", pid),
                            );
                        }
                    } else {
                        buf.push(b'?');
                    }
                }
                PrefixPart::RestartCount => {
                    if let Some(ctx) = &self.context {
                        let count = ctx.restarts.load(Ordering::Relaxed);
                        let _ = std::fmt::Write::write_fmt(
                            &mut WriteToBuf(buf),
                            format_args!("{}", count),
                        );
                    } else {
                        buf.push(b'0');
                    }
                }
            }
        }
    }
}

/// Adapter to write `fmt::Arguments` into a `Vec<u8>` without allocating a String.
struct WriteToBuf<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for WriteToBuf<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

/// Fixed-capacity line accumulator. Reuses allocation via `clear()`.
struct LineBuf {
    data: Vec<u8>,
    max_line_length: usize,
}

impl LineBuf {
    fn new(max_line_length: usize) -> Self {
        Self {
            data: Vec::with_capacity(max_line_length),
            max_line_length,
        }
    }
}

/// Line-aware prefix decorator for `LogSink`.
///
/// Wraps an inner sink and prepends a configurable prefix to every output line.
/// Maintains separate line buffers for stdout and stderr to avoid cross-contamination.
pub struct PrefixSink {
    inner: Arc<dyn LogSink>,
    template: PrefixTemplate,
    stdout_buf: Mutex<LineBuf>,
    stderr_buf: Mutex<LineBuf>,
}

impl PrefixSink {
    pub fn new(inner: Arc<dyn LogSink>, template: PrefixTemplate) -> Self {
        Self {
            inner,
            template,
            stdout_buf: Mutex::new(LineBuf::new(DEFAULT_MAX_LINE_LENGTH)),
            stderr_buf: Mutex::new(LineBuf::new(DEFAULT_MAX_LINE_LENGTH)),
        }
    }

    #[cfg(test)]
    fn with_max_line_length(
        inner: Arc<dyn LogSink>,
        template: PrefixTemplate,
        max_line_length: usize,
    ) -> Self {
        Self {
            inner,
            template,
            stdout_buf: Mutex::new(LineBuf::new(max_line_length)),
            stderr_buf: Mutex::new(LineBuf::new(max_line_length)),
        }
    }

    /// Write a single prefixed line to the inner sink.
    ///
    /// A write error is returned to the caller. The caller keeps reading the
    /// service output (so the service is never blocked) and reports the lost
    /// bytes; swallowing the error here would make a full disk completely silent.
    async fn write_prefixed_line(
        &self,
        stream: LogStream,
        line_data: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<()> {
        scratch.clear();
        self.template.render(scratch, stream);
        scratch.extend_from_slice(line_data);
        if !line_data.ends_with(b"\n") {
            scratch.push(b'\n');
        }
        self.inner.write(stream, scratch).await
    }
}

#[async_trait::async_trait]
impl LogSink for PrefixSink {
    async fn write(&self, stream: LogStream, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }

        let mut buf = match stream {
            LogStream::Stdout => self.stdout_buf.lock().await,
            LogStream::Stderr => self.stderr_buf.lock().await,
        };
        let max_len = buf.max_line_length;

        let mut scratch = Vec::with_capacity(256);
        let mut start = 0;

        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                // Complete line: partial_buf + chunk[start..=i]
                let chunk = &bytes[start..i]; // exclude the \n itself
                if buf.data.is_empty() {
                    // Fast path: entire line in one chunk
                    self.write_prefixed_line(stream, chunk, &mut scratch)
                        .await?;
                } else {
                    buf.data.extend_from_slice(chunk);
                    let line_data: Vec<u8> = std::mem::take(&mut buf.data);
                    // Restore capacity for reuse
                    buf.data = Vec::with_capacity(max_len);
                    self.write_prefixed_line(stream, &line_data, &mut scratch)
                        .await?;
                }
                start = i + 1;
            }
        }

        // Remainder after last \n → accumulate in LineBuf
        if start < bytes.len() {
            buf.data.extend_from_slice(&bytes[start..]);
        }

        // Truncation guard: if buffer exceeds max, force flush
        if buf.data.len() >= max_len {
            let line_data: Vec<u8> = std::mem::take(&mut buf.data);
            buf.data = Vec::with_capacity(max_len);
            self.write_prefixed_line(stream, &line_data, &mut scratch)
                .await?;
        }

        Ok(())
    }

    async fn flush(&self) -> Result<()> {
        let mut scratch = Vec::with_capacity(256);
        let mut first_error = None;

        // Flush stdout partial line
        {
            let mut buf = self.stdout_buf.lock().await;
            if !buf.data.is_empty() {
                let max_len = buf.max_line_length;
                let line_data: Vec<u8> = std::mem::take(&mut buf.data);
                buf.data = Vec::with_capacity(max_len);
                if let Err(e) = self
                    .write_prefixed_line(LogStream::Stdout, &line_data, &mut scratch)
                    .await
                    && first_error.is_none()
                {
                    first_error = Some(e);
                }
            }
        }

        // Flush stderr partial line
        {
            let mut buf = self.stderr_buf.lock().await;
            if !buf.data.is_empty() {
                let max_len = buf.max_line_length;
                let line_data: Vec<u8> = std::mem::take(&mut buf.data);
                buf.data = Vec::with_capacity(max_len);
                if let Err(e) = self
                    .write_prefixed_line(LogStream::Stderr, &line_data, &mut scratch)
                    .await
                    && first_error.is_none()
                {
                    first_error = Some(e);
                }
            }
        }

        let flushed = self.inner.flush().await;
        match first_error {
            Some(e) => Err(e),
            None => flushed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// Mock sink that collects all writes as byte vectors.
    struct MockSink {
        writes: StdMutex<Vec<Vec<u8>>>,
        fail_on_write: StdMutex<bool>,
    }

    impl MockSink {
        fn new() -> Self {
            Self {
                writes: StdMutex::new(Vec::new()),
                fail_on_write: StdMutex::new(false),
            }
        }

        fn set_fail(&self, fail: bool) {
            *self.fail_on_write.lock().unwrap() = fail;
        }

        fn take_writes(&self) -> Vec<Vec<u8>> {
            std::mem::take(&mut *self.writes.lock().unwrap())
        }
    }

    #[async_trait::async_trait]
    impl LogSink for MockSink {
        async fn write(&self, _stream: LogStream, bytes: &[u8]) -> Result<()> {
            if *self.fail_on_write.lock().unwrap() {
                return Err(anyhow::anyhow!("mock write error"));
            }
            self.writes.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
    }

    /// Helper: create a PrefixSink with a simple literal prefix "PRE:" for testing.
    fn make_prefix_sink(mock: Arc<MockSink>) -> PrefixSink {
        let tpl = PrefixTemplate::parse("PRE:", "test").unwrap();
        PrefixSink::new(mock, tpl)
    }

    fn make_prefix_sink_with_max(mock: Arc<MockSink>, max: usize) -> PrefixSink {
        let tpl = PrefixTemplate::parse("PRE:", "test").unwrap();
        PrefixSink::with_max_line_length(mock, tpl, max)
    }

    #[tokio::test]
    async fn should_prefix_complete_lines() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"line1\nline2\n")
            .await
            .unwrap();

        let writes = mock.take_writes();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0], b"PRE:line1\n");
        assert_eq!(writes[1], b"PRE:line2\n");
    }

    #[tokio::test]
    async fn should_buffer_partial_line() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"partial").await.unwrap();
        assert!(mock.take_writes().is_empty(), "no writes for partial line");

        sink.write(LogStream::Stdout, b" end\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:partial end\n");
    }

    #[tokio::test]
    async fn should_truncate_at_max_line_length() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 16);

        // Write 20 bytes without newline — exceeds max_line_length of 16
        let data = vec![b'X'; 20];
        sink.write(LogStream::Stdout, &data).await.unwrap();

        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1, "should force-flush once");
        // The flushed line should contain the data + prefix
        assert!(writes[0].starts_with(b"PRE:"));
        assert!(writes[0].ends_with(b"\n"));
    }

    #[tokio::test]
    async fn should_handle_empty_input() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"").await.unwrap();
        assert!(mock.take_writes().is_empty());
    }

    #[tokio::test]
    async fn should_flush_partial_on_flush() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"partial").await.unwrap();
        assert!(mock.take_writes().is_empty());

        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:partial\n");
    }

    #[tokio::test]
    async fn should_separate_stdout_stderr_buffers() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        // Interleave partial writes to stdout and stderr
        sink.write(LogStream::Stdout, b"out-").await.unwrap();
        sink.write(LogStream::Stderr, b"err-").await.unwrap();
        sink.write(LogStream::Stdout, b"data\n").await.unwrap();
        sink.write(LogStream::Stderr, b"data\n").await.unwrap();

        let writes = mock.take_writes();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0], b"PRE:out-data\n");
        assert_eq!(writes[1], b"PRE:err-data\n");
    }

    #[tokio::test]
    async fn should_continue_on_inner_write_error() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        mock.set_fail(true);
        // The failure is reported (instead of being swallowed silently) ...
        assert!(sink.write(LogStream::Stdout, b"fail\n").await.is_err());

        // After clearing failure, should work again
        mock.set_fail(false);
        sink.write(LogStream::Stdout, b"ok\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:ok\n");
    }

    #[tokio::test]
    async fn should_handle_multiple_newlines_in_chunk() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"a\nb\nc\n").await.unwrap();

        let writes = mock.take_writes();
        assert_eq!(writes.len(), 3);
        assert_eq!(writes[0], b"PRE:a\n");
        assert_eq!(writes[1], b"PRE:b\n");
        assert_eq!(writes[2], b"PRE:c\n");
    }

    // --- PrefixTemplate tests ---

    #[test]
    fn should_parse_template_with_placeholders() {
        let tpl = PrefixTemplate::parse("[%T %s] ", "myservice").unwrap();
        // parts: "[", Time, " ", ServiceName, "] "
        assert_eq!(tpl.parts.len(), 5);
        assert_eq!(tpl.parts[0], PrefixPart::Literal(b"[".to_vec()));
        assert_eq!(tpl.parts[1], PrefixPart::Time);
        assert_eq!(tpl.parts[2], PrefixPart::Literal(b" ".to_vec()));
        assert_eq!(tpl.parts[3], PrefixPart::ServiceName);
        assert_eq!(tpl.parts[4], PrefixPart::Literal(b"] ".to_vec()));
    }

    #[test]
    fn should_reject_unknown_placeholder() {
        let err = PrefixTemplate::parse("%x", "svc").unwrap_err();
        assert!(err.to_string().contains("unknown placeholder"));
    }

    #[test]
    fn should_handle_escaped_percent() {
        let tpl = PrefixTemplate::parse("100%%:", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::Literal(b"100%:".to_vec()));
    }

    #[test]
    fn should_handle_no_placeholders() {
        let tpl = PrefixTemplate::parse("PREFIX:", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::Literal(b"PREFIX:".to_vec()));
    }

    #[test]
    fn should_render_service_name() {
        let tpl = PrefixTemplate::parse("[%s] ", "myapp").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[myapp] ");
    }

    #[test]
    fn should_render_time_in_expected_format() {
        let tpl = PrefixTemplate::parse("%T", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        let s = std::str::from_utf8(&buf).unwrap();
        // Should match HH:MM:SS.mmm pattern
        assert_eq!(s.len(), 12, "time format should be 12 chars: {}", s);
        assert_eq!(&s[2..3], ":");
        assert_eq!(&s[5..6], ":");
        assert_eq!(&s[8..9], ".");
    }

    // ---------------------------------------------------------------
    // Deep edge-case tests
    // ---------------------------------------------------------------

    #[tokio::test]
    async fn should_handle_bare_newline() {
        // A single \n should produce a prefixed empty line
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:\n");
    }

    #[tokio::test]
    async fn should_handle_consecutive_newlines() {
        // "\n\n\n" → 3 empty prefixed lines
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"\n\n\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 3);
        for w in &writes {
            assert_eq!(w.as_slice(), b"PRE:\n");
        }
    }

    #[tokio::test]
    async fn should_handle_single_byte_writes() {
        // Feed one byte at a time: 'h', 'i', '\n' → one prefixed line "hi"
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"h").await.unwrap();
        sink.write(LogStream::Stdout, b"i").await.unwrap();
        assert!(mock.take_writes().is_empty());

        sink.write(LogStream::Stdout, b"\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:hi\n");
    }

    #[tokio::test]
    async fn should_handle_newline_at_chunk_boundary() {
        // Partial "abc" then "\nxyz\n" — two lines: "abc" and "xyz"
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"abc").await.unwrap();
        assert!(mock.take_writes().is_empty());

        sink.write(LogStream::Stdout, b"\nxyz\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0], b"PRE:abc\n");
        assert_eq!(writes[1], b"PRE:xyz\n");
    }

    #[tokio::test]
    async fn should_handle_data_after_newline_without_trailing_newline() {
        // "line1\npartial" → one line flushed, "partial" buffered
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"line1\npartial")
            .await
            .unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:line1\n");

        // Flush remaining partial
        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:partial\n");
    }

    #[tokio::test]
    async fn should_truncate_exactly_at_max_line_length() {
        // Write exactly max_line_length bytes without newline → force flush
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 8);

        let data = vec![b'A'; 8]; // exactly max
        sink.write(LogStream::Stdout, &data).await.unwrap();

        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert!(writes[0].starts_with(b"PRE:"));
        // Should contain all 8 bytes + prefix + \n
        assert_eq!(&writes[0][4..12], &[b'A'; 8]);
        assert_eq!(writes[0][12], b'\n');
    }

    #[tokio::test]
    async fn should_not_truncate_just_below_max_line_length() {
        // Write max-1 bytes without newline → still buffered, not flushed
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 8);

        let data = vec![b'B'; 7]; // one below max
        sink.write(LogStream::Stdout, &data).await.unwrap();

        let writes = mock.take_writes();
        assert!(writes.is_empty(), "should still be buffered");

        // Verify it's flushed on explicit flush
        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(&writes[0], b"PRE:BBBBBBB\n");
    }

    #[tokio::test]
    async fn should_handle_truncation_then_continue() {
        // Exceed max, force flush, then continue accumulating
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 4);

        // 5 bytes → exceeds max(4) → force flush
        sink.write(LogStream::Stdout, b"12345").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);

        // Continue with new data ending in \n
        sink.write(LogStream::Stdout, b"ok\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:ok\n");
    }

    #[tokio::test]
    async fn should_handle_multiple_truncations_in_one_call() {
        // Write 3x max_line_length without any \n
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 4);

        // 12 bytes, no newlines, max=4
        // After scanning all 12 bytes (no \n found), remainder = 12 bytes → >= 4 → force flush
        // But note: truncation only happens once at the end of write()
        sink.write(LogStream::Stdout, b"123456789012")
            .await
            .unwrap();
        let writes = mock.take_writes();
        // One force flush with all 12 bytes
        assert_eq!(writes.len(), 1);
        assert!(writes[0].starts_with(b"PRE:"));
        assert!(writes[0].ends_with(b"\n"));
    }

    #[tokio::test]
    async fn should_clear_buffer_on_inner_error_during_partial() {
        // Accumulate partial, then complete line with inner error → buffer cleared
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"buffered").await.unwrap();
        mock.set_fail(true);
        assert!(sink.write(LogStream::Stdout, b"-end\n").await.is_err());
        mock.set_fail(false);

        // Buffer should be cleared after error, no leftover data
        sink.write(LogStream::Stdout, b"fresh\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:fresh\n");
    }

    #[tokio::test]
    async fn should_handle_inner_error_during_truncation_flush() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 4);

        mock.set_fail(true);
        // Exceeds max → force flush → inner error → reported, data dropped
        assert!(sink.write(LogStream::Stdout, b"XXXXXX").await.is_err());
        mock.set_fail(false);

        // Should recover cleanly
        sink.write(LogStream::Stdout, b"ok\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:ok\n");
    }

    #[tokio::test]
    async fn should_flush_both_streams_independently() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"out").await.unwrap();
        sink.write(LogStream::Stderr, b"err").await.unwrap();
        assert!(mock.take_writes().is_empty());

        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0], b"PRE:out\n");
        assert_eq!(writes[1], b"PRE:err\n");
    }

    #[tokio::test]
    async fn should_not_write_on_double_flush() {
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"data").await.unwrap();
        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);

        // Second flush should produce no writes
        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert!(writes.is_empty(), "double flush should produce no writes");
    }

    #[tokio::test]
    async fn should_handle_binary_data() {
        // Non-UTF8 binary data should pass through without issue
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        let binary = [0x00, 0xFF, 0x80, 0xFE, b'\n'];
        sink.write(LogStream::Stdout, &binary).await.unwrap();

        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert!(writes[0].starts_with(b"PRE:"));
        assert_eq!(&writes[0][4..8], &[0x00, 0xFF, 0x80, 0xFE]);
        assert_eq!(writes[0][8], b'\n');
    }

    #[tokio::test]
    async fn should_handle_windows_crlf_line_endings() {
        // \r\n — the \r should be kept as line data, only \n is the delimiter
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"line\r\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        // \r is part of line data
        assert_eq!(writes[0], b"PRE:line\r\n");
    }

    #[tokio::test]
    async fn should_handle_large_single_line_with_newline() {
        // 64 KiB line terminated with \n — should go through as one write
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone()); // default max = 8192

        let mut data = vec![b'X'; 65536];
        data.push(b'\n');
        sink.write(LogStream::Stdout, &data).await.unwrap();

        let writes = mock.take_writes();
        // The line itself is complete (has \n), so it goes through even though > max_line_length
        // because \n delimiter is found before the truncation check
        assert_eq!(writes.len(), 1);
        assert!(writes[0].starts_with(b"PRE:"));
        assert!(writes[0].ends_with(b"\n"));
        assert_eq!(writes[0].len(), 4 + 65536 + 1); // prefix + data + \n
    }

    #[tokio::test]
    async fn should_handle_incremental_fill_to_max_then_newline() {
        // Fill buffer up to max_line_length-1, then send \n
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 8);

        // Write 7 bytes (one below max)
        sink.write(LogStream::Stdout, b"1234567").await.unwrap();
        assert!(mock.take_writes().is_empty());

        // Newline completes the line
        sink.write(LogStream::Stdout, b"\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:1234567\n");
    }

    #[tokio::test]
    async fn should_handle_incremental_fill_past_max() {
        // Fill buffer incrementally past max_line_length
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink_with_max(mock.clone(), 8);

        // Write 4 bytes
        sink.write(LogStream::Stdout, b"AAAA").await.unwrap();
        assert!(mock.take_writes().is_empty());

        // Write 5 more → total 9, exceeds max(8) → force flush
        sink.write(LogStream::Stdout, b"BBBBB").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert!(writes[0].starts_with(b"PRE:"));
        assert!(writes[0].ends_with(b"\n"));
        // All 9 bytes should be in the flushed data
        let data_part = &writes[0][4..writes[0].len() - 1]; // strip prefix and \n
        assert_eq!(data_part, b"AAAABBBBB");
    }

    #[tokio::test]
    async fn should_handle_mixed_complete_and_partial_with_newline_at_end() {
        // "aaa\nbbb\nccc" → 2 complete lines, "ccc" buffered
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        sink.write(LogStream::Stdout, b"aaa\nbbb\nccc")
            .await
            .unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0], b"PRE:aaa\n");
        assert_eq!(writes[1], b"PRE:bbb\n");

        // "ccc" is still buffered
        sink.flush().await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"PRE:ccc\n");
    }

    #[tokio::test]
    async fn should_handle_only_newlines_in_partial_chunks() {
        // Feed newlines one at a time
        let mock = Arc::new(MockSink::new());
        let sink = make_prefix_sink(mock.clone());

        for _ in 0..5 {
            sink.write(LogStream::Stdout, b"\n").await.unwrap();
        }
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 5);
        for w in &writes {
            assert_eq!(w.as_slice(), b"PRE:\n");
        }
    }

    #[tokio::test]
    async fn should_prefix_with_service_name_placeholder() {
        // Verify %s renders the service name
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("[%s] ", "my-service").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"hello\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"[my-service] hello\n");
    }

    #[tokio::test]
    async fn should_prefix_with_time_placeholder() {
        // Verify %T renders a valid timestamp
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("%T ", "svc").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"data\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        let s = std::str::from_utf8(&writes[0]).unwrap();
        // Format: "HH:MM:SS.mmm data\n"
        assert_eq!(&s[2..3], ":");
        assert_eq!(&s[5..6], ":");
        assert_eq!(&s[8..9], ".");
        assert!(s.ends_with("data\n"));
    }

    #[tokio::test]
    async fn should_handle_empty_service_name() {
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("[%s]", "").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"x\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes[0], b"[]x\n");
    }

    #[test]
    fn should_reject_trailing_percent() {
        let err = PrefixTemplate::parse("bad%", "svc").unwrap_err();
        assert!(err.to_string().contains("trailing '%'"));
    }

    #[test]
    fn should_parse_empty_pattern() {
        let tpl = PrefixTemplate::parse("", "svc").unwrap();
        assert!(tpl.parts.is_empty());
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert!(buf.is_empty());
    }

    #[tokio::test]
    async fn should_handle_empty_prefix_pattern() {
        // Empty prefix = no prefix bytes added, but \n still appended
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("", "svc").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"data\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"data\n");
    }

    #[test]
    fn should_handle_multiple_escaped_percents() {
        let tpl = PrefixTemplate::parse("%%100%%%%", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"%100%%");
    }

    #[test]
    fn should_handle_adjacent_placeholders() {
        let tpl = PrefixTemplate::parse("%s%s%T", "x").unwrap();
        assert_eq!(tpl.parts.len(), 3);
        assert_eq!(tpl.parts[0], PrefixPart::ServiceName);
        assert_eq!(tpl.parts[1], PrefixPart::ServiceName);
        assert_eq!(tpl.parts[2], PrefixPart::Time);
    }

    // ---------------------------------------------------------------
    // New placeholder tests
    // ---------------------------------------------------------------

    #[test]
    fn should_parse_date_placeholder() {
        let tpl = PrefixTemplate::parse("[%d] ", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 3);
        assert_eq!(tpl.parts[1], PrefixPart::Date);
    }

    #[test]
    fn should_render_date_in_expected_format() {
        let tpl = PrefixTemplate::parse("%d", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        let s = std::str::from_utf8(&buf).unwrap();
        // Should match YYYY-MM-DD pattern (10 chars)
        assert_eq!(s.len(), 10, "date format should be 10 chars: {}", s);
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[7..8], "-");
    }

    #[test]
    fn should_parse_iso_timestamp_placeholder() {
        let tpl = PrefixTemplate::parse("%I", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::IsoTimestamp);
    }

    #[test]
    fn should_render_iso_timestamp_in_expected_format() {
        let tpl = PrefixTemplate::parse("%I", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        let s = std::str::from_utf8(&buf).unwrap();
        // Should contain T separator and timezone offset
        assert!(s.contains('T'), "ISO timestamp should contain T: {}", s);
        // YYYY-MM-DDTHH:MM:SS.mmm+HH:MM = 29 chars
        assert_eq!(s.len(), 29, "ISO timestamp should be 29 chars: {}", s);
    }

    #[test]
    fn should_parse_unix_epoch_placeholder() {
        let tpl = PrefixTemplate::parse("%U", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::UnixEpoch);
    }

    #[test]
    fn should_render_unix_epoch_in_expected_format() {
        let tpl = PrefixTemplate::parse("%U", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        let s = std::str::from_utf8(&buf).unwrap();
        // Should match XXXXXXXXXX.mmm pattern (e.g., "1709820645.123")
        assert!(s.contains('.'), "Unix epoch should contain dot: {}", s);
        let parts: Vec<&str> = s.split('.').collect();
        assert_eq!(parts.len(), 2);
        assert!(
            parts[0].parse::<i64>().is_ok(),
            "epoch seconds should be numeric"
        );
        assert_eq!(parts[1].len(), 3, "milliseconds should be 3 digits: {}", s);
    }

    #[test]
    fn should_parse_stream_placeholder() {
        let tpl = PrefixTemplate::parse("%S", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::Stream);
    }

    #[test]
    fn should_render_stream_stdout() {
        let tpl = PrefixTemplate::parse("[%S]", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[O]");
    }

    #[test]
    fn should_render_stream_stderr() {
        let tpl = PrefixTemplate::parse("[%S]", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stderr);
        assert_eq!(&buf, b"[E]");
    }

    #[test]
    fn should_parse_pid_placeholder() {
        let tpl = PrefixTemplate::parse("%p", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::Pid);
    }

    #[test]
    fn should_render_pid_without_context() {
        let tpl = PrefixTemplate::parse("[%p]", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[?]");
    }

    #[test]
    fn should_render_pid_with_context_zero() {
        let ctx = Arc::new(DynamicPrefixContext::new());
        let tpl = PrefixTemplate::parse_with_context("[%p]", "svc", Some(ctx)).unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[?]");
    }

    #[test]
    fn should_render_pid_with_context_set() {
        let ctx = Arc::new(DynamicPrefixContext::new());
        ctx.pid.store(12345, Ordering::Relaxed);
        let tpl = PrefixTemplate::parse_with_context("[%p]", "svc", Some(ctx)).unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[12345]");
    }

    #[test]
    fn should_parse_restart_count_placeholder() {
        let tpl = PrefixTemplate::parse("%R", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 1);
        assert_eq!(tpl.parts[0], PrefixPart::RestartCount);
    }

    #[test]
    fn should_render_restart_count_without_context() {
        let tpl = PrefixTemplate::parse("[%R]", "svc").unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[0]");
    }

    #[test]
    fn should_render_restart_count_with_context() {
        let ctx = Arc::new(DynamicPrefixContext::new());
        ctx.restarts.store(3, Ordering::Relaxed);
        let tpl = PrefixTemplate::parse_with_context("[%R]", "svc", Some(ctx)).unwrap();
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"[3]");
    }

    #[test]
    fn should_parse_all_new_placeholders() {
        let tpl = PrefixTemplate::parse("%d %I %U %S %p %R", "svc").unwrap();
        assert_eq!(tpl.parts.len(), 11); // 6 placeholders + 5 space literals
        assert_eq!(tpl.parts[0], PrefixPart::Date);
        assert_eq!(tpl.parts[2], PrefixPart::IsoTimestamp);
        assert_eq!(tpl.parts[4], PrefixPart::UnixEpoch);
        assert_eq!(tpl.parts[6], PrefixPart::Stream);
        assert_eq!(tpl.parts[8], PrefixPart::Pid);
        assert_eq!(tpl.parts[10], PrefixPart::RestartCount);
    }

    #[tokio::test]
    async fn should_prefix_with_stream_placeholder_stdout() {
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("[%S] ", "svc").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"out\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes[0], b"[O] out\n");
    }

    #[tokio::test]
    async fn should_prefix_with_stream_placeholder_stderr() {
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("[%S] ", "svc").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stderr, b"err\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes[0], b"[E] err\n");
    }

    #[tokio::test]
    async fn should_prefix_with_pid_placeholder() {
        let mock = Arc::new(MockSink::new());
        let ctx = Arc::new(DynamicPrefixContext::new());
        ctx.pid.store(42, Ordering::Relaxed);
        let tpl = PrefixTemplate::parse_with_context("[%p] ", "svc", Some(ctx)).unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"line\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes[0], b"[42] line\n");
    }

    #[tokio::test]
    async fn should_prefix_with_restart_count_placeholder() {
        let mock = Arc::new(MockSink::new());
        let ctx = Arc::new(DynamicPrefixContext::new());
        ctx.restarts.store(5, Ordering::Relaxed);
        let tpl = PrefixTemplate::parse_with_context("R%R ", "svc", Some(ctx)).unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"line\n").await.unwrap();
        let writes = mock.take_writes();
        assert_eq!(writes[0], b"R5 line\n");
    }

    #[tokio::test]
    async fn should_prefix_with_date_placeholder() {
        let mock = Arc::new(MockSink::new());
        let tpl = PrefixTemplate::parse("%d ", "svc").unwrap();
        let sink = PrefixSink::new(mock.clone(), tpl);

        sink.write(LogStream::Stdout, b"data\n").await.unwrap();
        let writes = mock.take_writes();
        let s = std::str::from_utf8(&writes[0]).unwrap();
        // "YYYY-MM-DD data\n"
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[7..8], "-");
        assert!(s.ends_with("data\n"));
    }

    #[test]
    fn should_reflect_pid_changes_dynamically() {
        let ctx = Arc::new(DynamicPrefixContext::new());
        let tpl = PrefixTemplate::parse_with_context("%p", "svc", Some(ctx.clone())).unwrap();

        // Initially "?"
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"?");

        // Set PID
        ctx.pid.store(999, Ordering::Relaxed);
        buf.clear();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"999");

        // Update PID
        ctx.pid.store(1001, Ordering::Relaxed);
        buf.clear();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"1001");
    }

    #[test]
    fn should_reflect_restart_count_changes_dynamically() {
        let ctx = Arc::new(DynamicPrefixContext::new());
        let tpl = PrefixTemplate::parse_with_context("%R", "svc", Some(ctx.clone())).unwrap();

        // Initially 0
        let mut buf = Vec::new();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"0");

        // Increment
        ctx.restarts.store(1, Ordering::Relaxed);
        buf.clear();
        tpl.render(&mut buf, LogStream::Stdout);
        assert_eq!(&buf, b"1");
    }
}
