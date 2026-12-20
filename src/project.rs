//! The project document: `project.md` with YAML front matter and a Markdown body.
//!
//! Unknown front matter keys (e.g. properties added in Obsidian) are preserved
//! when a project is rewritten.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};
use serde_norway::Value;

pub const PROJECT_FILE: &str = "project.md";

pub const STATUSES: &[&str] = &["active", "on-hold"];

fn default_status() -> String {
    "active".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

/// A dated milestone, e.g. `{ label: production, date: 2027-03-01 }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectDate {
    #[serde(default)]
    pub label: String,
    #[serde(default, deserialize_with = "de_scalar_string")]
    pub date: String,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

/// Front matter of `project.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrontMatter {
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(
        default,
        deserialize_with = "de_tags",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    #[serde(
        default,
        deserialize_with = "de_null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub people: Vec<Person>,
    #[serde(
        default,
        deserialize_with = "de_null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub links: Vec<Link>,
    #[serde(
        default,
        deserialize_with = "de_null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub dates: Vec<ProjectDate>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for FrontMatter {
    fn default() -> Self {
        Self {
            title: String::new(),
            status: default_status(),
            tags: Vec::new(),
            people: Vec::new(),
            links: Vec::new(),
            dates: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Accepts tags as a YAML list or as a comma/space separated string, with or
/// without a leading `#` (all forms are used in Obsidian vaults).
fn de_tags<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let value = Option::<Value>::deserialize(d)?;
    let raw: Vec<String> = match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s.split([',', ' ']).map(str::to_string).collect(),
        Some(Value::Sequence(items)) => items
            .into_iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        Some(_) => Vec::new(),
    };
    Ok(normalize_tags(raw))
}

/// Accepts any scalar (string, number, null) as a string.
fn de_scalar_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::String(s)) => s,
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    })
}

/// Checks a `YYYY-MM-DD` calendar date.
pub fn is_valid_date(date: &str) -> bool {
    let parts: Vec<&str> = date.split('-').collect();
    let [y, m, d] = parts.as_slice() else {
        return false;
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) else {
        return false;
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

fn de_null_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

/// Trims tags, strips a leading `#`, drops empties and duplicates (keeping order).
pub fn normalize_tags<I, S>(tags: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.as_ref().trim().trim_start_matches('#').trim();
        if !tag.is_empty() && !out.iter().any(|t| t == tag) {
            out.push(tag.to_string());
        }
    }
    out
}

/// Guesses the link kind from its URL.
pub fn detect_link_kind(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    let host = lower
        .split("://")
        .nth(1)
        .unwrap_or(&lower)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if host.ends_with("slack.com") {
        "slack"
    } else if host.contains("jira")
        || (host.ends_with("atlassian.net") && lower.contains("/browse/"))
    {
        "jira"
    } else if host.contains("wiki") || host.contains("confluence") || lower.contains("/wiki/") {
        "wiki"
    } else {
        "other"
    }
}

/// A parsed `project.md`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProjectDoc {
    pub front: FrontMatter,
    /// Markdown body without the leading `# Title` heading.
    pub description: String,
}

impl ProjectDoc {
    pub fn parse(text: &str) -> Result<Self> {
        let (yaml, body) = split_front_matter(text);
        let mut front: FrontMatter = match yaml {
            Some(y) if !y.trim().is_empty() => {
                serde_norway::from_str(y).context("invalid YAML front matter")?
            }
            _ => FrontMatter::default(),
        };
        let mut body = body.trim_start_matches(['\n', '\r']);
        // Strip the leading H1 if it repeats the title (or if there is no title yet).
        if let Some(first) = body.lines().next()
            && let Some(heading) = first.strip_prefix("# ")
        {
            let heading = heading.trim();
            if front.title.is_empty() {
                front.title = heading.to_string();
            }
            if heading == front.title {
                body = body[first.len()..].trim_start_matches(['\n', '\r']);
            }
        }
        Ok(Self {
            front,
            description: body.trim_end().to_string(),
        })
    }

    pub fn render(&self) -> Result<String> {
        let yaml = serde_norway::to_string(&self.front).context("serializing front matter")?;
        let yaml = yaml.strip_prefix("---\n").unwrap_or(&yaml);
        let mut out = format!("---\n{yaml}---\n\n# {}\n", self.front.title);
        let description = self.description.trim();
        if !description.is_empty() {
            out.push('\n');
            out.push_str(description);
            out.push('\n');
        }
        Ok(out)
    }
}

