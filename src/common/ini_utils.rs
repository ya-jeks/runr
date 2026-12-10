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
    /// Anything else: a line that is neither empty, nor a comment, nor a section
    /// header, nor `key=value`. It is a typo such as `ExecStart /bin/true`, and
    /// silently skipping it hid the mistake.
    NotAnAssignment(&'a str),
}

/// Classify a single raw line from an INI-style config file.
/// Handles: trimming, empty lines, `#`/`;` comments, `[Section]` headers,
/// `key=value` splitting. Lines without `=` are classified as NotAnAssignment.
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
        None => IniLine::NotAnAssignment(line),
    }
}

/// Set a field value in an INI-style file.
///
/// Finds the `[section]` header, then replaces the value of every line that sets
/// `key` or one of its `aliases`. All of them have to change: the last assignment
/// in a section wins, so a second line with the old value would undo the new one.
/// If the section sets neither, inserts `key=value` after the section header.
/// Preserves all other lines, comments, and formatting.
pub fn set_ini_field(
    content: &str,
    section: &str,
    key: &str,
    aliases: &[&str],
    value: &str,
) -> String {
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

    let is_same_key = |candidate: &str| {
        candidate.eq_ignore_ascii_case(key)
            || aliases
                .iter()
                .any(|alias| candidate.eq_ignore_ascii_case(alias))
    };

    let mut replaced = false;
    for line in lines[section_idx + 1..next_section].iter_mut() {
        let new_line = match classify_ini_line(line) {
            IniLine::KeyValue(name, _) if is_same_key(name) => {
                // An alias keeps its name: the operator wrote it that way.
                Some(if name.eq_ignore_ascii_case(key) {
                    format!("{key}={value}")
                } else {
                    format!("{name}={value}")
                })
            }
            _ => None,
        };
        if let Some(new_line) = new_line {
            *line = new_line;
            replaced = true;
        }
    }

    if !replaced {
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
        let result = set_ini_field(content, "Service", "Autostart", &[], "no");
        assert!(result.contains("Autostart=no"));
        assert!(!result.contains("Autostart=yes"));
        assert!(result.contains("ExecStart=/bin/true"));
    }

    #[test]
    fn should_insert_missing_field() {
        let content = "[Service]\nExecStart=/bin/true\n";
        let result = set_ini_field(content, "Service", "Autostart", &[], "no");
        assert!(result.contains("Autostart=no"));
        assert!(result.contains("ExecStart=/bin/true"));
    }

    #[test]
    fn should_add_missing_section() {
        let content = "[Unit]\nDescription=test\n";
        let result = set_ini_field(content, "Service", "Autostart", &[], "no");
        assert!(result.contains("[Service]"));
        assert!(result.contains("Autostart=no"));
        assert!(result.contains("[Unit]"));
    }

    #[test]
    fn should_handle_multiple_sections() {
        let content = "[Unit]\nDescription=test\n\n[Service]\nExecStart=/bin/true\nAutostart=yes\n\n[Install]\nWantedBy=multi-user\n";
        let result = set_ini_field(content, "Service", "Autostart", &[], "no");
        assert!(result.contains("Autostart=no"));
        assert!(!result.contains("Autostart=yes"));
        // Other sections untouched
        assert!(result.contains("[Unit]"));
        assert!(result.contains("[Install]"));
    }

    #[test]
    fn should_be_case_insensitive_for_key() {
        let content = "[Service]\nautostart=yes\n";
        let result = set_ini_field(content, "Service", "Autostart", &[], "no");
        assert!(result.contains("Autostart=no"));
    }

    #[test]
    fn should_handle_empty_content() {
        let result = set_ini_field("", "Service", "Autostart", &[], "no");
        assert!(result.contains("[Service]"));
        assert!(result.contains("Autostart=no"));
    }

    #[test]
    fn should_change_every_line_that_sets_the_field() {
        // The last assignment in a section wins: a second line with the old
        // value would undo the new one, whatever the order.
        let content = "[Service]\nExecStart=/bin/true\nStartOnBoot=true\nAutostart=yes\n";
        let result = set_ini_field(content, "Service", "Autostart", &["StartOnBoot"], "no");
        assert_eq!(
            result,
            "[Service]\nExecStart=/bin/true\nStartOnBoot=no\nAutostart=no\n"
        );
    }

    #[test]
    fn should_replace_an_alias_without_renaming_it() {
        let content = "[Service]\nExecStart=/bin/true\nStartOnBoot=true\n";
        let result = set_ini_field(content, "Service", "Autostart", &["StartOnBoot"], "no");
        assert_eq!(result, "[Service]\nExecStart=/bin/true\nStartOnBoot=no\n");
    }

    #[test]
    fn should_leave_commented_out_lines_alone() {
        let content = "[Service]\n#Autostart=yes\n# StartOnBoot=true\nExecStart=/bin/true\n";
        let result = set_ini_field(content, "Service", "Autostart", &["StartOnBoot"], "no");
        // The new line goes right after the section header.
        assert_eq!(
            result,
            "[Service]\nAutostart=no\n#Autostart=yes\n# StartOnBoot=true\nExecStart=/bin/true\n"
        );
    }

    #[test]
    fn should_not_touch_a_same_named_key_in_another_section() {
        let content = "[Timer]\nAutostart=yes\nOnCalendar=daily\n";
        let result = set_ini_field(content, "Timer", "Autostart", &[], "no");
        assert_eq!(result, "[Timer]\nAutostart=no\nOnCalendar=daily\n");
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
    fn should_classify_line_without_equals_as_not_an_assignment() {
        assert_eq!(
            classify_ini_line("  ExecStart /bin/true  "),
            IniLine::NotAnAssignment("ExecStart /bin/true")
        );
        assert_eq!(
            classify_ini_line("no-equals"),
            IniLine::NotAnAssignment("no-equals")
        );
        assert_eq!(
            classify_ini_line("[Service"),
            IniLine::NotAnAssignment("[Service")
        );
    }

    #[test]
    fn should_classify_empty_line_as_skip() {
        assert_eq!(classify_ini_line(""), IniLine::Skip);
        assert_eq!(classify_ini_line("   "), IniLine::Skip);
    }
}
