//! File-system backed project store.
//!
//! A project is a directory containing `project.md`. Every other directory is a
//! group. Project ids are paths relative to the root folder using `/`.
//! Archived projects live below the archive folder, keeping their group path.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::ical::{Invite, Participant};
use crate::links::{Link, kind_rank};
use crate::meetings;
use crate::paths::write_atomic;
use crate::project::{
    PROJECT_FILE, Person, ProjectDoc, STATUSES, detect_link_kind, is_valid_date, normalize_tags,
};
use crate::todos::Todo;

const MAX_DEPTH: usize = 32;

/// Errors that map to client-facing HTTP statuses.
#[derive(Debug)]
pub enum StoreError {
    NotFound(String),
    Invalid(String),
    Conflict(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(m) | Self::Invalid(m) | Self::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for StoreError {}

fn invalid(msg: impl Into<String>) -> anyhow::Error {
    StoreError::Invalid(msg.into()).into()
}

/// A project as exposed to the web UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub id: String,
    /// Group path (without the archive folder), `""` for top-level projects.
    pub group: String,
    pub archived: bool,
    pub title: String,
    pub status: String,
    pub tags: Vec<String>,
    pub people: Vec<PersonDto>,
    /// The project's own todos (the `## Todos` section).
    pub todos: Vec<TodoDto>,
    pub links: Vec<LinkDto>,
    /// Meetings, newest first.
    pub meetings: Vec<MeetingDto>,
    pub dates: Vec<DateDto>,
    pub description: String,
    /// Server time (unix milliseconds) the project was read; sent back on saves
    /// (see `ProjectInput::loaded_at`).
    pub loaded_at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DateDto {
    #[serde(default)]
    pub label: String,
    /// `YYYY-MM-DD`.
    #[serde(default)]
    pub date: String,
    /// Taken from this JIRA issue (the `jira` column, see
    /// [`crate::dates::JIRA_COLUMN`]); the date is kept up to date.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub jira: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonDto {
    pub name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub role: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LinkDto {
    #[serde(default)]
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// Monitored (Slack threads: todos from mentions and reactions).
    #[serde(default)]
    pub monitor: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub todos: Vec<TodoDto>,
    /// Cached JIRA data (output only; filled in by the server).
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub jira: Option<crate::jira::Issue>,
    /// Cached wiki page data (output only; filled in by the server).
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub wiki: Option<crate::wiki::Page>,
    /// Cached Slack thread data (output only; filled in by the server).
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub slack: Option<crate::slack::Thread>,
    /// An AI summary of the link exists (output only).
    #[serde(default, skip_deserializing)]
    pub has_summary: bool,
    /// An AI summary of the link is being written (output only; set by the
    /// server).
    #[serde(default, skip_deserializing)]
    pub summarizing: bool,
}

/// A meeting (from an Outlook invitation), see [`crate::meetings`].
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MeetingDto {
    /// Identifies the meeting within the project (calendar uid and occurrence).
    pub key: String,
    pub title: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// `HH:MM`, empty for all-day meetings.
    pub time: String,
    /// `HH:MM`, or `YYYY-MM-DD [HH:MM]` on another day; may be empty.
    pub end: String,
    pub location: String,
    pub online: String,
    /// `cancelled` or empty.
    pub status: String,
    pub organizer: Option<ParticipantDto>,
    pub participants: Vec<ParticipantDto>,
    pub description: String,
    pub attachments: Vec<AttachmentDto>,
    pub todos: Vec<TodoDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParticipantDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

/// A file attached to a meeting (`url` empty) or a link.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachmentDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
}

/// A meeting as edited in the web UI. Calendar ids and unknown properties
/// of an existing meeting (matched by `key`) are kept; a meeting without a
/// key is new.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MeetingInput {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub end: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub online: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub organizer: Option<ParticipantDto>,
    #[serde(default)]
    pub participants: Vec<ParticipantDto>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub attachments: Vec<AttachmentDto>,
    #[serde(default)]
    pub todos: Vec<TodoDto>,
}

/// What dropping a file on a project did, per meeting in it.
#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    /// The dropped file.
    pub source: String,
    pub title: String,
    pub date: String,
    /// `created`, `updated`, `unchanged`, `older` or `error`.
    pub outcome: String,
    pub message: String,
    /// Date and time from the invitation (`YYYY-MM-DD HH:MM`).
    pub when: String,
    /// Date and time of the saved meeting it updates, if any.
    pub previous_when: String,
    /// Dry run: updating only the date and time would give a different
    /// result than updating everything (worth asking).
    pub ask: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TodoDto {
    pub text: String,
    #[serde(default)]
    pub done: bool,
    /// `YYYY-MM-DD` or empty.
    #[serde(default)]
    pub due: String,
    /// `YYYY-MM-DD`; set to today if empty.
    #[serde(default)]
    pub created: String,
    /// `YYYY-MM-DD` when done (set to today if empty), else empty.
    #[serde(default)]
    pub completed: String,
    /// The Slack message (ts) the todo was created from, if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slack: String,
    /// Slack todos: why the message became a todo, `mention` or `reaction`
    /// (output only; the `via` attribute, else known from the Slack state).
    #[serde(default, skip_deserializing, skip_serializing_if = "String::is_empty")]
    pub via: String,
}

/// Where a todo of a project is: in a link (URL), in a meeting (key), or, if
/// both are missing, in the project's own list.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TodoOwner {
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub meeting: Option<String>,
}

/// The new values of a single todo; missing ones stay as they are.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TodoChange {
    #[serde(default)]
    pub text: Option<String>,
    /// `YYYY-MM-DD` or empty.
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub done: Option<bool>,
    /// With `done: true`: the date it was done (default: today).
    #[serde(default)]
    pub completed: String,
    /// Removes the todo.
    #[serde(default)]
    pub delete: bool,
}

/// Fields editable through the web UI. Everything else in `project.md` is kept.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectInput {
    pub title: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub todos: Vec<TodoDto>,
    #[serde(default)]
    pub people: Vec<PersonDto>,
    #[serde(default)]
    pub links: Vec<LinkDto>,
    #[serde(default)]
    pub dates: Vec<DateDto>,
    #[serde(default)]
    pub description: String,
    /// The meetings; `None` keeps the stored ones.
    #[serde(default)]
    pub meetings: Option<Vec<MeetingInput>>,
    /// `Project::loaded_at` of the data the UI edited. Todos added by Medusa
    /// after that time (e.g. from Slack) are kept even if missing here.
    #[serde(default)]
    pub loaded_at: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Scan {
    pub projects: Vec<Project>,
    /// Active groups (folders without `project.md`), sorted.
    pub groups: Vec<String>,
    pub issues: Vec<ScanIssue>,
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    ignore: Vec<String>,
    archive_folder: String,
}

impl Store {
    pub fn new(root: PathBuf, ignore: Vec<String>, archive_folder: String) -> Self {
        Self {
            root,
            ignore,
            archive_folder,
        }
    }

    /// `None` if no root folder is configured yet.
    pub fn from_config(config: &Config) -> Option<Self> {
        config.root_path().map(|root| {
            Self::new(
                root,
                config.storage.ignore.clone(),
                config.storage.archive_folder.clone(),
            )
        })
    }

    /// Reads all projects (active and archived) and groups below the root.
    pub fn scan(&self) -> Result<Scan> {
        if !self.root.is_dir() {
            return Err(invalid(format!(
                "root folder {} does not exist",
                self.root.display()
            )));
        }
        let mut scan = Scan::default();
        self.walk(&self.root, "", 0, &mut scan);
        scan.projects
            .sort_by_key(|p| (p.id.to_lowercase(), p.id.clone()));
        scan.groups.sort_by_key(|g| g.to_lowercase());
        Ok(scan)
    }

    fn walk(&self, dir: &Path, rel: &str, depth: usize, scan: &mut Scan) {
        if depth > MAX_DEPTH {
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                scan.issues.push(ScanIssue {
                    path: rel.to_string(),
                    message: e.to_string(),
                });
                return;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if name.starts_with('.') || !path.is_dir() {
                continue;
            }
            let child_rel = join_rel(rel, &name);
            if self.is_ignored(&name, &child_rel) {
                continue;
            }
            if path.join(PROJECT_FILE).is_file() {
                match self.load(&child_rel) {
                    Ok(project) => scan.projects.push(project),
                    Err(e) => scan.issues.push(ScanIssue {
                        path: child_rel,
                        message: format!("{e:#}"),
                    }),
                }
            } else {
                if !self.is_archived_id(&child_rel) {
                    scan.groups.push(child_rel.clone());
                }
                self.walk(&path, &child_rel, depth + 1, scan);
            }
        }
    }

    fn is_ignored(&self, name: &str, rel: &str) -> bool {
        self.ignore.iter().any(|pattern| {
            let pattern = pattern.trim().trim_matches('/');
            !pattern.is_empty()
                && if pattern.contains('/') {
                    glob_match(pattern, rel)
                } else {
                    glob_match(pattern, name)
                }
        })
    }

    fn is_archived_id(&self, id: &str) -> bool {
        id == self.archive_folder || id.starts_with(&format!("{}/", self.archive_folder))
    }

    fn dir_of(&self, id: &str) -> PathBuf {
        id.split('/').fold(self.root.clone(), |p, seg| p.join(seg))
    }

