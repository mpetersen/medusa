//! Todos as Markdown tasks: `- [ ] text (created: …, due: …, done: …)`.
//!
//! Used for the todos of a link (see [`crate::links`]) and for the project's
//! own `## Todos` section:
//!
//! ```markdown
//! ## Todos
//!
//! - [ ] Book the kickoff room (created: 2026-12-20, due: 2027-01-08)
//!   A note below the todo
//! - [x] Draft the plan (created: 2026-12-18, done: 2026-12-19)
//! ```

use crate::markdown::{bullet, dedent, indent_of, push_indented};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Todo {
    pub text: String,
    pub done: bool,
    /// `YYYY-MM-DD` (or empty) for all dates.
    pub created: String,
    pub due: String,
    /// Written as `done: <date>`.
    pub completed: String,
    /// Unknown `key: value` attributes from the parentheses.
    pub extra: Vec<(String, String)>,
    /// Lines nested below the todo (relative to the todo's text indent).
    pub notes: Vec<String>,
}

/// Parses `[ ] text (created: …, due: …)`; a missing checkbox means open.
pub fn parse_todo(item: &str) -> Todo {
    let item = item.trim();
    let (done, rest) = if let Some(rest) = item.strip_prefix("[ ]") {
        (false, rest)
    } else if let Some(rest) = item
        .strip_prefix("[x]")
        .or_else(|| item.strip_prefix("[X]"))
    {
        (true, rest)
    } else {
        (false, item)
    };
    let rest = rest.trim();
    let mut todo = Todo {
        done,
        text: rest.to_string(),
        ..Default::default()
    };
    if let Some(inner) = rest.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
        && let Some(attrs) = parse_attrs(&inner[open + 1..])
    {
        todo.text = inner[..open].trim_end().to_string();
        for (key, value) in attrs {
            match key.as_str() {
                "created" => todo.created = value,
                "due" => todo.due = value,
                "done" | "completed" => todo.completed = value,
                _ => todo.extra.push((key, value)),
            }
        }
    }
    todo
}

/// Parses `key: value, key: value`; `None` if any part is not of that form.
fn parse_attrs(s: &str) -> Option<Vec<(String, String)>> {
    s.split(',')
        .map(|part| {
            let (key, value) = part.split_once(':')?;
            let key = key.trim().to_ascii_lowercase();
            let valid = !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            valid.then(|| (key, value.trim().to_string()))
        })
        .collect()
}

pub fn todo_markdown(todo: &Todo) -> String {
    let mut attrs: Vec<String> = Vec::new();
    for (key, value) in [
        ("created", &todo.created),
        ("due", &todo.due),
        ("done", &todo.completed),
    ] {
        if !value.is_empty() {
            attrs.push(format!("{key}: {value}"));
        }
    }
    attrs.extend(todo.extra.iter().map(|(k, v)| format!("{k}: {v}")));
    let check = if todo.done { "[x]" } else { "[ ]" };
    if attrs.is_empty() {
        format!("{check} {}", todo.text)
    } else {
        format!("{check} {} ({})", todo.text, attrs.join(", "))
    }
}

/// Parses the lines of the `## Todos` section. Returns the todos and the lines
/// that do not belong to a todo (kept).
pub fn parse_section(lines: &[String]) -> (Vec<Todo>, Vec<String>) {
    let mut todos: Vec<Todo> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut blanks = 0;
    for line in lines {
        if line.trim().is_empty() {
            blanks += 1;
            continue;
        }
        let pending_blanks = std::mem::take(&mut blanks);
        let indent = indent_of(line);
        let content = line.trim_start();
        if indent < 2 {
            match bullet(content) {
                Some(item) => todos.push(parse_todo(item)),
                None => notes.push(line.clone()),
            }
        } else if let Some(todo) = todos.last_mut() {
            todo.notes
                .extend((0..pending_blanks).map(|_| String::new()));
            todo.notes.push(dedent(line, 2));
        } else {
            notes.push(line.clone());
        }
    }
    (todos, notes)
}

/// Renders the section including its heading. Empty if there is nothing to write.
pub fn render_section(todos: &[Todo], notes: &[String]) -> String {
    let notes: Vec<&String> = notes.iter().filter(|n| !n.trim().is_empty()).collect();
    if todos.is_empty() && notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Todos\n\n");
    for todo in todos {
        out.push_str(&format!("- {}\n", todo_markdown(todo)));
        for line in &todo.notes {
            push_indented(&mut out, "  ", line);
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

    const SECTION: &str = "## Todos

- [ ] Book the room (created: 2026-12-20, due: 2027-01-08)
  A note

  Second note paragraph
- [x] Draft the plan (created: 2026-12-18, done: 2026-12-19, prio: high)
* Plain item
Loose text
";

    #[test]
    fn parses_and_roundtrips() {
        let (rest, section) = split_section(
            &format!("Intro\n\n{SECTION}\n## Links\n\n- <https://a.example>\n"),
            "Todos",
        );
        assert_eq!(rest, "Intro\n\n## Links\n\n- <https://a.example>");
        let (todos, notes) = parse_section(&section.unwrap());
        assert_eq!(todos.len(), 3);
        assert_eq!(todos[0].text, "Book the room");
        assert_eq!(todos[0].due, "2027-01-08");
        assert_eq!(todos[0].notes, vec!["A note", "", "Second note paragraph"]);
        assert!(todos[1].done);
        assert_eq!(todos[1].completed, "2026-12-19");
        assert_eq!(todos[1].extra, vec![("prio".into(), "high".into())]);
        assert!(!todos[2].done);
        assert_eq!(todos[2].text, "Plain item");
        assert_eq!(notes, vec!["Loose text"]);

        let rendered = render_section(&todos, &notes);
        assert!(rendered.starts_with(
            "## Todos\n\n- [ ] Book the room (created: 2026-12-20, due: 2027-01-08)\n  A note\n\n  Second note paragraph\n"
        ), "{rendered}");
        let (_, again) = split_section(&rendered, "todos");
        assert_eq!(parse_section(&again.unwrap()), (todos, notes));
        assert_eq!(render_section(&[], &[]), "");
    }
}
