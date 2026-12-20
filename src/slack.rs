//! Slack integration: thread data for Slack links (title, author, replies),
//! and todos from monitored threads: messages that @-mention you or that you
//! reacted to with one of the configured reactions.
//!
//! Uses a user token (`xoxp-…`) against `https://slack.com/api`. Only links
//! of the token's workspace are fetched. State (thread data, messages that
//! were already turned into todos) lives in `~/.medusa/slack.json`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atlassian::User;
use crate::config::SlackConfig;
use crate::paths::{MedusaHome, write_atomic};
use crate::people;

const API: &str = "https://slack.com/api";

/// The Web API base URL; `MEDUSA_SLACK_API_URL` overrides it (tests).
fn api_base() -> String {
    std::env::var("MEDUSA_SLACK_API_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| API.to_string())
}

/// Scopes needed for threads and todos.
pub const REQUIRED_SCOPES: &[&str] = &[
    "channels:history",
    "groups:history",
    "im:history",
    "mpim:history",
    "users:read",
];
/// Scopes that add details: emails for people, channel names for titles.
pub const OPTIONAL_SCOPES: &[&str] = &["users:read.email", "channels:read", "groups:read"];

/// Cached data of one thread (by link URL).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub channel: String,
    /// Without `#`; empty if unknown (e.g. no `channels:read` scope).
    pub channel_name: String,
    pub thread_ts: String,
    /// Who started the thread.
    pub author: Option<User>,
    /// The first message, as plain text (shortened).
    pub text: String,
    pub reply_count: u32,
    /// Unix seconds of the last message.
    pub last_activity: u64,
    /// Unix seconds of the last fetch attempt.
    pub fetched_at: u64,
    pub error: String,
}

/// State of the Slack integration (`~/.medusa/slack.json`).
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// By link URL.
    pub threads: BTreeMap<String, Thread>,
    /// Messages (ts) already turned into todos, with the time they were added
    /// (unix milliseconds); they are never added again, even if the todo was
    /// deleted.
    pub handled: BTreeMap<String, u64>,
}

impl State {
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

/// A message in a Slack link.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadRef {
    /// e.g. `acme.slack.com`; empty for `app.slack.com` links.
    pub host: String,
    pub channel: String,
    /// The thread's parent message.
    pub thread_ts: String,
}