    /// Loads a single project by id.
    pub fn load(&self, id: &str) -> Result<Project> {
        validate_rel(id, "project id")?;
        let file = self.dir_of(id).join(PROJECT_FILE);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(format!("project {id} not found")).into());
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let doc = ProjectDoc::parse(&text)?;
        let mut project = self.to_project(id, doc);
        let summarized = crate::summaries::urls(&self.dir_of(id));
        for link in &mut project.links {
            link.has_summary = summarized.contains(&link.url);
        }
        Ok(project)
    }

    fn to_project(&self, id: &str, doc: ProjectDoc) -> Project {
        let archived = self.is_archived_id(id);
        let parent = id.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let group = if archived {
            parent
                .strip_prefix(&self.archive_folder)
                .unwrap_or("")
                .trim_start_matches('/')
                .to_string()
        } else {
            parent.to_string()
        };
        let front = doc.front;
        let title = if front.title.is_empty() {
            id.rsplit('/').next().unwrap_or(id).to_string()
        } else {
            front.title
        };
        Project {
            id: id.to_string(),
            group,
            archived,
            title,
            status: front.status,
            tags: front.tags,
            people: doc
                .people
                .into_iter()
                .map(|p| PersonDto {
                    name: p.name,
                    email: p.email,
                    role: p.role,
                })
                .collect(),
            links: doc
                .links
                .into_iter()
                .map(|l| LinkDto {
                    kind: if l.kind.is_empty() {
                        detect_link_kind(&l.url).to_string()
                    } else {
                        l.kind
                    },
                    title: l.title,
                    url: l.url,
                    authors: l.authors,
                    monitor: l.monitor,
                    description: l.description,
                    todos: l.todos.into_iter().map(todo_dto).collect(),
                    jira: None,
                    wiki: None,
                    slack: None,
                    has_summary: false,
                    summarizing: false,
                })
                .collect(),
            todos: doc.todos.into_iter().map(todo_dto).collect(),
            meetings: doc.meetings.into_iter().map(meeting_dto).collect(),
            dates: doc
                .dates
                .into_iter()
                .map(|d| DateDto {
                    jira: d.jira().to_string(),
                    label: d.label,
                    date: d.date,
                })
                .collect(),
            description: doc.description,
            // Set by the server when the project is sent to the UI.
            loaded_at: 0,
        }
    }

    /// Creates a new project directory and `project.md`.
    pub fn create(&self, input: ProjectInput) -> Result<Project> {
        let input = clean_input(input)?;
        if !input.group.is_empty() {
            validate_rel(&input.group, "group")?;
            if self.is_archived_id(&input.group) {
                return Err(invalid("projects cannot be created in the archive folder"));
            }
            self.ensure_not_in_project(&input.group)?;
        }
        let id = join_rel(&input.group, &dir_name_for(&input.title)?);
        let dir = self.dir_of(&id);
        if dir.exists() {
            return Err(StoreError::Conflict(format!("{id} already exists")).into());
        }
        let mut doc = ProjectDoc::default();
        apply_input(&mut doc, &input);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        write_atomic(&dir.join(PROJECT_FILE), doc.render()?.as_bytes())?;
        self.load(&id)
    }

    /// Updates the editable fields of a project. Moves the project if its group
    /// changed (active projects only).
    pub fn update(&self, id: &str, input: ProjectInput) -> Result<Project> {
        let input = clean_input(input)?;
        let current = self.load(id)?;
        let file = self.dir_of(id).join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(&std::fs::read_to_string(&file)?)?;
        let old_meetings = doc.meetings.clone();
        apply_input(&mut doc, &input);

        let mut id = id.to_string();
        if !current.archived && input.group != current.group {
            if !input.group.is_empty() {
                validate_rel(&input.group, "group")?;
                if self.is_archived_id(&input.group) {
                    return Err(invalid("use archive to move a project into the archive"));
                }
            }
            let name = id.rsplit('/').next().unwrap_or(&id).to_string();
            let new_id = join_rel(&input.group, &name);
            self.move_dir(&id, &new_id)?;
            // Don't leave the old group behind when the project was its last content.
            self.prune_empty_groups(&current.group, &input.group);
            id = new_id;
        }
        write_atomic(
            &self.dir_of(&id).join(PROJECT_FILE),
            doc.render()?.as_bytes(),
        )?;
        // Files of removed attachments and meetings.
        meetings::prune_files(&old_meetings, &doc.meetings, &self.dir_of(&id));
        self.load(&id)
    }

    /// Creates or updates meetings from dropped files (`.ics` or `.eml`):
    /// see [`crate::meetings::import`]. Participants that are not in the
    /// project yet are added to its people, except `me` (email addresses).
    /// Times are converted to `local`.
    ///
    /// A dry run changes nothing; it reports what would happen with
    /// `update`, and (`ask`) which updates would differ between
    /// `Update::All` and `Update::Schedule`.
    #[allow(clippy::too_many_arguments)]
    pub fn import_meetings(
        &self,
        id: &str,
        files: &[(String, Vec<u8>)],
        me: &[String],
        local: &jiff::tz::TimeZone,
        update: meetings::Update,
        dry_run: bool,
    ) -> Result<(Project, Vec<ImportResult>)> {
        let project = self.load(id)?;
        if project.archived {
            return Err(invalid("archived projects are read-only"));
        }
        let dir = self.dir_of(id);
        let file = dir.join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(&std::fs::read_to_string(&file)?)?;
        let mut results = Vec::new();
        let mut participants: Vec<Participant> = Vec::new();
        for (name, data) in files {
            let invites = match crate::ical::read_invites(name, data, local) {
                Ok(invites) => invites,
                Err(e) => {
                    results.push(ImportResult {
                        source: name.clone(),
                        title: String::new(),
                        date: String::new(),
                        outcome: "error".into(),
                        message: format!("{e:#}"),
                        when: String::new(),
                        previous_when: String::new(),
                        ask: false,
                    });
                    continue;
                }
            };
            for invite in invites {
                let when = |date: &str, time: &str| format!("{date} {time}").trim().to_string();
                let previous_when = meetings::find(&doc.meetings, &invite)
                    .map(|i| when(&doc.meetings[i].date, &doc.meetings[i].time))
                    .unwrap_or_default();
                let mut ask = false;
                if dry_run {
                    let mut schedule = doc.meetings.clone();
                    let only_schedule = meetings::import(
                        &mut schedule,
                        &dir,
                        &invite,
                        meetings::Update::Schedule,
                        false,
                    );
                    let mut all = doc.meetings.clone();
                    let everything =
                        meetings::import(&mut all, &dir, &invite, meetings::Update::All, false);
                    ask = matches!(everything, Ok(meetings::Outcome::Updated))
                        && (all != schedule
                            || !matches!(only_schedule, Ok(meetings::Outcome::Updated)));
                }
                let result = meetings::import(&mut doc.meetings, &dir, &invite, update, !dry_run);
                let (outcome, message) = match result {
                    Ok(outcome) => (outcome.as_str().to_string(), String::new()),
                    Err(e) => ("error".to_string(), format!("{e:#}")),
                };
                if outcome != "error" && outcome != "older" {
                    collect_participants(&invite, me, &mut participants);
                }
                results.push(ImportResult {
                    source: name.clone(),
                    title: invite.title.clone(),
                    date: invite.date.clone(),
                    outcome,
                    message,
                    when: when(&invite.date, &invite.time),
                    previous_when,
                    ask,
                });
            }
        }
        if dry_run {
            return Ok((self.load(id)?, results));
        }
        for p in participants {
            // Matched by email, else by name if one of the emails is unknown.
            let by_email = doc
                .people
                .iter()
                .any(|x| !p.email.is_empty() && x.email.eq_ignore_ascii_case(&p.email));
            let by_name = doc.people.iter_mut().find(|x| {
                !p.name.is_empty()
                    && x.name.eq_ignore_ascii_case(&p.name)
                    && (p.email.is_empty() || x.email.is_empty())
            });
            if let Some(x) = by_name.filter(|_| !by_email) {
                if x.email.is_empty() && !p.email.is_empty() {
                    x.email = p.email;
                }
            } else if !by_email {
                doc.people.push(Person {
                    name: p.name,
                    email: p.email,
                    ..Default::default()
                });
            }
        }
        let text = doc.render()?;
        if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            write_atomic(&file, text.as_bytes())?;
        }
        Ok((self.load(id)?, results))
    }

    /// Attaches files to the meeting with `key` (stored in the project's
    /// attachments folder).
    pub fn attach_files(
        &self,
        id: &str,
        key: &str,
        files: &[(String, Vec<u8>)],
    ) -> Result<Project> {
        let project = self.load(id)?;
        if project.archived {
            return Err(invalid("archived projects are read-only"));
        }
        let dir = self.dir_of(id);
        let file = dir.join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(&std::fs::read_to_string(&file)?)?;
        let index = doc
            .meetings
            .iter()
            .position(|m| m.key() == key)
            .ok_or_else(|| StoreError::NotFound("the meeting was not found".into()))?;
        let mut meeting = doc.meetings[index].clone();
        for (name, content) in files {
            meetings::add_file(
                &doc.meetings,
                Some(index),
                &mut meeting,
                &dir,
                name,
                content,
                true,
            )?;
        }
        doc.meetings[index] = meeting;
        write_atomic(&file, doc.render()?.as_bytes())?;
        self.load(id)
    }

    /// The folder of a project (e.g. for its summaries).
    pub fn project_dir(&self, id: &str) -> Result<PathBuf> {
        validate_rel(id, "project id")?;
        let dir = self.dir_of(id);
        if !dir.join(PROJECT_FILE).is_file() {
            return Err(StoreError::NotFound(format!("project {id} not found")).into());
        }
        Ok(dir)
    }

    /// The path of a file attached to a meeting.
    pub fn meeting_attachment(&self, id: &str, name: &str) -> Result<PathBuf> {
        validate_rel(id, "project id")?;
        if !self.dir_of(id).join(PROJECT_FILE).is_file() {
            return Err(StoreError::NotFound(format!("project {id} not found")).into());
        }
        meetings::attachment_path(&self.dir_of(id), name)
    }

    /// Moves an active project to another group (`""`: no group).
    pub fn move_to_group(&self, id: &str, group: &str) -> Result<Project> {
        let group = group.trim().trim_matches('/');
        let current = self.load(id)?;
        if current.archived {
            return Err(invalid(
                "archived projects cannot be moved; unarchive them first",
            ));
        }
        if group == current.group {
            return Ok(current);
        }
        if !group.is_empty() {
            validate_rel(group, "group")?;
            if self.is_archived_id(group) {
                return Err(invalid("use archive to move a project into the archive"));
            }
        }
        let name = id.rsplit('/').next().unwrap_or(id).to_string();
        let new_id = join_rel(group, &name);
        self.move_dir(id, &new_id)?;
        // Don't leave the old group behind when the project was its last content.
        self.prune_empty_groups(&current.group, group);
        self.load(&new_id)
    }

    /// Deletes an archived project: its folder (with everything in it) is
    /// moved by `trash` (to the system trash), which returns where it went.
    pub fn delete_project(
        &self,
        id: &str,
        trash: impl FnOnce(&Path) -> Result<PathBuf>,
    ) -> Result<PathBuf> {
        let project = self.load(id)?;
        if !project.archived {
            return Err(invalid(
                "only archived projects can be deleted; archive it first",
            ));
        }
        let moved = trash(&self.dir_of(id))?;
        // Don't leave empty groups behind in the archive.
        let parent = id.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        self.prune_empty_groups(parent, "");
        Ok(moved)
    }

    /// Moves a project into the archive folder, keeping its group path.
    pub fn archive(&self, id: &str) -> Result<Project> {
        let project = self.load(id)?;
        if project.archived {
            return Err(StoreError::Conflict(format!("{id} is already archived")).into());
        }
        let new_id = join_rel(&self.archive_folder, id);
        self.move_dir(id, &new_id)?;
        self.load(&new_id)
    }

    /// Moves an archived project back to its original group.
    pub fn unarchive(&self, id: &str) -> Result<Project> {
        let project = self.load(id)?;
        if !project.archived {
            return Err(StoreError::Conflict(format!("{id} is not archived")).into());
        }
        let new_id = id
            .strip_prefix(&format!("{}/", self.archive_folder))
            .unwrap_or(id)
            .to_string();
        self.move_dir(id, &new_id)?;
        self.load(&new_id)
    }

    /// Fills empty link titles and authors from fetched metadata (`lookup` by
    /// URL and kind) and writes the project if anything changed. Values that
    /// are set (e.g. by the user) are never overwritten.
    pub fn fill_link_metadata(&self, id: &str, lookup: &LinkLookup<'_>) -> Result<bool> {
        validate_rel(id, "project id")?;
        let file = self.dir_of(id).join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(
            &std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?,
        )?;
        let mut changed = false;
        for link in &mut doc.links {
            let kind = if link.kind.is_empty() {
                detect_link_kind(&link.url).to_string()
            } else {
                link.kind.clone()
            };
            if let Some(meta) = lookup(&link.url, &kind) {
                changed |= fill(&mut link.title, &mut link.authors, &meta);
            }
        }
        if changed {
            write_atomic(&file, doc.render()?.as_bytes())?;
        }
        Ok(changed)
    }

    /// Updates the dates taken from JIRA issues (see [`crate::dates::sync_jira`])
    /// and writes the project if anything changed.
    pub fn sync_jira_dates(
        &self,
        id: &str,
        wanted: &[crate::jira::ProjectDate],
        forget: &dyn Fn(&str) -> bool,
    ) -> Result<bool> {
        validate_rel(id, "project id")?;
        let file = self.dir_of(id).join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(
            &std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?,
        )?;
        let changed = crate::dates::sync_jira(&mut doc.dates, wanted, forget);
        if changed {
            write_atomic(&file, doc.render()?.as_bytes())?;
        }
        Ok(changed)
    }

    /// Appends todos (e.g. from Slack or JIRA) to the link with `url`,
    /// skipping those whose Slack id is already there, and JIRA todos whose
    /// text the link already has for the issue. Also sets the created date of the
    /// link's Slack todos to the date of their message (earlier versions used
    /// the date they were added). Returns how many todos were added.
    pub fn add_link_todos(&self, id: &str, url: &str, todos: &[Todo]) -> Result<usize> {
        validate_rel(id, "project id")?;
        let file = self.dir_of(id).join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(
            &std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?,
        )?;
        let Some(link) = doc.links.iter_mut().find(|l| l.url == url) else {
            return Ok(0);
        };
        let attr = |t: &Todo, key: &str| {
            t.extra
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let slack_id = |t: &Todo| attr(t, "slack");
        let mut added = 0;
        for todo in todos {
            let id = slack_id(todo);
            if id.is_some() && link.todos.iter().any(|t| slack_id(t) == id) {
                continue;
            }
            let issue = attr(todo, "jira");
            if issue.is_some()
                && link
                    .todos
                    .iter()
                    .any(|t| !t.done && t.text == todo.text && attr(t, "jira") == issue)
            {
                continue;
            }
            link.todos.push(todo.clone());
            added += 1;
        }
        let mut dated = false;
        for todo in &mut link.todos {
            if let Some(date) = slack_id(todo).and_then(|ts| slack_date(&ts))
                && todo.created != date
            {
                todo.created = date;
                dated = true;
            }
        }
        if added > 0 || dated {
            write_atomic(&file, doc.render()?.as_bytes())?;
        }
        Ok(added)
    }

    /// Changes a single todo. `todo` is the todo as the UI knows it and
    /// `index` its position in the list of its owner. Fails with a conflict
    /// if the file does not have this todo (anymore), or has several like it
    /// and none at `index`.
    pub fn update_todo(
        &self,
        id: &str,
        owner: &TodoOwner,
        index: usize,
        todo: &TodoDto,
        change: &TodoChange,
    ) -> Result<Project> {
        if self.load(id)?.archived {
            return Err(invalid("archived projects are read-only"));
        }
        let file = self.dir_of(id).join(PROJECT_FILE);
        let mut doc = ProjectDoc::parse(&std::fs::read_to_string(&file)?)?;
        let list = match (&owner.link, &owner.meeting) {
            (Some(url), _) => doc
                .links
                .iter_mut()
                .find(|l| l.url == *url)
                .map(|l| &mut l.todos),
            (None, Some(key)) => doc
                .meetings
                .iter_mut()
                .find(|m| m.key() == *key)
                .map(|m| &mut m.todos),
            (None, None) => Some(&mut doc.todos),
        };
        let same = |t: &Todo| {
            // `via` may be known from the Slack state only.
            let stored = todo_dto(t.clone());
            TodoDto {
                via: todo.via.clone(),
                ..stored
            } == *todo
        };
        let found = list.and_then(|list| {
            let at = if list.get(index).is_some_and(same) {
                index
            } else {
                let mut matches = (0..list.len()).filter(|i| same(&list[*i]));
                matches.next().filter(|_| matches.next().is_none())?
            };
            Some((list, at))
        });
        let Some((list, at)) = found else {
            return Err(StoreError::Conflict(format!(
                "the todo {:?} was changed or removed in the meantime",
                todo.text
            ))
            .into());
        };
        if change.delete {
            list.remove(at);
        } else {
            let target = &mut list[at];
            if let Some(text) = &change.text {
                target.text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if target.text.is_empty() {
                    return Err(invalid("a todo needs a text"));
                }
            }
            if let Some(due) = &change.due {
                target.due = due.trim().into();
            }
            if let Some(done) = change.done {
                target.done = done;
                target.completed = match (done, change.completed.trim()) {
                    (false, _) => String::new(),
                    (true, "") => today(),
                    (true, date) => date.into(),
                };
            }
            for date in [&change.due, &change.done.map(|_| target.completed.clone())]
                .into_iter()
                .flatten()
            {
                if !date.trim().is_empty() && !is_valid_date(date.trim()) {
                    return Err(invalid(format!("{date:?} is not a date (YYYY-MM-DD)")));
                }
            }
        }
        write_atomic(&file, doc.render()?.as_bytes())?;
        self.load(id)
    }

    /// Creates an (empty) group folder.
    pub fn create_group(&self, group: &str) -> Result<()> {
        let group = group.trim().trim_matches('/');
        validate_rel(group, "group")?;
        if self.is_archived_id(group) {
            return Err(invalid("groups cannot be created in the archive folder"));
        }
        self.ensure_not_in_project(group)?;
        let path = self.dir_of(group);
        std::fs::create_dir_all(&path).with_context(|| format!("creating {}", path.display()))
    }

    /// Renames (moves) an active group, including all its projects and
    /// subgroups. Archived projects of the group follow, so unarchiving
    /// restores them into the renamed group.
    pub fn rename_group(&self, from: &str, to: &str) -> Result<()> {
        let from = from.trim().trim_matches('/');
        let to = to.trim().trim_matches('/');
        self.check_active_group(from)?;
        validate_rel(to, "group")?;
        if from == to {
            return Ok(());
        }
        if self.is_archived_id(to) {
            return Err(invalid("groups cannot be moved into the archive folder"));
        }
        if to.starts_with(&format!("{from}/")) {
            return Err(invalid(format!("{from} cannot be moved into itself")));
        }
        if self.dir_of(to).exists() {
            return Err(StoreError::Conflict(format!("{to} already exists")).into());
        }
        self.ensure_not_in_project(to)?;
        let archived_from = join_rel(&self.archive_folder, from);
        let archived_to = join_rel(&self.archive_folder, to);
        let move_archive = self.dir_of(&archived_from).is_dir();
        if move_archive && self.dir_of(&archived_to).exists() {
            return Err(StoreError::Conflict(format!("{archived_to} already exists")).into());
        }
        self.move_dir(from, to)?;
        if move_archive {
            self.move_dir(&archived_from, &archived_to)?;
            self.prune_empty_groups(&archived_from, &archived_to);
        }
        Ok(())
    }

    /// Deletes an active group that contains no files (only empty subgroups).
    pub fn delete_group(&self, group: &str) -> Result<()> {
        let group = group.trim().trim_matches('/');
        self.check_active_group(group)?;
        let dir = self.dir_of(group);
        if !is_empty_tree(&dir)? {
            return Err(StoreError::Conflict(format!("group {group} is not empty")).into());
        }
        std::fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))
    }

    /// Fails unless `group` is an existing, active group folder.
    fn check_active_group(&self, group: &str) -> Result<()> {
        validate_rel(group, "group")?;
        if self.is_archived_id(group) {
            return Err(invalid("the archive folder is not a group"));
        }
        self.ensure_not_in_project(group)?;
        if !self.dir_of(group).is_dir() {
            return Err(StoreError::NotFound(format!("group {group} not found")).into());
        }
        Ok(())
    }

    /// Removes `group` and its ancestors as long as they are empty (no
    /// subgroups either), stopping at the root and at ancestors of `keep`.
    /// Best effort: errors are ignored.
    fn prune_empty_groups(&self, group: &str, keep: &str) {
        let mut group = group.to_string();
        while !group.is_empty() && group != self.archive_folder {
            if keep == group || keep.starts_with(&format!("{group}/")) {
                break;
            }
            let dir = self.dir_of(&group);
            if !matches!(is_empty_dir(&dir), Ok(true)) || std::fs::remove_dir_all(&dir).is_err() {
                break;
            }
            group = group
                .rsplit_once('/')
                .map(|(p, _)| p.to_string())
                .unwrap_or_default();
        }
    }

    /// Fails if `group` or any of its ancestors is a project folder.
    fn ensure_not_in_project(&self, group: &str) -> Result<()> {
        let mut path = self.root.clone();
        for segment in group.split('/') {
            path.push(segment);
            if path.join(PROJECT_FILE).exists() {
                return Err(invalid(format!("{group} is inside a project, not a group")));
            }
        }
        Ok(())
    }

    fn move_dir(&self, from: &str, to: &str) -> Result<()> {
        let src = self.dir_of(from);
        let dst = self.dir_of(to);
        if dst.exists() {
            return Err(StoreError::Conflict(format!("{to} already exists")).into());
        }
        if let Some((parent, _)) = to.rsplit_once('/') {
            self.ensure_not_in_project(parent)?;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::rename(&src, &dst)
            .with_context(|| format!("moving {} to {}", src.display(), dst.display()))
    }
}

