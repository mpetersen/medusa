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

/// The people in one (custom) field of an issue.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Role {
    /// The field's name as shown in JIRA, e.g. `PdM Lead`.
    pub field: String,
    pub users: Vec<User>,
}

/// A configured people field, resolved to its JIRA field id.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PeopleField {
    pub id: String,
    pub name: String,
}

/// Configured people fields: those found in JIRA, and names that were not.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PeopleFields {
    pub found: Vec<PeopleField>,
    pub unknown: Vec<String>,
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
    /// People from the configured people fields (e.g. "PdM Lead"), in the
    /// configured order; fields without a value are left out.
    pub roles: Vec<Role>,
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

/// The token. If the config names an environment variable, the token comes
/// only from there: `~/.medusa/medusa.env` (read now, so edits apply without a
/// restart), else Medusa's process environment. Otherwise it comes from the
/// secrets file `~/.medusa/secrets/jira_token`.
pub fn token(home: &MedusaHome, config: &JiraConfig) -> Option<String> {
    let var = config.token_env.trim();
    let token = if var.is_empty() {
        std::fs::read_to_string(home.secret_file("jira_token")).ok()
    } else {
        crate::paths::read_env_file(&home.env_file())
            .into_iter()
            .find(|(key, _)| key == var)
            .map(|(_, value)| value)
            .or_else(|| std::env::var(var).ok())
    };
    token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// A problem with the configured URL, as a message for the user.
pub fn setup_problem_url(config: &JiraConfig) -> Option<String> {
    let base = config.base_url.trim();
    if base.is_empty() {
        return Some("enter the JIRA URL (Settings → JIRA)".into());
    }
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return Some("the JIRA URL must start with https://".into());
    }
    None
}

/// Why no client can be built, as a message for the user; `None` if ready.
pub fn setup_problem(home: &MedusaHome, config: &JiraConfig) -> Option<String> {
    if let Some(problem) = setup_problem_url(config) {
        return Some(problem);
    }
    if token(home, config).is_some() {
        return None;
    }
    let var = config.token_env.trim();
    Some(if var.is_empty() {
        "enter a JIRA token (Settings → JIRA)".into()
    } else {
        format!(
            "the environment variable {var} is not set for Medusa; add `{var}=…` to {}",
            home.env_file().display()
        )
    })
}

/// A configured JIRA client.
pub struct Client {
    agent: ureq::Agent,
    base_url: String,
    auth: String,
    /// The email used for basic auth; empty for bearer auth (for messages).
    email: String,
}

impl Client {
    /// `None` if no base URL or token is configured (see [`setup_problem`]).
    pub fn new(home: &MedusaHome, config: &JiraConfig) -> Option<Self> {
        Self::with_token(config, &token(home, config)?)
    }

    /// A client with an explicit token (e.g. one typed into the settings form
    /// and not saved yet).
    pub fn with_token(config: &JiraConfig, token: &str) -> Option<Self> {
        let base_url = config.base_url.trim().trim_end_matches('/').to_string();
        let token = token.trim();
        if base_url.is_empty() || token.is_empty() {
            return None;
        }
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
            email: email.to_string(),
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
        if (200..300).contains(&status) {
            return response
                .body_mut()
                .read_json::<Value>()
                .context("JIRA sent an unreadable answer");
        }
        let login_reason = response
            .headers()
            .get("X-Seraph-LoginReason")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let body = response
            .body_mut()
            .with_config()
            .limit(16 * 1024)
            .read_to_string()
            .unwrap_or_default();
        let mut detail = jira_message(&body);
        if !login_reason.is_empty() && !login_reason.eq_ignore_ascii_case("OK") {
            detail.push(format!("login reason: {login_reason}"));
        }
        let detail = if detail.is_empty() {
            String::new()
        } else {
            let parts: Vec<&str> = detail
                .iter()
                .map(|d| d.trim().trim_end_matches('.'))
                .collect();
            format!(" JIRA says: {}.", parts.join("; "))
        };
        Err(match status {
            401 => anyhow!(
                "JIRA rejected the credentials (401, {}).{detail}{}",
                self.auth_description(),
                self.auth_hint()
            ),
            403 => anyhow!("no permission in JIRA (403).{detail}"),
            404 => anyhow!("not found in JIRA, or no access (404).{detail}"),
            _ => anyhow!("JIRA answered with status {status}.{detail}"),
        })
    }

    fn is_cloud(&self) -> bool {
        host_of(&self.base_url).ends_with(".atlassian.net")
    }

