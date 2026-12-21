//! The `## Meetings` section of `project.md`: meetings created from Outlook
//! invitations (see [`crate::ical`]).
//!
//! ```markdown
//! ## Meetings
//!
//! - PM Check-in
//!   - date: 2026-12-17 14:00
//!   - uid: 040000008200E00074C5B7101A82E008...
//!   - recurrence_id: 20261217T140000
//!   - sequence: 2
//!   - modified: 20261216T100000Z
//!   - end: 15:00
//!   - location: Room 1
//!   - organizer: Jane Doe <jane.doe@example.com>
//!   - participants:
//!     - Jane Doe <jane.doe@example.com>
//!     - John Smith <john.smith@example.com>
//!   - description:
//!     Agenda: rollout plan for team B.
//!   - attachments:
//!     - [Slides.pdf](attachments/Slides.pdf)
//!   - todos:
//!     - [ ] Send the updated timeline to John (created: 2026-12-17)
//! ```
//!
//! Attached files live in the project's `attachments/` folder. A meeting is
//! identified by its calendar `uid` (and `recurrence_id` for an occurrence of
//! a series): dropping an invitation again updates the meeting (title, time,
//! participants, description, attachments) unless it is older than the
//! stored one; todos and unknown properties are kept.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::ical::{Invite, Participant};
use crate::markdown::{bullet, dedent, indent_of, push_indented};
use crate::paths::write_atomic;
use crate::todos::{Todo, parse_todo, todo_markdown};

/// Folder of attached files, in the project folder.
pub const ATTACHMENTS_DIR: &str = "attachments";

/// An attachment: a file in the attachments folder (`url` empty) or a link.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Attachment {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meeting {
    pub title: String,
    /// `YYYY-MM-DD` (local time).
    pub date: String,
    /// `HH:MM`; empty for all-day meetings.
    pub time: String,
    /// `HH:MM`, or `YYYY-MM-DD HH:MM` / `YYYY-MM-DD` on another day.
    pub end: String,
    pub location: String,
    /// Online meeting URL (Teams, Zoom, …).
    pub online: String,
    /// `Name <email>`.
    pub organizer: String,
    /// `Name <email>` each, the organizer first.
    pub participants: Vec<String>,
    /// `cancelled` or empty.
    pub status: String,
    /// Calendar UID of the meeting.
    pub uid: String,
    /// Occurrence of a recurring meeting.
    pub recurrence_id: String,
    /// Update counter of the calendar.
    pub sequence: i64,
    /// Last change in the calendar (UTC, `YYYYMMDDTHHMMSSZ`).
    pub modified: String,
    /// Markdown, may span several lines.
    pub description: String,
    pub attachments: Vec<Attachment>,
    pub todos: Vec<Todo>,
    /// Unknown properties as raw blocks (relative to the property indent).
    pub extra: Vec<String>,
}

impl Meeting {
    /// Identifies the meeting within a project.
    pub fn key(&self) -> String {
        if self.recurrence_id.is_empty() {
            self.uid.clone()
        } else {
            format!("{}#{}", self.uid, self.recurrence_id)
        }
    }

    pub fn organizer(&self) -> Option<Participant> {
        let o = self.organizer.trim();
        (!o.is_empty()).then(|| Participant::parse(o))
    }

    pub fn participants(&self) -> Vec<Participant> {
        self.participants
            .iter()
            .map(|p| Participant::parse(p))
            .filter(|p| !p.name.is_empty() || !p.email.is_empty())
            .collect()
    }