/// A stored meeting for the web UI.
fn meeting_dto(m: crate::meetings::Meeting) -> MeetingDto {
    let participant = |p: Participant| ParticipantDto {
        name: p.name,
        email: p.email,
    };
    MeetingDto {
        key: m.key(),
        organizer: m.organizer().map(participant),
        participants: m.participants().into_iter().map(participant).collect(),
        title: m.title,
        date: m.date,
        time: m.time,
        end: m.end,
        location: m.location,
        online: m.online,
        status: m.status,
        description: m.description,
        attachments: m
            .attachments
            .into_iter()
            .map(|a| AttachmentDto {
                name: a.name,
                url: a.url,
            })
            .collect(),
        todos: m.todos.into_iter().map(todo_dto).collect(),
    }
}

/// Normalizes and checks a meeting from the UI.
fn clean_meeting(m: &mut MeetingInput) -> Result<()> {
    let line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    m.title = line(&m.title);
    if m.title.is_empty() {
        return Err(invalid("a meeting needs a title"));
    }
    m.date = m.date.trim().into();
    if !is_valid_date(&m.date) {
        return Err(invalid(format!(
            "meeting {:?} needs a valid date (YYYY-MM-DD)",
            m.title
        )));
    }
    let is_time = |t: &str| {
        let b = t.as_bytes();
        b.len() == 5
            && b[2] == b':'
            && t[..2].parse::<u8>().is_ok_and(|h| h < 24)
            && t[3..].parse::<u8>().is_ok_and(|m| m < 60)
    };
    m.time = m.time.trim().into();
    m.end = line(&m.end);
    if !m.time.is_empty() && !is_time(&m.time) {
        return Err(invalid(format!(
            "meeting {:?}: invalid time {:?} (HH:MM)",
            m.title, m.time
        )));
    }
    // `HH:MM`, or `YYYY-MM-DD [HH:MM]` on another day.
    let end_ok = m.end.is_empty()
        || is_time(&m.end)
        || match m.end.split_once(' ') {
            Some((d, t)) => is_valid_date(d) && is_time(t),
            None => is_valid_date(&m.end),
        };
    if !end_ok {
        return Err(invalid(format!(
            "meeting {:?}: invalid end {:?}",
            m.title, m.end
        )));
    }
    m.location = line(&m.location);
    m.online = m.online.trim().into();
    if !m.online.is_empty()
        && !(m.online.starts_with("https://") || m.online.starts_with("http://"))
    {
        return Err(invalid(format!(
            "meeting {:?}: the online link must start with https://",
            m.title
        )));
    }
    m.status = match m.status.trim() {
        "" => String::new(),
        "cancelled" => "cancelled".into(),
        s => return Err(invalid(format!("unknown meeting status {s:?}"))),
    };
    for p in m.participants.iter_mut().chain(m.organizer.as_mut()) {
        p.name = line(&p.name).replace(['<', '>'], "");
        p.email = p.email.trim().replace(['<', '>', ' '], "");
    }
    m.participants
        .retain(|p| !p.name.is_empty() || !p.email.is_empty());
    if m.organizer
        .as_ref()
        .is_some_and(|o| o.name.is_empty() && o.email.is_empty())
    {
        m.organizer = None;
    }
    m.description = m.description.trim().replace("\r\n", "\n");
    m.attachments
        .retain(|a| !a.name.trim().is_empty() || !a.url.trim().is_empty());
    for a in &mut m.attachments {
        a.name = line(&a.name);
        a.url = a.url.trim().into();
        if a.url.is_empty() {
            meetings::check_name(&a.name)?;
        } else if !(a.url.starts_with("https://") || a.url.starts_with("http://")) {
            return Err(invalid(format!(
                "attachment {:?} must start with https://",
                a.url
            )));
        } else if a.name.is_empty() {
            a.name = a.url.clone();
        }
    }
    clean_todos(&mut m.todos)
}

