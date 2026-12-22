//! Small helpers for the line-based Markdown sections of `project.md`.

/// Splits a Markdown body into the text outside the `## <title>` section and
/// the lines of that section (without its heading). Text after the section is
/// appended to the text before it. Headings in code fences are ignored.
pub fn split_section(body: &str, title: &str) -> (String, Option<Vec<String>>) {
    let lines: Vec<&str> = body.lines().collect();
    let mut fence = false;
    let mut start = None;
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        match start {
            None if is_section_heading(line, title) => start = Some(i),
            Some(_) if heading_level(line).is_some_and(|l| l <= 2) => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let Some(start) = start else {
        return (body.to_string(), None);
    };
    let before = lines[..start].join("\n");
    let after = lines[end..].join("\n");
    let text = match (before.trim().is_empty(), after.trim().is_empty()) {
        (_, true) => before.trim_end().to_string(),
        (true, false) => after.trim().to_string(),
        (false, false) => format!("{}\n\n{}", before.trim_end(), after.trim()),
    };
    let section = lines[start + 1..end]
        .iter()
        .map(|l| l.to_string())
        .collect();
    (text, Some(section))
}

fn heading_level(line: &str) -> Option<usize> {
    let level = line.chars().take_while(|c| *c == '#').count();
    let rest = &line[level..];
    ((1..=6).contains(&level) && (rest.is_empty() || rest.starts_with([' ', '\t'])))
        .then_some(level)
}

fn is_section_heading(line: &str, title: &str) -> bool {
    heading_level(line) == Some(2) && line[2..].trim().eq_ignore_ascii_case(title)
}

/// Leading indentation in columns (a tab counts as 4).
pub fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Removes up to `n` columns of indentation.
pub fn dedent(line: &str, n: usize) -> String {
    let mut col = 0;
    let mut idx = 0;
    for (i, c) in line.char_indices() {
        if col >= n || !(c == ' ' || c == '\t') {
            idx = i;
            break;
        }
        col += if c == '\t' { 4 } else { 1 };
        idx = i + c.len_utf8();
    }
    line[idx..].to_string()
}

pub fn bullet(content: &str) -> Option<&str> {
    content
        .strip_prefix("- ")
        .or_else(|| content.strip_prefix("* "))
        .or_else(|| content.strip_prefix("+ "))
        .or((content == "-").then_some(""))
}

/// Appends `indent` + `line` + newline (blank lines without indentation).
pub fn push_indented(out: &mut String, indent: &str, line: &str) {
    if !line.trim().is_empty() {
        out.push_str(indent);
        out.push_str(line);
    }
    out.push('\n');
}

/// The cells of a table row (`| a | b \\| c |` → `a`, `b | c`).
pub fn table_cells(line: &str) -> Vec<String> {
    let inner = line.trim();
    let inner = inner.strip_prefix('|').unwrap_or(inner);
    let inner = inner
        .strip_suffix('|')
        .filter(|_| !inner.ends_with("\\|"))
        .unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cell.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut cell).trim().to_string()),
            c => cell.push(c),
        }
    }
    cells.push(cell.trim().to_string());
    cells
}

/// Whether a cell is part of a table's header separator (`---`, `:--:`).
pub fn is_separator(cell: &str) -> bool {
    let c = cell.trim();
    !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':'))
}

/// A Markdown table (`|` in cells escaped, line breaks replaced).
pub fn render_table(header: &[String], rows: &[Vec<String>]) -> String {
    let escape = |v: &str| v.replace('|', "\\|").replace(['\n', '\r'], " ");
    let row = |cells: &[String]| {
        let cells: Vec<String> = cells
            .iter()
            .map(|c| {
                let c = escape(c);
                if c.is_empty() {
                    " ".to_string()
                } else {
                    format!(" {c} ")
                }
            })
            .collect();
        format!("|{}|\n", cells.join("|"))
    };
    let mut out = row(header);
    out.push_str(&format!("|{}\n", " --- |".repeat(header.len())));
    for cells in rows {
        out.push_str(&row(cells));
    }
    out
}

/// Parses Markdown tables in `lines`: calls `row` with the column names
/// (lowercase) and the cells of each row. Returns the lines that are not
/// part of a table.
pub fn parse_tables(lines: &[String], mut row: impl FnMut(&[String], Vec<String>)) -> Vec<String> {
    let mut rest = Vec::new();
    let mut columns: Option<Vec<String>> = None;
    for line in lines {
        if !line.trim_start().starts_with('|') {
            columns = None;
            rest.push(line.clone());
            continue;
        }
        let cells = table_cells(line);
        match &columns {
            None => columns = Some(cells.iter().map(|c| c.to_lowercase()).collect()),
            Some(_) if cells.iter().all(|c| is_separator(c)) => {}
            Some(cols) => row(cols, cells),
        }
    }
    rest
}
