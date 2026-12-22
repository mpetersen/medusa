//! Wiki (Confluence) integration: fetches the title and the authors of linked
//! pages and caches them in `~/.medusa/index/wiki.json` (derived data).
//!
//! Credentials: the wiki's own token, or, if the wiki is on the same host as
//! JIRA (Atlassian Cloud: `https://acme.atlassian.net/wiki`), the JIRA ones.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::atlassian::Client;
use crate::atlassian::{self, JIRA, User, WIKI, text, user};
use crate::config::{JiraConfig, WikiConfig};
use crate::paths::{MedusaHome, write_atomic};
use crate::people;

const EXPAND: &str = "history,history.contributors.publishers.users,version,space";

/// Cached data of one page (by URL). `error` is set if the last fetch
/// failed; the data of the last successful fetch is kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    pub id: String,
    pub title: String,
    pub space: String,
    /// Creator first, then everyone who published changes.
    pub authors: Vec<User>,
    /// Unix seconds of the last fetch attempt.
    pub fetched_at: u64,
    pub error: String,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cache {
    /// By link URL.
    pub pages: BTreeMap<String, Page>,
}

impl Cache {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes())
    }
}

/// How a page is addressed in a URL.
#[derive(Debug, Clone, PartialEq)]
pub enum PageRef {
    /// `…/pages/123456/Title`, `…/viewpage.action?pageId=123456`.
    Id(String),
    /// `…/display/SPACE/Page+Title` (Server/Data Center).
    SpaceTitle { space: String, title: String },
}

/// The page a Confluence URL points to; `None` for other URLs (spaces, short
/// links, …).
pub fn page_ref(url: &str) -> Option<PageRef> {
    let rest = url.split("://").nth(1)?;
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, q.split('#').next().unwrap_or("")),
        None => (rest.split('#').next().unwrap_or(rest), ""),
    };
    for pair in query.split('&') {
        if let Some(id) = pair.strip_prefix("pageId=")
            && is_id(id)
        {
            return Some(PageRef::Id(id.to_string()));
        }
    }
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    if let Some(i) = segments.iter().position(|s| *s == "pages") {
        // `pages/123/Title`, `pages/edit-v2/123`, `pages/viewpage.action?...`
        if let Some(id) = segments[i + 1..].iter().take(2).find(|s| is_id(s)) {
            return Some(PageRef::Id((*id).to_string()));
        }
    }
    if let Some(i) = segments.iter().position(|s| *s == "display")
        && let (Some(space), Some(title)) = (segments.get(i + 1), segments.get(i + 2))
        && !space.is_empty()
        && !title.is_empty()
    {
        return Some(PageRef::SpaceTitle {
            space: percent_decode(space),
            title: percent_decode(&title.replace('+', " ")),
        });
    }
    None
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Whether `url` points to the configured wiki.
pub fn is_configured_host(config: &WikiConfig, url: &str) -> bool {
    atlassian::same_host(&config.base_url, url)
}

/// Whether the wiki falls back to the JIRA credentials (same host, no own
/// token configured).
fn uses_jira_credentials(home: &MedusaHome, wiki: &WikiConfig, jira: &JiraConfig) -> bool {
    atlassian::token(home, &WIKI, &wiki.token_env).is_none()
        && wiki.token_env.trim().is_empty()
        && atlassian::same_host(&jira.base_url, &wiki.base_url)
}

/// Email and token for the wiki: its own, or the JIRA ones on the same host.
fn credentials(
    home: &MedusaHome,
    wiki: &WikiConfig,
    jira: &JiraConfig,
) -> Option<(String, String)> {
    if uses_jira_credentials(home, wiki, jira) {
        let token = crate::jira::token(home, jira)?;
        let email = if wiki.email.trim().is_empty() {
            jira.email.clone()
        } else {
            wiki.email.clone()
        };
        return Some((email, token));
    }
    Some((
        wiki.email.clone(),
        atlassian::token(home, &WIKI, &wiki.token_env)?,
    ))
}

/// A wiki client; `None` if not configured.
pub fn client(home: &MedusaHome, wiki: &WikiConfig, jira: &JiraConfig) -> Option<Client> {
    let (email, token) = credentials(home, wiki, jira)?;
    Client::new(&WIKI, &wiki.base_url, &email, &token)
}