/// Applies meetings from the UI, keeping calendar ids and unknown
/// properties of existing meetings (matched by key).
fn apply_meetings(doc: &mut ProjectDoc, inputs: &[MeetingInput]) {
    let old = std::mem::take(&mut doc.meetings);
    let render = |p: &ParticipantDto| {
        Participant {
            name: p.name.clone(),
            email: p.email.clone(),
        }
        .render()
    };
    doc.meetings = inputs
        .iter()
        .map(|m| {
            let previous = old.iter().find(|o| !m.key.is_empty() && o.key() == m.key);
            let mut meeting = previous.cloned().unwrap_or_default();
            if meeting.uid.is_empty() {
                meeting.uid = meetings::new_uid();
            }
            meeting.title = m.title.clone();
            meeting.date = m.date.clone();
            meeting.time = m.time.clone();
            meeting.end = m.end.clone();
            meeting.location = m.location.clone();
            meeting.online = m.online.clone();
            meeting.status = m.status.clone();
            meeting.organizer = m.organizer.as_ref().map(render).unwrap_or_default();
            meeting.participants = m.participants.iter().map(render).collect();
            meeting.description = m.description.clone();
            meeting.attachments = m
                .attachments
                .iter()
                .map(|a| crate::meetings::Attachment {
                    name: a.name.clone(),
                    url: a.url.clone(),
                })
                .collect();
            meeting.todos = merge_todos(
                &m.todos,
                previous.map(|o| o.todos.as_slice()).unwrap_or(&[]),
            );
            meeting
        })
        .collect();
    meetings::sort(&mut doc.meetings);
}

/// Adds the people of an invitation that are not `me` (and not known yet).
fn collect_participants(invite: &Invite, me: &[String], out: &mut Vec<Participant>) {
    for p in invite.organizer.iter().chain(&invite.participants) {
        let is_me =
            !p.email.is_empty() && me.iter().any(|m| m.trim().eq_ignore_ascii_case(&p.email));
        if !is_me && (!p.name.is_empty() || !p.email.is_empty()) && !out.iter().any(|x| x.same(p)) {
            out.push(p.clone());
        }
    }
}

fn clean_input(mut input: ProjectInput) -> Result<ProjectInput> {
    input.title = input.title.trim().to_string();
    if input.title.is_empty() {
        return Err(invalid("title must not be empty"));
    }
    input.group = input.group.trim().trim_matches('/').to_string();
    input.status = match input.status.trim() {
        "" => "active".into(),
        s if STATUSES.contains(&s) => s.into(),
        s => return Err(invalid(format!("unknown status {s:?}"))),
    };
    input.tags = normalize_tags(&input.tags);
    if input.tags.iter().any(|t| t.contains(char::is_whitespace)) {
        return Err(invalid("tags must not contain whitespace"));
    }
    input
        .people
        .retain(|p| !p.name.trim().is_empty() || !p.email.trim().is_empty());
    for person in &mut input.people {
        person.name = person.name.trim().into();
        person.email = person.email.trim().into();
        person.role = person.role.trim().into();
    }
    input.links.retain(|l| !l.url.trim().is_empty());
    for link in &mut input.links {
        link.url = link.url.trim().into();
        link.title = link.title.trim().into();
        if !(link.url.starts_with("https://")
            || link.url.starts_with("http://")
            || link.url.starts_with("obsidian://"))
        {
            return Err(invalid(format!(
                "link {:?} must start with http(s):// or obsidian://",
                link.url
            )));
        }
        link.kind = match link.kind.trim() {
            "" | "auto" => detect_link_kind(&link.url).into(),
            k => k.into(),
        };
        link.description = link.description.trim().replace("\r\n", "\n");
        link.authors = crate::links::split_names(&link.authors.join(","));
        clean_todos(&mut link.todos)?;
    }
    clean_todos(&mut input.todos)?;
    for meeting in input.meetings.iter_mut().flatten() {
        clean_meeting(meeting)?;
    }
    input
        .dates
        .retain(|d| !d.label.trim().is_empty() || !d.date.trim().is_empty());
    for date in &mut input.dates {
        date.label = date.label.trim().into();
        date.date = date.date.trim().into();
        if date.label.is_empty() {
            return Err(invalid(format!("date {} needs a label", date.date)));
        }
        if !is_valid_date(&date.date) {
            return Err(invalid(format!(
                "{:?} needs a valid date (YYYY-MM-DD)",
                date.label
            )));
        }
    }
    // Dates are chronological (stable for equal dates), so the file reads like
    // a timeline. People and todos keep the user's order (drag and drop in
    // the UI); links are grouped by kind, keeping the user's order within one.
    input.dates.sort_by(|a, b| a.date.cmp(&b.date));
    input.links.sort_by_key(|l| kind_rank(&l.kind));
    input.description = input.description.trim().replace("\r\n", "\n");
    // A heading would start a new section of the file.
    if !crate::markdown::split_sections(&input.description)
        .1
        .is_empty()
    {
        return Err(invalid("the description cannot contain headings"));
    }
    Ok(input)
}

