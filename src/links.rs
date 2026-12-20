//! The `## Links` section of `project.md`.
//!
//! ```markdown
//! ## Links
//!
//! - [Architecture](https://wiki.example.com/display/ARCH)
//!   - kind: wiki
//!   - description:
//!     Target architecture, still a draft.
//!   - todos:
//!     - [ ] Review section 3 (created: 2026-12-15, due: 2026-12-22)
//!     - [x] Read the intro (created: 2026-12-15, done: 2026-12-16)
//! ```
//!
//! Unknown link properties (`- key: value` items and their children), unknown
//! todo attributes in the parentheses, lines nested below a todo, and lines
//! that cannot be attributed to a link are kept verbatim.

use crate::markdown::{bullet, dedent, indent_of, push_indented};
use crate::todos::{Todo, parse_todo, todo_markdown};

/// Kinds in display and file order; unknown kinds sort after these.
pub const KIND_ORDER: &[&str] = &["wiki", "jira", "slack", "other"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Link {
    pub title: String,
    pub url: String,
    pub kind: String,
    /// Author names, e.g. of a wiki page (`- authors: Jane Doe, Bob`).
    pub authors: Vec<String>,
    /// Monitored (Slack threads: todos from mentions and reactions).
    pub monitor: bool,
    /// Markdown, may span several lines.
    pub description: String,
    pub todos: Vec<Todo>,
    /// Unknown properties as raw blocks (relative to the property indent),
    /// e.g. `"- monitor: true"`.
    pub extra: Vec<String>,
}

pub fn kind_rank(kind: &str) -> usize {
    KIND_ORDER
        .iter()
        .position(|k| *k == kind)
        .unwrap_or(KIND_ORDER.len())
}

#[derive(Clone, Copy, PartialEq)]
enum Ctx {
    None,
    Description,
    Todos,
    Extra,
}

/// Parses the lines of a links section. Returns the links and the lines that
/// could not be attributed to a link.
pub fn parse_section(lines: &[String]) -> (Vec<Link>, Vec<String>) {
    let mut links: Vec<Link> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut ctx = Ctx::None;
    let mut blanks = 0;
    // Lines of the current link outside any known property are kept as extra.
    for line in lines {
        if line.trim().is_empty() {
            blanks += 1;
            continue;
        }
        let indent = indent_of(line);
        let content = line.trim_start();
        let pending_blanks = std::mem::take(&mut blanks);

        if indent < 2 {
            if let Some(item) = bullet(content)
                && let Some((title, url)) = parse_link_line(item)
            {
                links.push(Link {
                    title,
                    url,
                    ..Default::default()
                });
                ctx = Ctx::None;
            } else {
                notes.push(line.clone());
            }
            continue;
        }
        let Some(link) = links.last_mut() else {
            notes.push(line.clone());
            continue;
        };
        if indent < 4 {
            let Some(item) = bullet(content) else {
                link.extra.push(dedent(line, 2));
                ctx = Ctx::Extra;
                continue;
            };
            let (key, value) = item.split_once(':').unwrap_or((item, ""));
            match key.trim().to_ascii_lowercase().as_str() {
                "kind" => {
                    link.kind = value.trim().to_string();
                    ctx = Ctx::None;
                }
                "authors" | "author" => {
                    link.authors = split_names(value);
                    ctx = Ctx::None;
                }
                "monitor" => {
                    link.monitor = matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "true" | "yes" | "on" | "1"
                    );
                    ctx = Ctx::None;
                }
                "description" => {
                    link.description = value.trim().to_string();
                    ctx = Ctx::Description;
                }
                "todos" => ctx = Ctx::Todos,
                _ => {
                    link.extra.push(dedent(line, 2));
                    ctx = Ctx::Extra;
                }
            }
            continue;
        }
        match ctx {
            Ctx::Description => {
                if !link.description.is_empty() {
                    link.description.push('\n');
                    for _ in 0..pending_blanks {
                        link.description.push('\n');
                    }
                }
                link.description.push_str(&dedent(line, 4));
            }
            Ctx::Todos if indent < 6 && bullet(content).is_some() => {
                link.todos
                    .push(parse_todo(bullet(content).unwrap_or_default()));
            }
            Ctx::Todos if !link.todos.is_empty() => {
                let todo = link.todos.last_mut().expect("checked");
                todo.notes
                    .extend((0..pending_blanks).map(|_| String::new()));
                todo.notes.push(dedent(line, 6));
            }
            Ctx::Extra if !link.extra.is_empty() => {
                let block = link.extra.last_mut().expect("checked");
                for _ in 0..pending_blanks {
                    block.push('\n');
                }
                block.push('\n');
                block.push_str(&dedent(line, 2));
            }
            _ => {
                link.extra.push(dedent(line, 2));
                ctx = Ctx::Extra;
            }
        }
    }
    (links, notes)
}