/// Parses `https://acme.slack.com/archives/C0123/p1700000000000100` (with an
/// optional `?thread_ts=…` for replies) and
/// `https://app.slack.com/client/T01/C0123/thread/C0123-1700000000.000100`.
pub fn thread_ref(url: &str) -> Option<ThreadRef> {
    let rest = url.split("://").nth(1)?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.split('#').next().unwrap_or(path);
    let mut segments = path.split('/');
    let host = segments.next()?.to_ascii_lowercase();
    let segments: Vec<&str> = segments.collect();
    if let Some(i) = segments.iter().position(|s| *s == "archives") {
        let channel = segments.get(i + 1)?.to_string();
        let message = segments.get(i + 2)?.strip_prefix('p')?;
        if message.len() < 7 || !message.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let ts = format!(
            "{}.{}",
            &message[..message.len() - 6],
            &message[message.len() - 6..]
        );
        let thread_ts = query
            .split('&')
            .find_map(|p| p.strip_prefix("thread_ts="))
            .map(|t| t.split('#').next().unwrap_or(t).to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or(ts);
        return Some(ThreadRef {
            host,
            channel,
            thread_ts,
        });
    }
    if let Some(i) = segments.iter().position(|s| *s == "thread") {
        let (channel, ts) = segments.get(i + 1)?.split_once('-')?;
        return Some(ThreadRef {
            host: String::new(),
            channel: channel.to_string(),
            thread_ts: ts.to_string(),
        });
    }
    None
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

/// A link to one message of a thread.
pub fn permalink(workspace_url: &str, channel: &str, ts: &str, thread_ts: &str) -> String {
    let base = workspace_url.trim_end_matches('/');
    let p = ts.replace('.', "");
    if ts == thread_ts {
        format!("{base}/archives/{channel}/p{p}")
    } else {
        format!("{base}/archives/{channel}/p{p}?thread_ts={thread_ts}&cid={channel}")
    }
}

pub fn token(home: &MedusaHome, config: &SlackConfig) -> Option<String> {
    let var = config.token_env.trim();
    let token = if var.is_empty() {
        std::fs::read_to_string(home.secret_file("slack_token")).ok()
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

/// Why no client can be built, as a message for the user; `None` if ready.
pub fn setup_problem(home: &MedusaHome, config: &SlackConfig) -> Option<String> {
    if token(home, config).is_some() {
        return None;
    }
    let var = config.token_env.trim();
    Some(if var.is_empty() {
        "enter a Slack user token (Settings → Slack)".into()
    } else {
        format!(
            "the environment variable {var} is not set for Medusa; add `{var}=…` to {}",
            home.env_file().display()
        )
    })
}

/// Who the token belongs to.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Identity {
    pub user_id: String,
    pub user: String,
    pub team: String,
    /// e.g. `https://acme.slack.com/`.
    pub url: String,
    pub scopes: Vec<String>,
    pub missing_scopes: Vec<String>,
    pub missing_optional_scopes: Vec<String>,
}

impl Identity {
    /// Whether `url` is a link of this workspace.
    pub fn owns(&self, url: &str) -> bool {
        let host = host_of(url);
        host == host_of(&self.url) || host == "app.slack.com"
    }
}

pub struct Client {
    agent: ureq::Agent,
    auth: String,
    /// User names by id (looked up once per client).
    users: std::cell::RefCell<HashMap<String, User>>,
    /// Channel names by id ("" if not readable).
    channels: std::cell::RefCell<HashMap<String, String>>,
}

impl Client {
    pub fn new(token: &str) -> Option<Self> {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }
        Some(Self {
            agent: crate::atlassian::agent(),
            auth: format!("Bearer {token}"),
            users: Default::default(),
            channels: Default::default(),
        })
    }

    pub fn from_config(home: &MedusaHome, config: &SlackConfig) -> Option<Self> {
        Self::new(&token(home, config)?)
    }

    /// Calls a Web API method; returns the JSON answer and the granted scopes.
    fn call_with_scopes(&self, method: &str, params: &[(&str, &str)]) -> Result<(Value, String)> {
        let mut request = self
            .agent
            .get(&format!("{}/{method}", api_base().trim_end_matches('/')))
            .header("Authorization", &self.auth);
        for (key, value) in params {
            request = request.query(*key, *value);
        }
        let mut response = request
            .call()
            .map_err(|e| anyhow!("cannot reach Slack: {e}"))?;
        let status = response.status().as_u16();
        if status == 429 {
            bail!("Slack rate limit reached; will retry later");
        }
        let scopes = response
            .headers()
            .get("x-oauth-scopes")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let value: Value = response
            .body_mut()
            .read_json()
            .with_context(|| format!("Slack answered {status} with an unreadable body"))?;
        if value["ok"].as_bool() != Some(true) {
            let error = value["error"].as_str().unwrap_or("unknown error");
            bail!("{}", explain(error, value["needed"].as_str()));
        }
        Ok((value, scopes))
    }

    fn call(&self, method: &str, params: &[(&str, &str)]) -> Result<Value> {
        Ok(self.call_with_scopes(method, params)?.0)
    }

    pub fn identity(&self) -> Result<Identity> {
        let (v, scopes) = self.call_with_scopes("auth.test", &[])?;
        let scopes: Vec<String> = scopes
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let missing = |wanted: &[&str]| {
            wanted
                .iter()
                .filter(|w| !scopes.iter().any(|s| s == *w))
                .map(|w| w.to_string())
                .collect::<Vec<_>>()
        };
        // Without the header (e.g. some proxies), scopes are unknown.
        let known = !scopes.is_empty();
        Ok(Identity {
            user_id: text(&v, "user_id"),
            user: text(&v, "user"),
            team: text(&v, "team"),
            url: text(&v, "url"),
            missing_scopes: if known {
                missing(REQUIRED_SCOPES)
            } else {
                Vec::new()
            },
            missing_optional_scopes: if known {
                missing(OPTIONAL_SCOPES)
            } else {
                Vec::new()
            },
            scopes,
        })
    }

    pub fn user(&self, id: &str) -> User {
        if let Some(user) = self.users.borrow().get(id) {
            return user.clone();
        }
        let user = self
            .call("users.info", &[("user", id)])
            .map(|v| {
                let u = &v["user"];
                let profile = &u["profile"];
                let name = [
                    text(profile, "real_name"),
                    text(u, "real_name"),
                    text(profile, "display_name"),
                    text(u, "name"),
                ]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or_default();
                User {
                    name,
                    email: text(profile, "email"),
                    id: id.to_string(),
                }
            })
            .unwrap_or_else(|_| User {
                id: id.to_string(),
                ..Default::default()
            });
        self.users.borrow_mut().insert(id.to_string(), user.clone());
        user
    }

    fn channel_name(&self, id: &str) -> String {
        if let Some(name) = self.channels.borrow().get(id) {
            return name.clone();
        }
        // Optional scope: without `channels:read`, the name stays unknown.
        let name = self
            .call("conversations.info", &[("channel", id)])
            .map(|v| text(&v["channel"], "name"))
            .unwrap_or_default();
        self.channels
            .borrow_mut()
            .insert(id.to_string(), name.clone());
        name
    }

    /// All messages of a thread (parent first).
    fn replies(&self, channel: &str, thread_ts: &str) -> Result<Vec<Value>> {
        let mut messages = Vec::new();
        let mut cursor = String::new();
        for _ in 0..20 {
            let mut params = vec![("channel", channel), ("ts", thread_ts), ("limit", "200")];
            if !cursor.is_empty() {
                params.push(("cursor", cursor.as_str()));
            }
            let v = self.call("conversations.replies", &params)?;
            messages.extend(v["messages"].as_array().cloned().unwrap_or_default());
            cursor = text(&v["response_metadata"], "next_cursor");
            if cursor.is_empty() {
                break;
            }
        }
        Ok(messages)
    }
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

/// A readable message for a Slack API error code.
fn explain(error: &str, needed: Option<&str>) -> String {
    match error {
        "invalid_auth" | "not_authed" | "token_revoked" | "token_expired" | "account_inactive" => {
            format!("Slack rejected the token ({error}); create a new user token (xoxp-…)")
        }
        "missing_scope" => format!(
            "the Slack token lacks the scope {} (missing_scope)",
            needed.unwrap_or("needed for this")
        ),
        "channel_not_found" => {
            "channel not found, or you are not a member of it (channel_not_found)".into()
        }
        "thread_not_found" | "message_not_found" => "message not found (thread_not_found)".into(),
        "not_allowed_token_type" => {
            "this is not a user token: use a Slack user token (xoxp-…), not a bot token".into()
        }
        other => format!("Slack error: {other}"),
    }
}

/// Converts Slack's message format to plain text: `<@U1>` → `@Name`,
/// `<#C1|name>` → `#name`, `<url|label>` → `label`, entities decoded.
pub fn plain_text(client: Option<&Client>, raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let inner = &rest[start + 1..start + end];
        let (target, label) = inner.split_once('|').unwrap_or((inner, ""));
        let rendered = if let Some(id) = target.strip_prefix('@') {
            if !label.is_empty() {
                format!("@{label}")
            } else {
                let name = client.map(|c| c.user(id).name).unwrap_or_default();
                format!("@{}", if name.is_empty() { id } else { &name })
            }
        } else if let Some(id) = target.strip_prefix('#') {
            format!("#{}", if label.is_empty() { id } else { label })
        } else if let Some(special) = target.strip_prefix('!') {
            format!("@{}", special.split('^').next().unwrap_or(special))
        } else if label.is_empty() {
            target.to_string()
        } else {
            label.to_string()
        };
        out.push_str(&rendered);
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    let out = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `s` shortened to about `max` characters at a word boundary.
pub fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    let cut = cut.rsplit_once(' ').map(|(a, _)| a).unwrap_or(&cut);
    format!("{}…", cut.trim_end_matches([',', '.', ';', ':']))
}

/// A message that should become a todo.
#[derive(Debug, Clone, PartialEq)]
pub struct TodoMessage {
    pub ts: String,
    pub text: String,
    pub permalink: String,
}

/// Everything learned from fetching a thread.
pub struct Fetched {
    pub thread: Thread,
    /// Messages that mention `me` or carry one of my todo reactions.
    pub todo_messages: Vec<TodoMessage>,
    /// Thread starter, posters, and mentioned people.
    pub people: Vec<User>,
    /// The first message as plain text (full), for todo notes.
    pub parent_text: String,
}

/// Whether a message should become a todo for `me`.
fn wants_todo(message: &Value, me: &str, reactions: &[String]) -> bool {
    let raw = message["text"].as_str().unwrap_or_default();
    let mentioned = raw.contains(&format!("<@{me}>")) || raw.contains(&format!("<@{me}|"));
    let reacted = message["reactions"].as_array().is_some_and(|rs| {
        rs.iter().any(|r| {
            let name = r["name"].as_str().unwrap_or_default();
            let mine = r["users"]
                .as_array()
                .is_some_and(|us| us.iter().any(|u| u.as_str() == Some(me)));
            mine && reactions.iter().any(|w| w.trim().trim_matches(':') == name)
        })
    });
    let own = message["user"].as_str() == Some(me);
    (mentioned && !own) || reacted
}

/// Fetches a thread and finds the messages that should become todos.
pub fn fetch(client: &Client, me: &Identity, url: &str, reactions: &[String]) -> Result<Fetched> {
    let r = thread_ref(url).ok_or_else(|| anyhow!("this Slack URL does not point to a message"))?;
    if !me.owns(url) {
        bail!(
            "the link is from another Slack workspace than the token ({})",
            host_of(&me.url)
        );
    }
    let messages = client.replies(&r.channel, &r.thread_ts)?;
    let parent = messages
        .first()
        .ok_or_else(|| anyhow!("message not found (thread_not_found)"))?;
    let author = parent["user"].as_str().map(|id| client.user(id));
    let parent_text = plain_text(Some(client), parent["text"].as_str().unwrap_or_default());
    let mut people: Vec<User> = author.iter().cloned().collect();
    let mut todo_messages = Vec::new();
    let mut last_activity = 0u64;
    for message in &messages {
        let ts = message["ts"].as_str().unwrap_or_default();
        last_activity = last_activity.max(
            ts.split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        );
        let poster = message["user"].as_str().map(|id| client.user(id));
        if let Some(p) = &poster
            && !people.iter().any(|x| x.id == p.id)
        {
            people.push(p.clone());
        }
        if wants_todo(message, &me.user_id, reactions) {
            let body = plain_text(Some(client), message["text"].as_str().unwrap_or_default());
            let who = poster.map(|p| p.name).filter(|n| !n.is_empty());
            let text = match who {
                Some(who) => format!("{who}: {body}"),
                None => body,
            };
            todo_messages.push(TodoMessage {
                ts: ts.to_string(),
                text: shorten(&text, 200),
                permalink: permalink(&me.url, &r.channel, ts, &r.thread_ts),
            });
        }
    }
    Ok(Fetched {
        thread: Thread {
            channel: r.channel.clone(),
            channel_name: client.channel_name(&r.channel),
            thread_ts: r.thread_ts.clone(),
            author,
            text: shorten(&parent_text, 140),
            reply_count: messages.len().saturating_sub(1) as u32,
            last_activity,
            ..Default::default()
        },
        todo_messages,
        people,
        parent_text,
    })
}

/// The title for a link without one: `#channel: start of the first message`.
pub fn title_of(thread: &Thread) -> String {
    let text = shorten(&thread.text, 80);
    match (thread.channel_name.is_empty(), text.is_empty()) {
        (false, false) => format!("#{}: {text}", thread.channel_name),
        (false, true) => format!("#{}", thread.channel_name),
        (true, _) => text,
    }
}

/// The people of a thread as directory entries.
pub fn people_of(users: &[User], today: &str) -> Vec<people::Person> {
    users
        .iter()
        .filter(|u| !u.name.is_empty())
        .map(|u| people::Person {
            name: u.name.clone(),
            email: u.email.clone(),
            slack_id: u.id.clone(),
            sources: vec!["slack".into()],
            last_seen: today.to_string(),
            ..Default::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_refs() {
        let r = thread_ref("https://acme.slack.com/archives/C0123/p1700000000000100").unwrap();
        assert_eq!(
            (r.host.as_str(), r.channel.as_str()),
            ("acme.slack.com", "C0123")
        );
        assert_eq!(r.thread_ts, "1700000000.000100");
        let r = thread_ref(
            "https://acme.slack.com/archives/C0123/p1700000099000200?thread_ts=1700000000.000100&cid=C0123",
        )
        .unwrap();
        assert_eq!(r.thread_ts, "1700000000.000100");
        let r = thread_ref("https://app.slack.com/client/T01/C0123/thread/C0123-1700000000.000100")
            .unwrap();
        assert_eq!(
            (r.channel.as_str(), r.thread_ts.as_str()),
            ("C0123", "1700000000.000100")
        );
        assert!(thread_ref("https://acme.slack.com/archives/C0123").is_none());
        assert!(thread_ref("https://acme.slack.com/team/U1").is_none());
        assert_eq!(
            permalink(
                "https://acme.slack.com/",
                "C1",
                "1700000099.000200",
                "1700000000.000100"
            ),
            "https://acme.slack.com/archives/C1/p1700000099000200?thread_ts=1700000000.000100&cid=C1"
        );
        assert_eq!(
            permalink(
                "https://acme.slack.com/",
                "C1",
                "1700000000.000100",
                "1700000000.000100"
            ),
            "https://acme.slack.com/archives/C1/p1700000000000100"
        );
    }

    #[test]
    fn plain_text_conversion() {
        assert_eq!(
            plain_text(
                None,
                "Hi <@U1|jane>, see <#C1|general> and <https://x.example|the doc> &amp; <!here>\n<https://y.example>"
            ),
            "Hi @jane, see #general and the doc & @here https://y.example"
        );
        assert_eq!(plain_text(None, "<@U2> ping"), "@U2 ping");
        assert_eq!(shorten("one two three four", 9), "one two…");
        assert_eq!(shorten("short", 9), "short");
    }

    #[test]
    fn todo_messages() {
        let me = "UME";
        let reactions = vec!["eyes".to_string()];
        let msg = |json: &str| serde_json::from_str::<Value>(json).unwrap();
        assert!(wants_todo(
            &msg(r#"{"user":"U1","text":"<@UME> can you review?"}"#),
            me,
            &reactions
        ));
        assert!(!wants_todo(
            &msg(r#"{"user":"UME","text":"note to <@UME>"}"#),
            me,
            &reactions
        ));
        assert!(wants_todo(
            &msg(r#"{"user":"U1","text":"plan","reactions":[{"name":"eyes","users":["UME"]}]}"#),
            me,
            &reactions
        ));
        assert!(!wants_todo(
            &msg(r#"{"user":"U1","text":"plan","reactions":[{"name":"eyes","users":["U2"]}]}"#),
            me,
            &reactions
        ));
        assert!(!wants_todo(
            &msg(r#"{"user":"U1","text":"plan","reactions":[{"name":"tada","users":["UME"]}]}"#),
            me,
            &reactions
        ));
        let thread = Thread {
            channel_name: "auth".into(),
            text: "Kickoff for the migration".into(),
            ..Default::default()
        };
        assert_eq!(title_of(&thread), "#auth: Kickoff for the migration");
    }
}
