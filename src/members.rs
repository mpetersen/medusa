//! The `## People` section of `project.md`: the people of a project, as a
//! Markdown table.
//!
//! ```markdown
//! ## People
//!
//! | Name | Email | Role | slack |
//! | --- | --- | --- | --- |
//! | Jane Doe | jane.doe@example.com | architect | U012ABCDEF |
//! | John Smith | | product-manager | |
//! ```
//!
//! Columns other than Name, Email and Role (e.g. `slack`, added in Obsidian)
//! are kept. The list format of earlier versions (`- name: …` with indented
//! `email:`/`role:` lines) is still read and written as a table. Lines that do
//! not belong to the table are kept below it.

use crate::markdown::{bullet, dedent, indent_of};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub role: String,
    /// Other `key: value` properties, in file order.
    pub extra: Vec<(String, String)>,
    /// Other lines below the person (relative to the property indent).
    pub notes: Vec<String>,
}

/// `key: value` with a simple key (letters, digits, `-`, `_`).
fn property(s: &str) -> Option<(String, String)> {
    let (key, value) = s.split_once(':')?;
    let key = key.trim();
    let valid = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then(|| (key.to_string(), value.trim().to_string()))
}

fn set(person: &mut Person, key: String, value: String) {
    match key.to_ascii_lowercase().as_str() {
        "name" => person.name = value,
        "email" => person.email = value,
        "role" => person.role = value,
        _ => person.extra.push((key, value)),
    }
}

/// Parses the lines of the section. Returns the people and the lines that do
/// not belong to a person (kept).
pub fn parse_section(lines: &[String]) -> (Vec<Person>, Vec<String>) {
    let mut people: Vec<Person> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // Column names of the current table (lowercase for the known ones).
    let mut columns: Option<Vec<String>> = None;
    for line in lines {
        if line.trim().is_empty() {
            columns = None;
            continue;
        }
        if line.trim_start().starts_with('|') {
            let cells = table_cells(line);
            match &columns {
                None => columns = Some(cells),
                Some(_) if cells.iter().all(|c| is_separator(c)) => {}
                Some(cols) => {
                    let mut person = Person::default();
                    for (col, value) in cols.iter().zip(cells) {
                        if !value.is_empty() {
                            set(&mut person, col.clone(), value);
                        } else if !matches!(
                            col.to_ascii_lowercase().as_str(),
                            "name" | "email" | "role"
                        ) {
                            // Keep the column, even if empty for this person.
                            person.extra.push((col.clone(), String::new()));
                        }
                    }
                    people.push(person);
                }
            }
            continue;
        }
        columns = None;
        let indent = indent_of(line);
        let content = line.trim_start();
        if indent < 2 {
            match bullet(content) {
                Some(item) => {
                    let mut person = Person::default();
                    match property(item) {
                        Some((key, value)) => set(&mut person, key, value),
                        // `- Jane Doe` (no key) is a name.
                        None => person.name = item.trim().to_string(),
                    }
                    people.push(person);
                }
                None => notes.push(line.clone()),
            }
        } else if let Some(person) = people.last_mut() {
            match property(content) {
                Some((key, value)) if indent < 4 => set(person, key, value),
                _ => person.notes.push(dedent(line, 2)),
            }
        } else {
            notes.push(line.clone());
        }
    }
    (people, notes)
}

/// The cells of a table row (`| a | b \| c |` → `a`, `b | c`).
fn table_cells(line: &str) -> Vec<String> {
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

fn is_separator(cell: &str) -> bool {
    let c = cell.trim();
    !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':'))
}

