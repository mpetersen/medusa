//! Slack integration for links to conversations (channels, private channels,
//! DMs, group DMs) and to threads: title, authors, activity, and todos from
//! monitored links — messages that @-mention you or that you reacted to with
//! one of the configured reactions.
//!
//! Uses user tokens (`xoxp-…`) against `https://slack.com/api`. A token
//! belongs to one workspace (or one Enterprise Grid organization); several
//! tokens can be set up. State (link data, messages that were already turned
//! into todos) lives in `~/.medusa/slack.json`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atlassian::User;
use crate::config::SlackConfig;
use crate::paths::{MedusaHome, write_atomic, write_secret};
use crate::people;

const API: &str = "https://slack.com/api";

/// The Web API base URL; `MEDUSA_SLACK_API_URL` overrides it (tests).
fn api_base() -> String {
    std::env::var("MEDUSA_SLACK_API_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| API.to_string())
}

/// Scopes needed to read conversations and threads.
pub const REQUIRED_SCOPES: &[&str] = &[
    "channels:history",
    "groups:history",
    "im:history",
    "mpim:history",
    "users:read",
    // Your reactions (todo reactions on messages of any age).
    "reactions:read",
];
/// Scopes that add details: emails, channel names, DM members.
pub const OPTIONAL_SCOPES: &[&str] = &[
    "users:read.email",
    "channels:read",
    "groups:read",
    "im:read",
    "mpim:read",
];

/// How far back the first check of a monitored conversation looks.
/// Threads with new replies looked into per check of a conversation.
const MAX_THREADS_PER_CHECK: usize = 20;

/// Data of one Slack link (by URL): a conversation or a thread.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    /// `thread`, `channel`, `private`, `dm`, `group` (group DM), or `unknown`
    /// (no `channels:read`/`groups:read`/`mpim:read` scope to tell).
    pub kind: String,
    pub channel: String,
    /// Without `#`; empty if unknown (e.g. no `channels:read` scope).
    pub channel_name: String,
    /// The thread's parent message; empty for conversations.
    pub thread_ts: String,
    /// Who started the thread / created the channel.
    pub author: Option<User>,
    /// The other members of a DM or group DM.
    pub members: Vec<User>,
    /// First message of a thread, or the channel topic (shortened).
    pub text: String,
    pub reply_count: u32,
    /// Unix seconds of the last message seen.
    pub last_activity: u64,
    /// Monitored conversations: messages up to this ts have been checked.
    pub checked_until: String,
    /// The workspace host the data came from, e.g. `acme.slack.com`.
    pub workspace: String,
    /// Unix seconds of the last fetch attempt.
    pub fetched_at: u64,
    pub error: String,
    /// Why the conversation's details (name, kind, members) could not be
    /// read, as answered by Slack; the rest of the data may still be fine.
    pub info_error: String,
    /// Monitored links, last check: why your reactions could not be read.
    pub reactions_error: String,
    /// Monitored links, last check: messages here carrying one of your todo
    /// reactions, as reported by Slack's list of your reactions.
    pub reaction_matches: u32,
    /// Whether the last successful check was a monitored one (else the next
    /// monitored check is a first one, see [`fetch`]).
    pub monitored: bool,
}

/// State of the Slack integration (`~/.medusa/slack.json`).
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// By link URL.
    pub threads: BTreeMap<String, Thread>,
    /// Per link URL: messages (ts) already turned into todos, with the time
    /// they were added (unix milliseconds). They are not added again, even if
    /// the todo was deleted — until the link itself is removed, or (for
    /// reactions) until you remove your reaction and add it again.
    pub handled_by_link: BTreeMap<String, BTreeMap<String, u64>>,
    /// Per link URL: the handled messages that became todos because of your
    /// reaction.
    pub by_reaction: BTreeMap<String, std::collections::BTreeSet<String>>,
}

impl State {
    /// Whether a message of the link was already turned into a todo.
    pub fn is_handled(&self, url: &str, ts: &str) -> bool {
        self.added_at(url, ts).is_some()
    }

    /// When a message of the link was turned into a todo (unix ms).
    pub fn added_at(&self, url: &str, ts: &str) -> Option<u64> {
        self.handled_by_link
            .get(url)
            .and_then(|h| h.get(ts))
            .copied()
    }

    /// Records that a message became a todo because of your reaction.
    pub fn mark_reacted(&mut self, url: &str, ts: &str) {
        self.by_reaction
            .entry(url.to_string())
            .or_default()
            .insert(ts.to_string());
    }

    /// Forgets reaction todos whose reaction is gone (`reacted`: the messages
    /// that carry one of your todo reactions now), so that reacting again
    /// creates a new todo.
    pub fn forget_removed_reactions(&mut self, url: &str, reacted: &[String]) {
        let Some(set) = self.by_reaction.get_mut(url) else {
            return;
        };
        let gone: Vec<String> = set
            .iter()
            .filter(|ts| !reacted.contains(ts))
            .cloned()
            .collect();
        for ts in gone {
            set.remove(&ts);
            if let Some(handled) = self.handled_by_link.get_mut(url) {
                handled.remove(&ts);
            }
        }
    }

    pub fn mark_handled(&mut self, url: &str, ts: &str, at: u64) {
        self.handled_by_link
            .entry(url.to_string())
            .or_default()
            .insert(ts.to_string(), at);
    }

    /// Forgets everything about links that no longer exist, so that a link
    /// added again starts fresh. Returns true if anything was removed.
    pub fn forget_except(&mut self, existing: &std::collections::HashSet<&str>) -> bool {
        let before = (self.threads.len(), self.handled_by_link.len());
        self.threads
            .retain(|url, _| existing.contains(url.as_str()));
        self.handled_by_link
            .retain(|url, _| existing.contains(url.as_str()));
        self.by_reaction
            .retain(|url, _| existing.contains(url.as_str()));
        before != (self.threads.len(), self.handled_by_link.len())
    }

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

/// What a Slack link points to.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkRef {
    /// e.g. `acme.slack.com`; `app.slack.com` for client links.
    pub host: String,
    /// Team id from `app.slack.com/client/T…/…` links.
    pub team: String,
    /// Channel, private channel, DM or group DM id (`C…`, `G…`, `D…`).
    pub channel: String,
    /// The thread's parent message; `None` for a link to the conversation.
    pub thread_ts: Option<String>,
}

