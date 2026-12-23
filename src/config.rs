//! Medusa configuration, persisted to `~/.medusa/config.toml`.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths::{MedusaHome, expand_tilde, write_atomic};

pub const DEFAULT_PORT: u16 = 4567;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub port: u16,
    pub autostart: bool,
    pub storage: StorageConfig,
    pub roles: RolesConfig,
    pub dates: DatesConfig,
    pub jira: JiraConfig,
    pub wiki: WikiConfig,
    pub slack: SlackConfig,
    pub meetings: MeetingsConfig,
    pub todos: TodosConfig,
    pub ai: AiConfig,
}

/// The AI agent (see [`crate::ai`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// `""` (none), `openai` (OpenAI-compatible: Ollama, MLX, LM Studio,
    /// OpenAI, GitHub Models), `anthropic` (Claude API) or `command`.
    pub backend: String,
    /// API base URL, e.g. `http://localhost:11434/v1` (`openai`); empty for
    /// `anthropic` means `https://api.anthropic.com`.
    pub base_url: String,
    pub model: String,
    /// Optional environment variable with the API key; otherwise
    /// `~/.medusa/secrets/ai_api_key`.
    pub api_key_env: String,
    /// `command`: run with `sh -c`, the prompt on stdin, e.g. `claude -p`.
    pub command: String,
    /// How long an answer may take.
    pub timeout_seconds: u32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            backend: String::new(),
            base_url: String::new(),
            model: String::new(),
            api_key_env: String::new(),
            command: String::new(),
            timeout_seconds: 300,
        }
    }
}

/// Which todos are shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TodosConfig {
    /// Done todos are hidden this many days after they were done (0: never).
    pub hide_done_after_days: u32,
}

impl Default for TodosConfig {
    fn default() -> Self {
        Self {
            hide_done_after_days: 14,
        }
    }
}

/// Meetings (dropped Outlook invitations).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MeetingsConfig {
    /// Your own email addresses: you are not added to the people of a
    /// project when a meeting is dropped.
    pub my_emails: Vec<String>,
}

impl Config {
    /// Your email addresses: the configured ones and the JIRA/wiki accounts.
    pub fn my_emails(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for email in self
            .meetings
            .my_emails
            .iter()
            .chain([&self.jira.email, &self.wiki.email])
        {
            let email = email.trim();
            if !email.is_empty() && !out.iter().any(|e| e.eq_ignore_ascii_case(email)) {
                out.push(email.to_string());
            }
        }
        out
    }
}

/// Slack integration. The (user) token is read from `token_env` if set, else
/// from `~/.medusa/secrets/slack_token`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlackConfig {
    pub token_env: String,
    /// How often monitored threads are checked.
    pub poll_minutes: u32,
    /// Reactions (names without colons) that turn a message into a todo when
    /// you add them, e.g. `eyes`.
    pub todo_reactions: Vec<String>,
    /// Todos from @-mentions are hidden when their message is older than
    /// this many days (0: never).
    pub hide_mentions_after_days: u32,
}

impl Default for SlackConfig {
    fn default() -> Self {
        Self {
            token_env: String::new(),
            poll_minutes: 240,
            todo_reactions: vec!["eyes".into()],
            hide_mentions_after_days: 14,
        }
    }
}

/// Wiki (Confluence) integration. The token is read from `token_env` if set,
/// else from `~/.medusa/secrets/wiki_token`. Without an own token, a wiki on
/// the same host as JIRA uses the JIRA credentials.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WikiConfig {
    /// e.g. `https://acme.atlassian.net/wiki` or `https://wiki.example.com`.
    pub base_url: String,
    /// Account email for Confluence Cloud; empty for a personal access token.
    pub email: String,
    pub token_env: String,
}

