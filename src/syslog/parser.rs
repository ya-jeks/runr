//! Syslog message parsing using syslog_loose.

use chrono::{DateTime, Utc};

/// Parsed syslog message.
#[derive(Debug, Clone)]
pub struct ParsedSyslogMessage {
    /// Application name from syslog message.
    pub appname: Option<String>,
    /// Message content.
    pub message: String,
    /// Timestamp of the message.
    pub timestamp: Option<DateTime<Utc>>,
    /// Hostname from the message.
    pub hostname: Option<String>,
    /// Syslog facility (0-23).
    pub facility: Option<u8>,
    /// Syslog severity (0-7).
    pub severity: Option<u8>,
}

/// Parse a raw syslog message (RFC 3164/5424).
pub fn parse_syslog(raw: &[u8]) -> ParsedSyslogMessage {
    let raw_str = String::from_utf8_lossy(raw);
    // Use Either variant to support both RFC 3164 and RFC 5424
    let msg = syslog_loose::parse_message(&raw_str, syslog_loose::Variant::Either);

    let timestamp = msg.timestamp.map(|ts| {
        DateTime::from_timestamp(ts.timestamp(), ts.timestamp_subsec_nanos())
            .unwrap_or_else(Utc::now)
    });

    let (facility, severity) = msg
        .facility
        .zip(msg.severity)
        .map(|(f, s)| (Some(f as u8), Some(s as u8)))
        .unwrap_or((None, None));

    ParsedSyslogMessage {
        appname: msg.appname.map(|s| s.to_string()),
        message: msg.msg.to_string(),
        timestamp,
        hostname: msg.hostname.map(|s| s.to_string()),
        facility,
        severity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parse_rfc3164_message() {
        let raw = b"<34>Oct 11 22:14:15 mymachine su: 'su root' failed for lonvick on /dev/pts/8";
        let msg = parse_syslog(raw);

        assert_eq!(msg.appname, Some("su".to_string()));
        assert!(msg.message.contains("'su root' failed"));
        assert_eq!(msg.hostname, Some("mymachine".to_string()));
        assert_eq!(msg.facility, Some(4)); // auth
        assert_eq!(msg.severity, Some(2)); // critical
    }

    #[test]
    fn should_parse_rfc5424_message() {
        let raw = b"<165>1 2003-10-11T22:14:15.003Z mymachine.example.com evntslog - ID47 [exampleSDID@32473 iut=\"3\" eventSource=\"Application\" eventID=\"1011\"] An application event log entry...";
        let msg = parse_syslog(raw);

        assert_eq!(msg.appname, Some("evntslog".to_string()));
        assert!(msg.message.contains("An application event log entry"));
        assert_eq!(msg.hostname, Some("mymachine.example.com".to_string()));
    }

    #[test]
    fn should_handle_message_without_appname() {
        let raw = b"<13>Oct 11 22:14:15 mymachine - some message";
        let msg = parse_syslog(raw);

        assert!(msg.appname.is_none() || msg.appname == Some("-".to_string()));
        assert!(msg.message.contains("some message"));
    }

    #[test]
    fn should_handle_plain_message() {
        let raw = b"Just a plain message without syslog format";
        let msg = parse_syslog(raw);

        assert!(msg.message.contains("Just a plain message"));
    }

    #[test]
    fn should_handle_empty_message() {
        let raw = b"";
        let msg = parse_syslog(raw);

        assert!(msg.message.is_empty());
    }
}
