//! People directory (`~/.medusa/people.json`) used for autocomplete.
//!
//! Filled from JIRA (assignees, reporters) and from people added to projects.
//! It lives in the Medusa home, not in the projects folder.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::write_atomic;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub name: String,
    pub email: String,
    /// JIRA account id (Cloud) or user name (Server/Data Center).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jira_id: String,
    /// Slack user id.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub slack_id: String,
    /// Where the person was seen, e.g. `jira`, `project`, `slack`.
    pub sources: Vec<String>,
    /// `YYYY-MM-DD` of the last time the person was seen.
    pub last_seen: String,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Directory {
    pub people: Vec<Person>,
}

impl Directory {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        write_atomic(path, text.as_bytes())
    }

    /// Adds or updates a person, matched by email, then JIRA id, then name
    /// (all case-insensitive). Empty fields never overwrite known values.
    /// Returns true if anything changed.
    pub fn upsert(&mut self, person: Person) -> bool {
        let name = person.name.trim();
        let email = person.email.trim();
        let jira_id = person.jira_id.trim();
        let slack_id = person.slack_id.trim();
        if name.is_empty() && email.is_empty() {
            return false;
        }
        let same = |a: &str, b: &str| !a.is_empty() && a.eq_ignore_ascii_case(b);
        let existing = self
            .people
            .iter()
            .position(|p| same(email, &p.email))
            .or_else(|| self.people.iter().position(|p| same(jira_id, &p.jira_id)))
            .or_else(|| self.people.iter().position(|p| same(slack_id, &p.slack_id)))
            .or_else(|| {
                // Only match by name if the emails do not contradict each other.
                self.people
                    .iter()
                    .position(|p| same(name, &p.name) && (email.is_empty() || p.email.is_empty()))
            });
        let before = existing.map(|i| self.people[i].clone());
        let entry = match existing {
            Some(i) => &mut self.people[i],
            None => {
                self.people.push(Person::default());
                self.people.last_mut().expect("just pushed")
            }
        };
        if !name.is_empty() {
            entry.name = name.to_string();
        }
        // Emails and ids differing only in case are the same; keep the stored one.
        for (field, value) in [
            (&mut entry.email, email),
            (&mut entry.jira_id, jira_id),
            (&mut entry.slack_id, slack_id),
        ] {
            if !value.is_empty() && !value.eq_ignore_ascii_case(field) {
                *field = value.to_string();
            }
        }
        for source in person.sources {
            if !entry.sources.contains(&source) {
                entry.sources.push(source);
            }
        }
        if person.last_seen > entry.last_seen {
            entry.last_seen = person.last_seen;
        }
        let changed = before.as_ref() != Some(entry);
        self.people
            .sort_by_key(|p| (p.name.to_lowercase(), p.email.to_lowercase()));
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, email: &str, jira_id: &str, source: &str) -> Person {
        Person {
            name: name.into(),
            email: email.into(),
            jira_id: jira_id.into(),
            slack_id: String::new(),
            sources: vec![source.into()],
            last_seen: "2026-12-20".into(),
        }
    }

    #[test]
    fn upsert_merges_and_persists() {
        let mut dir = Directory::default();
        assert!(dir.upsert(person("Jane Doe", "", "acc-1", "jira")));
        // Same JIRA id: the email is added.
        assert!(dir.upsert(person("Jane Doe", "jane@example.com", "acc-1", "jira")));
        // Same email (other case) from a project: source added, nothing lost.
        assert!(dir.upsert(person("Jane", "JANE@example.com", "", "project")));
        assert_eq!(dir.people[0].email, "jane@example.com");
        assert!(!dir.upsert(person("Jane", "jane@example.com", "", "project")));
        assert_eq!(dir.people.len(), 1);
        let jane = &dir.people[0];
        assert_eq!(jane.name, "Jane");
        assert_eq!(jane.jira_id, "acc-1");
        assert_eq!(jane.sources, vec!["jira", "project"]);

        // Same name, different email: a different person.
        assert!(dir.upsert(person("Jane", "other@example.com", "", "project")));
        assert!(dir.upsert(person("Bob", "", "", "project")));
        assert!(!dir.upsert(person("", "", "", "project")));
        assert_eq!(dir.people.len(), 3);
        assert_eq!(dir.people[0].name, "Bob");

        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("people.json");
        assert_eq!(Directory::load(&file).unwrap(), Directory::default());
        dir.save(&file).unwrap();
        assert_eq!(Directory::load(&file).unwrap(), dir);
    }
}