/// Applies UI input to a document, keeping unknown properties of existing
/// people and links (matched by email/name and URL).
fn apply_input(doc: &mut ProjectDoc, input: &ProjectInput) {
    let old_links = std::mem::take(&mut doc.links);
    doc.front.title = input.title.clone();
    doc.front.status = input.status.clone();
    doc.front.tags = input.tags.clone();
    let old_people = std::mem::take(&mut doc.people);
    doc.people = input
        .people
        .iter()
        .map(|p| {
            // Keep unknown properties and notes (matched by email, then name).
            let previous = old_people.iter().find(|o| {
                (!p.email.is_empty() && o.email.eq_ignore_ascii_case(&p.email))
                    || (!p.name.is_empty() && o.name == p.name)
            });
            Person {
                name: p.name.clone(),
                email: p.email.clone(),
                role: p.role.clone(),
                extra: previous.map(|o| o.extra.clone()).unwrap_or_default(),
                notes: previous.map(|o| o.notes.clone()).unwrap_or_default(),
            }
        })
        .collect();
    doc.todos = merge_todos(&input.todos, &doc.todos);
    doc.links = input
        .links
        .iter()
        .map(|l| {
            let old_link = old_links.iter().find(|o| o.url == l.url);
            Link {
                title: l.title.clone(),
                url: l.url.clone(),
                kind: l.kind.clone(),
                authors: l.authors.clone(),
                monitor: l.monitor,
                description: l.description.clone(),
                todos: merge_todos(
                    &l.todos,
                    old_link.map(|o| o.todos.as_slice()).unwrap_or(&[]),
                ),
                extra: old_link.map(|o| o.extra.clone()).unwrap_or_default(),
            }
        })
        .collect();
    let old_dates = std::mem::take(&mut doc.dates);
    doc.dates = input
        .dates
        .iter()
        .map(|d| {
            // Keep other columns (matched by JIRA issue, else by label).
            let previous = old_dates
                .iter()
                .find(|o| !d.jira.is_empty() && o.jira() == d.jira)
                .or_else(|| old_dates.iter().find(|o| o.label == d.label));
            let mut entry = crate::dates::DateEntry {
                label: d.label.clone(),
                date: d.date.clone(),
                extra: previous.map(|o| o.extra.clone()).unwrap_or_default(),
            };
            if !d.jira.is_empty() {
                entry.set_jira(&d.jira);
            }
            entry
        })
        .collect();
    doc.description = input.description.clone();
    if let Some(meetings) = &input.meetings {
        apply_meetings(doc, meetings);
    }
}

/// True if `dir` has no entries (macOS `.DS_Store` files don't count).
fn is_empty_dir(dir: &Path) -> Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !(entry.file_type()?.is_file() && entry.file_name() == ".DS_Store") {
            return Ok(false);
        }
    }
    Ok(true)
}

/// True if `dir` contains nothing but (recursively) empty directories.
/// macOS `.DS_Store` files don't count as content.
fn is_empty_tree(dir: &Path) -> Result<bool> {
    fn walk(dir: &Path, depth: usize) -> Result<bool> {
        if depth > MAX_DEPTH {
            return Ok(false);
        }
        for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                if !walk(&entry.path(), depth + 1)? {
                    return Ok(false);
                }
            } else if !(file_type.is_file() && entry.file_name() == ".DS_Store") {
                return Ok(false);
            }
        }
        Ok(true)
    }
    walk(dir, 0)
}

/// Fetched metadata of a link (e.g. from JIRA or the wiki).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkMeta {
    pub title: String,
    pub authors: Vec<String>,
    /// Titles that were generated earlier and may be replaced by `title`
    /// (e.g. "Direct message" for a Slack DM whose members were unknown).
    pub replaceable_titles: Vec<String>,
}

/// Looks up fetched metadata by link URL and kind.
pub type LinkLookup<'a> = dyn Fn(&str, &str) -> Option<LinkMeta> + 'a;

/// Fills an empty title / empty authors; returns true if anything changed.
fn fill(title: &mut String, authors: &mut Vec<String>, meta: &LinkMeta) -> bool {
    let mut changed = false;
    let generated = meta.replaceable_titles.iter().any(|t| t == title.trim());
    if (title.trim().is_empty() || generated)
        && !meta.title.trim().is_empty()
        && title.trim() != meta.title.trim()
    {
        *title = meta.title.trim().to_string();
        changed = true;
    }
    if authors.is_empty() && !meta.authors.is_empty() {
        *authors = meta.authors.clone();
        changed = true;
    }
    changed
}

/// Like [`Store::fill_link_metadata`], for links coming from the UI before
/// they are saved.
pub fn fill_input_links(links: &mut [LinkDto], lookup: &LinkLookup<'_>) {
    for link in links {
        let kind = match link.kind.trim() {
            "" | "auto" => detect_link_kind(&link.url).to_string(),
            k => k.to_string(),
        };
        if let Some(meta) = lookup(link.url.trim(), &kind) {
            fill(&mut link.title, &mut link.authors, &meta);
        }
    }
}

/// Normalizes todos from the UI: drops empty ones, fills in the created and
/// completed dates, and validates dates. The order is kept.
fn clean_todos(todos: &mut Vec<TodoDto>) -> Result<()> {
    todos.retain(|t| !t.text.trim().is_empty());
    for todo in todos.iter_mut() {
        todo.text = todo.text.split_whitespace().collect::<Vec<_>>().join(" ");
        todo.due = todo.due.trim().into();
        todo.created = todo.created.trim().into();
        todo.completed = todo.completed.trim().into();
        if todo.created.is_empty() {
            todo.created = today();
        }
        if !todo.done {
            todo.completed.clear();
        } else if todo.completed.is_empty() {
            todo.completed = today();
        }
        for (what, date) in [
            ("due", &todo.due),
            ("created", &todo.created),
            ("completed", &todo.completed),
        ] {
            if !date.is_empty() && !is_valid_date(date) {
                return Err(invalid(format!(
                    "todo {:?} needs a valid {what} date (YYYY-MM-DD)",
                    todo.text
                )));
            }
        }
    }
    Ok(())
}

fn todo_dto(t: Todo) -> TodoDto {
    let slack = t
        .extra
        .iter()
        .find(|(k, _)| k == "slack")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let via = t
        .extra
        .iter()
        .find(|(k, _)| k == "via")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    TodoDto {
        text: t.text,
        done: t.done,
        due: t.due,
        created: t.created,
        completed: t.completed,
        slack,
        via,
    }
}

/// Builds stored todos from UI todos, keeping unknown attributes and notes of
/// the todos they came from.
fn merge_todos(new: &[TodoDto], old: &[Todo]) -> Vec<Todo> {
    new.iter()
        .map(|t| {
            let previous = matching_todo(old, new, t);
            Todo {
                text: t.text.clone(),
                done: t.done,
                due: t.due.clone(),
                created: t.created.clone(),
                completed: t.completed.clone(),
                extra: {
                    // The Slack id is part of the DTO; other attributes are kept.
                    let mut extra: Vec<(String, String)> = previous
                        .map(|o| o.extra.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(k, _)| k != "slack")
                        .collect();
                    if !t.slack.is_empty() {
                        extra.push(("slack".into(), t.slack.clone()));
                    }
                    extra
                },
                notes: previous.map(|o| o.notes.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

/// The stored todo an edited todo came from, to keep its unknown attributes
/// and notes: same text, else the only old todo with the same created date
/// whose text is gone (the text was edited).
fn matching_todo<'a>(old: &'a [Todo], new: &[TodoDto], todo: &TodoDto) -> Option<&'a Todo> {
    if let Some(same) = old.iter().find(|o| o.text == todo.text) {
        return Some(same);
    }
    let mut edited = old
        .iter()
        .filter(|o| o.created == todo.created && !new.iter().any(|n| n.text == o.text));
    match (edited.next(), edited.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    }
}

/// Today's date (UTC) as `YYYY-MM-DD`. The web UI normally sends local dates;
/// this is only the fallback.
pub fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil_date((secs / 86_400) as i64)
}

/// Converts days since 1970-01-01 to `YYYY-MM-DD` (Howard Hinnant's algorithm).
/// The date (UTC, `YYYY-MM-DD`) of a Slack message id (`1700000123.000200`).
pub fn slack_date(ts: &str) -> Option<String> {
    let secs: i64 = ts.split('.').next()?.parse().ok()?;
    (secs > 0).then(|| civil_date(secs.div_euclid(86_400)))
}

fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn join_rel(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_string()
    } else {
        format!("{base}/{name}")
    }
}

/// Rejects paths that could escape the root or point to hidden folders.
fn validate_rel(rel: &str, what: &str) -> Result<()> {
    if rel.is_empty() {
        return Err(invalid(format!("{what} must not be empty")));
    }
    for segment in rel.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.starts_with('.')
            || segment.contains(['\\', '\0'])
            || segment.trim() != segment
        {
            return Err(invalid(format!("invalid {what} {rel:?}")));
        }
    }
    Ok(())
}

/// Turns a title into a directory name that works on all platforms and in Obsidian.
pub fn dir_name_for(title: &str) -> Result<String> {
    let replaced: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let name = replaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(['.', ' '])
        .to_string();
    if name.is_empty() {
        return Err(invalid("title does not contain any usable characters"));
    }
    Ok(name)
}