    /// Takes over the data of an invitation. A cancellation of a known
    /// meeting only changes its status.
    fn apply(&mut self, invite: &Invite, uid: &str) {
        let known = !self.uid.is_empty();
        self.uid = uid.to_string();
        self.recurrence_id = invite.recurrence_id.clone();
        self.sequence = invite.sequence;
        self.modified = invite.modified.clone();
        self.status = if invite.cancelled {
            "cancelled".into()
        } else {
            String::new()
        };
        if invite.cancelled && known {
            return;
        }
        let line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        self.title = match line(&invite.title) {
            t if t.is_empty() => "Meeting".into(),
            t => t,
        };
        self.date = invite.date.clone();
        self.time = invite.time.clone();
        self.end = invite.end.clone();
        self.location = line(&invite.location);
        self.online = invite.online.trim().to_string();
        self.organizer = invite
            .organizer
            .as_ref()
            .map(|p| line(&p.render()))
            .unwrap_or_default();
        let mut people: Vec<Participant> = invite.organizer.iter().cloned().collect();
        for p in &invite.participants {
            if !people.iter().any(|x| x.same(p)) {
                people.push(p.clone());
            }
        }
        self.participants = people.iter().map(|p| line(&p.render())).collect();
        self.description = invite.description.clone();
    }
}

/// Newest first (stable for equal dates and times).
pub fn sort(meetings: &mut [Meeting]) {
    meetings.sort_by(|a, b| (&b.date, &b.time).cmp(&(&a.date, &a.time)));
}

#[derive(Clone, Copy, PartialEq)]
enum Ctx {
    None,
    Description,
    Participants,
    Attachments,
    Todos,
    Extra,
}

/// Parses the lines of a meetings section. Returns the meetings and the lines
/// that could not be attributed to a meeting.
pub fn parse_section(lines: &[String]) -> (Vec<Meeting>, Vec<String>) {
    let mut meetings: Vec<Meeting> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut ctx = Ctx::None;
    let mut blanks = 0;
    for line in lines {
        if line.trim().is_empty() {
            blanks += 1;
            continue;
        }
        let indent = indent_of(line);
        let content = line.trim_start();
        let pending_blanks = std::mem::take(&mut blanks);

        if indent < 2 {
            match bullet(content) {
                Some(title) if !title.trim().is_empty() => {
                    meetings.push(Meeting {
                        title: title.trim().to_string(),
                        ..Default::default()
                    });
                    ctx = Ctx::None;
                }
                _ => notes.push(line.clone()),
            }
            continue;
        }
        let Some(m) = meetings.last_mut() else {
            notes.push(line.clone());
            continue;
        };
        if indent < 4 {
            let Some(item) = bullet(content) else {
                m.extra.push(dedent(line, 2));
                ctx = Ctx::Extra;
                continue;
            };
            let (key, value) = item.split_once(':').unwrap_or((item, ""));
            let value = value.trim().to_string();
            ctx = Ctx::None;
            match key.trim().to_ascii_lowercase().as_str() {
                "date" => {
                    // `YYYY-MM-DD HH:MM`, or just the date (all day).
                    let (date, time) = value.split_once(' ').unwrap_or((&value, ""));
                    m.date = date.trim().to_string();
                    m.time = time.trim().to_string();
                }
                "time" => m.time = value,
                "end" => m.end = value,
                "location" => m.location = value,
                "online" => m.online = value,
                "organizer" => m.organizer = value,
                "status" => m.status = value,
                "uid" => m.uid = value,
                "recurrence-id" | "recurrence_id" => m.recurrence_id = value,
                "sequence" => m.sequence = value.parse().unwrap_or(0),
                "modified" => m.modified = value,
                "participants" => ctx = Ctx::Participants,
                "attachments" => ctx = Ctx::Attachments,
                "todos" => ctx = Ctx::Todos,
                "description" => {
                    m.description = value;
                    ctx = Ctx::Description;
                }
                _ => {
                    m.extra.push(dedent(line, 2));
                    ctx = Ctx::Extra;
                }
            }
            continue;
        }
        match ctx {
            Ctx::Description => {
                if !m.description.is_empty() {
                    m.description.push('\n');
                    for _ in 0..pending_blanks {
                        m.description.push('\n');
                    }
                }
                m.description.push_str(&dedent(line, 4));
            }
            Ctx::Participants if indent < 6 && bullet(content).is_some() => {
                let p = bullet(content).unwrap_or_default().trim();
                if !p.is_empty() {
                    m.participants.push(p.to_string());
                }
            }
            Ctx::Attachments if indent < 6 && parse_attachment(content).is_some() => {
                m.attachments
                    .push(parse_attachment(content).expect("checked"));
            }
            Ctx::Todos if indent < 6 && bullet(content).is_some() => {
                m.todos
                    .push(parse_todo(bullet(content).unwrap_or_default()));
            }
            Ctx::Todos if !m.todos.is_empty() => {
                let todo = m.todos.last_mut().expect("checked");
                todo.notes
                    .extend((0..pending_blanks).map(|_| String::new()));
                todo.notes.push(dedent(line, 6));
            }
            Ctx::Extra if !m.extra.is_empty() => {
                let block = m.extra.last_mut().expect("checked");
                for _ in 0..pending_blanks {
                    block.push('\n');
                }
                block.push('\n');
                block.push_str(&dedent(line, 2));
            }
            _ => {
                m.extra.push(dedent(line, 2));
                ctx = Ctx::Extra;
            }
        }
    }
    (meetings, notes)
}

