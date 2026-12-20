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

/// Kinds in display and file order; unknown kinds sort after these.
pub const KIND_ORDER: &[&str] = &["wiki", "jira", "slack", "other"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Link {
    pub title: String,
    pub url: String,
    pub kind: String,
    /// Markdown, may span several lines.
    pub description: String,
    pub todos: Vec<Todo>,
    /// Unknown properties as raw blocks (relative to the property indent),
    /// e.g. `"- monitor: true"`.
    pub extra: Vec<String>,
}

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

pub fn kind_rank(kind: &str) -> usize {
    KIND_ORDER
        .iter()
        .position(|k| *k == kind)
        .unwrap_or(KIND_ORDER.len())
}

/// Splits a Markdown body into the text outside the `## Links` section and the
/// lines of that section (without its heading). Text after the section is
/// appended to the text before it.
pub fn split_section(body: &str) -> (String, Option<Vec<String>>) {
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
            None if is_links_heading(line) => start = Some(i),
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

fn is_links_heading(line: &str) -> bool {
    heading_level(line) == Some(2) && line[2..].trim().eq_ignore_ascii_case("links")
}

/// Leading indentation in columns (a tab counts as 4).
fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Removes up to `n` columns of indentation.
fn dedent(line: &str, n: usize) -> String {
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

fn bullet(content: &str) -> Option<&str> {
    content
        .strip_prefix("- ")
        .or_else(|| content.strip_prefix("* "))
        .or_else(|| content.strip_prefix("+ "))
        .or((content == "-").then_some(""))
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

/// Parses `[ ] text (created: …, due: …)`; a missing checkbox means open.
fn parse_todo(item: &str) -> Todo {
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

fn push_indented(out: &mut String, indent: &str, line: &str) {
    if !line.trim().is_empty() {
        out.push_str(indent);
        out.push_str(line);
    }
    out.push('\n');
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

fn todo_markdown(todo: &Todo) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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
- [Spaces](<https://example.com/a (b)>)
  - description: Inline description

A loose paragraph.
";

    fn parse(text: &str) -> (String, Vec<Link>, Vec<String>) {
        let (rest, section) = split_section(text);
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
        assert_eq!(a.extra, vec!["- monitor: true", "- owners:\n  - jane"]);
        assert_eq!(links[1].title, "");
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
        assert!(rendered.contains("  - monitor: true\n  - owners:\n    - jane\n"));
        assert!(rendered.contains("- <https://example.atlassian.net/browse/AUTH-1>\n"));
        assert_eq!(render_section(&[], &[]), "");
    }

    #[test]
    fn no_section_and_fences() {
        let (rest, section) = split_section("Text\n```\n## Links\n```\n");
        assert!(section.is_none());
        assert_eq!(rest, "Text\n```\n## Links\n```\n");
        let (rest, section) = split_section("## links\n- <https://a.example>\n### Sub\n");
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
