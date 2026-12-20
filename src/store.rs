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
use crate::paths::write_atomic;
use crate::project::{
    FrontMatter, Link, PROJECT_FILE, Person, ProjectDate, ProjectDoc, STATUSES, detect_link_kind,
    is_valid_date, normalize_tags,
};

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
    pub links: Vec<LinkDto>,
    pub dates: Vec<DateDto>,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DateDto {
    #[serde(default)]
    pub label: String,
    /// `YYYY-MM-DD`.
    #[serde(default)]
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonDto {
    pub name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkDto {
    #[serde(default)]
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub kind: String,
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
    pub people: Vec<PersonDto>,
    #[serde(default)]
    pub links: Vec<LinkDto>,
    #[serde(default)]
    pub dates: Vec<DateDto>,
    #[serde(default)]
    pub description: String,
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
        Ok(self.to_project(id, doc))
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
            people: front
                .people
                .into_iter()
                .map(|p| PersonDto {
                    name: p.name,
                    email: p.email,
                    role: p.role,
                })
                .collect(),
            links: front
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
                })
                .collect(),
            dates: front
                .dates
                .into_iter()
                .map(|d| DateDto {
                    label: d.label,
                    date: d.date,
                })
                .collect(),
            description: doc.description,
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
            id = new_id;
        }
        write_atomic(&self.dir_of(&id).join(PROJECT_FILE), doc.render()?.as_bytes())?;
        self.load(&id)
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
    input.people.retain(|p| !p.name.trim().is_empty() || !p.email.trim().is_empty());
    for person in &mut input.people {
        person.name = person.name.trim().into();
        person.email = person.email.trim().into();
        person.role = person.role.trim().into();
    }
    input.links.retain(|l| !l.url.trim().is_empty());
    for link in &mut input.links {
        link.url = link.url.trim().into();
        link.title = link.title.trim().into();
        if !(link.url.starts_with("https://") || link.url.starts_with("http://") || link.url.starts_with("obsidian://")) {
            return Err(invalid(format!("link {:?} must start with http(s):// or obsidian://", link.url)));
        }
        link.kind = match link.kind.trim() {
            "" | "auto" => detect_link_kind(&link.url).into(),
            k => k.into(),
        };
    }
    input.dates.retain(|d| !d.label.trim().is_empty() || !d.date.trim().is_empty());
    for date in &mut input.dates {
        date.label = date.label.trim().into();
        date.date = date.date.trim().into();
        if date.label.is_empty() {
            return Err(invalid(format!("date {} needs a label", date.date)));
        }
        if !is_valid_date(&date.date) {
            return Err(invalid(format!("{:?} needs a valid date (YYYY-MM-DD)", date.label)));
        }
    }
    // Chronological, so the file reads like a timeline (stable for equal dates).
    input.dates.sort_by(|a, b| a.date.cmp(&b.date));
    input.description = input.description.trim().replace("\r\n", "\n");
    Ok(input)
}

/// Applies UI input to a document, keeping unknown properties of existing
/// people and links (matched by email/name and URL).
fn apply_input(doc: &mut ProjectDoc, input: &ProjectInput) {
    let old: FrontMatter = doc.front.clone();
    doc.front.title = input.title.clone();
    doc.front.status = input.status.clone();
    doc.front.tags = input.tags.clone();
    doc.front.people = input
        .people
        .iter()
        .map(|p| {
            let extra = old
                .people
                .iter()
                .find(|o| {
                    (!p.email.is_empty() && o.email == p.email) || (!p.name.is_empty() && o.name == p.name)
                })
                .map(|o| o.extra.clone())
                .unwrap_or_default();
            Person {
                name: p.name.clone(),
                email: p.email.clone(),
                role: p.role.clone(),
                extra,
            }
        })
        .collect();
    doc.front.links = input
        .links
        .iter()
        .map(|l| Link {
            title: l.title.clone(),
            url: l.url.clone(),
            kind: l.kind.clone(),
            extra: old
                .links
                .iter()
                .find(|o| o.url == l.url)
                .map(|o| o.extra.clone())
                .unwrap_or_default(),
        })
        .collect();
    doc.front.dates = input
        .dates
        .iter()
        .map(|d| ProjectDate {
            label: d.label.clone(),
            date: d.date.clone(),
            extra: old
                .dates
                .iter()
                .find(|o| o.label == d.label)
                .map(|o| o.extra.clone())
                .unwrap_or_default(),
        })
        .collect();
    doc.description = input.description.clone();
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
        write(root, "Platform/Auth/project.md", "---\ntitle: Auth\ntags: [sec]\n---\n");
        write(root, "Platform/Auth/meetings/project.md", "nested projects are not scanned");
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
        assert_eq!(ids, vec!["_Archive/Platform/Legacy", "Customer/ACME", "Platform/Auth"]);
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
            kind: String::new(),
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
        let text = std::fs::read_to_string(dir.path().join("Customer/Big/Auth- Migration-/project.md")).unwrap();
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
            kind: String::new(),
        }];
        assert!(s.create(bad).is_err());
        for (label, date) in [("", "2027-01-01"), ("prod", ""), ("prod", "2027-02-30")] {
            let mut bad = input("X", "");
            bad.dates = vec![DateDto { label: label.into(), date: date.into() }];
            assert!(s.create(bad).is_err(), "{label} {date}");
        }
    }

    #[test]
    fn dates_are_sorted_and_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let mut new = input("X", "");
        new.dates = vec![
            DateDto { label: "production".into(), date: "2027-03-01".into() },
            DateDto { label: " ".into(), date: "".into() },
            DateDto { label: "testing".into(), date: "2027-01-15".into() },
        ];
        let p = s.create(new).unwrap();
        let labels: Vec<_> = p.dates.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, vec!["testing", "production"]);
        assert_eq!(p.dates[0].date, "2027-01-15");
        let text = std::fs::read_to_string(dir.path().join("X/project.md")).unwrap();
        assert!(text.contains("label: testing"), "{text}");
        // Unquoted YAML dates (as typed in Obsidian) load as well.
        std::fs::write(
            dir.path().join("X/project.md"),
            "---\ntitle: X\ndates:\n  - label: go-live\n    date: 2027-04-01\n---\n",
        )
        .unwrap();
        assert_eq!(s.load("X").unwrap().dates[0].date, "2027-04-01");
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
