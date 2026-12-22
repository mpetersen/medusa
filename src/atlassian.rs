//! Shared plumbing for Atlassian services (JIRA, Confluence): credentials,
//! an HTTP client with helpful error messages, and user parsing.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::MedusaHome;

/// Names and places that differ between the services (for messages).
pub struct Service {
    /// e.g. `JIRA`, used in messages.
    pub name: &'static str,
    /// Where it is configured, e.g. `Settings → JIRA`.
    pub settings: &'static str,
    /// Secret file name in `~/.medusa/secrets`.
    pub secret: &'static str,
    /// Where personal access tokens are created (Server/Data Center).
    pub pat_hint: &'static str,
}

pub const JIRA: Service = Service {
    name: "JIRA",
    settings: "Settings → JIRA",
    secret: "jira_token",
    pat_hint: "JIRA → Profile → Personal Access Tokens",
};

pub const WIKI: Service = Service {
    name: "the wiki",
    settings: "Settings → Wiki",
    secret: "wiki_token",
    pat_hint: "Confluence → Profile → Settings → Personal Access Tokens",
};

/// A user as shown in the UI and fed into the people directory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub name: String,
    pub email: String,
    /// Account id (Cloud) or user name/key (Server/Data Center).
    pub id: String,
}

pub fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or("")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Whether `url` is on the same host as the service's `base_url`.
pub fn same_host(base_url: &str, url: &str) -> bool {
    let base = host_of(base_url.trim());
    !base.is_empty() && host_of(url) == base
}

/// The token. If `token_env` names an environment variable, the token comes
/// only from there: `~/.medusa/medusa.env` (read now, so edits apply without a
/// restart), else Medusa's process environment. Otherwise it comes from the
/// service's secrets file, e.g. `~/.medusa/secrets/jira_token`.
pub fn token(home: &MedusaHome, service: &Service, token_env: &str) -> Option<String> {
    let var = token_env.trim();
    let token = if var.is_empty() {
        std::fs::read_to_string(home.secret_file(service.secret)).ok()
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

/// A problem with a service URL, as a message for the user.
pub fn url_problem(service: &Service, base_url: &str) -> Option<String> {
    let base = base_url.trim();
    if base.is_empty() {
        return Some(format!(
            "enter the URL of {} ({})",
            service.name, service.settings
        ));
    }
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return Some(format!(
            "the URL of {} must start with https://",
            service.name
        ));
    }
    None
}

/// Why no token is available, as a message for the user.
pub fn token_problem(home: &MedusaHome, service: &Service, token_env: &str) -> String {
    let var = token_env.trim();
    if var.is_empty() {
        format!("enter a token for {} ({})", service.name, service.settings)
    } else {
        format!(
            "the environment variable {var} is not set for Medusa; add `{var}=…` to {}",
            home.env_file().display()
        )
    }
}

/// A client for one service.
pub struct Client {
    agent: ureq::Agent,
    base_url: String,
    auth: String,
    /// The email used for basic auth; empty for bearer auth (for messages).
    email: String,
    service: &'static Service,
}

impl Client {
    /// Cloud (email given): basic auth with email and API token. Server/Data
    /// Center (no email): bearer auth with a personal access token. `None`
    /// without base URL or token.
    pub fn new(
        service: &'static Service,
        base_url: &str,
        email: &str,
        token: &str,
    ) -> Option<Self> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let token = token.trim();
        if base_url.is_empty() || token.is_empty() {
            return None;
        }
        let email = email.trim();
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
            service,
        })
    }

    /// GETs `path` (relative to the base URL) and parses the JSON answer.
    pub fn get(&self, path: &str) -> Result<Value> {
        let url = format!("{}{path}", self.base_url);
        let mut response = self
            .agent
            .get(&url)
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| anyhow!("cannot reach {}: {e}", self.service.name))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return response
                .body_mut()
                .read_json::<Value>()
                .with_context(|| format!("{} sent an unreadable answer", self.service.name));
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
        let mut detail = error_message(&body);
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
            format!(" {} says: {}.", self.service.name, parts.join("; "))
        };
        Err(match status {
            401 => anyhow!(
                "{} rejected the credentials (401, {}).{detail}{}",
                self.service.name,
                self.auth_description(),
                self.auth_hint()
            ),
            403 => anyhow!("no permission in {} (403).{detail}", self.service.name),
            404 => anyhow!(
                "not found in {}, or no access (404).{detail}",
                self.service.name
            ),
            _ => anyhow!(
                "{} answered with status {status}.{detail}",
                self.service.name
            ),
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
    fn auth_hint(&self) -> String {
        let s = self.service;
        match (self.is_cloud(), self.email.is_empty()) {
            (true, true) => format!(
                " Atlassian Cloud needs your Atlassian account email together with an API token: enter the email in {}.",
                s.settings
            ),
            (true, false) => " Check that the email is the one of your Atlassian account and that the token is a classic API token (id.atlassian.com → Security → \"Create API token\", not \"with scopes\"); scoped tokens do not work with the site URL.".to_string(),
            (false, false) => " For a personal access token (Server/Data Center), leave the email empty; with an email, the token is sent as a password.".to_string(),
            (false, true) => format!(
                " Check that the personal access token is valid and not expired ({}).",
                s.pat_hint
            ),
        }
    }
}

/// Error texts from an Atlassian error response (`errorMessages`, `errors`,
/// `message`); plain text bodies are shortened.
fn error_message(body: &str) -> Vec<String> {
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
pub fn agent() -> ureq::Agent {
    config().build().into()
}

/// Like [`agent`], but redirects are returned instead of followed (e.g. to
/// read where GitHub's "latest release" page points to).
pub fn agent_without_redirects() -> ureq::Agent {
    config()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into()
}

/// Like [`agent`], with another timeout for the whole request (e.g. for AI
/// models, which may take minutes).
pub fn agent_with_timeout(timeout: Duration) -> ureq::Agent {
    config().timeout_global(Some(timeout)).build().into()
}

fn config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let native = rustls_native_certs::load_native_certs();
    let certs: Vec<Certificate<'static>> = native
        .certs
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned())
        .collect();
    // ring instead of rustls' default aws-lc-rs keeps the static musl release
    // builds simple. ring lacks post-quantum key exchange (hence the
    // deprecation); classic TLS 1.3 is fine for talking to JIRA, the wiki or Slack.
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
}

