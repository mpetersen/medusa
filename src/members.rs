//! The `## People` section of `project.md`: the people of a project.
//!
//! ```markdown
//! ## People
//!
//! - name: Jane Doe
//!   email: jane.doe@example.com
//!   role: architect
//!   slack: U012ABCDEF
//! - name: John Smith
//! ```
//!
//! Other `key: value` lines (e.g. `slack:` added in Obsidian), lines below a
//! person that are not `key: value`, and lines that do not belong to a person
//! are kept.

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
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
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

/// Renders the section including its heading. Empty if there is nothing to
/// write. Empty email/role lines are left out.
pub fn render_section(people: &[Person], notes: &[String]) -> String {
    let notes: Vec<&String> = notes.iter().filter(|n| !n.trim().is_empty()).collect();
    if people.is_empty() && notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("## People\n\n");
    for person in people {
        let mut props: Vec<(&str, &str)> = Vec::new();
        for (key, value) in [
            ("name", &person.name),
            ("email", &person.email),
            ("role", &person.role),
        ] {
            if !value.is_empty() {
                props.push((key, value));
            }
        }
        props.extend(person.extra.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        if props.is_empty() {
            props.push(("name", ""));
        }
        for (i, (key, value)) in props.iter().enumerate() {
            let prefix = if i == 0 { "- " } else { "  " };
            out.push_str(format!("{prefix}{key}: {value}").trim_end());
            out.push('\n');
        }
        for line in &person.notes {
            if !line.trim().is_empty() {
                out.push_str("  ");
                out.push_str(line);
            }
            out.push('\n');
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

    const SECTION: &str = "## People

- name: Jane Doe
  email: jane@example.com
  role: architect
  slack: U012ABCDEF
    a nested note
- email: bob@example.com
  Name: Bob
- Carol Plain
* name: Dave
Loose text
";

    #[test]
    fn parses_and_roundtrips() {
        let (rest, section) = split_section(&format!("Intro\n\n{SECTION}\n## Links\n"), "People");
        assert_eq!(rest, "Intro\n\n## Links");
        let (people, notes) = parse_section(&section.unwrap());
        assert_eq!(people.len(), 4);
        assert_eq!(people[0].name, "Jane Doe");
        assert_eq!(people[0].email, "jane@example.com");
        assert_eq!(people[0].role, "architect");
        assert_eq!(people[0].extra, vec![("slack".into(), "U012ABCDEF".into())]);
        assert_eq!(people[0].notes, vec!["  a nested note"]);
        assert_eq!(people[1].name, "Bob");
        assert_eq!(people[1].email, "bob@example.com");
        assert_eq!(people[2].name, "Carol Plain");
        assert_eq!(people[3].name, "Dave");
        assert_eq!(notes, vec!["Loose text"]);

        let rendered = render_section(&people, &notes);
        assert!(rendered.starts_with(
            "## People\n\n- name: Jane Doe\n  email: jane@example.com\n  role: architect\n  slack: U012ABCDEF\n    a nested note\n- name: Bob\n  email: bob@example.com\n- name: Carol Plain\n"
        ), "{rendered}");
        let (_, again) = split_section(&rendered, "People");
        assert_eq!(parse_section(&again.unwrap()), (people, notes));
        assert_eq!(render_section(&[], &[]), "");
    }
}
