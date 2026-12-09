use anyhow::{Result, bail};
use std::collections::BTreeMap;

/// Expands environment variables in a command string, similar to systemd behavior.
/// Supports $VAR and ${VAR} syntax.
/// - Inside single quotes ('...'): no expansion
/// - Inside double quotes ("..."): expansion happens
/// - Escaped \$ is treated as literal $
/// - Unknown variables are left as-is (preserved for shell to handle, e.g. $1, $2, $@)
pub fn expand_env_vars(input: &str, env: &BTreeMap<String, String>) -> String {
    let mut result = String::new();
    let mut chars = input.chars().peekable();

    #[derive(PartialEq)]
    enum State {
        Normal,
        InSingle,
        InDouble,
    }
    let mut state = State::Normal;

    while let Some(ch) = chars.next() {
        match state {
            State::Normal | State::InDouble => {
                if ch == '\'' && state == State::Normal {
                    result.push(ch);
                    state = State::InSingle;
                } else if ch == '"' {
                    result.push(ch);
                    state = if state == State::Normal {
                        State::InDouble
                    } else {
                        State::Normal
                    };
                } else if ch == '\\' {
                    // Check if next char is $
                    if let Some(&'$') = chars.peek() {
                        chars.next(); // consume $
                        result.push('$'); // literal $
                    } else {
                        // Keep backslash for other escapes
                        result.push(ch);
                    }
                } else if ch == '$' {
                    // Variable expansion
                    if let Some(&next_ch) = chars.peek() {
                        if next_ch == '{' {
                            // ${VAR} syntax
                            chars.next(); // consume {
                            let mut var_name = String::new();
                            let mut found_close = false;
                            for c in chars.by_ref() {
                                if c == '}' {
                                    found_close = true;
                                    break;
                                }
                                var_name.push(c);
                            }
                            if found_close {
                                if let Some(value) = env.get(&var_name) {
                                    result.push_str(value);
                                } else {
                                    // Variable not found, preserve ${VAR} for shell to handle
                                    result.push_str("${");
                                    result.push_str(&var_name);
                                    result.push('}');
                                }
                            } else {
                                // Unclosed ${, treat literally
                                result.push_str("${");
                                result.push_str(&var_name);
                            }
                        } else if next_ch.is_alphanumeric() || next_ch == '_' {
                            // $VAR syntax
                            let mut var_name = String::new();
                            while let Some(&c) = chars.peek() {
                                if c.is_alphanumeric() || c == '_' {
                                    var_name.push(c);
                                    chars.next();
                                } else {
                                    break;
                                }
                            }
                            if let Some(value) = env.get(&var_name) {
                                result.push_str(value);
                            } else {
                                // Variable not found, preserve $VAR for shell to handle
                                result.push('$');
                                result.push_str(&var_name);
                            }
                        } else {
                            // $ followed by non-variable char, keep literal $
                            result.push('$');
                        }
                    } else {
                        // $ at end of string
                        result.push('$');
                    }
                } else {
                    result.push(ch);
                }
            }
            State::InSingle => {
                result.push(ch);
                if ch == '\'' {
                    state = State::Normal;
                }
            }
        }
    }

    result
}