/// JIRA integration. The token itself is a secret: it is read from the
/// environment variable named in `token_env` if set, else from
/// `~/.medusa/secrets/jira_token`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JiraConfig {
    /// e.g. `https://acme.atlassian.net` or `https://jira.example.com/jira`.
    /// The token is only ever sent to this server.
    pub base_url: String,
    /// Account email for Jira Cloud (API token, basic auth). Empty for Jira
    /// Server/Data Center (personal access token, bearer auth).
    pub email: String,
    /// Optional environment variable holding the token.
    pub token_env: String,
    /// How often linked issues are refreshed.
    pub refresh_minutes: u32,
    /// Fields holding people, besides assignee and reporter: names as shown
    /// in JIRA (e.g. `PdM Lead`) or ids (e.g. `customfield_10042`).
    pub people_fields: Vec<String>,
    /// Date fields of issues that are added to the dates of the projects
    /// linking them.
    pub date_fields: Vec<JiraDateField>,
    /// Todos added to JIRA links whose issue has been in a status for a
    /// while.
    pub status_todos: Vec<JiraStatusTodo>,
}

/// A todo for linked issues of one JIRA project that are in a status: added
/// to the link once the issue has been in the status for `days` days.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JiraStatusTodo {
    /// The JIRA project's key, e.g. `IMPL`; `*` for all projects.
    pub project: String,
    /// The status as named in JIRA, e.g. `Code Review` (any case).
    pub status: String,
    /// Days the issue has been in the status before the todo is added (0:
    /// right away).
    pub days: u32,
    /// Only for issues assigned to you (the user of the JIRA token).
    pub assigned_to_me: bool,
    /// The todo's text.
    pub text: String,
}

/// A date field of the issues of one JIRA project: its value becomes a
/// date of the projects that link such an issue.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JiraDateField {
    /// The JIRA project's key, e.g. `REL`; `*` for all projects.
    pub project: String,
    /// The field, as named in JIRA (e.g. `Release Date`, `Due date`) or by
    /// id (e.g. `customfield_10050`, `duedate`).
    pub field: String,
    /// The label of the project date; empty: the issue's summary.
    pub label: String,
}

impl JiraConfig {
    /// The configured date fields (names or ids), each once.
    pub fn date_field_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for rule in &self.date_fields {
            let field = rule.field.trim();
            if !field.is_empty() && !out.iter().any(|f| f.eq_ignore_ascii_case(field)) {
                out.push(field.to_string());
            }
        }
        out
    }
}

impl Default for JiraConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            email: String::new(),
            token_env: String::new(),
            refresh_minutes: 60,
            people_fields: Vec::new(),
            date_fields: Vec::new(),
            status_todos: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// Root folder containing all projects. Empty means "not configured yet".
    pub root: String,
    /// Directory names or relative paths (simple `*` globs) to skip while scanning.
    pub ignore: Vec<String>,
    /// Folder below the root that holds archived projects.
    pub archive_folder: String,
    /// Show "Open in Obsidian" on project pages (the root folder should be
    /// in an Obsidian vault).
    pub open_in_obsidian: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RolesConfig {
    pub available: Vec<String>,
}

/// Suggested labels for project dates (any other label can be typed as well).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatesConfig {
    pub labels: Vec<String>,
}

impl Default for DatesConfig {
    fn default() -> Self {
        Self {
            labels: vec!["testing".into(), "stage".into(), "production".into()],
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            autostart: true,
            storage: StorageConfig::default(),
            roles: RolesConfig::default(),
            dates: DatesConfig::default(),
            jira: JiraConfig::default(),
            wiki: WikiConfig::default(),
            slack: SlackConfig::default(),
            meetings: MeetingsConfig::default(),
            todos: TodosConfig::default(),
            ai: AiConfig::default(),
        }
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            root: String::new(),
            ignore: vec![
                ".obsidian".into(),
                ".trash".into(),
                "templates".into(),
                "attachments".into(),
            ],
            archive_folder: "_Archive".into(),
            open_in_obsidian: true,
        }
    }
}

impl Default for RolesConfig {
    fn default() -> Self {
        Self {
            available: vec![
                "architect".into(),
                "product-manager".into(),
                "program-manager".into(),
            ],
        }
    }
}