    /// How the token was sent (never the token itself).
    fn auth_description(&self) -> String {
        if self.email.is_empty() {
            "sent as a personal access token (Bearer), no email".into()
        } else {
            format!("sent as email {} + API token (Basic)", self.email)
        }
    }

    /// A likely cause of a 401 for this setup.
    fn auth_hint(&self) -> &'static str {
        match (self.is_cloud(), self.email.is_empty()) {
            (true, true) => {
                " Jira Cloud needs your Atlassian account email together with an API token: enter the email in Settings → JIRA."
            }
            (true, false) => {
                " Check that the email is the one of your Atlassian account and that the token is a classic API token (id.atlassian.com → Security → \"Create API token\", not \"with scopes\"); scoped tokens do not work with the site URL."
            }
            (false, false) => {
                " For a personal access token (Jira Server/Data Center), leave the email empty; with an email, the token is sent as a password."
            }
            (false, true) => {
                " Check that the personal access token is valid and not expired (JIRA → Profile → Personal Access Tokens)."
            }
        }
    }

    /// The user the token belongs to (connection test).
    pub fn myself(&self) -> Result<User> {
        Ok(user(&self.get("/rest/api/2/myself")?).unwrap_or_default())
    }

    /// Resolves configured people fields (names as shown in JIRA, or ids like
    /// `customfield_10042`) to field ids, using JIRA's field list.
    pub fn people_fields(&self, configured: &[String]) -> Result<PeopleFields> {
        let configured: Vec<&str> = configured
            .iter()
            .map(|f| f.trim())
            .filter(|f| !f.is_empty())
            .collect();
        if configured.is_empty() {
            return Ok(PeopleFields::default());
        }
        let list = self.get("/rest/api/2/field")?;
        Ok(resolve_fields(
            &configured,
            list.as_array().map(Vec::as_slice).unwrap_or(&[]),
        ))
    }

    pub fn issue(&self, key: &str, people_fields: &[PeopleField]) -> Result<Issue> {
        let mut fields = FIELDS.to_string();
        for field in people_fields {
            fields.push(',');
            fields.push_str(&field.id);
        }
        let value = self.get(&format!("/rest/api/2/issue/{key}?fields={fields}"))?;
        Ok(parse_issue(key, &value, people_fields))
    }
}

/// Error texts from a JIRA error response (`errorMessages`, `errors`,
/// `message`); plain text bodies are shortened.
fn jira_message(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    match serde_json::from_str::<Value>(body) {
        Ok(v) => {
            if let Some(messages) = v["errorMessages"].as_array() {
                out.extend(
                    messages
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string),
                );
            }
            if let Some(errors) = v["errors"].as_object() {
                out.extend(
                    errors
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}: {v}"))),
                );
            }
            if let Some(message) = v["message"].as_str() {
                out.push(message.to_string());
            }
        }
        Err(_) => {
            // HTML login pages etc.: only short plain-text answers are useful.
            let text = body.trim();
            if !text.is_empty() && !text.starts_with('<') {
                out.push(text.chars().take(200).collect());
            }
        }
    }
    out.retain(|m| !m.trim().is_empty());
    out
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

/// Matches configured names (case-insensitive) or ids against JIRA's field
/// list (`[{ "id": "customfield_10042", "name": "PdM Lead", … }]`).
fn resolve_fields(configured: &[&str], list: &[Value]) -> PeopleFields {
    let mut out = PeopleFields::default();
    for wanted in configured {
        let found = list.iter().find(|f| {
            f["id"].as_str() == Some(wanted)
                || f["name"]
                    .as_str()
                    .is_some_and(|n| n.trim().eq_ignore_ascii_case(wanted))
        });
        match found {
            Some(f) => {
                let field = PeopleField {
                    id: text(f, &["id"]),
                    name: text(f, &["name"]),
                };
                if !out.found.contains(&field) {
                    out.found.push(field);
                }
            }
            None => out.unknown.push(wanted.to_string()),
        }
    }
    out
}

/// The users in a field value: a single user, a list of users, or nothing.
fn users(v: &Value) -> Vec<User> {
    let all: Vec<User> = match v {
        Value::Array(items) => items.iter().filter_map(user).collect(),
        other => user(other).into_iter().collect(),
    };
    all.into_iter()
        .filter(|u| !u.name.is_empty() || !u.email.is_empty())
        .collect()
}