/// Plain text of HTML (e.g. a Confluence page body): block elements become
/// line breaks, list items `- `, table cells are separated by ` | `; other
/// tags (including Confluence macros) are dropped, their text kept; entities
/// are decoded.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&decode_entities(&rest[..start]));
        let after = &rest[start..];
        if let Some(cdata) = after.strip_prefix("<![CDATA[") {
            let end = cdata.find("]]>").unwrap_or(cdata.len());
            out.push_str(&cdata[..end]);
            rest = cdata.get(end + 3..).unwrap_or("");
            continue;
        }
        let Some(end) = after.find('>') else {
            rest = "";
            break;
        };
        let tag = after[1..end].trim().to_ascii_lowercase();
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == ':')
            .collect();
        match name.as_str() {
            "br" => out.push('\n'),
            "li" if !closing => out.push_str("\n- "),
            "td" | "th" if !closing => out.push_str(" | "),
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "ul" | "ol"
            | "table" | "blockquote" | "pre" => out.push('\n'),
            _ => {}
        }
        rest = &after[end + 1..];
    }
    out.push_str(&decode_entities(rest));
    // Collapse runs of blank lines and trailing spaces.
    let mut lines: Vec<String> = Vec::new();
    for line in out.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() && lines.last().is_none_or(|l| l.trim().is_empty()) {
            continue;
        }
        lines.push(line.to_string());
    }
    lines.join("\n").trim().to_string()
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let Some(end) = after.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn text(v: &Value, path: &[&str]) -> String {
    path.iter()
        .try_fold(v, |v, key| v.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A user object of JIRA or Confluence (Cloud or Server/Data Center).
pub fn user(v: &Value) -> Option<User> {
    if !v.is_object() {
        return None;
    }
    let id = [
        text(v, &["accountId"]),
        text(v, &["name"]),
        text(v, &["username"]),
        text(v, &["key"]),
        text(v, &["userKey"]),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    Some(User {
        name: text(v, &["displayName"]),
        email: [text(v, &["emailAddress"]), text(v, &["email"])]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default(),
        id,
    })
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
    fn html_to_plain_text() {
        let html = "<h1>Target &amp; scope</h1><p>Move <strong>all</strong> services.<br/>Soon.</p>\
<ul><li>Team A</li><li>Team B &ndash; blocked</li></ul>\
<table><tr><th>Who</th><th>What</th></tr><tr><td>Jane</td><td>Plan</td></tr></table>\
<ac:structured-macro ac:name=\"code\"><ac:plain-text-body><![CDATA[let x = 1 < 2;]]></ac:plain-text-body></ac:structured-macro>\
<p>&#8364;5 &#x263A; &unknown; a & b</p>";
        assert_eq!(
            html_to_text(html),
            "Target & scope\n\nMove all services.\nSoon.\n\n- Team A\n- Team B – blocked\n\n | Who | What\n\n | Jane | Plan\n\nlet x = 1 < 2;\n€5 ☺ &unknown; a & b"
        );
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            error_message(r#"{"errorMessages":["Issue does not exist"],"errors":{"x":"bad"}}"#),
            vec!["Issue does not exist", "x: bad"]
        );
        assert_eq!(
            error_message(r#"{"message":"Client must be authenticated"}"#),
            vec!["Client must be authenticated"]
        );
        assert_eq!(error_message("Unauthorized"), vec!["Unauthorized"]);
        assert!(error_message("<html>login</html>").is_empty());
        assert!(error_message("").is_empty());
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