/// A wiki client with an explicit token (e.g. typed into the settings form).
pub fn client_with_token(wiki: &WikiConfig, token: &str) -> Option<Client> {
    Client::new(&WIKI, &wiki.base_url, &wiki.email, token)
}

/// Why no client can be built, as a message for the user; `None` if ready.
pub fn setup_problem(home: &MedusaHome, wiki: &WikiConfig, jira: &JiraConfig) -> Option<String> {
    if let Some(problem) = atlassian::url_problem(&WIKI, &wiki.base_url) {
        return Some(problem);
    }
    if credentials(home, wiki, jira).is_some() {
        return None;
    }
    if atlassian::same_host(&jira.base_url, &wiki.base_url) && wiki.token_env.trim().is_empty() {
        return Some(format!(
            "enter a token for the wiki, or set up {} (same site)",
            JIRA.settings
        ));
    }
    Some(atlassian::token_problem(home, &WIKI, &wiki.token_env))
}

/// Where the credentials come from, for the settings page.
pub fn credential_source(home: &MedusaHome, wiki: &WikiConfig, jira: &JiraConfig) -> &'static str {
    if wiki.base_url.trim().is_empty() {
        ""
    } else if uses_jira_credentials(home, wiki, jira) {
        "jira"
    } else {
        "own"
    }
}

/// The user the token belongs to (connection test).
pub fn myself(client: &Client) -> Result<User> {
    Ok(user(&client.get("/rest/api/user/current")?).unwrap_or_default())
}

pub fn page(client: &Client, page: &PageRef) -> Result<Page> {
    Ok(parse_page(&content(client, page, EXPAND)?))
}

/// The text of a page for a summary (its body, converted from HTML).
/// Returns the title and the text.
pub fn page_text(client: &Client, page: &PageRef) -> Result<(String, String)> {
    let v = content(client, page, &format!("{EXPAND},body.storage"))?;
    let title = text(&v, &["title"]);
    let body = crate::atlassian::html_to_text(&text(&v, &["body", "storage", "value"]));
    let mut out = format!("{title}\n");
    let space = text(&v, &["space", "name"]);
    if !space.is_empty() {
        out.push_str(&format!("Space: {space}\n"));
    }
    let when = text(&v, &["version", "when"]);
    if !when.is_empty() {
        out.push_str(&format!(
            "Last changed: {} by {}\n",
            when.chars().take(10).collect::<String>(),
            user(&v["version"]["by"])
                .map(|u| u.name)
                .unwrap_or_default()
        ));
    }
    out.push('\n');
    out.push_str(&body);
    Ok((title, out))
}

/// A page (`/rest/api/content`) with the given expansions.
fn content(client: &Client, page: &PageRef, expand: &str) -> Result<Value> {
    Ok(match page {
        PageRef::Id(id) => client.get(&format!("/rest/api/content/{id}?expand={expand}"))?,
        PageRef::SpaceTitle { space, title } => {
            let found = client.get(&format!(
                "/rest/api/content?spaceKey={}&title={}&expand={expand}",
                percent_encode(space),
                percent_encode(title)
            ))?;
            found["results"]
                .as_array()
                .and_then(|r| r.first())
                .cloned()
                .ok_or_else(|| {
                    anyhow!("page \"{title}\" not found in space {space}, or no access")
                })?
        }
    })
}

fn parse_page(v: &Value) -> Page {
    let mut authors: Vec<User> = Vec::new();
    let mut add = |u: Option<User>| {
        if let Some(u) = u.filter(|u| !u.name.is_empty() || !u.email.is_empty())
            && !authors
                .iter()
                .any(|a| (!u.id.is_empty() && a.id == u.id) || a.name == u.name)
        {
            authors.push(u);
        }
    };
    add(user(&v["history"]["createdBy"]));
    if let Some(publishers) = v["history"]["contributors"]["publishers"]["users"].as_array() {
        for p in publishers {
            add(user(p));
        }
    }
    add(user(&v["version"]["by"]));
    Page {
        id: text(v, &["id"]),
        title: text(v, &["title"]),
        space: text(v, &["space", "key"]),
        authors,
        ..Default::default()
    }
}

