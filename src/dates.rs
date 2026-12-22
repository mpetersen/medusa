//! The `## Dates` section of `project.md`: the project's milestones, as a
//! table.
//!
//! ```markdown
//! ## Dates
//!
//! | What | Date |
//! | --- | --- |
//! | testing | 2027-01-15 |
//! | production | 2027-03-01 |
//! ```
//!
//! Other columns (e.g. added in Obsidian) and lines outside the table are
//! kept.

use crate::markdown::{parse_tables, render_table};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DateEntry {
    pub label: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// Other columns, in file order.
    pub extra: Vec<(String, String)>,
}

/// Parses the lines of the section. Returns the dates and the lines that are
/// not part of the table (kept).
pub fn parse_section(lines: &[String]) -> (Vec<DateEntry>, Vec<String>) {
    let mut dates = Vec::new();
    let notes = parse_tables(lines, |columns, cells| {
        let mut entry = DateEntry::default();
        for (column, value) in columns.iter().zip(cells) {
            match column.as_str() {
                "what" | "label" | "milestone" => entry.label = value,
                "date" | "when" => entry.date = value,
                _ => entry.extra.push((column.clone(), value)),
            }
        }
        if !entry.label.is_empty() || !entry.date.is_empty() {
            dates.push(entry);
        }
    });
    let notes = notes.into_iter().filter(|l| !l.trim().is_empty()).collect();
    (dates, notes)
}

/// Renders the section including its heading. Empty if there is nothing to
/// write.
pub fn render_section(dates: &[DateEntry], notes: &[String]) -> String {
    let notes: Vec<&String> = notes.iter().filter(|n| !n.trim().is_empty()).collect();
    if dates.is_empty() && notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Dates\n\n");
    if !dates.is_empty() {
        let mut extra_columns: Vec<String> = Vec::new();
        for d in dates {
            for (key, _) in &d.extra {
                if !extra_columns.iter().any(|c| c.eq_ignore_ascii_case(key)) {
                    extra_columns.push(key.clone());
                }
            }
        }
        let mut header = vec!["What".to_string(), "Date".to_string()];
        header.extend(extra_columns.iter().cloned());
        let rows: Vec<Vec<String>> = dates
            .iter()
            .map(|d| {
                let mut row = vec![d.label.clone(), d.date.clone()];
                for column in &extra_columns {
                    row.push(
                        d.extra
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(column))
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default(),
                    );
                }
                row
            })
            .collect();
        out.push_str(&render_table(&header, &rows));
    }
    if !notes.is_empty() {
        if !dates.is_empty() {
            out.push('\n');
        }
        for line in notes {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::split_section;

    #[test]
    fn parses_and_renders() {
        let text = "## Dates\n\n| What | Date | Note |\n| --- | --- | --- |\n| testing | 2027-01-15 | in stage |\n| go \\| live | 2027-03-01 | |\n\nLoose text\n";
        let (_, lines) = split_section(text, "Dates");
        let (dates, notes) = parse_section(&lines.unwrap());
        assert_eq!(dates.len(), 2);
        assert_eq!(
            (dates[0].label.as_str(), dates[0].date.as_str()),
            ("testing", "2027-01-15")
        );
        assert_eq!(
            dates[0].extra,
            vec![("note".to_string(), "in stage".to_string())]
        );
        assert_eq!(dates[1].label, "go | live");
        assert_eq!(notes, vec!["Loose text"]);
        let rendered = render_section(&dates, &notes);
        assert_eq!(
            rendered,
            "## Dates\n\n| What | Date | note |\n| --- | --- | --- |\n| testing | 2027-01-15 | in stage |\n| go \\| live | 2027-03-01 | |\n\nLoose text\n"
        );
        let (_, again) = split_section(&rendered, "Dates");
        assert_eq!(parse_section(&again.unwrap()), (dates, notes));
        assert_eq!(render_section(&[], &[]), "");
    }
}
