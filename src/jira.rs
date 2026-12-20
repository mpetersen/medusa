//! JIRA integration: fetches issue data for JIRA links and caches it in
//! `~/.medusa/index/jira.json` (derived data, never written to the projects).
//!
//! The token is only sent to the configured `base_url`; links pointing to any
//! other host are not fetched.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::JiraConfig;
use crate::paths::{MedusaHome, write_atomic};
use crate::people;

const FIELDS: &str = "summary,status,assignee,reporter,priority,issuetype,duedate,updated";

/// A JIRA user as shown in the UI and fed into the people directory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub name: String,
    pub email: String,
    /// Account id (Cloud) or user name (Server/Data Center).
    pub id: String,
}

/// Cached data of one issue. `error` is set if the last refresh failed; the
/// data of the last successful refresh is kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Issue {
    pub key: String,
    pub summary: String,
    pub status: String,
    /// `new`, `indeterminate` or `done` (JIRA's status categories).
    pub status_category: String,
    pub issue_type: String,
    pub priority: String,
    pub assignee: Option<User>,
    pub reporter: Option<User>,
    /// `YYYY-MM-DD` or empty.
    pub due: String,
    /// Unix seconds of the last refresh attempt.
    pub fetched_at: u64,
    pub error: String,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cache {
    /// By issue key.
    pub issues: BTreeMap<String, Issue>,
}

impl Cache {
    pub fn load(path: &Path) -> Self {
        // Derived data: a missing or unreadable cache is simply rebuilt.
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes())
    }
}

/// The issue key in a JIRA URL, e.g. `AUTH-123` from `…/browse/AUTH-123` or
/// `…?selectedIssue=AUTH-123` (mirrors `jiraKey` in the web UI).
pub fn issue_key(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    for marker in ["/browse/", "/issues/", "selectedissue=", "issuekey="] {
        if let Some(pos) = lower.find(marker)
            && let Some(key) = leading_key(&url[pos + marker.len()..])
        {
            return Some(key);
        }
    }
    None
}

/// `ABC-123` at the start of `s` (letters/digits/underscore, dash, digits).
fn leading_key(s: &str) -> Option<String> {
    let project: String = s
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let rest = s[project.len()..].strip_prefix('-')?;
    let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let valid = project.starts_with(|c: char| c.is_ascii_alphabetic()) && !number.is_empty();
    valid.then(|| format!("{}-{number}", project.to_ascii_uppercase()))
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or("")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Whether `url` points to the configured JIRA server.
pub fn is_configured_host(config: &JiraConfig, url: &str) -> bool {
    let base = host_of(config.base_url.trim());
    !base.is_empty() && host_of(url) == base
}

/// The token from the environment variable named in the config, else from
/// the secrets file.
pub fn token(home: &MedusaHome, config: &JiraConfig) -> Option<String> {
    let from_env = (!config.token_env.trim().is_empty())
        .then(|| std::env::var(config.token_env.trim()).ok())
        .flatten();
    from_env
        .or_else(|| std::fs::read_to_string(home.secret_file("jira_token")).ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// A configured JIRA client.
pub struct Client {
    agent: ureq::Agent,
    base_url: String,
    auth: String,
}

impl Client {
    /// `None` if no base URL or token is configured.
    pub fn new(home: &MedusaHome, config: &JiraConfig) -> Option<Self> {
        let base_url = config.base_url.trim().trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return None;
        }
        let token = token(home, config)?;
        let email = config.email.trim();
        let auth = if email.is_empty() {
            format!("Bearer {token}")
        } else {
            format!("Basic {}", base64(format!("{email}:{token}").as_bytes()))
        };
        Some(Self {
            agent: agent(),
            base_url,
            auth,
        })
    }

    fn get(&self, path: &str) -> Result<Value> {
        let url = format!("{}{path}", self.base_url);
        let mut response = self
            .agent
            .get(&url)
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| anyhow!("cannot reach JIRA: {e}"))?;
        let status = response.status().as_u16();
        match status {
            200..=299 => response
                .body_mut()
                .read_json::<Value>()
                .context("JIRA sent an unreadable answer"),
            401 => Err(anyhow!("JIRA rejected the credentials (401)")),
            403 => Err(anyhow!("no permission in JIRA (403)")),
            404 => Err(anyhow!("not found in JIRA, or no access (404)")),
            _ => Err(anyhow!("JIRA answered with status {status}")),
        }
    }

    /// The user the token belongs to (connection test).
    pub fn myself(&self) -> Result<User> {
        Ok(user(&self.get("/rest/api/2/myself")?).unwrap_or_default())
    }

    pub fn issue(&self, key: &str) -> Result<Issue> {
        let value = self.get(&format!("/rest/api/2/issue/{key}?fields={FIELDS}"))?;
        Ok(parse_issue(key, &value))
    }
}

/// An HTTP agent using the system's certificate store (so company CAs work).
fn agent() -> ureq::Agent {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let native = rustls_native_certs::load_native_certs();
    let certs: Vec<Certificate<'static>> = native
        .certs
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned())
        .collect();
    // ring instead of rustls' default aws-lc-rs keeps the static musl release
    // builds simple. ring lacks post-quantum key exchange (hence the
    // deprecation); classic TLS 1.3 is fine for talking to a JIRA server.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&certs))
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(format!("medusa/{}", crate::server::VERSION))
        .build()
        .into()
}