/// Splits `---\n<yaml>\n---\n<body>` into its parts. Returns `(None, text)` if
/// the file has no front matter.
fn split_front_matter(text: &str) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']);
        if trimmed == "---" || trimmed == "..." {
            return (Some(&rest[..offset]), &rest[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---
title: Auth Migration
status: active
tags: [security, '#platform']
people:
  - name: Jane Doe
    email: jane@example.com
    role: architect
    slack: U012
links:
  - title: Epic
    url: https://example.atlassian.net/browse/AUTH-1
    kind: jira
    monitor: true
dates:
  - label: production
    date: 2027-03-01
    note: after freeze
checkin:
  interval: weekly
aliases: [auth]
---

# Auth Migration

Move all services to Okta.

## Notes
- one
";

    #[test]
    fn parses_sample() {
        let doc = ProjectDoc::parse(SAMPLE).unwrap();
        assert_eq!(doc.front.title, "Auth Migration");
        assert_eq!(doc.front.tags, vec!["security", "platform"]);
        assert_eq!(doc.front.people[0].role, "architect");
        assert!(doc.front.people[0].extra.contains_key("slack"));
        assert!(doc.front.links[0].extra.contains_key("monitor"));
        assert_eq!(doc.front.dates[0].label, "production");
        assert_eq!(doc.front.dates[0].date, "2027-03-01");
        assert!(doc.front.dates[0].extra.contains_key("note"));
        assert!(doc.front.extra.contains_key("checkin"));
        assert!(doc.front.extra.contains_key("aliases"));
        assert_eq!(
            doc.description,
            "Move all services to Okta.\n\n## Notes\n- one"
        );
    }

    #[test]
    fn render_roundtrip_preserves_everything() {
        let doc = ProjectDoc::parse(SAMPLE).unwrap();
        let rendered = doc.render().unwrap();
        assert!(rendered.starts_with("---\ntitle: Auth Migration\n"));
        assert!(rendered.contains("\n---\n\n# Auth Migration\n\nMove all services"));
        assert_eq!(ProjectDoc::parse(&rendered).unwrap(), doc);
    }

    #[test]
    fn no_front_matter_takes_title_from_heading() {
        let doc = ProjectDoc::parse("# Hello\n\nBody text\n").unwrap();
        assert_eq!(doc.front.title, "Hello");
        assert_eq!(doc.front.status, "active");
        assert_eq!(doc.description, "Body text");
    }

    #[test]
    fn different_heading_is_kept() {
        let doc = ProjectDoc::parse("---\ntitle: A\n---\n# B\ntext").unwrap();
        assert_eq!(doc.description, "# B\ntext");
    }

    #[test]
    fn tolerant_values() {
        let doc = ProjectDoc::parse("---\ntitle: X\ntags: \"a, #b c\"\npeople:\nlinks: ~\n---\n")
            .unwrap();
        assert_eq!(doc.front.tags, vec!["a", "b", "c"]);
        assert!(doc.front.people.is_empty() && doc.front.links.is_empty());
        let doc = ProjectDoc::parse("---\n---\nbody").unwrap();
        assert_eq!(doc.description, "body");
    }

    #[test]
    fn invalid_yaml_is_an_error() {
        assert!(ProjectDoc::parse("---\ntitle: [unclosed\n---\n").is_err());
    }

    #[test]
    fn crlf_front_matter() {
        let doc = ProjectDoc::parse("---\r\ntitle: X\r\n---\r\n\r\n# X\r\nBody").unwrap();
        assert_eq!(doc.front.title, "X");
        assert_eq!(doc.description, "Body");
    }

    #[test]
    fn dates() {
        assert!(is_valid_date("2027-03-01"));
        assert!(is_valid_date("2028-02-29"));
        assert!(!is_valid_date("2027-02-29"));
        assert!(!is_valid_date("2027-13-01"));
        assert!(!is_valid_date("2027-3-1"));
        assert!(!is_valid_date("soon"));
    }

    #[test]
    fn link_kinds() {
        assert_eq!(
            detect_link_kind("https://acme.slack.com/archives/C1/p1"),
            "slack"
        );
        assert_eq!(
            detect_link_kind("https://acme.atlassian.net/browse/AB-1"),
            "jira"
        );
        assert_eq!(
            detect_link_kind("https://jira.acme.com/browse/AB-1"),
            "jira"
        );
        assert_eq!(
            detect_link_kind("https://acme.atlassian.net/wiki/spaces/X"),
            "wiki"
        );
        assert_eq!(detect_link_kind("https://wiki.acme.com/display/X"), "wiki");
        assert_eq!(detect_link_kind("https://example.com"), "other");
    }
}