fn escape_cell(value: &str) -> String {
    value.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// Renders the section including its heading, people as a table. Empty if
/// there is nothing to write. Lines below people of the old list format
/// have no place in a table; they are kept below it.
pub fn render_section(people: &[Person], notes: &[String]) -> String {
    let mut notes: Vec<String> = notes
        .iter()
        .filter(|n| !n.trim().is_empty())
        .cloned()
        .collect();
    for person in people {
        notes.extend(
            person
                .notes
                .iter()
                .filter(|n| !n.trim().is_empty())
                .map(|n| n.trim().to_string()),
        );
    }
    if people.is_empty() && notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("## People\n\n");
    if !people.is_empty() {
        // Name, Email, Role, then other columns in order of appearance.
        let mut extra_columns: Vec<String> = Vec::new();
        for person in people {
            for (key, _) in &person.extra {
                if !extra_columns.iter().any(|c| c.eq_ignore_ascii_case(key)) {
                    extra_columns.push(key.clone());
                }
            }
        }
        let mut header = vec!["Name".to_string(), "Email".to_string(), "Role".to_string()];
        header.extend(extra_columns.iter().cloned());
        out.push_str(&format!("| {} |\n", header.join(" | ")));
        out.push_str(&format!("|{}\n", " --- |".repeat(header.len())));
        for person in people {
            let mut cells = vec![
                escape_cell(&person.name),
                escape_cell(&person.email),
                escape_cell(&person.role),
            ];
            for column in &extra_columns {
                let value = person
                    .extra
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(column))
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("");
                cells.push(escape_cell(value));
            }
            let row = cells
                .iter()
                .map(|c| {
                    if c.is_empty() {
                        " ".to_string()
                    } else {
                        format!(" {c} ")
                    }
                })
                .collect::<Vec<_>>()
                .join("|");
            out.push_str(&format!("|{row}|\n"));
        }
    }
    if !notes.is_empty() {
        if !people.is_empty() {
            out.push('\n');
        }
        for line in notes {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::split_section;

    const TABLE: &str = "## People

| Name | Email | Role | slack |
| --- | --- | --- | --- |
| Jane Doe | jane@example.com | architect | U012ABCDEF |
| Bob \\| Builder | | | |
| Carol | carol@example.com | product-manager | |

Loose text
";

    #[test]
    fn parses_and_renders_tables() {
        let (rest, section) = split_section(&format!("Intro\n\n{TABLE}\n## Links\n"), "People");
        assert_eq!(rest, "Intro\n\n## Links");
        let (people, notes) = parse_section(&section.unwrap());
        assert_eq!(people.len(), 3);
        assert_eq!(people[0].name, "Jane Doe");
        assert_eq!(people[0].email, "jane@example.com");
        assert_eq!(people[0].role, "architect");
        assert_eq!(people[0].extra, vec![("slack".into(), "U012ABCDEF".into())]);
        assert_eq!(people[1].name, "Bob | Builder");
        assert_eq!(people[2].role, "product-manager");
        assert_eq!(notes, vec!["Loose text"]);

        let rendered = render_section(&people, &notes);
        assert_eq!(
            rendered,
            "## People\n\n| Name | Email | Role | slack |\n| --- | --- | --- | --- |\n| Jane Doe | jane@example.com | architect | U012ABCDEF |\n| Bob \\| Builder | | | |\n| Carol | carol@example.com | product-manager | |\n\nLoose text\n"
        );
        let (_, again) = split_section(&rendered, "People");
        assert_eq!(parse_section(&again.unwrap()).0.len(), 3);
        assert_eq!(render_section(&[], &[]), "");
    }

    #[test]
    fn reads_the_old_list_format() {
        let lines: Vec<String> = "- name: Jane Doe\n  email: jane@example.com\n  role: architect\n  slack: U012\n- Carol Plain\n"
            .lines()
            .map(str::to_string)
            .collect();
        let (people, _) = parse_section(&lines);
        assert_eq!(people.len(), 2);
        assert_eq!(people[0].extra, vec![("slack".into(), "U012".into())]);
        assert_eq!(people[1].name, "Carol Plain");
        let rendered = render_section(&people, &[]);
        assert!(
            rendered.contains("| Name | Email | Role | slack |"),
            "{rendered}"
        );
        assert!(rendered.contains("| Carol Plain | | | |"), "{rendered}");
    }
}