fn parse_issue(key: &str, v: &Value, people_fields: &[PeopleField]) -> Issue {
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
        roles: people_fields
            .iter()
            .map(|f| Role {
                field: f.name.clone(),
                users: users(&fields[&f.id]),
            })
            .filter(|r| !r.users.is_empty())
            .collect(),
        due: text(fields, &["duedate"]),
        ..Default::default()
    }
}

/// Fetches one issue. On errors, the last good data (`cached`) is kept and
/// the error is recorded.
pub fn refresh(
    client: &Client,
    people_fields: &[PeopleField],
    cached: Option<&Issue>,
    key: &str,
    now: u64,
) -> Issue {
    match client.issue(key, people_fields) {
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
        .chain(issue.roles.iter().flat_map(|r| &r.users))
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
        let issue = parse_issue("AUTH-1", &json, &[]);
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
        let issue = parse_issue("X-1", &json, &[]);
        assert!(issue.assignee.is_none());
    }

    #[test]
    fn token_sources() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        let mut config = JiraConfig {
            base_url: "https://acme.atlassian.net".into(),
            ..Default::default()
        };
        assert_eq!(token(&home, &config), None);
        assert!(
            setup_problem(&home, &config)
                .unwrap()
                .contains("enter a JIRA token")
        );
        crate::paths::write_secret(&home.secret_file("jira_token"), "from-file\n").unwrap();
        assert_eq!(token(&home, &config).as_deref(), Some("from-file"));
        assert_eq!(setup_problem(&home, &config), None);

        // A named variable is the only source; medusa.env is read on demand.
        config.token_env = "MEDUSA_TEST_JIRA_TOKEN_UNSET".into();
        assert_eq!(token(&home, &config), None);
        assert!(
            setup_problem(&home, &config)
                .unwrap()
                .contains("MEDUSA_TEST_JIRA_TOKEN_UNSET is not set")
        );
        std::fs::write(
            home.env_file(),
            "MEDUSA_TEST_JIRA_TOKEN_UNSET=\"from-env-file\"\n",
        )
        .unwrap();
        assert_eq!(token(&home, &config).as_deref(), Some("from-env-file"));

        config.base_url = String::new();
        assert!(
            setup_problem(&home, &config)
                .unwrap()
                .contains("enter the JIRA URL")
        );
        assert!(Client::with_token(&config, "t").is_none());
    }

    #[test]
    fn people_fields() {
        let list: Value = serde_json::from_str(
            r#"[{"id":"reporter","name":"Reporter"},{"id":"customfield_10042","name":"PdM Lead","custom":true},
                {"id":"customfield_10043","name":"Architect","custom":true},{"id":"customfield_10044","name":"Engineering Lead"}]"#,
        )
        .unwrap();
        let resolved = resolve_fields(
            &[
                "pdm lead",
                "customfield_10043",
                "Engineering Lead",
                "PgM Lead",
                "PdM Lead",
            ],
            list.as_array().unwrap(),
        );
        let ids: Vec<_> = resolved
            .found
            .iter()
            .map(|f| (f.id.as_str(), f.name.as_str()))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("customfield_10042", "PdM Lead"),
                ("customfield_10043", "Architect"),
                ("customfield_10044", "Engineering Lead"),
            ]
        );
        assert_eq!(resolved.unknown, vec!["PgM Lead"]);

        let json: Value = serde_json::from_str(
            r#"{"key":"A-1","fields":{
                "customfield_10042":{"accountId":"acc-1","displayName":"Jane Doe","emailAddress":"jane@example.com"},
                "customfield_10043":[{"name":"bob","displayName":"Bob"},{"name":"eve","displayName":"Eve"}],
                "customfield_10044":null}}"#,
        )
        .unwrap();
        let issue = parse_issue("A-1", &json, &resolved.found);
        assert_eq!(issue.roles.len(), 2);
        assert_eq!(issue.roles[0].field, "PdM Lead");
        assert_eq!(issue.roles[0].users[0].name, "Jane Doe");
        assert_eq!(issue.roles[1].users.len(), 2);
        let names: Vec<_> = people_of(&issue, "2026-12-20")
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, vec!["Jane Doe", "Bob", "Eve"]);
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            jira_message(r#"{"errorMessages":["Issue does not exist"],"errors":{"x":"bad"}}"#),
            vec!["Issue does not exist", "x: bad"]
        );
        assert_eq!(
            jira_message(r#"{"message":"Client must be authenticated"}"#),
            vec!["Client must be authenticated"]
        );
        assert_eq!(jira_message("Unauthorized"), vec!["Unauthorized"]);
        assert!(jira_message("<html>login</html>").is_empty());
        assert!(jira_message("").is_empty());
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