/// Comma-separated names, trimmed, without empties and duplicates.
pub fn split_names(value: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// Parses `[Title](url)`, `<url>` or a bare URL.
fn parse_link_line(item: &str) -> Option<(String, String)> {
    let item = item.trim();
    let (title, url) = if let Some(rest) = item.strip_prefix('[') {
        let mut escaped = false;
        let mut close = None;
        for (i, c) in rest.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                ']' => {
                    close = Some(i);
                    break;
                }
                _ => {}
            }
        }
        let close = close?;
        let target = rest[close + 1..].strip_prefix('(')?.strip_suffix(')')?;
        (unescape(&rest[..close]), target.trim().to_string())
    } else {
        (String::new(), item.to_string())
    };
    let (url, bracketed) = match url.strip_prefix('<').and_then(|u| u.strip_suffix('>')) {
        Some(inner) => (inner.to_string(), true),
        None => (url, false),
    };
    (url.contains("://") && (bracketed || !url.contains(char::is_whitespace)))
        .then_some((title, url))
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            if !matches!(next, '[' | ']' | '\\') {
                out.push('\\');
            }
            out.push(next);
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

/// Renders the section including its heading. Empty if there is nothing to write.
pub fn render_section(links: &[Link], notes: &[String]) -> String {
    if links.is_empty() && notes.iter().all(|n| n.trim().is_empty()) {
        return String::new();
    }
    let mut out = String::from("## Links\n\n");
    for link in links {
        out.push_str("- ");
        out.push_str(&link_markdown(&link.title, &link.url));
        out.push('\n');
        if !link.kind.is_empty() {
            out.push_str(&format!("  - kind: {}\n", link.kind));
        }
        if !link.authors.is_empty() {
            out.push_str(&format!("  - authors: {}\n", link.authors.join(", ")));
        }
        if link.monitor {
            out.push_str("  - monitor: true\n");
        }
        if !link.description.trim().is_empty() {
            out.push_str("  - description:\n");
            for line in link.description.trim().lines() {
                push_indented(&mut out, "    ", line);
            }
        }
        if !link.todos.is_empty() {
            out.push_str("  - todos:\n");
            for todo in &link.todos {
                out.push_str(&format!("    - {}\n", todo_markdown(todo)));
                for line in &todo.notes {
                    push_indented(&mut out, "      ", line);
                }
            }
        }
        for line in link.extra.iter().flat_map(|block| block.lines()) {
            push_indented(&mut out, "  ", line);
        }
    }
    let notes: Vec<&String> = notes.iter().filter(|n| !n.trim().is_empty()).collect();
    if !notes.is_empty() {
        out.push('\n');
        for line in notes {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn link_markdown(title: &str, url: &str) -> String {
    let url = if url.contains([' ', '(', ')', '<', '>']) {
        format!("<{url}>")
    } else {
        url.to_string()
    };
    if title.is_empty() {
        if url.starts_with('<') {
            url
        } else {
            format!("<{url}>")
        }
    } else {
        format!("[{}]({url})", escape(title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::split_section;

    const SECTION: &str = "## Links

- [Architecture \\[draft\\]](https://wiki.example.com/display/ARCH)
  - kind: wiki
  - description:
    Target architecture.

    Second paragraph with a list:
    - one
  - todos:
    - [ ] Review section 3 (created: 2026-12-15, due: 2026-12-22)
      Some note below the todo
    - [x] Read the intro (created: 2026-12-15, done: 2026-12-16, prio: high)
    - [ ] Call (Jane) about it
  - monitor: true
  - owners:
    - jane
- <https://example.atlassian.net/browse/AUTH-1>
  - kind: jira
  - author: Rita Reporter
- [Spaces](<https://example.com/a (b)>)
  - description: Inline description

A loose paragraph.
";

    fn parse(text: &str) -> (String, Vec<Link>, Vec<String>) {
        let (rest, section) = split_section(text, "Links");
        let (links, notes) = parse_section(&section.unwrap());
        (rest, links, notes)
    }

    #[test]
    fn parses_section() {
        let (rest, links, notes) = parse(&format!("Intro\n\n{SECTION}\n## Notes\nkeep"));
        assert_eq!(rest, "Intro\n\n## Notes\nkeep");
        assert_eq!(links.len(), 3);
        let a = &links[0];
        assert_eq!(a.title, "Architecture [draft]");
        assert_eq!(a.url, "https://wiki.example.com/display/ARCH");
        assert_eq!(a.kind, "wiki");
        assert_eq!(
            a.description,
            "Target architecture.\n\nSecond paragraph with a list:\n- one"
        );
        assert_eq!(a.todos.len(), 3);
        assert_eq!(a.todos[0].text, "Review section 3");
        assert_eq!(a.todos[0].due, "2026-12-22");
        assert_eq!(a.todos[0].notes, vec!["Some note below the todo"]);
        assert!(a.todos[1].done);
        assert_eq!(a.todos[1].completed, "2026-12-16");
        assert_eq!(a.todos[1].extra, vec![("prio".into(), "high".into())]);
        assert_eq!(a.todos[2].text, "Call (Jane) about it");
        assert!(a.monitor);
        assert_eq!(a.extra, vec!["- owners:\n  - jane"]);
        assert_eq!(links[1].title, "");
        assert_eq!(links[1].authors, vec!["Rita Reporter"]);
        assert_eq!(links[1].url, "https://example.atlassian.net/browse/AUTH-1");
        assert_eq!(links[2].url, "https://example.com/a (b)");
        assert_eq!(links[2].description, "Inline description");
        assert_eq!(notes, vec!["A loose paragraph."]);
    }

    #[test]
    fn render_roundtrip() {
        let (_, links, notes) = parse(SECTION);
        let rendered = render_section(&links, &notes);
        let (_, again, again_notes) = parse(&rendered);
        assert_eq!(again, links);
        assert_eq!(again_notes, notes);
        assert!(rendered.contains(
            "    - [ ] Review section 3 (created: 2026-12-15, due: 2026-12-22)\n      Some note below the todo\n"
        ));
        assert!(rendered.contains("  - description:\n    Target architecture.\n\n    Second"));
        assert!(
            rendered.contains("  - monitor: true\n  - description:"),
            "{rendered}"
        );
        assert!(rendered.contains("  - owners:\n    - jane\n"));
        assert!(rendered.contains(
            "- <https://example.atlassian.net/browse/AUTH-1>\n  - kind: jira\n  - authors: Rita Reporter\n"
        ));
        assert_eq!(split_names(" a, b ,, a "), vec!["a", "b"]);
        assert_eq!(render_section(&[], &[]), "");
    }

    #[test]
    fn no_section_and_fences() {
        let (rest, section) = split_section("Text\n```\n## Links\n```\n", "Links");
        assert!(section.is_none());
        assert_eq!(rest, "Text\n```\n## Links\n```\n");
        let (rest, section) = split_section("## links\n- <https://a.example>\n### Sub\n", "Links");
        assert_eq!(rest, "");
        assert_eq!(section.unwrap().len(), 2);
    }

    #[test]
    fn unparseable_lines_are_kept() {
        let (_, links, notes) = parse("## Links\n\n- not a link\n  - kind: wiki\n");
        assert!(links.is_empty());
        assert_eq!(notes, vec!["- not a link", "  - kind: wiki"]);
    }
}