impl Config {
    /// Loads the configuration, falling back to defaults if the file does not exist.
    pub fn load(home: &MedusaHome) -> Result<Self> {
        let path = home.config_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self, home: &MedusaHome) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serializing configuration")?;
        write_atomic(&home.config_file(), text.as_bytes())
    }

    /// The configured root folder, with `~` expanded. `None` if not configured.
    pub fn root_path(&self) -> Option<PathBuf> {
        let root = self.storage.root.trim();
        (!root.is_empty()).then(|| expand_tilde(root))
    }

    /// Checks invariants before a configuration is saved.
    pub fn validate(&self) -> Result<()> {
        if self.port < 1024 {
            bail!("port must be 1024 or higher");
        }
        let archive = self.storage.archive_folder.trim();
        if archive.is_empty() || archive.contains(['/', '\\']) || archive == "." || archive == ".."
        {
            bail!("archive folder must be a single folder name");
        }
        if let Some(root) = self.root_path() {
            if !root.is_absolute() {
                bail!("root folder must be an absolute path (or start with ~/)");
            }
            if !root.is_dir() {
                bail!("root folder {} does not exist", root.display());
            }
        }
        if self.roles.available.iter().any(|r| r.trim().is_empty()) {
            bail!("roles must not be empty");
        }
        let jira = self.jira.base_url.trim();
        if !jira.is_empty() && !(jira.starts_with("https://") || jira.starts_with("http://")) {
            bail!("the JIRA URL must start with https://");
        }
        let wiki = self.wiki.base_url.trim();
        if !wiki.is_empty() && !(wiki.starts_with("https://") || wiki.starts_with("http://")) {
            bail!("the wiki URL must start with https://");
        }
        if self.slack.poll_minutes < 15 {
            bail!("the Slack polling interval must be at least 15 minutes");
        }
        if !crate::ai::BACKENDS.contains(&self.ai.backend.as_str()) {
            bail!("unknown AI backend {:?}", self.ai.backend);
        }
        if self.ai.timeout_seconds < 10 {
            bail!("the AI timeout must be at least 10 seconds");
        }
        for rule in &self.jira.date_fields {
            let project = rule.project.trim();
            if project.is_empty() || rule.field.trim().is_empty() {
                bail!("a JIRA date field needs a JIRA project and a field");
            }
            if !is_project_key(project) {
                bail!("{project:?} is not a JIRA project key (e.g. REL, or * for all)");
            }
        }
        for rule in &self.jira.status_todos {
            let project = rule.project.trim();
            if project.is_empty() || rule.status.trim().is_empty() || rule.text.trim().is_empty() {
                bail!("a JIRA status todo needs a JIRA project, a status and a text");
            }
            if !is_project_key(project) {
                bail!("{project:?} is not a JIRA project key (e.g. IMPL, or * for all)");
            }
        }
        if self.jira.refresh_minutes < 5 {
            bail!("JIRA refresh interval must be at least 5 minutes");
        }
        Ok(())
    }
}

/// A JIRA project key (`REL`), or `*` for all projects.
fn is_project_key(project: &str) -> bool {
    project == "*"
        || (!project.is_empty()
            && project
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load(&MedusaHome::at(dir.path())).unwrap();
        assert_eq!(config, Config::default());
        assert!(config.root_path().is_none());
    }

    #[test]
    fn roundtrip_and_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let home = MedusaHome::at(dir.path());
        std::fs::write(
            home.config_file(),
            "port = 5000\n[storage]\nroot = \"/tmp\"\n",
        )
        .unwrap();
        let mut config = Config::load(&home).unwrap();
        assert_eq!(config.port, 5000);
        assert_eq!(config.storage.archive_folder, "_Archive");
        config.autostart = false;
        config.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), config);
    }

    #[test]
    fn validation() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.storage.root = dir.path().display().to_string();
        config.validate().unwrap();
        config.storage.archive_folder = "a/b".into();
        assert!(config.validate().is_err());
        config.storage.archive_folder = "_Archive".into();
        config.storage.root = "relative".into();
        assert!(config.validate().is_err());
        config.storage.root = String::new();
        config.port = 80;
        assert!(config.validate().is_err());
    }
}
