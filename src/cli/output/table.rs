/// Pad string to specified width with spaces on the right.
/// Takes into account ANSI escape sequences when calculating visible width.
pub fn pad_right(s: &str, width: usize) -> String {
    let len = visible_width(s);
    if len >= width {
        s.to_string()
    } else {
        let mut out = String::with_capacity(s.len() + (width - len));
        out.push_str(s);
        out.extend(std::iter::repeat_n(' ', width - len));
        out
    }
}

/// Calculate the visible width of a string, excluding ANSI escape sequences.
pub fn visible_width(s: &str) -> usize {
    let mut width = 0;
    let mut in_ansi = false;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\x1b' && matches!(chars.peek(), Some('[')) {
            in_ansi = true;
            chars.next();
            continue;
        }

        if in_ansi {
            if (0x40..=0x7E).contains(&(c as u32)) {
                in_ansi = false;
            }
            continue;
        }

        width += 1;
    }
    width
}

/// Print a formatted table to stdout.
pub fn print_table(headers: &[&str], rows: &[Vec<String>], show_header: bool) {
    if super::is_quiet() {
        return;
    }
    let cols = headers.len();
    if cols == 0 {
        return;
    }

    let mut widths: Vec<usize> = headers.iter().map(|h| visible_width(h)).collect();

    for row in rows {
        for (i, cell) in row.iter().take(cols).enumerate() {
            widths[i] = widths[i].max(visible_width(cell));
        }
    }

    if show_header {
        let header_line = headers
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let s = if super::should_use_color() {
                    format!(
                        "{}{}{}",
                        super::formatters::COLOR_BOLD,
                        h,
                        super::formatters::COLOR_RESET
                    )
                } else {
                    h.to_string()
                };
                pad_right(&s, widths[i])
            })
            .collect::<Vec<_>>()
            .join("  ");
        println!("{header_line}");
    }

    for row in rows {
        let line = (0..cols)
            .map(|i| row.get(i).map(String::as_str).unwrap_or(""))
            .enumerate()
            .map(|(i, cell)| pad_right(cell, widths[i]))
            .collect::<Vec<_>>()
            .join("  ");
        println!("{line}");
    }
}

/// Print a single row as a table.
pub fn print_single_row(headers: &[&str], row: Vec<String>, show_header: bool) {
    print_table(headers, &[row], show_header);
}

/// Sort rows by the first column (typically NAME).
pub fn sort_rows_by_col0(rows: &mut [Vec<String>]) {
    rows.sort_by(|a, b| {
        a.first()
            .unwrap_or(&String::new())
            .cmp(b.first().unwrap_or(&String::new()))
    });
}
