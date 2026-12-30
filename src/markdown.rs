//! Small helpers for the line-based Markdown sections of `project.md`.

/// Splits a Markdown body at its headings: the text before the first heading
/// (of any level), and the sections. A section starts at the first heading or
/// at a heading of level 1 or 2 and includes its subheadings. Headings in code
/// fences are ignored. The parts are unchanged slices of `body`.
pub fn split_sections(body: &str) -> (&str, Vec<&str>) {
    let mut starts = Vec::new();
    // The character and length of the open code fence.
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let t = line.trim();
        let marker = t.chars().next().unwrap_or(' ');
        let count = t.chars().take_while(|c| *c == marker).count();
        let is_fence = matches!(marker, '`' | '~') && count >= 3;
        match fence {
            Some((open, len)) => {
                if is_fence && marker == open && count >= len && t.len() == count {
                    fence = None;
                }
            }
            // "```code```" on one line is inline code, not a fence.
            None if is_fence && !(marker == '`' && t[count..].contains('`')) => {
                fence = Some((marker, count));
            }
            None => {
                if heading_level(line.trim_end()).is_some_and(|l| l <= 2 || starts.is_empty()) {
                    starts.push(start);
                }
            }
        }
    }
    let intro = &body[..starts.first().copied().unwrap_or(body.len())];
    let sections = starts
        .iter()
        .enumerate()
        .map(|(i, start)| &body[*start..starts.get(i + 1).copied().unwrap_or(body.len())])
        .collect();
    (intro, sections)
}

/// The title of a section returned by [`split_sections`] if it starts with a
/// level 2 heading.
pub fn section_title(section: &str) -> Option<&str> {
    let line = section.lines().next()?;
    (heading_level(line) == Some(2)).then(|| line[2..].trim())
}

/// The lines of a section without its heading.
pub fn section_lines(section: &str) -> Vec<String> {
    section.lines().skip(1).map(str::to_string).collect()
}

/// The text outside the `## <title>` section and the lines of that section.
#[cfg(test)]
pub fn split_section(body: &str, title: &str) -> (String, Option<Vec<String>>) {
    let (intro, mut sections) = split_sections(body);
    let found = sections
        .iter()
        .position(|s| section_title(s).is_some_and(|t| t.eq_ignore_ascii_case(title)))
        .map(|i| section_lines(sections.remove(i)));
    if found.is_none() {
        return (body.to_string(), None);
    }
    let rest = format!("{intro}{}", sections.concat());
    (rest.trim_end().to_string(), found)
}

fn heading_level(line: &str) -> Option<usize> {
    let level = line.chars().take_while(|c| *c == '#').count();
    let rest = &line[level..];
    ((1..=6).contains(&level) && (rest.is_empty() || rest.starts_with([' ', '\t'])))
        .then_some(level)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_are_unchanged_slices() {
        let body = "Intro\n#tag\n\n### Sub\n## A \n### A.1\n```md\n~~~\n## no\n```\n# B\r\nend";
        let (intro, sections) = split_sections(body);
        assert_eq!(intro, "Intro\n#tag\n\n");
        assert_eq!(
            sections,
            vec![
                "### Sub\n",
                "## A \n### A.1\n```md\n~~~\n## no\n```\n",
                "# B\r\nend"
            ]
        );
        assert_eq!(section_title(sections[1]), Some("A"));
        assert_eq!(section_title(sections[2]), None);
        assert_eq!(split_sections("## A"), ("", vec!["## A"]));
        assert_eq!(split_sections("```x``` y\n## A").1.len(), 1);
    }
}