fn text(v: &Value, path: &[&str]) -> String {
    path.iter()
        .try_fold(v, |v, key| v.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn user(v: &Value) -> Option<User> {
    if !v.is_object() {
        return None;
    }
    let id = [
        text(v, &["accountId"]),
        text(v, &["name"]),
        text(v, &["key"]),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    Some(User {
        name: text(v, &["displayName"]),
        email: text(v, &["emailAddress"]),
        id,
    })
}

fn parse_issue(key: &str, v: &Value) -> Issue {
    let fields = &v["fields"];
    let found = text(v, &["key"]);
    Issue {
        key: if found.is_empty() {
            key.to_string()
        } else {
            found
        },
        summary: text(fields, &["summary"]),
        status: text(fields, &["status", "name"]),
        status_category: text(fields, &["status", "statusCategory", "key"]),
        issue_type: text(fields, &["issuetype", "name"]),
        priority: text(fields, &["priority", "name"]),
        assignee: user(&fields["assignee"]),
        reporter: user(&fields["reporter"]),
        due: text(fields, &["duedate"]),
        ..Default::default()
    }
}

/// Fetches one issue. On errors, the last good data (`cached`) is kept and
/// the error is recorded.
pub fn refresh(client: &Client, cached: Option<&Issue>, key: &str, now: u64) -> Issue {
    match client.issue(key) {
        Ok(mut issue) => {
            if issue.key.is_empty() {
                issue.key = key.to_string();
            }
            issue.fetched_at = now;
            issue
        }
        Err(e) => {
            let mut issue = cached.cloned().unwrap_or_else(|| Issue {
                key: key.to_string(),
                ..Default::default()
            });
            issue.fetched_at = now;
            issue.error = format!("{e:#}");
            issue
        }
    }
}

/// The people of an issue as directory entries.
pub fn people_of(issue: &Issue, today: &str) -> Vec<people::Person> {
    [&issue.assignee, &issue.reporter]
        .into_iter()
        .flatten()
        .map(|u| people::Person {
            name: u.name.clone(),
            email: u.email.clone(),
            jira_id: u.id.clone(),
            sources: vec!["jira".into()],
            last_seen: today.to_string(),
        })
        .collect()
}

fn base64(bytes: &[u8]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(CHARS[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_from_urls() {
        let cases = [
            (
                "https://acme.atlassian.net/browse/AUTH-123",
                Some("AUTH-123"),
            ),
            (
                "https://jira.acme.com/browse/ab-7?focusedCommentId=1",
                Some("AB-7"),
            ),
            (
                "https://acme.atlassian.net/jira/software/projects/AUTH/boards/1?selectedIssue=AUTH-42",
                Some("AUTH-42"),
            ),
            (
                "https://acme.atlassian.net/jira/software/c/projects/AUTH/issues/AUTH-9",
                Some("AUTH-9"),
            ),
            ("https://jira.acme.com/secure/Dashboard.jspa", None),
            ("https://jira.acme.com/browse/AUTH", None),
        ];
        for (url, key) in cases {
            assert_eq!(issue_key(url).as_deref(), key, "{url}");
        }
    }

    #[test]
    fn only_the_configured_host() {
        let config = JiraConfig {
            base_url: "https://Acme.atlassian.net/".into(),
            ..Default::default()
        };
        assert!(is_configured_host(
            &config,
            "https://acme.atlassian.net/browse/A-1"
        ));
        assert!(!is_configured_host(
            &config,
            "https://evil.example/browse/A-1"
        ));
        assert!(!is_configured_host(
            &JiraConfig::default(),
            "https://acme.atlassian.net/browse/A-1"
        ));
    }

    #[test]
    fn parses_issue_json() {
        let json: Value = serde_json::from_str(
            r#"{"key":"AUTH-1","fields":{"summary":"Migrate","status":{"name":"In Progress","statusCategory":{"key":"indeterminate"}},
            "issuetype":{"name":"Story"},"priority":{"name":"High"},"duedate":"2027-01-10",
            "assignee":{"accountId":"acc-1","displayName":"Jane Doe","emailAddress":"jane@example.com"},
            "reporter":{"name":"bob","displayName":"Bob"}}}"#,
        )
        .unwrap();
        let issue = parse_issue("AUTH-1", &json);
        assert_eq!(issue.summary, "Migrate");
        assert_eq!(issue.status, "In Progress");
        assert_eq!(issue.status_category, "indeterminate");
        assert_eq!(issue.issue_type, "Story");
        assert_eq!(issue.priority, "High");
        assert_eq!(issue.due, "2027-01-10");
        assert_eq!(issue.assignee.as_ref().unwrap().id, "acc-1");
        assert_eq!(issue.reporter.as_ref().unwrap().id, "bob");
        let people = people_of(&issue, "2026-12-20");
        assert_eq!(people.len(), 2);
        assert_eq!(people[0].email, "jane@example.com");
        // Unassigned issues have `"assignee": null`.
        let json: Value = serde_json::from_str(r#"{"fields":{"assignee":null}}"#).unwrap();
        let issue = parse_issue("X-1", &json);
        assert!(issue.assignee.is_none());
    }

    #[test]
    fn base64_encoding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"me@example.com:tok"), "bWVAZXhhbXBsZS5jb206dG9r");
    }
}