fn is_id(s: &str) -> bool {
    s.len() >= 2
        && s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Parses Slack links:
/// - `https://acme.slack.com/archives/C0123` (conversation),
/// - `https://acme.slack.com/archives/C0123/p1700000000000100` (message or
///   thread; `?thread_ts=…` for a reply),
/// - `https://app.slack.com/client/T01/C0123` and
///   `…/client/T01/C0123/thread/C0123-1700000000.000100`.
pub fn link_ref(url: &str) -> Option<LinkRef> {
    let rest = url.split("://").nth(1)?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.split('#').next().unwrap_or(path);
    let mut segments = path.split('/');
    let host = segments.next()?.to_ascii_lowercase();
    let segments: Vec<&str> = segments.filter(|s| !s.is_empty()).collect();
    if let Some(i) = segments.iter().position(|s| *s == "archives") {
        let channel = segments.get(i + 1).filter(|c| is_id(c))?.to_string();
        let Some(message) = segments.get(i + 2).and_then(|m| m.strip_prefix('p')) else {
            return Some(LinkRef {
                host,
                team: String::new(),
                channel,
                thread_ts: None,
            });
        };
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
        return Some(LinkRef {
            host,
            team: String::new(),
            channel,
            thread_ts: Some(thread_ts),
        });
    }
    if let Some(i) = segments.iter().position(|s| *s == "client") {
        let team = segments.get(i + 1).filter(|t| is_id(t))?.to_string();
        let channel = segments.get(i + 2).filter(|c| is_id(c))?.to_string();
        let thread_ts = match segments.get(i + 3) {
            Some(&"thread") => Some(
                segments
                    .get(i + 4)?
                    .split_once('-')
                    .map(|(_, ts)| ts.to_string())?,
            ),
            _ => None,
        };
        return Some(LinkRef {
            host,
            team,
            channel,
            thread_ts,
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

/// A link to one message (in a thread if `thread_ts` differs from `ts`).
pub fn permalink(workspace_url: &str, channel: &str, ts: &str, thread_ts: &str) -> String {
    let base = workspace_url.trim_end_matches('/');
    let p = ts.replace('.', "");
    if thread_ts.is_empty() || ts == thread_ts {
        format!("{base}/archives/{channel}/p{p}")
    } else {
        format!("{base}/archives/{channel}/p{p}?thread_ts={thread_ts}&cid={channel}")
    }
}

// --- Tokens -------------------------------------------------------------------

const TOKENS_SECRET: &str = "slack_tokens";
/// Single-token file of earlier versions (still read).
const LEGACY_SECRET: &str = "slack_token";

/// Tokens stored in `~/.medusa/secrets/slack_tokens` (one per line).
pub fn stored_tokens(home: &MedusaHome) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for name in [TOKENS_SECRET, LEGACY_SECRET] {
        let text = std::fs::read_to_string(home.secret_file(name)).unwrap_or_default();
        for token in text.lines().map(str::trim).filter(|t| !t.is_empty()) {
            if !tokens.iter().any(|t| t == token) {
                tokens.push(token.to_string());
            }
        }
    }
    tokens
}

fn save_tokens(home: &MedusaHome, tokens: &[String]) -> Result<()> {
    write_secret(&home.secret_file(TOKENS_SECRET), &tokens.join("\n"))?;
    // Merged into the new file.
    write_secret(&home.secret_file(LEGACY_SECRET), "")
}

pub fn add_token(home: &MedusaHome, token: &str) -> Result<()> {
    let mut tokens = stored_tokens(home);
    if !tokens.iter().any(|t| t == token.trim()) {
        tokens.push(token.trim().to_string());
    }
    save_tokens(home, &tokens)
}

pub fn remove_token(home: &MedusaHome, index: usize) -> Result<()> {
    let mut tokens = stored_tokens(home);
    if index >= tokens.len() {
        bail!("no stored Slack token number {}", index + 1);
    }
    tokens.remove(index);
    save_tokens(home, &tokens)
}

/// The variables named in `token_env` (comma-separated).
fn env_vars(config: &SlackConfig) -> Vec<String> {
    config
        .token_env
        .split(',')
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

fn env_value(home: &MedusaHome, var: &str) -> Option<String> {
    crate::paths::read_env_file(&home.env_file())
        .into_iter()
        .find(|(key, _)| key == var)
        .map(|(_, value)| value)
        .or_else(|| std::env::var(var).ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Where a token comes from.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "type", content = "name")]
pub enum Source {
    /// Stored token number `n` (index into [`stored_tokens`]).
    Stored(usize),
    /// Environment variable.
    Env(String),
}

/// All tokens with their source. If variables are configured, only those
/// are used; otherwise the stored tokens.
pub fn tokens(home: &MedusaHome, config: &SlackConfig) -> Vec<(Source, Option<String>)> {
    let vars = env_vars(config);
    if vars.is_empty() {
        stored_tokens(home)
            .into_iter()
            .enumerate()
            .map(|(i, t)| (Source::Stored(i), Some(t)))
            .collect()
    } else {
        vars.into_iter()
            .map(|v| {
                let value = env_value(home, &v);
                (Source::Env(v), value)
            })
            .collect()
    }
}

/// Why Slack cannot be used, as a message for the user; `None` if ready.
pub fn setup_problem(home: &MedusaHome, config: &SlackConfig) -> Option<String> {
    let tokens = tokens(home, config);
    if tokens.iter().any(|(_, t)| t.is_some()) {
        return None;
    }
    let vars = env_vars(config);
    Some(if vars.is_empty() {
        "add a Slack user token (Settings → Slack)".into()
    } else {
        format!(
            "the environment variable{} {} not set for Medusa; add `{}=…` to {}",
            if vars.len() == 1 { " is" } else { "s are" },
            vars.join(", "),
            vars[0],
            home.env_file().display()
        )
    })
}

// --- Client -------------------------------------------------------------------

/// Who a token belongs to.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Identity {
    pub user_id: String,
    pub user: String,
    pub team: String,
    pub team_id: String,
    /// Set for Enterprise Grid org tokens.
    pub enterprise_id: String,
    /// e.g. `https://acme.slack.com/`.
    pub url: String,
    pub scopes: Vec<String>,
    pub missing_scopes: Vec<String>,
    pub missing_optional_scopes: Vec<String>,
}

impl Identity {
    /// e.g. `acme.slack.com`.
    pub fn host(&self) -> String {
        host_of(&self.url)
    }

    /// Whether a link is known to belong to this workspace (by host or team).
    fn matches(&self, r: &LinkRef) -> bool {
        (!r.host.is_empty() && r.host == self.host())
            || (!r.team.is_empty() && (r.team == self.team_id || r.team == self.enterprise_id))
    }
}

/// Items of `reactions.list`, like
/// `{"type": "message", "channel": "C…", "message": {…}}`.
#[derive(Debug, Default)]
struct Reactions {
    items: Vec<Value>,
    /// Whether these are all of your reactions (not cut off after the last
    /// page read, no page or workspace failed): only then does a missing
    /// message mean that its reaction was removed.
    complete: bool,
}

pub struct Client {
    agent: ureq::Agent,
    auth: String,
    /// User names by id (looked up once per client).
    users: std::cell::RefCell<HashMap<String, User>>,
    /// Messages I reacted to (`reactions.list`, fetched once per client),
    /// or why they could not be read.
    my_reactions: std::cell::OnceCell<Result<Reactions, String>>,
    /// The workspace, for the log (set once known).
    label: std::cell::RefCell<String>,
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
            my_reactions: Default::default(),
            label: Default::default(),
        })
    }

    /// Calls a Web API method; returns the JSON answer and the granted
    /// scopes. Failures are logged with the details Slack sends (needed and
    /// granted scopes, warnings), also when the caller carries on.
    fn call_with_scopes(&self, method: &str, params: &[(&str, &str)]) -> Result<(Value, String)> {
        let result = self.call_inner(method, params);
        if let Err((e, details)) = &result {
            let label = self.label.borrow();
            let workspace = if label.is_empty() {
                "unknown workspace".to_string()
            } else {
                label.clone()
            };
            // The ids of what was asked for (never the token).
            let asked: Vec<String> = params
                .iter()
                .filter(|(k, _)| matches!(*k, "channel" | "ts" | "user" | "team_id"))
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            crate::log::warn(
                "slack",
                &format!(
                    "{method} ({workspace}{}{}) failed: {e:#}{details}",
                    if asked.is_empty() { "" } else { ", " },
                    asked.join(", ")
                ),
            );
        }
        result.map_err(|(e, _)| e)
    }

    /// The call itself; errors come with Slack's details for the log.
    fn call_inner(
        &self,
        method: &str,
        params: &[(&str, &str)],
    ) -> Result<(Value, String), (anyhow::Error, String)> {
        let plain = |e: anyhow::Error| (e, String::new());
        let mut request = self
            .agent
            .get(&format!("{}/{method}", api_base().trim_end_matches('/')))
            .header("Authorization", &self.auth);
        for (key, value) in params {
            request = request.query(*key, *value);
        }
        let mut response = request
            .call()
            .map_err(|e| plain(anyhow!("cannot reach Slack: {e}")))?;
        let status = response.status().as_u16();
        if status == 429 {
            return Err(plain(anyhow!("Slack rate limit reached; will retry later")));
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
            .with_context(|| format!("Slack answered {status} with an unreadable body"))
            .map_err(plain)?;
        if value["ok"].as_bool() != Some(true) {
            let error = value["error"].as_str().unwrap_or("unknown error");
            let mut details = Vec::new();
            for key in ["needed", "provided"] {
                if let Some(v) = value[key].as_str() {
                    details.push(format!("{key} scopes: {v}"));
                }
            }
            if let Some(w) = value["response_metadata"]["messages"].as_array() {
                details.extend(w.iter().filter_map(|m| m.as_str()).map(str::to_string));
            }
            if let Some(w) = value["warning"].as_str() {
                details.push(format!("warning: {w}"));
            }
            if !scopes.is_empty() && value["provided"].is_null() {
                details.push(format!("token scopes: {scopes}"));
            }
            let details = if details.is_empty() {
                String::new()
            } else {
                format!(" [{}]", details.join("; "))
            };
            return Err((
                anyhow!("{}", explain(error, value["needed"].as_str())),
                details,
            ));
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
            team_id: text(&v, "team_id"),
            enterprise_id: text(&v, "enterprise_id"),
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

    /// `conversations.info` (needs a `*:read` scope; `None` without it).
    fn conversation(&self, id: &str) -> Result<Value> {
        Ok(self.call("conversations.info", &[("channel", id)])?["channel"].clone())
    }

    /// Members of a (group) DM (needs `mpim:read`/`im:read`).
    fn members(&self, id: &str) -> Vec<String> {
        self.call(
            "conversations.members",
            &[("channel", id), ("limit", "100")],
        )
        .map(|v| {
            v["members"]
                .as_array()
                .map(|ms| {
                    ms.iter()
                        .filter_map(|m| m.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// All messages of a thread (parent first).
    fn replies(&self, channel: &str, thread_ts: &str) -> Result<Vec<Value>> {
        self.paged(
            "conversations.replies",
            &[("channel", channel), ("ts", thread_ts)],
        )
    }

    /// Messages of a conversation after `oldest` (newest first).
    fn history(&self, channel: &str, oldest: &str) -> Result<Vec<Value>> {
        self.paged(
            "conversations.history",
            &[("channel", channel), ("oldest", oldest)],
        )
    }

    /// The messages I reacted to, most recent reactions first (up to 300;
    /// needs `reactions:read`).
    fn my_reactions(&self) -> Result<&Reactions, String> {
        self.my_reactions
            .get_or_init(|| self.load_reactions(3))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn load_reactions(&self, pages: usize) -> Result<Reactions, String> {
        {
            match self.reactions_in(None, pages) {
                Ok(found) => Ok(found),
                // Enterprise Grid organization tokens need the workspace:
                // read the reactions in each workspace of the organization.
                Err(e) if format!("{e:#}").contains("missing_argument") => {
                    let teams = self.teams().map_err(|e| {
                        format!("{e:#} (listing the workspaces of the organization token)")
                    })?;
                    let mut all = Reactions {
                        items: Vec::new(),
                        complete: teams.len() <= 20,
                    };
                    let mut errors = Vec::new();
                    for team in teams.iter().take(20) {
                        match self.reactions_in(Some(team), pages) {
                            Ok(found) => {
                                all.items.extend(found.items);
                                all.complete &= found.complete;
                            }
                            Err(e) => errors.push(format!("{team}: {e:#}")),
                        }
                    }
                    if all.items.is_empty() && !errors.is_empty() {
                        return Err(errors.join("; "));
                    }
                    all.complete &= errors.is_empty();
                    Ok(all)
                }
                Err(e) => Err(format!("{e:#}")),
            }
        }
    }

    /// `reactions.list` (100 items per page), optionally for one workspace.
    fn reactions_in(&self, team: Option<&str>, pages: usize) -> Result<Reactions> {
        let mut items = Vec::new();
        let mut cursor = String::new();
        let mut complete = false;
        for page in 0..pages {
            let mut params = vec![("full", "true"), ("limit", "100")];
            if let Some(team) = team {
                params.push(("team_id", team));
            }
            if !cursor.is_empty() {
                params.push(("cursor", cursor.as_str()));
            }
            let v = match self.call("reactions.list", &params) {
                Ok(v) => v,
                // Later pages failing: keep what was read.
                Err(_) if page > 0 => break,
                Err(e) => return Err(e),
            };
            items.extend(v["items"].as_array().cloned().unwrap_or_default());
            cursor = text(&v["response_metadata"], "next_cursor");
            if cursor.is_empty() {
                complete = true;
                break;
            }
        }
        Ok(Reactions { items, complete })
    }

    /// The workspaces (team ids) an organization token covers.
    fn teams(&self) -> Result<Vec<String>> {
        let mut teams = Vec::new();
        let mut cursor = String::new();
        for _ in 0..5 {
            let mut params = vec![("limit", "100")];
            if !cursor.is_empty() {
                params.push(("cursor", cursor.as_str()));
            }
            let v = self.call("auth.teams.list", &params)?;
            teams.extend(
                v["teams"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| text(t, "id"))
                    .filter(|id| !id.is_empty()),
            );
            cursor = text(&v["response_metadata"], "next_cursor");
            if cursor.is_empty() {
                break;
            }
        }
        if teams.is_empty() {
            bail!("Slack listed no workspaces for this token");
        }
        Ok(teams)
    }

    fn paged(&self, method: &str, params: &[(&str, &str)]) -> Result<Vec<Value>> {
        let mut messages = Vec::new();
        let mut cursor = String::new();
        for _ in 0..20 {
            let mut all: Vec<(&str, &str)> = params.to_vec();
            all.push(("limit", "200"));
            if !cursor.is_empty() {
                all.push(("cursor", cursor.as_str()));
            }
            let v = self.call(method, &all)?;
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
            "conversation not found, or you are not a member of it (channel_not_found)".into()
        }
        "not_in_channel" => "you are not a member of this conversation (not_in_channel)".into(),
        "thread_not_found" | "message_not_found" => "message not found (thread_not_found)".into(),
        "missing_argument" => {
            "Slack needs the workspace for this call (missing_argument), as with Enterprise Grid organization tokens".into()
        }
        "not_allowed_token_type" => {
            "this is not a user token: use a Slack user token (xoxp-…), not a bot token".into()
        }
        "team_access_not_granted" => {
            "the Slack app of this token is not granted access to this workspace (team_access_not_granted): \
             in an Enterprise Grid organization, an admin has to add the app to the workspace, \
             or add a token installed in that workspace in Settings → Slack"
                .into()
        }
        "access_denied" | "ekm_access_denied" => {
            format!("Slack denied access ({error}); an admin policy may block this app")
        }
        "org_login_required" | "enterprise_is_restricted" => format!(
            "the organization restricts this token ({error}); sign in to the organization or ask an admin"
        ),
        "invalid_auth_for_workspace" | "not_allowed" => {
            format!("this token may not do this in this workspace ({error})")
        }
        other => format!("Slack error: {other}"),
    }
}

/// A connected token.
pub struct Workspace {
    pub client: Client,
    pub me: Identity,
}

/// Connects all configured tokens (one `auth.test` each). Problems (e.g. a
/// revoked token) are returned as messages.
pub fn connect(home: &MedusaHome, config: &SlackConfig) -> (Vec<Workspace>, Vec<String>) {
    let mut workspaces = Vec::new();
    let mut problems = Vec::new();
    for (source, token) in tokens(home, config) {
        let label = match &source {
            Source::Stored(i) => format!("Slack token {}", i + 1),
            Source::Env(v) => format!("Slack token from {v}"),
        };
        let Some(client) = token.as_deref().and_then(Client::new) else {
            problems.push(format!("{label}: not set"));
            continue;
        };
        *client.label.borrow_mut() = label.clone();
        match client.identity() {
            Ok(me) => {
                *client.label.borrow_mut() = format!("{} as {}", me.host(), me.user);
                workspaces.push(Workspace { client, me });
            }
            Err(e) => problems.push(format!("{label}: {e:#}")),
        }
    }
    (workspaces, problems)
}

// --- Messages -----------------------------------------------------------------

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
    /// The first message of the thread the message is a reply in (plain
    /// text), for the todo's note; empty for top-level messages.
    pub context: String,
}

/// Everything learned from fetching a link.
pub struct Fetched {
    pub thread: Thread,
    /// Messages that mention me or carry one of my todo reactions (only for
    /// monitored links).
    pub todo_messages: Vec<TodoMessage>,
    /// Starters, posters, members.
    pub people: Vec<User>,
    /// Messages in the link that carry one of your todo reactions now.
    pub reacted: Vec<String>,
    /// Whether `reacted` has all of them (else a message missing there may
    /// still carry its reaction).
    pub reactions_complete: bool,
    /// First check: messages that would be todos but are older than the
    /// first check looks back (`since`, see [`fetch`]); they are marked
    /// handled without a todo.
    pub too_old: Vec<String>,
}

/// Whether one of my todo reactions is on a message.
fn has_my_reaction(message: &Value, me: &str, reactions: &[String]) -> bool {
    message["reactions"].as_array().is_some_and(|rs| {
        rs.iter().any(|r| {
            let name = r["name"].as_str().unwrap_or_default();
            let mine = r["users"]
                .as_array()
                .is_some_and(|us| us.iter().any(|u| u.as_str() == Some(me)));
            mine && reactions.iter().any(|w| w.trim().trim_matches(':') == name)
        })
    })
}

/// Whether a message should become a todo for `me`.
fn wants_todo(message: &Value, me: &str, reactions: &[String]) -> bool {
    let raw = message["text"].as_str().unwrap_or_default();
    let mentioned = raw.contains(&format!("<@{me}>")) || raw.contains(&format!("<@{me}|"));
    let reacted = has_my_reaction(message, me, reactions);
    let own = message["user"].as_str() == Some(me);
    (mentioned && !own) || reacted
}

fn ts_secs(ts: &str) -> u64 {
    ts.split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn ts_num(ts: &str) -> f64 {
    ts.parse().unwrap_or(0.0)
}

/// Collects people and todo messages while walking messages.
struct Walk<'a> {
    ws: &'a Workspace,
    reactions: &'a [String],
    monitor: bool,
    people: Vec<User>,
    todos: Vec<TodoMessage>,
    /// Messages with one of my todo reactions.
    reacted: Vec<String>,
    /// Messages before this (Unix seconds) do not become todos (first check).
    not_before: u64,
    too_old: Vec<String>,
    last_activity: u64,
}

impl Walk<'_> {
    fn person(&mut self, user: &User) {
        if !user.id.is_empty() && !self.people.iter().any(|p| p.id == user.id) {
            self.people.push(user.clone());
        }
    }

    fn message(&mut self, m: &Value, channel: &str, thread_ts: &str, context: &str) {
        let ts = m["ts"].as_str().unwrap_or_default();
        self.last_activity = self.last_activity.max(ts_secs(ts));
        let poster = m["user"].as_str().map(|id| self.ws.client.user(id));
        if let Some(p) = &poster {
            self.person(p);
        }
        if self.monitor
            && has_my_reaction(m, &self.ws.me.user_id, self.reactions)
            && !self.reacted.iter().any(|r| r == ts)
        {
            self.reacted.push(ts.to_string());
        }
        if !self.monitor
            || !wants_todo(m, &self.ws.me.user_id, self.reactions)
            || self.todos.iter().any(|t| t.ts == ts)
            || self.too_old.iter().any(|t| t == ts)
        {
            return;
        }
        if ts_secs(ts) < self.not_before {
            self.too_old.push(ts.to_string());
            return;
        }
        let body = plain_text(
            Some(&self.ws.client),
            m["text"].as_str().unwrap_or_default(),
        );
        let text = match poster.map(|p| p.name).filter(|n| !n.is_empty()) {
            Some(who) => format!("{who}: {body}"),
            None => body,
        };
        self.todos.push(TodoMessage {
            ts: ts.to_string(),
            text: shorten(&text, 200),
            permalink: permalink(&self.ws.me.url, channel, ts, thread_ts),
            context: if thread_ts.is_empty() || ts == thread_ts {
                String::new()
            } else {
                context.to_string()
            },
        });
    }
}

/// Channel kind, name, creator and topic from `conversations.info`.
fn describe(ws: &Workspace, channel: &str, thread: &mut Thread) {
    let info = match ws.client.conversation(channel) {
        Ok(info) => info,
        Err(e) => {
            // Slack's actual answer (e.g. a missing scope), shown at the link.
            thread.info_error = format!("{e:#}");
            // Without details, only `D…` ids are known to be (1:1) DMs;
            // `C…`/`G…` can be channels, private channels or group DMs.
            thread.kind = if channel.starts_with('D') {
                "dm"
            } else {
                "unknown"
            }
            .into();
            return;
        }
    };
    let flag = |k: &str| info[k].as_bool().unwrap_or(false);
    thread.kind = if flag("is_im") {
        "dm"
    } else if flag("is_mpim") {
        "group"
    } else if flag("is_private") || flag("is_group") {
        "private"
    } else {
        "channel"
    }
    .into();
    if thread.kind != "dm" && thread.kind != "group" {
        thread.channel_name = text(&info, "name");
    }
    if let Some(creator) = info["creator"].as_str().filter(|c| !c.is_empty()) {
        thread.author = Some(ws.client.user(creator));
    }
    let topic = [
        text(&info["topic"], "value"),
        text(&info["purpose"], "value"),
    ]
    .into_iter()
    .find(|t| !t.is_empty())
    .unwrap_or_default();
    thread.text = shorten(&plain_text(Some(&ws.client), &topic), 140);
    let others: Vec<String> = match thread.kind.as_str() {
        "dm" => info["user"]
            .as_str()
            .map(|u| vec![u.to_string()])
            .unwrap_or_default(),
        "group" => ws.client.members(channel),
        _ => Vec::new(),
    };
    thread.members = others
        .iter()
        .filter(|id| **id != ws.me.user_id)
        .map(|id| ws.client.user(id))
        .collect();
}

/// Fetches a link with one workspace's token.
fn fetch_with(
    ws: &Workspace,
    r: &LinkRef,
    reactions: &[String],
    monitor: bool,
    checked_until: &str,
    first_check: bool,
    since: u64,
) -> Result<Fetched> {
    let mut walk = Walk {
        ws,
        reactions,
        monitor,
        people: Vec::new(),
        todos: Vec::new(),
        reacted: Vec::new(),
        not_before: if first_check { since } else { 0 },
        too_old: Vec::new(),
        last_activity: 0,
    };
    let mut thread = Thread {
        channel: r.channel.clone(),
        workspace: ws.me.host(),
        ..Default::default()
    };
    match &r.thread_ts {
        Some(thread_ts) => {
            let messages = ws.client.replies(&r.channel, thread_ts)?;
            let parent = messages
                .first()
                .ok_or_else(|| anyhow!("message not found (thread_not_found)"))?;
            describe(ws, &r.channel, &mut thread);
            thread.kind = "thread".into();
            thread.thread_ts = thread_ts.clone();
            thread.author = parent["user"].as_str().map(|id| ws.client.user(id));
            let parent_text = plain_text(
                Some(&ws.client),
                parent["text"].as_str().unwrap_or_default(),
            );
            thread.text = shorten(&parent_text, 140);
            thread.reply_count = messages.len().saturating_sub(1) as u32;
            let context = shorten(&parent_text, 300);
            for m in &messages {
                walk.message(m, &r.channel, thread_ts, &context);
            }
        }
        None => {
            describe(ws, &r.channel, &mut thread);
            if let Some(author) = thread.author.clone() {
                walk.person(&author);
            }
            for member in thread.members.clone() {
                walk.person(&member);
            }
            if monitor {
                // New messages since the last check (first check: since `since`).
                let oldest = if checked_until.is_empty() {
                    format!("{since}.000000")
                } else {
                    checked_until.to_string()
                };
                let messages = ws.client.history(&r.channel, &oldest)?;
                let mut newest = oldest.clone();
                let mut threads = 0;
                for m in &messages {
                    let ts = m["ts"].as_str().unwrap_or_default();
                    if ts_num(ts) > ts_num(&newest) {
                        newest = ts.to_string();
                    }
                    walk.message(m, &r.channel, "", "");
                    // Replies in threads with new activity.
                    let latest = m["latest_reply"].as_str().unwrap_or_default();
                    if m["reply_count"].as_u64().unwrap_or(0) > 0
                        && ts_num(latest) > ts_num(&oldest)
                        && threads < MAX_THREADS_PER_CHECK
                    {
                        threads += 1;
                        let replies = ws.client.replies(&r.channel, ts)?;
                        let context = shorten(
                            &plain_text(Some(&ws.client), m["text"].as_str().unwrap_or_default()),
                            300,
                        );
                        for reply in replies.iter().skip(1) {
                            let reply_ts = reply["ts"].as_str().unwrap_or_default();
                            if ts_num(reply_ts) > ts_num(&oldest) {
                                if ts_num(reply_ts) > ts_num(&newest) {
                                    newest = reply_ts.to_string();
                                }
                                walk.message(reply, &r.channel, ts, &context);
                            }
                        }
                    }
                }
                thread.checked_until = newest;
            } else {
                // Only the time of the latest message. Errors count: they show
                // that this token cannot read the conversation.
                let latest = ws.client.call(
                    "conversations.history",
                    &[("channel", r.channel.as_str()), ("limit", "1")],
                )?["messages"]
                    .as_array()
                    .and_then(|m| m.first())
                    .cloned();
                if let Some(m) = latest {
                    walk.last_activity = ts_secs(m["ts"].as_str().unwrap_or_default());
                }
                thread.checked_until = checked_until.to_string();
            }
            // Without `im:read`/`mpim:read`, DM members are the other people
            // who posted (in the last 100 messages).
            if matches!(thread.kind.as_str(), "dm" | "group") && thread.members.is_empty() {
                let recent = ws.client.call(
                    "conversations.history",
                    &[("channel", r.channel.as_str()), ("limit", "100")],
                )?;
                let mut members: Vec<User> = Vec::new();
                for m in recent["messages"].as_array().into_iter().flatten() {
                    let Some(id) = m["user"].as_str().filter(|id| *id != ws.me.user_id) else {
                        continue;
                    };
                    if !members.iter().any(|u| u.id == id) {
                        let user = ws.client.user(id);
                        walk.person(&user);
                        members.push(user);
                    }
                }
                thread.members = members;
            }
        }
    }
    // Todo reactions can be added to messages of any age, which the checks
    // above (new messages only, for conversations) miss.
    // A thread's messages were all read above, with their reactions.
    let mut reactions_complete = r.thread_ts.is_some();
    if monitor {
        let items: &[Value] = match ws.client.my_reactions() {
            Ok(found) => {
                reactions_complete |= found.complete;
                &found.items
            }
            Err(e) => {
                thread.reactions_error = e;
                &[]
            }
        };
        for item in items {
            let m = &item["message"];
            let ts = m["ts"].as_str().unwrap_or_default();
            // The list has all your reactions: only todo reactions count
            // (else e.g. a 👍 on an old message mentioning you made a todo).
            if !todo_reaction_in_link(item, r, &ws.me.user_id, reactions) {
                continue;
            }
            thread.reaction_matches += 1;
            if walk.todos.iter().any(|t| t.ts == ts) {
                if !walk.reacted.iter().any(|r| r == ts) {
                    walk.reacted.push(ts.to_string());
                }
                continue;
            }
            let thread_ts = m["thread_ts"].as_str().unwrap_or_default().to_string();
            let context = match &r.thread_ts {
                Some(t) if *t == thread_ts => thread.text.clone(),
                _ => String::new(),
            };
            walk.message(m, &r.channel, &thread_ts, &context);
        }
    }
    thread.last_activity = walk.last_activity;
    thread.monitored = monitor;
    Ok(Fetched {
        thread,
        todo_messages: walk.todos,
        people: walk.people,
        reacted: walk.reacted,
        reactions_complete,
        too_old: walk.too_old,
    })
}

/// Whether an item of `reactions.list` is a message of the linked
/// conversation or thread that carries one of my todo reactions.
fn todo_reaction_in_link(item: &Value, r: &LinkRef, me: &str, reactions: &[String]) -> bool {
    reaction_in_link(item, r) && has_my_reaction(&item["message"], me, reactions)
}

/// Whether an item of `reactions.list` is a message of the linked
/// conversation or thread.
fn reaction_in_link(item: &Value, r: &LinkRef) -> bool {
    let m = &item["message"];
    let ts = m["ts"].as_str().unwrap_or_default();
    item["type"].as_str() == Some("message")
        && item["channel"].as_str() == Some(r.channel.as_str())
        && match &r.thread_ts {
            Some(thread_ts) => {
                ts == thread_ts || m["thread_ts"].as_str() == Some(thread_ts.as_str())
            }
            None => true,
        }
}

/// Fetches a link: with the token of its workspace, else (e.g. Enterprise
/// Grid links on other hosts) with the other tokens. `monitor`: also find
/// the messages that should become todos (conversations: new since
/// `checked_until`). `first_check`: the link was not monitored before, so
/// only messages since `since` (Unix seconds, 0: all) become todos (not e.g.
/// every message you reacted to long ago, or every mention in an old
/// thread); the first check of a conversation reads its messages since then.
pub fn fetch(
    workspaces: &[Workspace],
    url: &str,
    reactions: &[String],
    monitor: bool,
    checked_until: &str,
    first_check: bool,
    since: u64,
) -> Result<Fetched> {
    let r = link_ref(url)
        .ok_or_else(|| anyhow!("this is not a link to a Slack conversation or message"))?;
    if workspaces.is_empty() {
        bail!("no working Slack token (Settings → Slack)");
    }
    let (matching, others): (Vec<&Workspace>, Vec<&Workspace>) =
        workspaces.iter().partition(|ws| ws.me.matches(&r));
    let mut first_error = None;
    for ws in matching.iter().chain(&others) {
        match fetch_with(
            ws,
            &r,
            reactions,
            monitor,
            checked_until,
            first_check,
            since,
        ) {
            Ok(fetched) => return Ok(fetched),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    let error = first_error.expect("at least one workspace");
    if matching.is_empty() {
        let known: Vec<String> = workspaces.iter().map(|ws| ws.me.host()).collect();
        let link = if r.host == "app.slack.com" {
            format!("team {}", r.team)
        } else {
            r.host.clone()
        };
        bail!(
            "no Slack token for {link}: add a token for that workspace in Settings → Slack (tokens are set up for {}). Last error: {error:#}",
            known.join(", ")
        );
    }
    Err(error)
}

/// The messages of a link for a summary: the whole thread (thread and
/// message links), else the conversation's last 14 days (oldest first).
/// Returns a title and the text.
pub fn conversation_text(
    workspaces: &[Workspace],
    url: &str,
    now: u64,
) -> Result<(String, String)> {
    let r = link_ref(url)
        .ok_or_else(|| anyhow!("this is not a link to a Slack conversation or message"))?;
    if workspaces.is_empty() {
        bail!("no working Slack token (Settings → Slack)");
    }
    let (matching, others): (Vec<&Workspace>, Vec<&Workspace>) =
        workspaces.iter().partition(|ws| ws.me.matches(&r));
    let mut first_error = None;
    for ws in matching.iter().chain(&others) {
        match conversation_text_with(ws, &r, now) {
            Ok(found) => return Ok(found),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    Err(first_error.expect("at least one workspace"))
}

const SUMMARY_DAYS: u64 = 14;

fn conversation_text_with(ws: &Workspace, r: &LinkRef, now: u64) -> Result<(String, String)> {
    let client = &ws.client;
    let name = client
        .conversation(&r.channel)
        .ok()
        .map(|c| text(&c, "name"))
        .filter(|n| !n.is_empty());
    let (messages, scope) = match &r.thread_ts {
        Some(ts) => (client.replies(&r.channel, ts)?, "thread".to_string()),
        None => {
            let oldest = now.saturating_sub(SUMMARY_DAYS * 86_400).to_string();
            let mut messages = client.history(&r.channel, &oldest)?;
            messages.reverse();
            (
                messages,
                format!("messages of the last {SUMMARY_DAYS} days"),
            )
        }
    };
    if messages.is_empty() {
        bail!("no messages to summarize ({scope})");
    }
    let place = match &name {
        Some(n) => format!("#{n}"),
        None => "a conversation".to_string(),
    };
    let mut out = format!("Slack {scope} in {place}\n\n");
    for m in &messages {
        let author = match m["user"].as_str() {
            Some(id) => {
                let u = client.user(id);
                if u.name.is_empty() {
                    id.to_string()
                } else {
                    u.name
                }
            }
            None => m["username"]
                .as_str()
                .or_else(|| m["bot_profile"]["name"].as_str())
                .unwrap_or("someone")
                .to_string(),
        };
        let when =
            jiff::Timestamp::from_second(ts_secs(m["ts"].as_str().unwrap_or_default()) as i64)
                .map(|t| {
                    let dt = t.to_zoned_datetime(jiff::tz::TimeZone::system()).datetime();
                    format!("{} {:02}:{:02}", dt.date(), dt.hour(), dt.minute())
                })
                .unwrap_or_default();
        let body = plain_text(Some(client), m["text"].as_str().unwrap_or_default());
        let replies = m["reply_count"]
            .as_u64()
            .filter(|n| *n > 0 && r.thread_ts.is_none());
        out.push_str(&format!(
            "[{when}] {author}: {}{}\n",
            body.trim(),
            replies
                .map(|n| format!(" ({n} replies in a thread)"))
                .unwrap_or_default()
        ));
    }
    let title = match (&r.thread_ts, messages.first()) {
        (Some(_), Some(first)) => {
            let first = plain_text(Some(client), first["text"].as_str().unwrap_or_default());
            let first: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
            let first: String = first.chars().take(60).collect();
            format!("Thread in {place}: {first}")
        }
        _ => place,
    };
    Ok((title, out))
}

/// The title for a link without one.
pub fn title_of(thread: &Thread) -> String {
    let names = |users: &[User]| {
        users
            .iter()
            .map(|u| {
                if u.name.is_empty() {
                    u.id.clone()
                } else {
                    u.name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    match thread.kind.as_str() {
        // A DM is named after its other members; unknown members: no title
        // yet (filled in once they are known).
        "dm" | "group" => names(&thread.members),
        "channel" | "private" if !thread.channel_name.is_empty() => {
            format!("#{}", thread.channel_name)
        }
        _ => {
            let text = shorten(&thread.text, 80);
            match (thread.channel_name.is_empty(), text.is_empty()) {
                (false, false) => format!("#{}: {text}", thread.channel_name),
                (false, true) => format!("#{}", thread.channel_name),
                (true, _) => text,
            }
        }
    }
}

/// Titles that earlier versions generated for DMs; they are replaced by the
/// members' names (titles entered by the user are never replaced).
pub fn replaceable_titles(thread: &Thread) -> Vec<String> {
    if !matches!(thread.kind.as_str(), "dm" | "group") {
        return Vec::new();
    }
    let mut titles = vec!["Direct message".to_string()];
    let names = title_of(thread);
    if !names.is_empty() {
        titles.push(format!("DM: {names}"));
    }
    titles
}

/// The authors of a link without any: the members of a DM, else the thread
/// starter or channel creator.
pub fn authors_of(thread: &Thread) -> Vec<String> {
    let users: Vec<&User> = if matches!(thread.kind.as_str(), "dm" | "group") {
        thread.members.iter().collect()
    } else {
        thread.author.iter().collect()
    };
    users
        .into_iter()
        .map(|u| u.name.clone())
        .filter(|n| !n.is_empty())
        .collect()
}

/// People as directory entries.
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
    fn link_refs() {
        let r = link_ref("https://acme.slack.com/archives/C0123/p1700000000000100").unwrap();
        assert_eq!(
            (r.host.as_str(), r.channel.as_str()),
            ("acme.slack.com", "C0123")
        );
        assert_eq!(r.thread_ts.as_deref(), Some("1700000000.000100"));
        let r = link_ref(
            "https://acme.slack.com/archives/C0123/p1700000099000200?thread_ts=1700000000.000100&cid=C0123",
        )
        .unwrap();
        assert_eq!(r.thread_ts.as_deref(), Some("1700000000.000100"));
        // Conversations: channels, private channels, DMs, group DMs.
        for id in ["C0123", "G0456", "D0789"] {
            let r = link_ref(&format!("https://acme.slack.com/archives/{id}")).unwrap();
            assert_eq!((r.channel.as_str(), r.thread_ts.clone()), (id, None));
        }
        let r = link_ref("https://app.slack.com/client/T01/C0123").unwrap();
        assert_eq!(
            (r.team.as_str(), r.channel.as_str(), r.thread_ts.clone()),
            ("T01", "C0123", None)
        );
        let r = link_ref("https://app.slack.com/client/T01/C0123/thread/C0123-1700000000.000100")
            .unwrap();
        assert_eq!(r.thread_ts.as_deref(), Some("1700000000.000100"));
        assert!(link_ref("https://acme.slack.com/team/U1").is_none());
        assert!(link_ref("https://acme.slack.com/archives/general").is_none());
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
            permalink("https://acme.slack.com/", "C1", "1700000000.000100", ""),
            "https://acme.slack.com/archives/C1/p1700000000000100"
        );
    }

    #[test]
    fn workspace_matching() {
        let me = Identity {
            url: "https://acme.slack.com/".into(),
            team_id: "T01".into(),
            ..Default::default()
        };
        assert!(me.matches(&link_ref("https://acme.slack.com/archives/C1").unwrap()));
        assert!(me.matches(&link_ref("https://app.slack.com/client/T01/C1").unwrap()));
        assert!(!me.matches(&link_ref("https://other.slack.com/archives/C1").unwrap()));
        assert!(!me.matches(&link_ref("https://app.slack.com/client/T99/C1").unwrap()));
    }

    #[test]
    fn stored_tokens_and_legacy_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        write_secret(&home.secret_file("slack_token"), "xoxp-old").unwrap();
        assert_eq!(stored_tokens(&home), vec!["xoxp-old"]);
        add_token(&home, "xoxp-new").unwrap();
        add_token(&home, "xoxp-new").unwrap();
        assert_eq!(stored_tokens(&home), vec!["xoxp-old", "xoxp-new"]);
        assert!(!home.secret_file("slack_token").exists());
        remove_token(&home, 0).unwrap();
        assert_eq!(stored_tokens(&home), vec!["xoxp-new"]);
        assert!(remove_token(&home, 5).is_err());
        let config = SlackConfig {
            token_env: "MEDUSA_TEST_SLACK_A, MEDUSA_TEST_SLACK_B".into(),
            ..Default::default()
        };
        // Variables replace the stored tokens.
        std::fs::write(home.env_file(), "MEDUSA_TEST_SLACK_A=xoxp-env\n").unwrap();
        let tokens = tokens(&home, &config);
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0].1.as_deref(), Some("xoxp-env"));
        assert_eq!(tokens[1].1, None);
        assert_eq!(setup_problem(&home, &config), None);
    }

    #[test]
    fn handled_messages_are_per_link() {
        let mut state = State::default();
        let (a, b) = (
            "https://acme.slack.com/archives/C1",
            "https://acme.slack.com/archives/C2",
        );
        state.mark_handled(a, "1.1", 5);
        assert!(state.is_handled(a, "1.1"));
        assert!(!state.is_handled(b, "1.1"));
        // Removing the link forgets it: added again, it starts fresh.
        let existing: std::collections::HashSet<&str> = [b].into_iter().collect();
        assert!(state.forget_except(&existing));
        assert!(!state.is_handled(a, "1.1"));
        assert!(!state.forget_except(&existing));
    }

    #[test]
    fn removed_reactions_are_forgotten() {
        let mut state = State::default();
        let url = "https://acme.slack.com/archives/D1";
        state.mark_handled(url, "1.1", 5); // from a reaction
        state.mark_reacted(url, "1.1");
        state.mark_handled(url, "2.2", 5); // from a mention
        // Reaction still there: stays handled (a deleted todo stays deleted).
        state.forget_removed_reactions(url, &["1.1".to_string()]);
        assert!(state.is_handled(url, "1.1"));
        // Reaction removed: forgotten, so reacting again creates a todo.
        state.forget_removed_reactions(url, &[]);
        assert!(!state.is_handled(url, "1.1"));
        assert!(state.is_handled(url, "2.2"));
    }

    #[test]
    fn only_todo_reactions_from_the_reaction_list() {
        let me = "UME";
        let reactions = vec!["eyes".to_string()];
        let r = link_ref("https://acme.slack.com/archives/C1").unwrap();
        let item = |json: &str| serde_json::from_str::<Value>(json).unwrap();
        // 👍 on a message that mentions me: not a todo reaction.
        assert!(!todo_reaction_in_link(
            &item(
                r#"{"type":"message","channel":"C1","message":{"ts":"1.1","user":"U1","text":"<@UME> done?",
                "reactions":[{"name":"+1","users":["UME"]},{"name":"eyes","users":["U2"]}]}}"#
            ),
            &r,
            me,
            &reactions
        ));
        assert!(todo_reaction_in_link(
            &item(
                r#"{"type":"message","channel":"C1","message":{"ts":"1.2","user":"U1","text":"plan",
                "reactions":[{"name":"eyes","users":["UME"]}]}}"#
            ),
            &r,
            me,
            &reactions
        ));
        // Other conversations are not part of the link.
        assert!(!todo_reaction_in_link(
            &item(
                r#"{"type":"message","channel":"C2","message":{"ts":"1.3","user":"U1","text":"plan",
                "reactions":[{"name":"eyes","users":["UME"]}]}}"#
            ),
            &r,
            me,
            &reactions
        ));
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
    fn todo_messages_and_titles() {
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
            &msg(r#"{"user":"U1","text":"plan","reactions":[{"name":"tada","users":["UME"]}]}"#),
            me,
            &reactions
        ));
        let user = |name: &str| User {
            name: name.into(),
            ..Default::default()
        };
        let thread = Thread {
            kind: "thread".into(),
            channel_name: "auth".into(),
            text: "Kickoff for the migration".into(),
            author: Some(user("Jane")),
            ..Default::default()
        };
        assert_eq!(title_of(&thread), "#auth: Kickoff for the migration");
        assert_eq!(authors_of(&thread), vec!["Jane"]);
        let group = Thread {
            kind: "group".into(),
            members: vec![user("Jane"), user("Bob")],
            ..Default::default()
        };
        assert_eq!(title_of(&group), "Jane, Bob");
        assert_eq!(
            replaceable_titles(&group),
            vec!["Direct message", "DM: Jane, Bob"]
        );
        let unknown = Thread {
            kind: "dm".into(),
            ..Default::default()
        };
        assert_eq!(title_of(&unknown), "");
        assert_eq!(authors_of(&group), vec!["Jane", "Bob"]);
        let channel = Thread {
            kind: "private".into(),
            channel_name: "secret".into(),
            ..Default::default()
        };
        assert_eq!(title_of(&channel), "#secret");
    }
}