/// A simple command-line parser supporting whitespace, single/double quotes,
/// and backslash escapes. Not a full POSIX shell parser, but it covers typical
/// cases like `/bin/sh -c " ... "`.
///
/// Quoting follows the rules of a shell:
/// - An empty quoted argument (`""`) is an argument. It used to be dropped and
///   every argument after it moved one position to the left.
/// - Outside quotes `\<char>` is a literal `<char>`: `a\ b` is one word.
/// - Inside double quotes a backslash only escapes `"`, `\`, `$` and `` ` ``.
///   Before any other character both stay, so `printf '%s\n'` reaches the
///   command as written. The backslash used to be dropped in front of every
///   character inside double quotes.
pub fn parse_command_line(input: &str) -> Result<Vec<String>> {
    let mut args: Vec<String> = Vec::new();
    let mut cur = String::new();
    // The current argument has begun, even if it is empty so far (`""`).
    let mut has_arg = false;
    let mut chars = input.chars().peekable();
    #[derive(PartialEq)]
    enum State {
        Normal,
        InSingle,
        InDouble,
    }
    let mut st = State::Normal;

    while let Some(ch) = chars.next() {
        match st {
            State::Normal => match ch {
                ' ' | '\t' | '\n' => {
                    if has_arg {
                        args.push(std::mem::take(&mut cur));
                        has_arg = false;
                    }
                }
                '\'' => {
                    st = State::InSingle;
                    has_arg = true;
                }
                '"' => {
                    st = State::InDouble;
                    has_arg = true;
                }
                '\\' => {
                    has_arg = true;
                    unescape(&mut chars, false, &mut cur);
                }
                _ => {
                    cur.push(ch);
                    has_arg = true;
                }
            },
            State::InSingle => {
                if ch == '\'' {
                    st = State::Normal;
                } else {
                    cur.push(ch);
                }
            }
            State::InDouble => match ch {
                '"' => st = State::Normal,
                '\\' => unescape(&mut chars, true, &mut cur),
                _ => cur.push(ch),
            },
        }
    }

    match st {
        State::Normal => {
            if has_arg {
                args.push(cur);
            }
        }
        State::InSingle => bail!("unclosed single quote in ExecStart"),
        State::InDouble => bail!("unclosed double quote in ExecStart"),
    }
    Ok(args)
}

