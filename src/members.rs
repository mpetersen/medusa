//! The `## People` section of `project.md`: the people of a project, as a
//! list of `Name <email>` (the email is a link in Obsidian and easy to copy).
//!
//! ```markdown
//! ## People
//!
//! - Jane Doe <jane.doe@example.com>
//!   - role: architect
//!   - slack: U012ABCDEF
//! - John Smith
//!   - role: product-manager
//! ```
//!
//! Properties other than the role (e.g. `slack`, added in Obsidian) and
//! other lines below a person are kept. The table and list formats of
//! earlier versions (`| Name | Email | Role |`, `- name: …` with indented
//! `email:`/`role:` lines) are still read, and written in this format.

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
                        // Old list format: `- name: Jane Doe`.
                        Some((key, value)) => set(&mut person, key, value),
                        // `- Jane Doe <jane@example.com>`, `- <jane@…>`, `- Jane Doe`.
                        None => {
                            let p = crate::ical::Participant::parse(item);
                            person.name = p.name;
                            person.email = p.email;
                        }
                    }
                    people.push(person);
                }
                None => notes.push(line.clone()),
            }
        } else if let Some(person) = people.last_mut() {
            // `- role: …` (or `role: …` in the old list format).
            let item = bullet(content).unwrap_or(content);
            match property(item) {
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

/// `Name <email>`, or just one of them.
fn person_line(person: &Person) -> String {
    let name = person.name.replace(['<', '>', '\n', '\r'], " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let email = person.email.trim();
    match (name.is_empty(), email.is_empty()) {
        (false, false) => format!("{name} <{email}>"),
        (true, false) => format!("<{email}>"),
        _ => name,
    }
}

/// Renders the section including its heading. Empty if there is nothing to
/// write.
pub fn render_section(people: &[Person], notes: &[String]) -> String {
    let notes: Vec<&String> = notes.iter().filter(|n| !n.trim().is_empty()).collect();
    if people.is_empty() && notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("## People\n\n");
    for person in people {
        out.push_str(&format!("- {}\n", person_line(person)));
        if !person.role.is_empty() {
            out.push_str(&format!("  - role: {}\n", person.role));
        }
        for (key, value) in &person.extra {
            // Empty columns of an old table are not worth a line.
            if !value.is_empty() {
                out.push_str(&format!("  - {key}: {value}\n"));
            }
        }
        for line in &person.notes {
            crate::markdown::push_indented(&mut out, "  ", line);
        }
    }
    if !notes.is_empty() {
        out.push('\n');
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

    const TABLE: &str = "## People

| Name | Email | Role | slack |
| --- | --- | --- | --- |
| Jane Doe | jane@example.com | architect | U012ABCDEF |
| Bob \\| Builder | | | |
| Carol | carol@example.com | product-manager | |

Loose text
";

    #[test]
    fn reads_tables_and_writes_lists() {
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
            "## People\n\n- Jane Doe <jane@example.com>\n  - role: architect\n  - slack: U012ABCDEF\n- Bob | Builder\n- Carol <carol@example.com>\n  - role: product-manager\n\nLoose text\n"
        );
        let (_, again) = split_section(&rendered, "People");
        let (again, again_notes) = parse_section(&again.unwrap());
        assert_eq!(again_notes, notes);
        assert_eq!(again[0], people[0]);
        // Empty columns of the table are dropped.
        assert_eq!(again[2].email, people[2].email);
        assert!(again[2].extra.is_empty());
        assert_eq!(render_section(&again, &again_notes), rendered);
        assert_eq!(render_section(&[], &[]), "");
    }

    #[test]
    fn list_format_details() {
        let lines: Vec<String> =
            "- <solo@example.com>\n  - role: architect\n  A note below\n- Ann\n"
                .lines()
                .map(str::to_string)
                .collect();
        let (people, notes) = parse_section(&lines);
        assert!(notes.is_empty());
        assert_eq!(
            (people[0].name.as_str(), people[0].email.as_str()),
            ("", "solo@example.com")
        );
        assert_eq!(people[0].role, "architect");
        assert_eq!(people[0].notes, vec!["A note below"]);
        assert_eq!(people[1].name, "Ann");
        assert_eq!(
            render_section(&people, &[]),
            "## People\n\n- <solo@example.com>\n  - role: architect\n  A note below\n- Ann\n"
        );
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
        assert_eq!(
            rendered,
            "## People\n\n- Jane Doe <jane@example.com>\n  - role: architect\n  - slack: U012\n- Carol Plain\n"
        );
    }
}
