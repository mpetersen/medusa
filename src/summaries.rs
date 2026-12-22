//! AI summaries of links, stored in the project's `summaries/` folder: one
//! Markdown file per link, named after its title plus a short hash of the URL
//! (`AUTH-123 Migrate services 3f2a9c1e.md`). The URL is in the front matter,
//! which identifies the summary (the file name is only for people).
//!
//! ```markdown
//! ---
//! url: https://example.atlassian.net/browse/AUTH-123
//! title: AUTH-123 Migrate services
//! kind: jira
//! created: 2026-12-22 10:15
//! model: Ollama · llama3.2
//! ---
//!
//! The issue tracks …
//! ```

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::write_atomic;
use crate::project::split_front_matter;

pub const SUMMARIES_DIR: &str = "summaries";

/// Longest content sent to the AI (characters); longer content is cut in
/// the middle.
const MAX_CONTENT_CHARS: usize = 100_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Summary {
    pub url: String,
    pub title: String,
    /// `jira`, `wiki` or `slack`.
    pub kind: String,
    /// Local time, `YYYY-MM-DD HH:MM`.
    pub created: String,
    /// The AI that wrote it, e.g. `Ollama · llama3.2`.
    pub model: String,
    /// The summary (Markdown), the body of the file.
    pub text: String,
    /// File name in the summaries folder.
    pub file: String,
}

/// The front matter of a summary file.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Front {
    url: String,
    title: String,
    kind: String,
    created: String,
    model: String,
}

fn parse(text: &str) -> Option<Summary> {
    let (yaml, body) = split_front_matter(text);
    let f: Front = serde_norway::from_str(yaml?).ok()?;
    (!f.url.is_empty()).then(|| Summary {
        url: f.url,
        title: f.title,
        kind: f.kind,
        created: f.created,
        model: f.model,
        text: body.trim().to_string(),
        file: String::new(),
    })
}

fn all(project_dir: &Path) -> Vec<Summary> {
    let Ok(entries) = std::fs::read_dir(project_dir.join(SUMMARIES_DIR)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".md"))
        .filter_map(|e| {
            let mut s = parse(&std::fs::read_to_string(e.path()).ok()?)?;
            s.file = e.file_name().to_string_lossy().into_owned();
            Some(s)
        })
        .collect()
}

/// The summary of a link, if there is one.
pub fn find(project_dir: &Path, url: &str) -> Option<Summary> {
    all(project_dir).into_iter().find(|s| s.url == url)
}

/// The links that have a summary.
pub fn urls(project_dir: &Path) -> HashSet<String> {
    all(project_dir).into_iter().map(|s| s.url).collect()
}

/// Stores a summary, replacing an earlier one of the same link.
pub fn save(project_dir: &Path, mut summary: Summary) -> Result<Summary> {
    let dir = project_dir.join(SUMMARIES_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let previous = find(project_dir, &summary.url);
    let name = file_name(&summary.title, &summary.url);
    let front = Front {
        url: summary.url.clone(),
        title: summary.title.clone(),
        kind: summary.kind.clone(),
        created: summary.created.clone(),
        model: summary.model.clone(),
    };
    let yaml = serde_norway::to_string(&front).context("serializing the summary")?;
    let yaml = yaml.strip_prefix("---\n").unwrap_or(&yaml);
    let text = format!("---\n{yaml}---\n\n{}\n", summary.text.trim());
    write_atomic(&dir.join(&name), text.as_bytes())?;
    if let Some(previous) = previous
        && previous.file != name
    {
        let _ = std::fs::remove_file(dir.join(&previous.file));
    }
    summary.file = name;
    Ok(summary)
}

/// `<title> <hash>.md`: readable, and unique per link.
fn file_name(title: &str, url: &str) -> String {
    let title: String = title.chars().take(80).collect();
    let base = crate::store::dir_name_for(&title).unwrap_or_else(|_| "Summary".into());
    format!("{base} {:08x}.md", (fnv1a(url) >> 32) as u32)
}

/// FNV-1a (64 bit): a stable hash without dependencies.
fn fnv1a(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// The instructions and the task for the AI.
pub fn prompt(kind: &str, title: &str, url: &str, content: &str) -> (String, String) {
    let system = "You summarize work items for a personal project tracker. \
Write the summary in Markdown, in the language of the content. \
Start with one or two sentences on what it is about. \
Then, where the content has them: the current state and decisions, open questions, \
action items with their owners (as a list), and deadlines. \
Be concise: at most about 250 words. Do not add a title. Do not invent facts; \
if something is unclear from the content, leave it out."
        .to_string();
    let what = match kind {
        "jira" => "JIRA issue",
        "wiki" => "wiki page",
        "slack" => "Slack conversation",
        _ => "document",
    };
    let content = shorten(content.trim(), MAX_CONTENT_CHARS);
    let task = format!("Summarize this {what}: \"{title}\" ({url})\n\n---\n\n{content}");
    (system, task)
}

/// Cuts long text in the middle (the start and the latest part matter most).
fn shorten(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max / 4).collect();
    let tail: String = text.chars().skip(count - max * 3 / 4).collect();
    format!(
        "{head}\n\n[… {} characters left out …]\n\n{tail}",
        count - max
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_find_and_replace() {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://acme.atlassian.net/browse/AUTH-1";
        assert!(find(dir.path(), url).is_none());
        let first = save(
            dir.path(),
            Summary {
                url: url.into(),
                title: "AUTH-1 Migrate: services".into(),
                kind: "jira".into(),
                created: "2026-12-22 10:15".into(),
                model: "Ollama · llama3.2".into(),
                text: "It is about **auth**.".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            first.file.starts_with("AUTH-1 Migrate- services "),
            "{}",
            first.file
        );
        assert!(first.file.ends_with(".md"));
        let text = std::fs::read_to_string(dir.path().join("summaries").join(&first.file)).unwrap();
        assert!(
            text.starts_with("---\nurl: https://acme.atlassian.net/browse/AUTH-1\n"),
            "{text}"
        );
        assert!(text.ends_with("---\n\nIt is about **auth**.\n"), "{text}");
        let found = find(dir.path(), url).unwrap();
        assert_eq!(found.text, "It is about **auth**.");
        assert_eq!(found.model, "Ollama · llama3.2");

        // A new title: the old file is replaced.
        let second = save(
            dir.path(),
            Summary {
                url: url.into(),
                title: "AUTH-1 Renamed".into(),
                text: "New.".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let files: Vec<_> = std::fs::read_dir(dir.path().join("summaries"))
            .unwrap()
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!(find(dir.path(), url).unwrap().file, second.file);
        assert_eq!(urls(dir.path()).len(), 1);
        // Same title, other link: another file.
        assert_ne!(
            file_name("Same", "https://a"),
            file_name("Same", "https://b")
        );
    }

    #[test]
    fn prompts_are_limited() {
        let long = "x".repeat(MAX_CONTENT_CHARS + 1000);
        let (system, task) = prompt("slack", "Thread", "https://s", &long);
        assert!(system.contains("Markdown"));
        assert!(task.starts_with("Summarize this Slack conversation: \"Thread\" (https://s)"));
        assert!(task.contains("characters left out"));
        assert!(task.chars().count() < MAX_CONTENT_CHARS + 200);
    }
}