/// Minimal glob matcher supporting `*` (any run, also across `/`) and `?`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> Store {
        Store::new(
            dir.to_path_buf(),
            vec!["templates".into(), "Customer/Old*".into()],
            "_Archive".into(),
        )
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn input(title: &str, group: &str) -> ProjectInput {
        ProjectInput {
            title: title.into(),
            group: group.into(),
            ..Default::default()
        }
    }

    #[test]
    fn scan_finds_projects_groups_and_skips_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "Platform/Auth/project.md",
            "---\ntitle: Auth\ntags: [sec]\n---\n",
        );
        write(
            root,
            "Platform/Auth/meetings/project.md",
            "nested projects are not scanned",
        );
        write(
            root,
            "Customer/ACME/project.md",
            "---\nlinks:\n  - url: https://acme.atlassian.net/browse/A-1\n---\n# ACME\n",
        );
        write(root, "Customer/OldStuff/X/project.md", "# ignored\n");
        write(root, "templates/T/project.md", "# ignored\n");
        write(root, ".obsidian/P/project.md", "# hidden\n");
        write(root, "_Archive/Platform/Legacy/project.md", "# Legacy\n");
        write(root, "Broken/project.md", "---\ntitle: [\n---\n");
        std::fs::create_dir_all(root.join("Empty Group")).unwrap();

        let scan = store(root).scan().unwrap();
        let ids: Vec<_> = scan.projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["_Archive/Platform/Legacy", "Customer/ACME", "Platform/Auth"]
        );
        assert_eq!(scan.groups, vec!["Customer", "Empty Group", "Platform"]);
        assert_eq!(scan.issues.len(), 1);
        assert_eq!(scan.issues[0].path, "Broken");

        let legacy = &scan.projects[0];
        assert!(legacy.archived);
        assert_eq!(legacy.group, "Platform");
        assert_eq!(scan.projects[1].title, "ACME");
        assert_eq!(scan.projects[1].links[0].kind, "jira");
        assert_eq!(scan.projects[2].tags, vec!["sec"]);
    }

    #[test]
    fn create_update_move_archive_unarchive() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("Auth: Migration?", "Platform");
        new.tags = vec!["#sec".into(), "sec".into()];
        new.links = vec![LinkDto {
            title: String::new(),
            url: "https://acme.slack.com/archives/C1/p1".into(),
            ..Default::default()
        }];
        new.description = "Hello".into();
        let p = s.create(new.clone()).unwrap();
        assert_eq!(p.id, "Platform/Auth- Migration-");
        assert_eq!(p.title, "Auth: Migration?");
        assert_eq!(p.tags, vec!["sec"]);
        assert_eq!(p.links[0].kind, "slack");
        assert_eq!(p.description, "Hello");
        assert!(matches!(
            s.create(new).unwrap_err().downcast_ref::<StoreError>(),
            Some(StoreError::Conflict(_))
        ));

        // Preserve unknown properties across updates.
        let file = dir.path().join("Platform/Auth- Migration-/project.md");
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("kind: slack", "kind: slack\n  monitor: true")
            .replace("---\n\n#", "cssclasses: [wide]\n---\n\n#");
        std::fs::write(&file, text).unwrap();

        let mut upd = input("Auth Migration", "Customer/Big");
        upd.links = p.links.clone();
        let p = s.update(&p.id, upd).unwrap();
        assert_eq!(p.id, "Customer/Big/Auth- Migration-");
        assert_eq!(p.group, "Customer/Big");
        let text =
            std::fs::read_to_string(dir.path().join("Customer/Big/Auth- Migration-/project.md"))
                .unwrap();
        assert!(text.contains("monitor: true"), "{text}");
        assert!(text.contains("cssclasses"), "{text}");
        assert!(text.contains("# Auth Migration"));

        let a = s.archive(&p.id).unwrap();
        assert_eq!(a.id, "_Archive/Customer/Big/Auth- Migration-");
        assert!(a.archived);
        assert_eq!(a.group, "Customer/Big");
        let u = s.unarchive(&a.id).unwrap();
        assert_eq!(u.id, p.id);
        assert!(!u.archived);
    }

    #[test]
    fn rejects_bad_ids_and_groups() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        for id in ["../x", "a/../../x", "/abs", ".hidden", "a//b", ""] {
            assert!(s.load(id).is_err(), "{id}");
        }
        assert!(s.create(input("X", "../outside")).is_err());
        assert!(s.create(input("X", "_Archive")).is_err());
        assert!(s.create(input("   ", "")).is_err());
        assert!(s.create(input("...", "")).is_err());
        assert_eq!(dir_name_for("a/b").unwrap(), "a-b");
        let p = s.create(input("Parent", "")).unwrap();
        assert!(s.create(input("Child", &p.id)).is_err());
        assert!(s.create_group("Parent/Sub").is_err());
        s.create_group("A/B").unwrap();
        assert!(dir.path().join("A/B").is_dir());
    }

    #[test]
    fn moving_last_project_removes_old_group() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let p = s.create(input("X", "Old/Sub")).unwrap();
        s.create_group("Old/Keep").unwrap();
        s.update(&p.id, input("X", "New")).unwrap();
        assert!(!dir.path().join("Old/Sub").exists());
        // Parents with other content stay.
        assert!(dir.path().join("Old/Keep").is_dir());

        let p = s.create(input("Y", "A")).unwrap();
        s.update(&p.id, input("Y", "A/B")).unwrap();
        assert!(dir.path().join("A/B/Y").is_dir());
        s.update("A/B/Y", input("Y", "")).unwrap();
        assert!(!dir.path().join("A").exists());
        assert_eq!(s.scan().unwrap().groups, vec!["New", "Old", "Old/Keep"]);
    }

    #[test]
    fn rename_group_moves_projects_and_archive() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        s.create(input("X", "Old/Sub")).unwrap();
        let y = s.create(input("Y", "Old")).unwrap();
        s.archive(&y.id).unwrap();
        s.create(input("Z", "Other")).unwrap();

        assert!(s.rename_group("Old", "Old/Inner").is_err());
        assert!(s.rename_group("Old", "Other").is_err());
        assert!(s.rename_group("Old", "Other/Z/In").is_err());
        assert!(s.rename_group("Old", "_Archive/Old").is_err());
        assert!(s.rename_group("Missing", "Else").is_err());
        assert!(s.rename_group("Other/Z", "Else").is_err());

        s.rename_group("Old", "Team/New").unwrap();
        let scan = s.scan().unwrap();
        let ids: Vec<_> = scan.projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["_Archive/Team/New/Y", "Other/Z", "Team/New/Sub/X"]
        );
        assert_eq!(
            scan.groups,
            vec!["Other", "Team", "Team/New", "Team/New/Sub"]
        );
        assert!(!dir.path().join("_Archive/Old").exists());
        assert_eq!(s.unarchive("_Archive/Team/New/Y").unwrap().id, "Team/New/Y");
    }

    #[test]
    fn delete_group_only_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        s.create_group("Empty/Child").unwrap();
        std::fs::write(dir.path().join("Empty/.DS_Store"), "").unwrap();
        s.create(input("X", "Full")).unwrap();
        write(dir.path(), "Notes/readme.md", "# notes");

        assert!(matches!(
            s.delete_group("Full")
                .unwrap_err()
                .downcast_ref::<StoreError>(),
            Some(StoreError::Conflict(_))
        ));
        assert!(s.delete_group("Notes").is_err());
        assert!(s.delete_group("Full/X").is_err());
        assert!(s.delete_group("Missing").is_err());
        assert!(s.delete_group("../x").is_err());
        s.delete_group("Empty").unwrap();
        assert!(!dir.path().join("Empty").exists());
        assert!(dir.path().join("Full/X/project.md").is_file());
    }

    #[test]
    fn rejects_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut bad = input("X", "");
        bad.status = "weird".into();
        assert!(s.create(bad).is_err());
        let mut bad = input("X", "");
        bad.links = vec![LinkDto {
            title: "x".into(),
            url: "javascript:alert(1)".into(),
            ..Default::default()
        }];
        assert!(s.create(bad).is_err());
        for (label, date) in [("", "2027-01-01"), ("prod", ""), ("prod", "2027-02-30")] {
            let mut bad = input("X", "");
            bad.dates = vec![DateDto {
                label: label.into(),
                date: date.into(),
                ..Default::default()
            }];
            assert!(s.create(bad).is_err(), "{label} {date}");
        }
    }

    #[test]
    fn link_description_and_todos() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let todo = |text: &str| TodoDto {
            text: text.into(),
            ..Default::default()
        };
        let mut new = input("X", "");
        new.links = vec![LinkDto {
            url: "https://acme.atlassian.net/browse/A-1".into(),
            description: "  The epic \r\n".into(),
            todos: vec![
                TodoDto {
                    due: "2027-01-05".into(),
                    created: "2026-12-20".into(),
                    ..todo("  Ask   about scope ")
                },
                todo(" "),
                TodoDto {
                    done: true,
                    ..todo("Read epic")
                },
            ],
            ..Default::default()
        }];
        let p = s.create(new).unwrap();
        let link = &p.links[0];
        assert_eq!(link.description, "The epic");
        assert_eq!(link.todos.len(), 2);
        assert_eq!(link.todos[0].text, "Ask about scope");
        assert_eq!(link.todos[0].due, "2027-01-05");
        assert_eq!(link.todos[0].created, "2026-12-20");
        assert!(link.todos[0].completed.is_empty());
        assert!(is_valid_date(&link.todos[1].created));
        assert!(is_valid_date(&link.todos[1].completed));

        // Unknown todo attributes and notes survive edits; reopening clears
        // the completion date.
        let file = dir.path().join("X/project.md");
        let text = std::fs::read_to_string(&file).unwrap();
        let done_line = text.lines().find(|l| l.contains("Read epic")).unwrap();
        let text = text.replace(
            done_line,
            &format!(
                "{}, prio: high)\n      A note",
                done_line.trim_end_matches(')')
            ),
        );
        std::fs::write(&file, text).unwrap();
        let mut upd = input("X", "");
        upd.links = p.links.clone();
        upd.links[0].todos[1].done = false;
        upd.links[0].todos[1].text = "Read the epic".into();
        let p = s.update("X", upd).unwrap();
        assert!(p.links[0].todos[1].completed.is_empty());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("- [ ] Read the epic (created: ")
                && text.contains(", prio: high)\n      A note\n"),
            "{text}"
        );

        // Links are grouped by kind (keeping their order within a kind);
        // todos keep their order.
        let mut upd = input("X", "");
        upd.links = vec![
            LinkDto {
                url: "https://example.com/other".into(),
                ..Default::default()
            },
            LinkDto {
                url: "https://wiki.acme.com/x".into(),
                todos: vec![
                    TodoDto {
                        created: "2026-12-21".into(),
                        ..todo("later")
                    },
                    TodoDto {
                        created: "2026-12-01".into(),
                        ..todo("earlier")
                    },
                ],
                ..Default::default()
            },
            p.links[0].clone(),
        ];
        let p = s.update("X", upd).unwrap();
        let kinds: Vec<_> = p.links.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(kinds, vec!["wiki", "jira", "other"]);
        assert_eq!(p.links[0].todos[0].text, "later");

        let mut bad = input("Y", "");
        bad.links = vec![LinkDto {
            url: "https://example.com".into(),
            todos: vec![TodoDto {
                due: "soon".into(),
                ..todo("x")
            }],
            ..Default::default()
        }];
        assert!(s.create(bad).is_err());
    }

    #[test]
    fn other_sections_survive_updates() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        s.create(input("X", "")).unwrap();
        let file = dir.path().join("X/project.md");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}\nOld\n\n## Notes\n* mine\n")).unwrap();
        assert_eq!(s.load("X").unwrap().description, "Old");

        let mut upd = input("X", "");
        upd.description = "New\n```\n# comment\n```".into();
        s.update("X", upd.clone()).unwrap();
        let expected = format!("{text}\nNew\n```\n# comment\n```\n\n## Notes\n* mine\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);

        upd.description = "New\n## Links".into();
        assert!(s.update("X", upd).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    }

    #[test]
    fn project_todos() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let todo = |text: &str, created: &str| TodoDto {
            text: text.into(),
            created: created.into(),
            ..Default::default()
        };
        let mut new = input("X", "");
        new.description = "About X".into();
        new.links = vec![LinkDto {
            url: "https://wiki.acme.com/x".into(),
            ..Default::default()
        }];
        // The order is the user's (not sorted by date).
        new.todos = vec![
            TodoDto {
                due: "2027-01-08".into(),
                ..todo("earlier", "2026-12-01")
            },
            todo(" ", ""),
            todo("later", "2026-12-21"),
        ];
        let p = s.create(new).unwrap();
        let texts: Vec<_> = p.todos.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["earlier", "later"]);
        assert_eq!(p.description, "About X");
        let file = dir.path().join("X/project.md");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.ends_with(
                "About X\n\n## Todos\n\n- [ ] earlier (created: 2026-12-01, due: 2027-01-08)\n- [ ] later (created: 2026-12-21)\n\n## Links\n\n- <https://wiki.acme.com/x>\n  - kind: wiki\n"
            ),
            "{text}"
        );

        // Notes below a todo survive edits made in the UI.
        std::fs::write(
            &file,
            text.replace(
                "(created: 2026-12-21)\n",
                "(created: 2026-12-21)\n  A note\n",
            ),
        )
        .unwrap();
        let mut upd = input("X", "");
        upd.description = p.description.clone();
        upd.links = p.links.clone();
        upd.todos = p.todos.clone();
        upd.todos[1].done = true;
        let p = s.update("X", upd).unwrap();
        assert!(p.todos[1].done && is_valid_date(&p.todos[1].completed));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("- [x] later (created: 2026-12-21, done: "),
            "{text}"
        );
        assert!(text.contains(")\n  A note\n"), "{text}");
    }

    #[test]
    fn update_single_todos() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let text = "---\ntitle: X\nstatus: active\n---\n\n# X\n\n## Notes\n* mine\n\n## Links\n\n- <https://a.example>\n  - kind: other\n  - todos:\n    - [ ] in link (created: 2026-12-01, prio: high)\n      A note\n\n## Todos\n\n- [ ] same\n  first\n- [ ] same\n  second\n- [ ] own (due: 2027-01-08)\n\n## Meetings\n\n- Sync\n  - date: 2026-12-17\n  - uid: u1\n  - todos:\n    - [ ] in meeting (created: 2026-12-17)\n";
        write(dir.path(), "X/project.md", text);
        let file = dir.path().join("X/project.md");
        let read = || std::fs::read_to_string(&file).unwrap();
        let is_conflict = |r: Result<Project>| {
            matches!(
                r.unwrap_err().downcast_ref::<StoreError>(),
                Some(StoreError::Conflict(_))
            )
        };
        let p = s.load("X").unwrap();
        let own = TodoOwner::default();
        let link = TodoOwner {
            link: Some("https://a.example".into()),
            ..Default::default()
        };
        let meeting = TodoOwner {
            meeting: Some(p.meetings[0].key.clone()),
            ..Default::default()
        };
        let done = TodoChange {
            done: Some(true),
            completed: "2026-12-30".into(),
            ..Default::default()
        };
        let delete = TodoChange {
            delete: true,
            ..Default::default()
        };

        // Only the todo itself changes; attributes, notes and other sections stay.
        let in_link = &p.links[0].todos[0];
        s.update_todo("X", &link, 0, in_link, &done).unwrap();
        let expected = text.replace(
            "[ ] in link (created: 2026-12-01, prio: high)",
            "[x] in link (created: 2026-12-01, done: 2026-12-30, prio: high)",
        );
        assert_eq!(read(), expected);
        // The UI's version is outdated now.
        assert!(is_conflict(s.update_todo("X", &link, 0, in_link, &done)));

        let edit = TodoChange {
            text: Some(" new  text ".into()),
            due: Some(String::new()),
            ..Default::default()
        };
        // A wrong position does not matter if the todo is unique.
        s.update_todo("X", &own, 0, &p.todos[2], &edit).unwrap();
        let expected = expected.replace("own (due: 2027-01-08)", "new text");
        assert_eq!(read(), expected);

        // Equal todos are told apart by their position.
        assert!(is_conflict(s.update_todo(
            "X",
            &own,
            2,
            &p.todos[1],
            &delete
        )));
        s.update_todo("X", &own, 1, &p.todos[1], &delete).unwrap();
        let expected = expected.replace("- [ ] same\n  second\n", "");
        assert_eq!(read(), expected);

        let in_meeting = &p.meetings[0].todos[0];
        let bad = TodoChange {
            due: Some("soon".into()),
            ..Default::default()
        };
        assert!(s.update_todo("X", &meeting, 0, in_meeting, &bad).is_err());
        assert_eq!(read(), expected);
        let p = s
            .update_todo("X", &meeting, 0, in_meeting, &delete)
            .unwrap();
        assert!(p.meetings[0].todos.is_empty());

        let archived = s.archive("X").unwrap();
        assert!(
            s.update_todo(&archived.id, &own, 0, &archived.todos[0], &done)
                .is_err()
        );
    }

    #[test]
    fn fills_link_metadata_only_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("X", "");
        new.links = vec![
            LinkDto {
                url: "https://acme.atlassian.net/browse/A-1".into(),
                ..Default::default()
            },
            LinkDto {
                url: "https://acme.atlassian.net/browse/A-2".into(),
                title: "Mine".into(),
                ..Default::default()
            },
            LinkDto {
                url: "https://example.com".into(),
                ..Default::default()
            },
        ];
        s.create(new.clone()).unwrap();
        let lookup = |url: &str, kind: &str| {
            (kind == "jira").then(|| LinkMeta {
                title: format!("Fetched {}", &url[url.len() - 3..]),
                authors: vec!["Rita".into()],
                ..Default::default()
            })
        };
        assert!(s.fill_link_metadata("X", &lookup).unwrap());
        assert!(!s.fill_link_metadata("X", &lookup).unwrap());
        let p = s.load("X").unwrap();
        let titles: Vec<_> = p.links.iter().map(|l| l.title.as_str()).collect();
        assert_eq!(titles, vec!["Fetched A-1", "Mine", ""]);
        assert_eq!(p.links[1].authors, vec!["Rita"]);
        assert!(p.links[2].authors.is_empty());
        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(text.contains("- [Fetched A-1](https://acme.atlassian.net/browse/A-1)\n  - kind: jira\n  - authors: Rita\n"), "{text}");

        let mut links = new.links.clone();
        fill_input_links(&mut links, &lookup);
        assert_eq!(links[0].title, "Fetched A-1");
        assert_eq!(links[1].title, "Mine");
    }

    #[test]
    fn jira_dates() {
        use crate::jira::ProjectDate;
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("X", "");
        new.dates = vec![DateDto {
            label: "testing".into(),
            date: "2027-01-15".into(),
            jira: String::new(),
        }];
        s.create(new).unwrap();
        let wanted = vec![ProjectDate {
            source: "REL-1".into(),
            field: "Release Date".into(),
            label: "Release 1".into(),
            date: "2027-03-01".into(),
        }];
        assert!(s.sync_jira_dates("X", &wanted, &|_| false).unwrap());
        assert!(!s.sync_jira_dates("X", &wanted, &|_| false).unwrap());
        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(
            text.contains("| What | Date | jira |\n| --- | --- | --- |\n| testing | 2027-01-15 | |\n| Release 1 | 2027-03-01 | REL-1 |\n"),
            "{text}"
        );
        // Renaming the date in the UI keeps its JIRA issue.
        let p = s.load("X").unwrap();
        assert_eq!(p.dates[1].jira, "REL-1");
        let mut edit = input("X", "");
        edit.dates = p.dates.clone();
        edit.dates[1].label = "production".into();
        let p = s.update("X", edit).unwrap();
        assert_eq!(
            (p.dates[1].label.as_str(), p.dates[1].jira.as_str()),
            ("production", "REL-1")
        );
        assert!(
            s.sync_jira_dates("X", &[], &|source| source == "REL-1")
                .unwrap()
        );
        assert_eq!(s.load("X").unwrap().dates.len(), 1);
    }

    #[test]
    fn slack_todo_dates() {
        assert_eq!(
            slack_date("1700000000.000100").as_deref(),
            Some("2023-11-14")
        );
        assert_eq!(slack_date("garbage"), None);
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("X", "");
        new.links = vec![LinkDto {
            url: "https://acme.slack.com/archives/C1".into(),
            ..Default::default()
        }];
        s.create(new).unwrap();
        let todo = |ts: &str, created: &str| Todo {
            text: format!("t {ts}"),
            created: created.into(),
            extra: vec![("slack".into(), ts.into())],
            ..Default::default()
        };
        let url = "https://acme.slack.com/archives/C1";
        // Added with a wrong (e.g. "today") date: corrected on the next call.
        assert_eq!(
            s.add_link_todos("X", url, &[todo("1700000000.000100", "2026-12-21")])
                .unwrap(),
            1
        );
        assert_eq!(s.add_link_todos("X", url, &[]).unwrap(), 0);
        let p = s.load("X").unwrap();
        assert_eq!(p.links[0].todos[0].created, "2023-11-14");
    }

    #[test]
    fn jira_status_todos() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let url = "https://acme.atlassian.net/browse/IMPL-7";
        let mut new = input("X", "");
        new.links = vec![LinkDto {
            url: url.into(),
            kind: "jira".into(),
            ..Default::default()
        }];
        s.create(new).unwrap();
        let todo = Todo {
            text: "Finish Code Review".into(),
            created: "2026-12-23".into(),
            extra: vec![("jira".into(), "IMPL-7".into())],
            ..Default::default()
        };
        assert_eq!(
            s.add_link_todos("X", url, std::slice::from_ref(&todo))
                .unwrap(),
            1
        );
        // An open todo with the same text for the issue is not added twice.
        assert_eq!(
            s.add_link_todos("X", url, std::slice::from_ref(&todo))
                .unwrap(),
            0
        );
        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(
            text.contains("- [ ] Finish Code Review (created: 2026-12-23, jira: IMPL-7)"),
            "{text}"
        );
        // The attribute survives edits in the web UI.
        let p = s.load("X").unwrap();
        let mut edit = input("X", "");
        edit.links = p.links.clone();
        edit.links[0].todos[0].done = true;
        s.update("X", edit).unwrap();
        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(text.contains("jira: IMPL-7"), "{text}");
        // Done: a new time in the status gets a new todo.
        assert_eq!(s.add_link_todos("X", url, &[todo]).unwrap(), 1);
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
        assert_eq!(civil_date(20_807), "2026-12-20");
        assert_eq!(civil_date(-1), "1969-12-31");
    }

    #[test]
    fn dates_are_sorted_and_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("X", "");
        new.dates = vec![
            DateDto {
                label: "production".into(),
                date: "2027-03-01".into(),
                ..Default::default()
            },
            DateDto {
                label: " ".into(),
                date: "".into(),
                ..Default::default()
            },
            DateDto {
                label: "testing".into(),
                date: "2027-01-15".into(),
                ..Default::default()
            },
        ];
        let p = s.create(new).unwrap();
        let labels: Vec<_> = p.dates.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, vec!["testing", "production"]);
        assert_eq!(p.dates[0].date, "2027-01-15");
        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(text.contains("\n## Dates\n\n| What | Date |\n| --- | --- |\n| testing | 2027-01-15 |\n| production | 2027-03-01 |\n"), "{text}");
        assert!(!text.contains("dates:"), "{text}");
        // Unquoted YAML dates (as typed in Obsidian) load as well.
        std::fs::write(
            dir.path().join("X/project.md"),
            "---\ntitle: X\ndates:\n  - label: go-live\n    date: 2027-04-01\n---\n",
        )
        .unwrap();
        assert_eq!(s.load("X").unwrap().dates[0].date, "2027-04-01");
    }

    #[test]
    fn meetings_from_dropped_files() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("X", "");
        new.people = vec![PersonDto {
            name: "John Smith".into(),
            email: String::new(),
            role: "architect".into(),
        }];
        s.create(new).unwrap();
        let ics = |seq: u32, day: u32| {
            format!(
                "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:u1\r\nSEQUENCE:{seq}\r\n\
SUMMARY:Kickoff\r\nDTSTART:202701{day:02}T090000Z\r\nDTEND:202701{day:02}T100000Z\r\n\
ORGANIZER;CN=Me:mailto:me@example.com\r\nATTENDEE;CN=\"Doe, Jane\":mailto:jane@example.com\r\n\
ATTENDEE;CN=John Smith:mailto:john@example.com\r\nDESCRIPTION:Agenda\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            )
            .into_bytes()
        };
        let me = vec!["ME@example.com".to_string()];
        let utc = jiff::tz::TimeZone::UTC;
        let (p, results) = s
            .import_meetings(
                "X",
                &[
                    ("a.ics".into(), ics(0, 5)),
                    ("b.txt".into(), b"hello".to_vec()),
                ],
                &me,
                &utc,
                meetings::Update::All,
                false,
            )
            .unwrap();
        assert_eq!(results[0].outcome, "created");
        assert_eq!(results[1].outcome, "error");
        assert_eq!(p.meetings.len(), 1);
        let m = &p.meetings[0];
        assert_eq!(
            (m.title.as_str(), m.date.as_str(), m.time.as_str()),
            ("Kickoff", "2027-01-05", "09:00")
        );
        assert_eq!(m.participants.len(), 3);
        // People: John got his email, Jane was added, "me" was not.
        let people: Vec<_> = p
            .people
            .iter()
            .map(|x| (x.name.as_str(), x.email.as_str(), x.role.as_str()))
            .collect();
        assert_eq!(
            people,
            vec![
                ("John Smith", "john@example.com", "architect"),
                ("Jane Doe", "jane@example.com", "")
            ]
        );

        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(
            text.contains("\n## Meetings\n\n- Kickoff\n  - date: 2027-01-05 09:00\n  - uid: u1\n"),
            "{text}"
        );
        assert!(!dir.path().join("X/meetings").exists());

        // The UI edits meetings (and their todos) with the project; the
        // calendar ids are kept, so a later update still matches.
        let edit_input = |p: &Project, meetings: Vec<MeetingInput>| {
            let mut edit = input("X", "");
            edit.people = p
                .people
                .iter()
                .map(|x| PersonDto {
                    name: x.name.clone(),
                    email: x.email.clone(),
                    role: x.role.clone(),
                })
                .collect();
            edit.meetings = Some(meetings);
            edit
        };
        let from_dto = |m: &MeetingDto| MeetingInput {
            key: m.key.clone(),
            title: m.title.clone(),
            date: m.date.clone(),
            time: m.time.clone(),
            end: m.end.clone(),
            participants: m.participants.clone(),
            todos: m.todos.clone(),
            ..Default::default()
        };
        let mut kickoff = from_dto(&p.meetings[0]);
        kickoff.title = "Kickoff (edited)".into();
        kickoff.todos = vec![TodoDto {
            text: "Send notes".into(),
            ..Default::default()
        }];
        let scratch = MeetingInput {
            title: "Coffee with Bob".into(),
            date: "2027-01-03".into(),
            time: "10:00".into(),
            participants: vec![ParticipantDto {
                name: "Bob".into(),
                email: String::new(),
            }],
            attachments: vec![AttachmentDto {
                name: "Notes".into(),
                url: "https://example.com/n".into(),
            }],
            ..Default::default()
        };
        let p = s
            .update("X", edit_input(&p, vec![scratch, kickoff]))
            .unwrap();
        let titles: Vec<_> = p.meetings.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["Kickoff (edited)", "Coffee with Bob"],
            "newest first"
        );
        assert!(p.meetings[1].key.starts_with("medusa-"));
        assert_eq!(p.meetings[0].todos[0].text, "Send notes");

        // A dry run reports the update (worth asking: the title differs) and
        // changes nothing.
        let before = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        let (_, results) = s
            .import_meetings(
                "X",
                &[("a.ics".into(), ics(1, 6))],
                &me,
                &utc,
                meetings::Update::All,
                true,
            )
            .unwrap();
        assert_eq!(results[0].outcome, "updated");
        assert!(results[0].ask);
        assert_eq!(results[0].previous_when, "2027-01-05 09:00");
        assert_eq!(results[0].when, "2027-01-06 09:00");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("X/project.md")).unwrap(),
            before
        );

        let (p, results) = s
            .import_meetings(
                "X",
                &[("a.ics".into(), ics(1, 6))],
                &me,
                &utc,
                meetings::Update::All,
                false,
            )
            .unwrap();
        assert_eq!(results[0].outcome, "updated");
        assert_eq!(p.meetings[0].title, "Kickoff");
        assert_eq!(p.meetings[0].date, "2027-01-06");
        assert_eq!(p.meetings[0].todos[0].text, "Send notes");
        let (_, results) = s
            .import_meetings(
                "X",
                &[("a.ics".into(), ics(0, 5))],
                &me,
                &utc,
                meetings::Update::All,
                false,
            )
            .unwrap();
        assert_eq!(results[0].outcome, "older");

        // Files: attached to a meeting, deleted with it.
        let key = p.meetings[0].key.clone();
        let p = s
            .attach_files("X", &key, &[("Plan.pdf".into(), b"%PDF".to_vec())])
            .unwrap();
        assert_eq!(p.meetings[0].attachments[0].name, "Plan.pdf");
        assert!(s.meeting_attachment("X", "Plan.pdf").unwrap().is_file());
        assert!(s.meeting_attachment("X", "../project.md").is_err());
        let rest: Vec<MeetingInput> = p.meetings[1..].iter().map(from_dto).collect();
        let p = s.update("X", edit_input(&p, rest)).unwrap();
        assert_eq!(p.meetings.len(), 1);
        assert!(!dir.path().join("X/attachments").exists());

        // Saves without meetings (older UIs) keep them.
        let p = s.update("X", input("X", "")).unwrap();
        assert_eq!(p.meetings.len(), 1);

        // Invalid meetings are rejected.
        let mut bad = input("X", "");
        bad.meetings = Some(vec![MeetingInput {
            title: "T".into(),
            date: "soon".into(),
            ..Default::default()
        }]);
        assert!(s.update("X", bad).is_err());
    }

    #[test]
    fn slack_todo_source_is_exposed_and_kept() {
        let todo = crate::todos::parse_todo(
            "[ ] Reply (created: 2026-12-01, slack: 1700000000.000100, via: mention)",
        );
        let dto = todo_dto(todo.clone());
        assert_eq!(
            (dto.slack.as_str(), dto.via.as_str()),
            ("1700000000.000100", "mention")
        );
        // Saving from the UI (which does not send `via`) keeps the attribute.
        let merged = merge_todos(
            &[TodoDto {
                via: String::new(),
                ..dto
            }],
            &[todo],
        );
        assert!(merged[0].extra.contains(&("via".into(), "mention".into())));
        assert!(
            merged[0]
                .extra
                .contains(&("slack".into(), "1700000000.000100".into()))
        );
    }

    #[test]
    fn move_projects_between_groups() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        s.create(input("Auth", "Platform")).unwrap();
        s.create(input("Other", "Customer")).unwrap();
        let p = s.move_to_group("Platform/Auth", "Customer/ACME").unwrap();
        assert_eq!(
            (p.id.as_str(), p.group.as_str()),
            ("Customer/ACME/Auth", "Customer/ACME")
        );
        // The emptied group is removed.
        assert!(!dir.path().join("Platform").exists());
        let p = s.move_to_group(&p.id, "").unwrap();
        assert_eq!((p.id.as_str(), p.group.as_str()), ("Auth", ""));
        assert_eq!(s.move_to_group("Auth", "").unwrap().id, "Auth");
        // Not into another project, the archive, or onto an existing project.
        assert!(s.move_to_group("Auth", "Customer/Other").is_err());
        assert!(s.move_to_group("Auth", "_Archive").is_err());
        s.create(input("Auth", "Customer")).unwrap();
        assert!(s.move_to_group("Auth", "Customer").is_err());
        assert!(dir.path().join("Auth/project.md").is_file());
    }

    #[test]
    fn delete_archived_projects_only() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        s.create(input("Auth", "Platform")).unwrap();
        let trash = dir.path().join("trash");
        let to_trash = |path: &Path| {
            std::fs::create_dir_all(&trash).unwrap();
            let target = trash.join(path.file_name().unwrap());
            std::fs::rename(path, &target).unwrap();
            Ok(target)
        };
        assert!(s.delete_project("Platform/Auth", to_trash).is_err());
        let archived = s.archive("Platform/Auth").unwrap();
        let moved = s.delete_project(&archived.id, to_trash).unwrap();
        assert!(moved.join("project.md").is_file());
        assert!(!dir.path().join("_Archive/Platform").exists());
        assert!(dir.path().join("_Archive").is_dir());
        assert!(s.delete_project(&archived.id, to_trash).is_err());
    }

    #[test]
    fn glob() {
        assert!(glob_match("templates", "templates"));
        assert!(glob_match("Old*", "OldStuff"));
        assert!(glob_match("a/*/c", "a/b/c"));
        assert!(glob_match("?b", "ab"));
        assert!(!glob_match("a*c", "abd"));
        assert!(!glob_match("abc", "abd"));
    }
}
