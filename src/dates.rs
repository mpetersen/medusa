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

/// The column holding the JIRA issue a date is taken from (see
/// `JiraConfig::date_fields`), e.g. `REL-12`.
pub const JIRA_COLUMN: &str = "jira";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DateEntry {
    pub label: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// Other columns, in file order.
    pub extra: Vec<(String, String)>,
}

impl DateEntry {
    /// The JIRA issue the date is taken from (its `jira` column), or `""`.
    pub fn jira(&self) -> &str {
        self.extra
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(JIRA_COLUMN))
            .map_or("", |(_, v)| v.trim())
    }

    pub fn set_jira(&mut self, source: &str) {
        match self
            .extra
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(JIRA_COLUMN))
        {
            Some((_, v)) => *v = source.to_string(),
            None => self.extra.push((JIRA_COLUMN.into(), source.to_string())),
        }
    }
}

/// Brings the dates taken from JIRA in line with `wanted` (dates of the
/// linked issues; an empty date means the field has no value): dates are
/// updated (the label is kept, it may have been edited), added, or removed
/// when their field has no value anymore or `forget` says so for their
/// source (e.g. the issue is no longer linked). Returns true if anything
/// changed; the dates stay chronological.
pub fn sync_jira(
    dates: &mut Vec<DateEntry>,
    wanted: &[crate::jira::ProjectDate],
    forget: &dyn Fn(&str) -> bool,
) -> bool {
    let mut changed = false;
    dates.retain_mut(|d| {
        let source = d.jira().to_string();
        if source.is_empty() {
            return true;
        }
        match wanted
            .iter()
            .find(|w| w.source.eq_ignore_ascii_case(&source))
        {
            Some(w) if w.date.is_empty() => {
                changed = true;
                false
            }
            Some(w) => {
                if d.date != w.date {
                    d.date = w.date.clone();
                    changed = true;
                }
                true
            }
            None if forget(&source) => {
                changed = true;
                false
            }
            None => true,
        }
    });
    for w in wanted.iter().filter(|w| !w.date.is_empty()) {
        if !dates
            .iter()
            .any(|d| d.jira().eq_ignore_ascii_case(&w.source))
        {
            let mut entry = DateEntry {
                label: w.label.clone(),
                date: w.date.clone(),
                extra: Vec::new(),
            };
            entry.set_jira(&w.source);
            dates.push(entry);
            changed = true;
        }
    }
    if changed {
        dates.sort_by(|a, b| a.date.cmp(&b.date));
    }
    changed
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

    #[test]
    fn syncs_dates_from_jira() {
        use crate::jira::ProjectDate;
        let mut dates = vec![
            DateEntry {
                label: "testing".into(),
                date: "2027-01-15".into(),
                extra: vec![],
            },
            DateEntry {
                label: "my release".into(),
                date: "2027-02-01".into(),
                extra: vec![("jira".into(), "REL-1".into())],
            },
            DateEntry {
                label: "gone".into(),
                date: "2027-02-02".into(),
                extra: vec![("jira".into(), "REL-2".into())],
            },
            DateEntry {
                label: "unknown".into(),
                date: "2027-02-03".into(),
                extra: vec![("jira".into(), "REL-3".into())],
            },
        ];
        let wanted = |source: &str, label: &str, date: &str| ProjectDate {
            source: source.into(),
            label: label.into(),
            date: date.into(),
        };
        let want = vec![
            wanted("REL-1", "Release 1", "2027-03-01"),
            wanted("REL-2", "Release 2", ""),
            wanted("REL-4", "Release 4", "2026-12-31"),
        ];
        assert!(sync_jira(&mut dates, &want, &|_| false));
        let rows: Vec<_> = dates
            .iter()
            .map(|d| (d.label.as_str(), d.date.as_str(), d.jira()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("Release 4", "2026-12-31", "REL-4"),
                ("testing", "2027-01-15", ""),
                ("unknown", "2027-02-03", "REL-3"),
                ("my release", "2027-03-01", "REL-1"),
            ]
        );
        assert!(!sync_jira(&mut dates, &want, &|_| false));
        // Issues no longer linked are forgotten.
        assert!(sync_jira(&mut dates, &want, &|s| s == "REL-3"));
        assert_eq!(dates.len(), 3);
        let rendered = render_section(&dates, &[]);
        assert!(rendered.contains("| What | Date | jira |\n"), "{rendered}");
        assert!(
            rendered.contains("| testing | 2027-01-15 | |\n"),
            "{rendered}"
        );
    }
}