/// Appends what the character after a backslash stands for to `out`.
///
/// Outside double quotes every `\<char>` is a literal `<char>`. Inside double
/// quotes only `"`, `\`, `$` and `` ` `` are escaped; the backslash in front of
/// any other character is an ordinary one.
fn unescape(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    in_double_quotes: bool,
    out: &mut String,
) {
    match chars.next() {
        // A backslash at the very end has nothing to escape.
        None => out.push('\\'),
        // A line continuation: nothing is added.
        Some('\n') => {}
        Some(c @ ('"' | '\\' | '$' | '`')) => {
            if in_double_quotes && matches!(c, '$' | '`') {
                out.push('\\');
            }
            out.push(c);
        }
        Some(c) => {
            if in_double_quotes {
                out.push('\\');
            }
            out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_expand_simple_var() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("echo $VAR", &env), "echo value");
    }

    #[test]
    fn should_expand_braced_var() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("echo ${VAR}", &env), "echo value");
    }

    #[test]
    fn should_expand_multiple_vars() {
        let mut env = BTreeMap::new();
        env.insert("A".to_string(), "first".to_string());
        env.insert("B".to_string(), "second".to_string());
        assert_eq!(expand_env_vars("$A and $B", &env), "first and second");
    }

    #[test]
    fn should_expand_var_in_double_quotes() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("echo \"$VAR\"", &env), "echo \"value\"");
    }

    #[test]
    fn should_not_expand_var_in_single_quotes() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("echo '$VAR'", &env), "echo '$VAR'");
    }

    #[test]
    fn should_handle_escaped_dollar() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("echo \\$VAR", &env), "echo $VAR");
    }

    #[test]
    fn should_preserve_unknown_var() {
        // Unknown variables should be preserved as-is for shell to handle (e.g. $1, $2, $@)
        let env = BTreeMap::new();
        assert_eq!(expand_env_vars("echo $UNKNOWN", &env), "echo $UNKNOWN");
        assert_eq!(expand_env_vars("echo ${UNKNOWN}", &env), "echo ${UNKNOWN}");
        // Shell positional parameters should be preserved
        assert_eq!(expand_env_vars("echo $1 $2", &env), "echo $1 $2");
    }

    #[test]
    fn should_handle_var_followed_by_text() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("$VAR-suffix", &env), "value-suffix");
    }

    #[test]
    fn should_handle_braced_var_followed_by_alphanum() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("${VAR}123", &env), "value123");
    }

    #[test]
    fn should_handle_dollar_at_end() {
        let env = BTreeMap::new();
        assert_eq!(expand_env_vars("echo $", &env), "echo $");
    }

    #[test]
    fn should_handle_dollar_before_special_char() {
        let env = BTreeMap::new();
        assert_eq!(expand_env_vars("echo $!", &env), "echo $!");
    }

    #[test]
    fn should_expand_args_like_in_issue() {
        let mut env = BTreeMap::new();
        env.insert(
            "ARGS".to_string(),
            "--collector.textfile.directory=/var/lib/node_exporter".to_string(),
        );
        assert_eq!(
            expand_env_vars("/usr/bin/prometheus-node-exporter $ARGS", &env),
            "/usr/bin/prometheus-node-exporter --collector.textfile.directory=/var/lib/node_exporter"
        );
    }

    #[test]
    fn should_expand_multiple_args() {
        let mut env = BTreeMap::new();
        env.insert("ARGS".to_string(), "--flag1 --flag2".to_string());
        assert_eq!(
            expand_env_vars("/bin/cmd $ARGS", &env),
            "/bin/cmd --flag1 --flag2"
        );
    }

    #[test]
    fn should_handle_unclosed_brace() {
        let mut env = BTreeMap::new();
        env.insert("VAR".to_string(), "value".to_string());
        assert_eq!(expand_env_vars("echo ${VAR", &env), "echo ${VAR");
    }

    #[test]
    fn should_expand_multiline_args_from_real_example() {
        // Real-world example from issue: prometheus-node-exporter with complex ARGS
        let mut env = BTreeMap::new();
        env.insert(
            "ARGS".to_string(),
            "--collector.disable-defaults --collector.conntrack --collector.textfile".to_string(),
        );
        let result = expand_env_vars("/usr/bin/prometheus-node-exporter $ARGS", &env);
        assert_eq!(
            result,
            "/usr/bin/prometheus-node-exporter --collector.disable-defaults --collector.conntrack --collector.textfile"
        );
    }

    #[test]
    fn should_expand_args_with_quotes_in_value() {
        // Test that values with quotes are preserved
        let mut env = BTreeMap::new();
        env.insert(
            "ARGS".to_string(),
            "--flag=\"value with spaces\"".to_string(),
        );
        let result = expand_env_vars("/bin/cmd $ARGS", &env);
        assert_eq!(result, "/bin/cmd --flag=\"value with spaces\"");
    }

    #[test]
    fn should_parse_simple_words() {
        let v = parse_command_line("/bin/echo hi").unwrap();
        assert_eq!(v, vec!["/bin/echo", "hi"]);
    }

    #[test]
    fn should_parse_double_quoted() {
        let v = parse_command_line("/bin/echo \"hi there\"").unwrap();
        assert_eq!(v, vec!["/bin/echo", "hi there"]);
    }

    #[test]
    fn should_parse_single_quoted() {
        let v = parse_command_line("echo 'ok; done'").unwrap();
        assert_eq!(v, vec!["echo", "ok; done"]);
    }

    #[test]
    fn should_parse_mixed_and_escaped_quotes() {
        let v = parse_command_line("sh -c \"echo \\\"hi\\\"; echo 'x'\"").unwrap();
        assert_eq!(v[0], "sh");
        assert_eq!(v[1], "-c");
        assert!(v[2].contains("echo \"hi\"; echo 'x'"));
    }

    #[test]
    fn should_keep_empty_quoted_arguments() {
        // Each of them used to vanish, moving the following arguments forward.
        assert_eq!(
            parse_command_line("/bin/app \"\" --flag").unwrap(),
            vec!["/bin/app", "", "--flag"]
        );
        assert_eq!(
            parse_command_line("/bin/app '' x").unwrap(),
            vec!["/bin/app", "", "x"]
        );
        assert_eq!(
            parse_command_line("/bin/app \"\"").unwrap(),
            vec!["/bin/app", ""]
        );
        assert!(parse_command_line("\"").is_err());
    }

    #[test]
    fn should_not_create_arguments_out_of_whitespace() {
        assert_eq!(
            parse_command_line("/bin/app  x").unwrap(),
            vec!["/bin/app", "x"]
        );
        assert_eq!(parse_command_line("   ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn should_keep_a_backslash_that_escapes_nothing_inside_double_quotes() {
        // The backslash used to be dropped: the command got `printf '%sn'`.
        assert_eq!(
            parse_command_line("sh -c \"printf '%s\\n' a\\tb\"").unwrap(),
            vec!["sh", "-c", "printf '%s\\n' a\\tb"]
        );
        assert_eq!(
            parse_command_line("grep \"[0-9]\\+\" file").unwrap(),
            vec!["grep", "[0-9]\\+", "file"]
        );
    }

    #[test]
    fn should_escape_only_shell_specials_inside_double_quotes() {
        // What a shell passes on for this input.
        assert_eq!(
            parse_command_line("sh -c \"echo \\\"q\\\" \\\\ \\$x \\`y\\`\"").unwrap(),
            vec!["sh", "-c", "echo \"q\" \\ \\$x \\`y\\`"]
        );
        // A backslash at the very end has nothing to escape and stays.
        assert_eq!(parse_command_line("echo a\\").unwrap(), vec!["echo", "a\\"]);
    }

    #[test]
    fn should_treat_a_backslash_outside_quotes_as_an_escape() {
        // Like in a shell: `a\ b` is one word, the others are literal.
        assert_eq!(
            parse_command_line("echo a\\ b \\\"q\\\" x\\\\y").unwrap(),
            vec!["echo", "a b", "\"q\"", "x\\y"]
        );
    }

    #[test]
    fn should_error_on_unclosed_quote() {
        assert!(parse_command_line("echo 'oops").is_err());
        assert!(parse_command_line("echo \"oops").is_err());
    }

    #[test]
    fn should_handle_full_cycle_with_prometheus_example() {
        // Integration test: parse_env_file → expand_env_vars → parse_command_line
        // This simulates the real-world prometheus-node-exporter case from the issue
        use std::path::Path;

        // Create a temporary env file with multiline ARGS (backslash continuation)
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join("test.env");
        std::fs::write(
            &env_path,
            r#"GOMAXPROCS=1
ARGS="--collector.disable-defaults \
--collector.conntrack \
--no-collector.softnet \
--collector.diskstats \
--collector.filesystem \
--collector.filesystem.ignored-mount-points=^/(dev|proc|sys)($|/) \
--collector.netstat \
--log.level=info \
--collector.textfile \
--collector.textfile.directory /opt/prometheus/exporters/node_exporter_current/"
"#,
        )
        .unwrap();

        // Step 1: Parse env file (with backslash continuation support)
        let vars = crate::config::service::parse_env_file(Path::new(&env_path)).unwrap();
        assert_eq!(vars.len(), 2);

        let mut env = BTreeMap::new();
        for (k, v) in vars {
            env.insert(k, v);
        }

        // Step 2: Expand variables in ExecStart
        let exec_start = "/usr/bin/prometheus-node-exporter $ARGS";
        let expanded = expand_env_vars(exec_start, &env);

        // Verify expansion happened
        assert!(expanded.contains("--collector.disable-defaults"));
        assert!(expanded.contains(
            "--collector.textfile.directory /opt/prometheus/exporters/node_exporter_current/"
        ));
        assert!(!expanded.contains("$ARGS"), "Variable should be expanded");

        // Step 3: Parse the expanded command line
        let argv = parse_command_line(&expanded).unwrap();

        // Verify parsing produced correct arguments
        assert_eq!(argv[0], "/usr/bin/prometheus-node-exporter");
        assert!(argv.contains(&"--collector.disable-defaults".to_string()));
        assert!(argv.contains(&"--collector.conntrack".to_string()));
        assert!(argv.contains(&"--no-collector.softnet".to_string()));
        assert!(argv.contains(&"--collector.textfile".to_string()));

        // Verify complex arguments with special characters are preserved
        let mount_points_arg = argv
            .iter()
            .find(|a| a.starts_with("--collector.filesystem.ignored-mount-points="));
        assert!(
            mount_points_arg.is_some(),
            "Complex regex argument should be present"
        );
        assert!(mount_points_arg.unwrap().contains("^/(dev|proc|sys)($|/)"));

        // Verify the last argument with path
        assert!(argv.contains(&"--collector.textfile.directory".to_string()));
        assert!(argv.contains(&"/opt/prometheus/exporters/node_exporter_current/".to_string()));
    }
}