/// `- [name](target)`: a file in the attachments folder or a link.
fn parse_attachment(content: &str) -> Option<Attachment> {
    let item = bullet(content)?
        .trim()
        .strip_prefix('[')?
        .strip_suffix(')')?;
    let (name, target) = item.rsplit_once("](")?;
    let target = target.trim().trim_start_matches('<').trim_end_matches('>');
    let attachment = if target.contains("://") {
        Attachment {
            name: name.trim().to_string(),
            url: target.to_string(),
        }
    } else {
        Attachment {
            name: decode_path(target.rsplit('/').next().unwrap_or(target)),
            url: String::new(),
        }
    };
    (!attachment.name.is_empty()).then_some(attachment)
}

/// Renders the section including its heading. Empty if there is nothing to write.
pub fn render_section(meetings: &[Meeting], notes: &[String]) -> String {
    let notes: Vec<&String> = notes.iter().filter(|n| !n.trim().is_empty()).collect();
    if meetings.is_empty() && notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Meetings\n\n");
    for m in meetings {
        out.push_str(&format!("- {}\n", m.title));
        let date = format!("{} {}", m.date, m.time).trim().to_string();
        let sequence = if m.sequence == 0 {
            String::new()
        } else {
            m.sequence.to_string()
        };
        for (key, value) in [
            ("date", &date),
            ("uid", &m.uid),
            ("recurrence_id", &m.recurrence_id),
            ("sequence", &sequence),
            ("modified", &m.modified),
            ("end", &m.end),
            ("status", &m.status),
            ("location", &m.location),
            ("online", &m.online),
            ("organizer", &m.organizer),
        ] {
            if !value.is_empty() {
                out.push_str(&format!("  - {key}: {value}\n"));
            }
        }
        if !m.participants.is_empty() {
            out.push_str("  - participants:\n");
            for p in &m.participants {
                out.push_str(&format!("    - {p}\n"));
            }
        }
        if !m.description.trim().is_empty() {
            out.push_str("  - description:\n");
            for line in m.description.trim().lines() {
                push_indented(&mut out, "    ", line);
            }
        }
        if !m.attachments.is_empty() {
            out.push_str("  - attachments:\n");
            for a in &m.attachments {
                let target = if a.url.is_empty() {
                    format!("{ATTACHMENTS_DIR}/{}", encode_path(&a.name))
                } else {
                    a.url.clone()
                };
                let name = a.name.replace('[', "(").replace(']', ")");
                out.push_str(&format!("    - [{name}]({target})\n"));
            }
        }
        if !m.todos.is_empty() {
            out.push_str("  - todos:\n");
            for todo in &m.todos {
                out.push_str(&format!("    - {}\n", todo_markdown(todo)));
                for line in &todo.notes {
                    push_indented(&mut out, "      ", line);
                }
            }
        }
        for line in m.extra.iter().flat_map(|block| block.lines()) {
            push_indented(&mut out, "  ", line);
        }
    }
    if !notes.is_empty() {
        out.push('\n');
        for line in notes {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Percent-encodes a path segment for a Markdown link (Obsidian reads it).
fn encode_path(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_path(s: &str) -> String {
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

/// What an invitation updates in a meeting that exists already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    /// Everything from the invitation (title, time, location, participants,
    /// description, attachments, status).
    All,
    /// Only the date and time (and the status: a cancellation).
    Schedule,
}

/// What dropping an invitation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Updated,
    Unchanged,
    /// The stored meeting is newer (e.g. an old invitation was dropped).
    Older,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
            Self::Older => "older",
        }
    }
}

/// A file name that works on all platforms and in Obsidian.
fn safe_name(name: &str) -> String {
    crate::store::dir_name_for(name).unwrap_or_else(|_| "attachment".to_string())
}

/// Whether a meeting other than `except` lists the file `name`.
fn used_by_other(meetings: &[Meeting], except: Option<usize>, name: &str) -> bool {
    meetings.iter().enumerate().any(|(i, m)| {
        Some(i) != except
            && m.attachments
                .iter()
                .any(|a| a.url.is_empty() && a.name == name)
    })
}

/// The meeting an invitation belongs to: the one with its calendar id, else
/// a meeting created in Medusa (e.g. from the text Outlook hands over when a
/// calendar entry is dropped on the browser) with the same title and date,
/// which then takes over the calendar id.
pub fn find(meetings: &[Meeting], invite: &Invite) -> Option<usize> {
    let uid = invite.uid.trim();
    let title = invite
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    meetings
        .iter()
        .position(|m| !uid.is_empty() && m.uid == uid && m.recurrence_id == invite.recurrence_id)
        .or_else(|| {
            meetings.iter().position(|m| {
                m.uid.starts_with("medusa")
                    && m.date == invite.date
                    && !title.is_empty()
                    && m.title.to_lowercase() == title.to_lowercase()
            })
        })
}

/// Creates or updates the meeting of an invitation in `meetings` (kept
/// newest first) and writes its attached files to the project's
/// attachments folder (unless `write` is false: a dry run). `update` says
/// what changes in a meeting that exists already.
pub fn import(
    meetings: &mut Vec<Meeting>,
    project_dir: &Path,
    invite: &Invite,
    update: Update,
    write: bool,
) -> Result<Outcome> {
    let uid = if invite.uid.trim().is_empty() {
        format!("medusa:{}:{}", invite.date, invite.title.trim())
    } else {
        invite.uid.trim().to_string()
    };
    let index = find(meetings, invite);
    let mut meeting = match index {
        Some(i) => {
            let m = &meetings[i];
            let older = invite.sequence < m.sequence
                || (invite.sequence == m.sequence
                    && !invite.modified.is_empty()
                    && !m.modified.is_empty()
                    && invite.modified < m.modified);
            if older {
                return Ok(Outcome::Older);
            }
            m.clone()
        }
        None => Meeting::default(),
    };
    let before = index.map(|i| meetings[i].clone());
    if let Some(i) = index.filter(|_| update == Update::Schedule) {
        meeting.uid = uid;
        meeting.recurrence_id = invite.recurrence_id.clone();
        meeting.sequence = invite.sequence;
        meeting.modified = invite.modified.clone();
        meeting.status = if invite.cancelled {
            "cancelled".into()
        } else {
            String::new()
        };
        if !invite.cancelled {
            meeting.date = invite.date.clone();
            meeting.time = invite.time.clone();
            meeting.end = invite.end.clone();
        }
        if before.as_ref() == Some(&meeting) {
            return Ok(Outcome::Unchanged);
        }
        meetings[i] = meeting;
        sort(meetings);
        return Ok(Outcome::Updated);
    }
    meeting.apply(invite, &uid);

    let mut wrote = false;
    for (original, content) in &invite.files {
        wrote |= add_file(
            meetings,
            index,
            &mut meeting,
            project_dir,
            original,
            content,
            write,
        )?;
    }
    for (name, url) in &invite.links {
        if !meeting.attachments.iter().any(|a| a.url == *url) {
            meeting.attachments.push(Attachment {
                name: name.clone(),
                url: url.clone(),
            });
        }
    }

    let outcome = match (index, before) {
        (Some(_), Some(before)) if before == meeting && !wrote => return Ok(Outcome::Unchanged),
        (Some(i), _) => {
            meetings[i] = meeting;
            Outcome::Updated
        }
        _ => {
            meetings.push(meeting);
            Outcome::Created
        }
    };
    sort(meetings);
    Ok(outcome)
}

/// Stores an attached file in the attachments folder and lists it in
/// `meeting` (at `index` in `meetings`, `None` if not in there yet). An
/// existing file is reused if it has the same content or belongs to this
/// meeting only; otherwise the name gets the meeting's date in front.
/// Returns whether a file was (or, without `write`, would be) written.
pub fn add_file(
    meetings: &[Meeting],
    index: Option<usize>,
    meeting: &mut Meeting,
    project_dir: &Path,
    original: &str,
    content: &[u8],
    write: bool,
) -> Result<bool> {
    let dir = project_dir.join(ATTACHMENTS_DIR);
    let base = safe_name(original);
    let mut candidates = vec![base.clone(), format!("{} {base}", meeting.date)];
    candidates.extend((2..100).map(|n| format!("{} {n} {base}", meeting.date)));
    let name = candidates
        .into_iter()
        .find(|name| {
            let path = dir.join(name);
            !path.exists()
                || std::fs::read(&path).ok().as_deref() == Some(content)
                || (meeting
                    .attachments
                    .iter()
                    .any(|a| a.url.is_empty() && a.name == *name)
                    && !used_by_other(meetings, index, name))
        })
        .context("too many attachments with the same name")?;
    let path = dir.join(&name);
    let mut wrote = false;
    if std::fs::read(&path).ok().as_deref() != Some(content) {
        if write {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            write_atomic(&path, content)?;
        }
        wrote = true;
    }
    if !meeting
        .attachments
        .iter()
        .any(|a| a.url.is_empty() && a.name == name)
    {
        meeting.attachments.push(Attachment {
            name,
            url: String::new(),
        });
    }
    Ok(wrote)
}

/// Checks the name of an attached file (a plain file name).
pub fn check_name(name: &str) -> Result<()> {
    if name.trim().is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', '\0'])
        || name.trim() != name
    {
        bail!(crate::store::StoreError::Invalid(format!(
            "invalid attachment {name:?}"
        )));
    }
    Ok(())
}

fn files_of(meetings: &[Meeting]) -> impl Iterator<Item = &str> {
    meetings
        .iter()
        .flat_map(|m| &m.attachments)
        .filter(|a| a.url.is_empty())
        .map(|a| a.name.as_str())
}

/// Deletes the attached files that `before` listed and `after` does not
/// (e.g. of a deleted meeting). Best effort.
pub fn prune_files(before: &[Meeting], after: &[Meeting], project_dir: &Path) {
    let dir = project_dir.join(ATTACHMENTS_DIR);
    let kept: Vec<&str> = files_of(after).collect();
    for name in files_of(before) {
        if !kept.contains(&name) && check_name(name).is_ok() {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
    // Don't leave an empty attachments folder behind.
    let _ = std::fs::remove_dir(&dir);
}

/// A new calendar id for a meeting created in Medusa.
pub fn new_uid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "medusa-{nanos:x}-{:x}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The path of an attached file.
pub fn attachment_path(project_dir: &Path, name: &str) -> Result<PathBuf> {
    check_name(name)?;
    let path = project_dir.join(ATTACHMENTS_DIR).join(name);
    if !path.is_file() {
        bail!(crate::store::StoreError::NotFound(format!(
            "attachment {name} not found"
        )));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::split_section;

    fn invite() -> Invite {
        Invite {
            uid: "uid-1".into(),
            sequence: 1,
            modified: "20261201T080000Z".into(),
            title: "PM Check-in".into(),
            date: "2026-12-17".into(),
            time: "14:00".into(),
            end: "15:00".into(),
            location: "Room 1".into(),
            organizer: Some(Participant {
                name: "Jane Doe".into(),
                email: "jane@example.com".into(),
            }),
            participants: vec![
                Participant {
                    name: "Jane Doe".into(),
                    email: "JANE@example.com".into(),
                },
                Participant {
                    name: "John Smith".into(),
                    email: "john@example.com".into(),
                },
            ],
            description: "Agenda:\n- rollout\n\n\\# not a heading".into(),
            files: vec![("Slides (v2).pdf".into(), b"%PDF".to_vec())],
            links: vec![("Spec".into(), "https://wiki.example.com/spec".into())],
            ..Default::default()
        }
    }

    fn roundtrip(meetings: &[Meeting]) -> Vec<Meeting> {
        let text = render_section(meetings, &[]);
        let (_, lines) = split_section(&text, "Meetings");
        let (parsed, notes) = parse_section(&lines.unwrap());
        assert!(notes.is_empty(), "{notes:?}");
        parsed
    }

    #[test]
    fn create_update_and_keep_todos() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path();
        let mut meetings = Vec::new();
        assert_eq!(
            import(&mut meetings, project, &invite(), Update::All, true).unwrap(),
            Outcome::Created
        );
        let text = render_section(&meetings, &[]);
        assert_eq!(
            text,
            "## Meetings

- PM Check-in
  - date: 2026-12-17 14:00
  - uid: uid-1
  - sequence: 1
  - modified: 20261201T080000Z
  - end: 15:00
  - location: Room 1
  - organizer: Jane Doe <jane@example.com>
  - participants:
    - Jane Doe <jane@example.com>
    - John Smith <john@example.com>
  - description:
    Agenda:
    - rollout

    \\# not a heading
  - attachments:
    - [Slides (v2).pdf](attachments/Slides%20%28v2%29.pdf)
    - [Spec](https://wiki.example.com/spec)
"
        );
        assert_eq!(roundtrip(&meetings), meetings);
        assert_eq!(
            std::fs::read(project.join("attachments/Slides (v2).pdf")).unwrap(),
            b"%PDF"
        );
        assert_eq!(meetings[0].participants().len(), 2, "organizer listed once");

        // Same invitation again: nothing changes.
        assert_eq!(
            import(&mut meetings, project, &invite(), Update::All, true).unwrap(),
            Outcome::Unchanged
        );

        // Todos and unknown properties are kept through an update.
        meetings[0].todos.push(parse_todo("[ ] Send timeline"));
        meetings[0].extra.push("- notes: my own".into());
        let mut moved = invite();
        moved.sequence = 2;
        moved.date = "2026-12-18".into();
        moved.description = "New agenda".into();
        moved.files[0].1 = b"%PDF-2".to_vec();
        assert_eq!(
            import(&mut meetings, project, &moved, Update::All, true).unwrap(),
            Outcome::Updated
        );
        assert_eq!(meetings.len(), 1);
        let m = &meetings[0];
        assert_eq!(
            (m.date.as_str(), m.description.as_str()),
            ("2026-12-18", "New agenda")
        );
        assert_eq!(m.todos[0].text, "Send timeline");
        assert_eq!(m.extra, vec!["- notes: my own"]);
        // The file of this meeting is replaced.
        assert_eq!(m.attachments.len(), 2);
        assert_eq!(
            std::fs::read(project.join("attachments/Slides (v2).pdf")).unwrap(),
            b"%PDF-2"
        );
        assert_eq!(roundtrip(&meetings), meetings);

        // Date and time only: the rest (e.g. an edited title) is kept.
        meetings[0].title = "Edited".into();
        let mut moved_again = moved.clone();
        moved_again.sequence = 3;
        moved_again.time = "16:00".into();
        moved_again.description = "Ignored".into();
        let mut dry = meetings.clone();
        assert_eq!(
            import(&mut dry, project, &moved_again, Update::Schedule, false).unwrap(),
            Outcome::Updated
        );
        assert_eq!(
            import(&mut meetings, project, &moved_again, Update::Schedule, true).unwrap(),
            Outcome::Updated
        );
        assert_eq!(dry, meetings);
        let m = &meetings[0];
        assert_eq!(
            (m.title.as_str(), m.time.as_str(), m.description.as_str()),
            ("Edited", "16:00", "New agenda")
        );
        assert_eq!(m.sequence, 3);
        assert_eq!(
            import(&mut meetings, project, &moved_again, Update::Schedule, true).unwrap(),
            Outcome::Unchanged
        );
        moved.sequence = 3;
        moved.time = "16:00".into();

        // The old invitation is ignored now.
        assert_eq!(
            import(&mut meetings, project, &invite(), Update::All, true).unwrap(),
            Outcome::Older
        );

        // A cancellation only changes the status.
        let mut cancel = moved.clone();
        cancel.sequence = 4;
        cancel.cancelled = true;
        cancel.description.clear();
        assert_eq!(
            import(&mut meetings, project, &cancel, Update::All, true).unwrap(),
            Outcome::Updated
        );
        assert_eq!(meetings[0].status, "cancelled");
        assert_eq!(meetings[0].description, "New agenda");

        // Another meeting: newest first; a different file with the same
        // name gets the date in front.
        let mut other = invite();
        other.uid = "uid-2".into();
        other.date = "2026-12-20".into();
        other.files[0].1 = b"other".to_vec();
        assert_eq!(
            import(&mut meetings, project, &other, Update::All, true).unwrap(),
            Outcome::Created
        );
        assert_eq!(meetings[0].uid, "uid-2");
        assert_eq!(
            meetings[0].attachments[0].name,
            "2026-12-20 Slides (v2).pdf"
        );

        assert!(
            attachment_path(project, "Slides (v2).pdf")
                .unwrap()
                .is_file()
        );
        assert!(attachment_path(project, "../project.md").is_err());
        // Files no meeting lists anymore are deleted.
        let before = meetings.clone();
        meetings.remove(0);
        prune_files(&before, &meetings, project);
        assert!(
            !project
                .join("attachments/2026-12-20 Slides (v2).pdf")
                .exists()
        );
        assert!(project.join("attachments/Slides (v2).pdf").exists());
        prune_files(&meetings, &[], project);
        assert!(!project.join(ATTACHMENTS_DIR).exists());
        assert_ne!(new_uid(), new_uid());

        // A meeting created in Medusa (e.g. from Outlook's text) takes over
        // the calendar id of its invitation (same title and date).
        let mut meetings = vec![Meeting {
            title: "PM Check-in".into(),
            date: "2026-12-17".into(),
            time: "14:00".into(),
            uid: new_uid(),
            todos: vec![parse_todo("[ ] Prepare")],
            ..Default::default()
        }];
        let mut full = invite();
        full.files.clear();
        assert_eq!(
            import(&mut meetings, project, &full, Update::All, true).unwrap(),
            Outcome::Updated
        );
        assert_eq!(meetings.len(), 1);
        assert_eq!(meetings[0].uid, "uid-1");
        assert_eq!(meetings[0].participants.len(), 2);
        assert_eq!(meetings[0].todos[0].text, "Prepare");
    }

    #[test]
    fn unparseable_lines_are_kept() {
        let lines: Vec<String> = [
            "Loose text",
            "- Sync",
            "  - date: 2026-12-01",
            "  odd line",
            "    more",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (meetings, notes) = parse_section(&lines);
        assert_eq!(notes, vec!["Loose text"]);
        assert_eq!(meetings[0].date, "2026-12-01");
        assert_eq!(meetings[0].extra, vec!["odd line\n  more"]);
        assert_eq!(meetings[0].key(), "");
    }
}