/// Fetches one page. On errors, the last good data (`cached`) is kept and the
/// error is recorded.
pub fn refresh(client: &Client, cached: Option<&Page>, url: &str, now: u64) -> Page {
    let result = page_ref(url)
        .ok_or_else(|| anyhow!("this wiki URL does not point to a page Medusa can look up"))
        .and_then(|r| page(client, &r));
    match result {
        Ok(mut page) => {
            page.fetched_at = now;
            page
        }
        Err(e) => {
            let mut page = cached.cloned().unwrap_or_default();
            page.fetched_at = now;
            page.error = format!("{e:#}");
            page
        }
    }
}

/// The authors of a page as directory entries.
pub fn people_of(page: &Page, today: &str) -> Vec<people::Person> {
    page.authors
        .iter()
        .map(|u| people::Person {
            name: u.name.clone(),
            email: u.email.clone(),
            jira_id: u.id.clone(),
            slack_id: String::new(),
            sources: vec!["wiki".into()],
            last_seen: today.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_refs() {
        let id = |s: &str| Some(PageRef::Id(s.into()));
        assert_eq!(
            page_ref("https://acme.atlassian.net/wiki/spaces/ARCH/pages/123456/Auth+Migration"),
            id("123456")
        );
        assert_eq!(
            page_ref("https://acme.atlassian.net/wiki/spaces/ARCH/pages/edit-v2/123456"),
            id("123456")
        );
        assert_eq!(
            page_ref("https://wiki.example.com/pages/viewpage.action?spaceKey=X&pageId=42#section"),
            id("42")
        );
        assert_eq!(
            page_ref("https://wiki.example.com/display/ARCH/Auth+Migration%3A+Plan"),
            Some(PageRef::SpaceTitle {
                space: "ARCH".into(),
                title: "Auth Migration: Plan".into()
            })
        );
        assert_eq!(
            page_ref("https://acme.atlassian.net/wiki/spaces/ARCH/overview"),
            None
        );
        assert_eq!(page_ref("https://acme.atlassian.net/wiki/x/AbCd"), None);
        assert_eq!(
            percent_encode("Auth Migration: Plan"),
            "Auth%20Migration%3A%20Plan"
        );
    }

    #[test]
    fn parses_page_json() {
        let json: Value = serde_json::from_str(
            r#"{"id":"123","title":"Auth Migration","space":{"key":"ARCH"},
                "history":{"createdBy":{"accountId":"a1","displayName":"Jane Doe"},
                  "contributors":{"publishers":{"users":[
                    {"accountId":"a1","displayName":"Jane Doe"},
                    {"username":"bob","displayName":"Bob Builder","email":"bob@example.com"}]}}},
                "version":{"by":{"username":"carol","displayName":"Carol"}}}"#,
        )
        .unwrap();
        let page = parse_page(&json);
        assert_eq!(page.title, "Auth Migration");
        assert_eq!(page.space, "ARCH");
        let names: Vec<_> = page.authors.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Jane Doe", "Bob Builder", "Carol"]);
        assert_eq!(page.authors[1].email, "bob@example.com");
        assert_eq!(people_of(&page, "2026-12-20").len(), 3);
    }

    #[test]
    fn credentials_fall_back_to_jira_on_the_same_host() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        let jira = JiraConfig {
            base_url: "https://acme.atlassian.net".into(),
            email: "me@example.com".into(),
            ..Default::default()
        };
        let mut wiki = WikiConfig {
            base_url: "https://acme.atlassian.net/wiki".into(),
            ..Default::default()
        };
        assert!(
            setup_problem(&home, &wiki, &jira)
                .unwrap()
                .contains("set up Settings → JIRA")
        );
        crate::paths::write_secret(&home.secret_file("jira_token"), "jt").unwrap();
        assert_eq!(
            credentials(&home, &wiki, &jira),
            Some(("me@example.com".into(), "jt".into()))
        );
        assert_eq!(credential_source(&home, &wiki, &jira), "jira");
        crate::paths::write_secret(&home.secret_file("wiki_token"), "wt").unwrap();
        assert_eq!(
            credentials(&home, &wiki, &jira),
            Some((String::new(), "wt".into()))
        );
        assert_eq!(credential_source(&home, &wiki, &jira), "own");

        // Another host never gets the JIRA token.
        std::fs::remove_file(home.secret_file("wiki_token")).unwrap();
        wiki.base_url = "https://wiki.example.com".into();
        assert_eq!(credentials(&home, &wiki, &jira), None);
        assert!(
            setup_problem(&home, &wiki, &jira)
                .unwrap()
                .contains("enter a token for the wiki")
        );
    }
}
