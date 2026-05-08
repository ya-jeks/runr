//! INI file utilities: line classification and field modification.

/// Classification of a single INI-style line.
#[derive(Debug, PartialEq, Eq)]
pub enum IniLine<'a> {
    /// Empty line or comment (skip).
    Skip,
    /// Section header: `[Name]` → yields `Name`.
    Section(&'a str),
    /// Key=Value pair (both trimmed).
    KeyValue(&'a str, &'a str),
}

/// Classify a single raw line from an INI-style config file.
/// Handles: trimming, empty lines, `#`/`;` comments, `[Section]` headers,
/// `key=value` splitting. Lines without `=` are classified as Skip.
pub fn classify_ini_line(raw_line: &str) -> IniLine<'_> {
    let line = raw_line.trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
        return IniLine::Skip;
    }
    if line.starts_with('[') && line.ends_with(']') {
        return IniLine::Section(&line[1..line.len() - 1]);
    }
    match line.split_once('=') {
        Some((k, v)) => IniLine::KeyValue(k.trim(), v.trim()),
        None => IniLine::Skip,
    }
}

/// Set a field value in an INI-style file.
///
/// Finds `[section]` header, then looks for `key=...` line and replaces its value.
/// If the key is not found within the section, inserts it after the section header.
/// Preserves all other lines, comments, and formatting.
pub fn set_ini_field(content: &str, section: &str, key: &str, value: &str) -> String {
    let section_header = format!("[{}]", section);
    let mut lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();

    // Find section start
    let section_idx = lines
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case(&section_header));

    let Some(section_idx) = section_idx else {
        // Section not found — append section and key
        if !content.is_empty() && !content.ends_with('\n') {
            lines.push(String::new());
        }
        lines.push(section_header);
        lines.push(format!("{}={}", key, value));
        return join_with_trailing_newline(&lines);
    };

    // Find the key within the section (between section_idx+1 and the next section header)
    let next_section = lines
        .iter()
        .skip(section_idx + 1)
        .position(|l| l.trim().starts_with('[') && l.trim().ends_with(']'))
        .map(|pos| section_idx + 1 + pos)
        .unwrap_or(lines.len());

    let key_lower = key.to_lowercase();
    let key_idx = lines[section_idx + 1..next_section]
        .iter()
        .position(|l| {
            let trimmed = l.trim();
            if let Some(eq_pos) = trimmed.find('=') {
                trimmed[..eq_pos].trim().to_lowercase() == key_lower
            } else {
                false
            }
        })
        .map(|pos| section_idx + 1 + pos);

    if let Some(idx) = key_idx {
        // Replace existing key=value line
        lines[idx] = format!("{}={}", key, value);
    } else {
        // Insert after section header
        lines.insert(section_idx + 1, format!("{}={}", key, value));
    }

    join_with_trailing_newline(&lines)
}

fn join_with_trailing_newline(lines: &[String]) -> String {
    let mut result = lines.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_replace_existing_field() {
        let content = "[Service]\nExecStart=/bin/true\nAutostart=yes\n";
        let result = set_ini_field(content, "Service", "Autostart", "no");
        assert!(result.contains("Autostart=no"));
        assert!(!result.contains("Autostart=yes"));
        assert!(result.contains("ExecStart=/bin/true"));
    }

    #[test]
    fn should_insert_missing_field() {
        let content = "[Service]\nExecStart=/bin/true\n";
        let result = set_ini_field(content, "Service", "Autostart", "no");
        assert!(result.contains("Autostart=no"));
        assert!(result.contains("ExecStart=/bin/true"));
    }

    #[test]
    fn should_add_missing_section() {
        let content = "[Unit]\nDescription=test\n";
        let result = set_ini_field(content, "Service", "Autostart", "no");
        assert!(result.contains("[Service]"));
        assert!(result.contains("Autostart=no"));
        assert!(result.contains("[Unit]"));
    }

    #[test]
    fn should_handle_multiple_sections() {
        let content = "[Unit]\nDescription=test\n\n[Service]\nExecStart=/bin/true\nAutostart=yes\n\n[Install]\nWantedBy=multi-user\n";
        let result = set_ini_field(content, "Service", "Autostart", "no");
        assert!(result.contains("Autostart=no"));
        assert!(!result.contains("Autostart=yes"));
        // Other sections untouched
        assert!(result.contains("[Unit]"));
        assert!(result.contains("[Install]"));
    }

    #[test]
    fn should_be_case_insensitive_for_key() {
        let content = "[Service]\nautostart=yes\n";
        let result = set_ini_field(content, "Service", "Autostart", "no");
        assert!(result.contains("Autostart=no"));
    }

    #[test]
    fn should_handle_empty_content() {
        let result = set_ini_field("", "Service", "Autostart", "no");
        assert!(result.contains("[Service]"));
        assert!(result.contains("Autostart=no"));
    }

    // -------------------------
    // classify_ini_line tests
    // -------------------------

    #[test]
    fn should_classify_section_header() {
        assert_eq!(
            classify_ini_line("  [Service]  "),
            IniLine::Section("Service")
        );
    }

    #[test]
    fn should_classify_comments() {
        assert_eq!(classify_ini_line("# comment"), IniLine::Skip);
        assert_eq!(classify_ini_line("; comment"), IniLine::Skip);
    }

    #[test]
    fn should_classify_key_value() {
        assert_eq!(
            classify_ini_line("Key = Value"),
            IniLine::KeyValue("Key", "Value")
        );
    }

    #[test]
    fn should_classify_line_without_equals_as_skip() {
        assert_eq!(classify_ini_line("no-equals"), IniLine::Skip);
    }

    #[test]
    fn should_classify_empty_line_as_skip() {
        assert_eq!(classify_ini_line(""), IniLine::Skip);
        assert_eq!(classify_ini_line("   "), IniLine::Skip);
    }
}
