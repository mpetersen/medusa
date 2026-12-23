//! JIRA integration: fetches issue data for JIRA links and caches it in
//! `~/.medusa/index/jira.json` (derived data, never written to the projects).
//!
//! The token is only sent to the configured `base_url`; links pointing to any
//! other host are not fetched.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atlassian::{self, JIRA, text, user};
pub use crate::atlassian::{Client, User};
use crate::config::{JiraConfig, JiraDateField, JiraStatusTodo};
use crate::paths::{MedusaHome, write_atomic};
use crate::people;

// Not fetched: priority and reporter (the author).
const FIELDS: &str = "summary,status,assignee,issuetype,duedate,updated";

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

/// Configured fields (people or dates): those found in JIRA, and names that
/// were not.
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
    pub assignee: Option<User>,
    /// People from the configured people fields (e.g. "PdM Lead"), in the
    /// configured order; fields without a value are left out.
    pub roles: Vec<Role>,
    /// `YYYY-MM-DD` or empty.
    pub due: String,
    /// The configured date fields that were fetched (see
    /// `JiraConfig::date_fields`), with an empty date if a field has no
    /// value.
    pub dates: Vec<FieldDate>,
    /// When the issue entered its status (Unix seconds); only known (else 0)
    /// if a status todo rule watches the status (see
    /// `JiraConfig::status_todos`).
    pub status_since: u64,
    /// Unix seconds of the last refresh attempt.
    pub fetched_at: u64,
    pub error: String,
}

/// The value of a date field of an issue.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FieldDate {
    /// The field's id, e.g. `duedate` or `customfield_10050`.
    pub id: String,
    /// The field's name as shown in JIRA, e.g. `Release Date`.
    pub name: String,
    /// `YYYY-MM-DD`, empty if the field has no value.
    pub date: String,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cache {
    /// By issue key.
    pub issues: BTreeMap<String, Issue>,
    /// The user of the token (for status todos of issues assigned to you).
    pub myself: Option<User>,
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

/// The issue URL on the configured JIRA server for input that is just an
/// issue key, e.g. `AUTH-123` → `https://acme.atlassian.net/browse/AUTH-123`;
/// `None` for anything else or if no JIRA URL is configured (mirrors
/// `jiraKeyUrl` in the web UI).
pub fn key_url(config: &JiraConfig, input: &str) -> Option<String> {
    let input = input.trim();
    let base = config.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let key = leading_key(input).filter(|key| key.len() == input.len())?;
    Some(format!("{base}/browse/{key}"))
}

/// Whether `url` points to the configured JIRA server.
pub fn is_configured_host(config: &JiraConfig, url: &str) -> bool {
    atlassian::same_host(&config.base_url, url)
}

/// The JIRA token (see [`atlassian::token`]).
pub fn token(home: &MedusaHome, config: &JiraConfig) -> Option<String> {
    atlassian::token(home, &JIRA, &config.token_env)
}

/// A JIRA client; `None` if no base URL or token is configured.
pub fn client(home: &MedusaHome, config: &JiraConfig) -> Option<Client> {
    Client::new(
        &JIRA,
        &config.base_url,
        &config.email,
        &token(home, config)?,
    )
}

/// A JIRA client with an explicit token (e.g. typed into the settings form).
pub fn client_with_token(config: &JiraConfig, token: &str) -> Option<Client> {
    Client::new(&JIRA, &config.base_url, &config.email, token)
}

/// A problem with the configured URL, as a message for the user.
pub fn setup_problem_url(config: &JiraConfig) -> Option<String> {
    atlassian::url_problem(&JIRA, &config.base_url)
}

/// Why no client can be built, as a message for the user; `None` if ready.
pub fn setup_problem(home: &MedusaHome, config: &JiraConfig) -> Option<String> {
    if let Some(problem) = setup_problem_url(config) {
        return Some(problem);
    }
    if token(home, config).is_some() {
        return None;
    }
    Some(atlassian::token_problem(home, &JIRA, &config.token_env))
}

/// The user the token belongs to (connection test).
pub fn myself(client: &Client) -> Result<User> {
    Ok(user(&client.get("/rest/api/2/myself")?).unwrap_or_default())
}

/// Resolves the configured people and date fields (names as shown in JIRA,
/// or ids like `customfield_10042`) to field ids, with one request for
/// JIRA's field list.
pub fn configured_fields(
    client: &Client,
    people: &[String],
    dates: &[String],
) -> Result<(PeopleFields, PeopleFields)> {
    let clean = |list: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in list.iter().map(|f| f.trim()).filter(|f| !f.is_empty()) {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(f)) {
                out.push(f.to_string());
            }
        }
        out
    };
    let (people, dates) = (clean(people), clean(dates));
    if people.is_empty() && dates.is_empty() {
        return Ok(Default::default());
    }
    let list = client.get("/rest/api/2/field")?;
    let list = list.as_array().map(Vec::as_slice).unwrap_or(&[]);
    fn refs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }
    Ok((
        resolve_fields(&refs(&people), list),
        resolve_fields(&refs(&dates), list),
    ))
}

/// The fields to fetch for issues: people fields and date fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fields {
    pub people: Vec<PeopleField>,
    pub dates: Vec<PeopleField>,
}

pub fn issue(client: &Client, key: &str, extra: &Fields) -> Result<Issue> {
    let mut fields = FIELDS.to_string();
    for field in extra.people.iter().chain(&extra.dates) {
        fields.push(',');
        fields.push_str(&field.id);
    }
    let value = client.get(&format!("/rest/api/2/issue/{key}?fields={fields}"))?;
    Ok(parse_issue(key, &value, extra))
}

/// The text of an issue for a summary: its fields, description and
/// comments (JIRA's wiki markup, as is). Returns the title (`KEY summary`)
/// and the text.
pub fn issue_text(client: &Client, key: &str) -> Result<(String, String)> {
    let v = client.get(&format!(
        "/rest/api/2/issue/{key}?fields=summary,status,issuetype,priority,assignee,reporter,created,updated,duedate,labels,description,comment"
    ))?;
    let f = &v["fields"];
    let name = |u: &Value| {
        user(u)
            .map(|u| if u.name.is_empty() { u.email } else { u.name })
            .unwrap_or_default()
    };
    let summary = text(f, &["summary"]);
    let mut out = format!("{key}: {summary}\n");
    for (label, value) in [
        ("Type", text(f, &["issuetype", "name"])),
        ("Status", text(f, &["status", "name"])),
        ("Priority", text(f, &["priority", "name"])),
        ("Assignee", name(&f["assignee"])),
        ("Reporter", name(&f["reporter"])),
        ("Created", text(f, &["created"]).chars().take(10).collect()),
        ("Updated", text(f, &["updated"]).chars().take(10).collect()),
        ("Due", text(f, &["duedate"])),
    ] {
        if !value.is_empty() {
            out.push_str(&format!("{label}: {value}\n"));
        }
    }
    let labels: Vec<&str> = f["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !labels.is_empty() {
        out.push_str(&format!("Labels: {}\n", labels.join(", ")));
    }
    let description = text(f, &["description"]);
    if !description.trim().is_empty() {
        out.push_str(&format!("\nDescription:\n{}\n", description.trim()));
    }
    let comments = f["comment"]["comments"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !comments.is_empty() {
        out.push_str("\nComments (oldest first):\n");
        for c in &comments {
            out.push_str(&format!(
                "\n[{}] {}:\n{}\n",
                text(c, &["created"]).chars().take(10).collect::<String>(),
                name(&c["author"]),
                text(c, &["body"]).trim()
            ));
        }
    }
    Ok((format!("{key} {summary}").trim().to_string(), out))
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

/// A date in a field value: a date string in about any format (see
/// [`parse_date`]), a timestamp in milliseconds, or an object with one (e.g. a
/// version's `releaseDate`, a select option's `value`). Of a list (e.g. fix
/// versions), the earliest date.
fn field_date(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => parse_date(s),
        Value::Number(n) => {
            // Milliseconds since 1973 (not a number like story points).
            let ms = n.as_i64().filter(|ms| *ms >= 100_000_000_000)?;
            let t = jiff::Timestamp::from_millisecond(ms).ok()?;
            Some(
                t.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .date()
                    .to_string(),
            )
        }
        Value::Array(items) => items.iter().filter_map(field_date).min(),
        Value::Object(map) => [
            "releaseDate",
            "userReleaseDate",
            "date",
            "value",
            "startDate",
            "userStartDate",
        ]
        .iter()
        .find_map(|k| map.get(*k).and_then(field_date)),
        _ => None,
    }
}

/// A date (`YYYY-MM-DD`) in a string as JIRA (or a person) writes it:
/// `2027-02-26`, `2027-02-26T10:00:00.000+0000`, `2027/02/26`, `20270226`,
/// `26/Feb/27` (JIRA's display format), `26-Feb-2027`, `Feb 26, 2027`,
/// `Thursday, 26 February 2027`, `26. Februar 2027`, `26.02.2027`,
/// `02/26/2027`, with or without a time (`26/Feb/27 10:00 AM`). Month names
/// are English or German. Two-digit years are in this century. Numeric dates
/// are day first unless that cannot be (`02/26/27` is February 26th).
fn parse_date(s: &str) -> Option<String> {
    let s = s.trim();
    let valid = |y: u32, m: u32, d: u32| {
        let y = if y < 100 { 2000 + y } else { y };
        let date = format!("{y:04}-{m:02}-{d:02}");
        crate::project::is_valid_date(&date).then_some(date)
    };
    // ISO, possibly with a time.
    if let Some(date) = s.get(..10).filter(|d| crate::project::is_valid_date(d)) {
        return Some(date.to_string());
    }
    // Without a time: cut at the first word with one (`10:00`).
    let s = s
        .split_whitespace()
        .take_while(|w| !w.contains(':'))
        .collect::<Vec<_>>()
        .join(" ");

    let mut numbers: Vec<&str> = Vec::new();
    let mut month = None;
    for token in s.split(|c: char| !c.is_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let digits = token.trim_end_matches(|c: char| c.is_alphabetic());
        if !digits.is_empty() {
            // `1st`, `26th`
            if !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            numbers.push(digits);
        } else if let Some(m) = month_number(token)
            && month.replace(m).is_some()
        {
            return None;
        }
        // Other words (weekdays, "of", "AM") are ignored.
    }
    let n = |s: &str| s.parse::<u32>().ok();
    match (month, numbers.as_slice()) {
        (None, [ymd]) if ymd.len() == 8 => valid(n(&ymd[..4])?, n(&ymd[4..6])?, n(&ymd[6..])?),
        (Some(m), [a, b]) => {
            // The year has four digits; otherwise the day comes first
            // (`26 Feb 27`, `Feb 26, 27`).
            let (d, y) = if a.len() == 4 { (b, a) } else { (a, b) };
            valid(n(y)?, m, n(d)?)
        }
        (None, [a, b, c]) if a.len() == 4 => valid(n(a)?, n(b)?, n(c)?),
        (None, [a, b, c]) if c.len() == 4 || c.len() == 2 => {
            let (a, b, y) = (n(a)?, n(b)?, n(c)?);
            valid(y, b, a).or_else(|| valid(y, a, b))
        }
        _ => None,
    }
}

/// The month (1–12) of an English or German month name or abbreviation.
fn month_number(word: &str) -> Option<u32> {
    let word = word.to_lowercase();
    const MONTHS: [&[&str]; 12] = [
        &["jan", "jän"],
        &["feb"],
        &["mar", "mär", "mrz"],
        &["apr"],
        &["may", "mai"],
        &["jun"],
        &["jul"],
        &["aug"],
        &["sep"],
        &["oct", "okt"],
        &["nov"],
        &["dec", "dez"],
    ];
    let prefix: String = word.chars().take(3).collect();
    if word.chars().count() < 3 {
        return None;
    }
    MONTHS
        .iter()
        .position(|names| names.contains(&prefix.as_str()))
        .map(|i| i as u32 + 1)
}

fn parse_issue(key: &str, v: &Value, extra: &Fields) -> Issue {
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
        assignee: user(&fields["assignee"]),
        roles: extra
            .people
            .iter()
            .map(|f| Role {
                field: f.name.clone(),
                users: users(&fields[&f.id]),
            })
            .filter(|r| !r.users.is_empty())
            .collect(),
        due: text(fields, &["duedate"]),
        dates: extra
            .dates
            .iter()
            .map(|f| FieldDate {
                id: f.id.clone(),
                name: f.name.clone(),
                date: field_date(&fields[&f.id]).unwrap_or_default(),
            })
            .collect(),
        ..Default::default()
    }
}

/// Fetches one issue. On errors, the last good data (`cached`) is kept and
/// the error is recorded.
pub fn refresh(
    client: &Client,
    fields: &Fields,
    cached: Option<&Issue>,
    key: &str,
    now: u64,
) -> Issue {
    match issue(client, key, fields) {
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

/// The JIRA project of an issue key (`AUTH` of `AUTH-123`).
pub fn project_of(key: &str) -> &str {
    key.rsplit_once('-').map_or(key, |(project, _)| project)
}

/// Whether a configured field (name or id) is `field`.
fn is_field(configured: &str, field: &FieldDate) -> bool {
    let configured = configured.trim();
    field.id == configured || field.name.trim().eq_ignore_ascii_case(configured)
}

/// A project date taken from an issue (see [`project_dates`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectDate {
    /// Identifies the date in the project's `## Dates` (its `jira` column):
    /// the issue key, followed by the field's name if several date fields
    /// apply to the issue.
    pub source: String,
    /// The name of the field the date is taken from (its id if it has no
    /// name); used to recognize the date when its `source` changes (see
    /// [`crate::dates::sync_jira`]).
    pub field: String,
    pub label: String,
    /// `YYYY-MM-DD`, empty if the field has no value in JIRA.
    pub date: String,
}

/// The project dates an issue provides under the configured rules (JIRA
/// project and date field). Rules whose field was not fetched (e.g. not
/// found in JIRA) are left out, so nothing is decided for them.
pub fn project_dates(rules: &[JiraDateField], issue: &Issue) -> Vec<ProjectDate> {
    let project = project_of(&issue.key);
    let matching: Vec<(&JiraDateField, &FieldDate)> = rules
        .iter()
        .filter(|r| {
            let p = r.project.trim();
            p == "*" || p.eq_ignore_ascii_case(project)
        })
        .filter_map(|r| Some((r, issue.dates.iter().find(|f| is_field(&r.field, f))?)))
        .collect();
    // Several rules for the same field (e.g. `REL` and `*`) are one date.
    let mut fields: Vec<&str> = matching.iter().map(|(_, f)| f.id.as_str()).collect();
    fields.sort_unstable();
    fields.dedup();
    let several = fields.len() > 1;
    let mut out: Vec<ProjectDate> = Vec::new();
    for (rule, field) in matching {
        let name = if field.name.is_empty() {
            &field.id
        } else {
            &field.name
        };
        let source = if several {
            format!("{} {name}", issue.key)
        } else {
            issue.key.clone()
        };
        if out.iter().any(|d| d.source == source) {
            continue;
        }
        let label = match rule.label.trim() {
            "" => {
                let summary = issue.summary.trim();
                let base = if summary.is_empty() {
                    issue.key.as_str()
                } else {
                    summary
                };
                if several {
                    format!("{base} ({name})")
                } else {
                    base.to_string()
                }
            }
            label => label.to_string(),
        };
        out.push(ProjectDate {
            source,
            field: name.clone(),
            label,
            date: field.date.clone(),
        });
    }
    out
}

/// Whether a rule's JIRA project (`IMPL`, or `*`) covers the issue.
fn covers(rule_project: &str, key: &str) -> bool {
    let p = rule_project.trim();
    p == "*" || p.eq_ignore_ascii_case(project_of(key))
}

/// Whether some status todo rule applies to the issue's current status (then
/// the time it entered the status is needed).
pub fn status_watched(rules: &[JiraStatusTodo], issue: &Issue) -> bool {
    !issue.status.is_empty()
        && rules.iter().any(|r| {
            covers(&r.project, &issue.key) && r.status.trim().eq_ignore_ascii_case(&issue.status)
        })
}

/// A JIRA timestamp (`2026-12-20T10:00:00.000+0100`, or RFC 3339) as Unix
/// seconds.
fn timestamp(s: &str) -> Option<u64> {
    let s = s.trim();
    let t = s.parse::<jiff::Timestamp>().ok().or_else(|| {
        jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%.f%z", s)
            .or_else(|_| jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%z", s))
            .ok()?
            .to_timestamp()
            .ok()
    })?;
    u64::try_from(t.as_second()).ok()
}

/// When the issue last entered `status`, from its change histories (each
/// `{ "created": …, "items": [{ "field": "status", "toString": … }] }`).
fn entered_status(histories: &[Value], status: &str) -> Option<u64> {
    histories
        .iter()
        .filter(|h| {
            h["items"].as_array().is_some_and(|items| {
                items.iter().any(|i| {
                    i["field"].as_str() == Some("status")
                        && i["toString"]
                            .as_str()
                            .is_some_and(|s| s.trim().eq_ignore_ascii_case(status.trim()))
                })
            })
        })
        .filter_map(|h| timestamp(h["created"].as_str()?))
        .max()
}

/// When the issue entered its current status (Unix seconds): the last change
/// to it in the changelog, else (never changed) when the issue was created.
pub fn status_since(client: &Client, key: &str, status: &str) -> Result<u64> {
    let v = client.get(&format!(
        "/rest/api/2/issue/{key}?fields=created,status&expand=changelog"
    ))?;
    let changelog = &v["changelog"];
    let mut histories: Vec<Value> = changelog["histories"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // Jira Cloud includes only the first 100 changes: read the last ones.
    let total = changelog["total"].as_u64().unwrap_or(0);
    if total > histories.len() as u64 {
        let start = total.saturating_sub(100);
        match client.get(&format!(
            "/rest/api/2/issue/{key}/changelog?startAt={start}&maxResults=100"
        )) {
            Ok(page) => histories.extend(page["values"].as_array().cloned().unwrap_or_default()),
            Err(e) => crate::log::warn("jira", &format!("reading the changelog of {key}: {e:#}")),
        }
    }
    entered_status(&histories, status)
        .or_else(|| timestamp(&text(&v["fields"], &["created"])))
        .ok_or_else(|| anyhow::anyhow!("{key}: no time found for the status {status:?}"))
}

/// Sets `issue.status_since` if a status todo rule watches its status: kept
/// from the cached issue if the status is the same, else read from JIRA (on
/// errors: now, so the delay starts when Medusa saw the status).
pub fn track_status(
    client: &Client,
    rules: &[JiraStatusTodo],
    cached: Option<&Issue>,
    issue: &mut Issue,
    now: u64,
) {
    if !issue.error.is_empty() {
        return;
    }
    if !status_watched(rules, issue) {
        issue.status_since = 0;
        return;
    }
    if let Some(old) = cached.filter(|o| {
        o.status_since > 0 && o.status.eq_ignore_ascii_case(&issue.status) && o.error.is_empty()
    }) {
        issue.status_since = old.status_since;
        return;
    }
    issue.status_since = status_since(client, &issue.key, &issue.status).unwrap_or_else(|e| {
        crate::log::warn(
            "jira",
            &format!("when {} entered {:?}: {e:#}", issue.key, issue.status),
        );
        now
    });
}

/// Whether `user` is `me` (by id, else by email).
fn is_me(user: &User, me: &User) -> bool {
    (!me.id.is_empty() && user.id == me.id)
        || (!me.email.is_empty() && user.email.eq_ignore_ascii_case(&me.email))
}

/// A todo due for an issue under a status todo rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusTodo {
    pub status: String,
    /// When the issue entered the status (Unix seconds).
    pub since: u64,
    pub text: String,
}

/// The todos the rules give for an issue now: its status matches, it has
/// been in it long enough, and (if the rule says so) it is assigned to `me`.
/// Issues whose status time is unknown give none.
pub fn status_todos(
    rules: &[JiraStatusTodo],
    issue: &Issue,
    me: Option<&User>,
    now: u64,
) -> Vec<StatusTodo> {
    if !issue.error.is_empty() || issue.status_since == 0 {
        return Vec::new();
    }
    let mut out: Vec<StatusTodo> = Vec::new();
    for rule in rules {
        let text = rule.text.trim();
        let matches = covers(&rule.project, &issue.key)
            && rule.status.trim().eq_ignore_ascii_case(&issue.status)
            && !text.is_empty()
            && now >= issue.status_since + u64::from(rule.days) * 86_400
            && (!rule.assigned_to_me
                || issue
                    .assignee
                    .as_ref()
                    .zip(me)
                    .is_some_and(|(a, me)| is_me(a, me)));
        if matches && !out.iter().any(|t| t.text == text) {
            out.push(StatusTodo {
                status: issue.status.clone(),
                since: issue.status_since,
                text: text.to_string(),
            });
        }
    }
    out
}

/// A status todo that was added to a project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HandledTodo {
    pub status: String,
    pub since: u64,
    pub text: String,
    /// Unix seconds.
    pub added_at: u64,
}

/// Status todos already added (`~/.medusa/jira_todos.json`), so they are
/// added once per time the issue enters the status, even if the todo is
/// deleted. Not in `index/`: deleting it would bring back deleted todos.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoState {
    /// By project id, then issue key.
    pub handled: BTreeMap<String, BTreeMap<String, Vec<HandledTodo>>>,
}

impl TodoState {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes())
    }

    pub fn is_handled(&self, project: &str, key: &str, todo: &StatusTodo) -> bool {
        self.handled
            .get(project)
            .and_then(|issues| issues.get(key))
            .is_some_and(|list| {
                list.iter().any(|h| {
                    h.since == todo.since
                        && h.text == todo.text
                        && h.status.eq_ignore_ascii_case(&todo.status)
                })
            })
    }

    pub fn mark_handled(&mut self, project: &str, key: &str, todo: &StatusTodo, now: u64) {
        let list = self
            .handled
            .entry(project.to_string())
            .or_default()
            .entry(key.to_string())
            .or_default();
        // Only the latest time in a status matters.
        list.retain(|h| !h.status.eq_ignore_ascii_case(&todo.status) || h.since >= todo.since);
        list.push(HandledTodo {
            status: todo.status.clone(),
            since: todo.since,
            text: todo.text.clone(),
            added_at: now,
        });
    }

    /// Forgets the issues no longer linked by the project (`linked` returns
    /// whether project id and issue key are still linked). Returns whether
    /// anything changed.
    pub fn forget_except(&mut self, linked: &dyn Fn(&str, &str) -> bool) -> bool {
        let before = self.handled.clone();
        for (project, issues) in &mut self.handled {
            issues.retain(|key, _| linked(project, key));
        }
        self.handled.retain(|_, issues| !issues.is_empty());
        self.handled != before
    }
}

/// The people of an issue as directory entries.
pub fn people_of(issue: &Issue, today: &str) -> Vec<people::Person> {
    issue
        .assignee
        .iter()
        .chain(issue.roles.iter().flat_map(|r| &r.users))
        .map(|u| people::Person {
            name: u.name.clone(),
            email: u.email.clone(),
            jira_id: u.id.clone(),
            slack_id: String::new(),
            sources: vec!["jira".into()],
            last_seen: today.to_string(),
        })
        .collect()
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
    fn key_urls() {
        let config = JiraConfig {
            base_url: "https://acme.atlassian.net/".into(),
            ..Default::default()
        };
        let url = |input: &str| key_url(&config, input);
        assert_eq!(
            url(" AUTH-123 ").as_deref(),
            Some("https://acme.atlassian.net/browse/AUTH-123")
        );
        assert_eq!(
            url("ab_2-7").as_deref(),
            Some("https://acme.atlassian.net/browse/AB_2-7")
        );
        for input in [
            "AUTH",
            "AUTH-",
            "1A-2",
            "AUTH-12x",
            "AUTH-1 x",
            "https://a.example/AUTH-1",
        ] {
            assert_eq!(url(input), None, "{input}");
        }
        assert_eq!(key_url(&JiraConfig::default(), "AUTH-1"), None);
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
        let issue = parse_issue("AUTH-1", &json, &Fields::default());
        assert_eq!(issue.summary, "Migrate");
        assert_eq!(issue.status, "In Progress");
        assert_eq!(issue.status_category, "indeterminate");
        assert_eq!(issue.issue_type, "Story");
        assert_eq!(issue.due, "2027-01-10");
        assert_eq!(issue.assignee.as_ref().unwrap().id, "acc-1");
        let people = people_of(&issue, "2026-12-20");
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].email, "jane@example.com");
        // Unassigned issues have `"assignee": null`.
        let json: Value = serde_json::from_str(r#"{"fields":{"assignee":null}}"#).unwrap();
        let issue = parse_issue("X-1", &json, &Fields::default());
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
                .contains("enter a token for JIRA")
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
                .contains("enter the URL of JIRA")
        );
        assert!(client_with_token(&config, "t").is_none());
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
        let issue = parse_issue(
            "A-1",
            &json,
            &Fields {
                people: resolved.found.clone(),
                ..Default::default()
            },
        );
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
    fn date_fields_and_project_dates() {
        let fields = Fields {
            dates: vec![
                PeopleField {
                    id: "customfield_10050".into(),
                    name: "Release Date".into(),
                },
                PeopleField {
                    id: "duedate".into(),
                    name: "Due date".into(),
                },
                PeopleField {
                    id: "customfield_10051".into(),
                    name: "Go-live".into(),
                },
            ],
            ..Default::default()
        };
        let json: Value = serde_json::from_str(
            r#"{"key":"REL-12","fields":{"summary":"Release 3.2","duedate":"2027-02-01",
                "customfield_10050":"2027-03-01T10:00:00.000+0000","customfield_10051":null}}"#,
        )
        .unwrap();
        let issue = parse_issue("REL-12", &json, &fields);
        let dates: Vec<_> = issue
            .dates
            .iter()
            .map(|d| (d.id.as_str(), d.date.as_str()))
            .collect();
        assert_eq!(
            dates,
            vec![
                ("customfield_10050", "2027-03-01"),
                ("duedate", "2027-02-01"),
                ("customfield_10051", ""),
            ]
        );
        assert_eq!(project_of("REL-12"), "REL");
        for (json, date) in [
            (r#""2027-03-01""#, Some("2027-03-01")),
            (
                r#"[{"name":"3.2","releaseDate":"2027-05-01"},{"name":"3.1","releaseDate":"2027-04-01"}]"#,
                Some("2027-04-01"),
            ),
            (r#"{"value":"2027-06-01"}"#, Some("2027-06-01")),
            (r#"{"value":"High"}"#, None),
            (r#"{"value":"3.2"}"#, None),
            (
                r#"{"name":"3.1","userReleaseDate":"26/Feb/27"}"#,
                Some("2027-02-26"),
            ),
            ("1803636000000", Some("2027-02-26")),
            ("5", None),
            ("[]", None),
            ("null", None),
        ] {
            let v: Value = serde_json::from_str(json).unwrap();
            assert_eq!(field_date(&v).as_deref(), date, "{json}");
        }
        for (s, date) in [
            ("2027-02-26", Some("2027-02-26")),
            ("2027-02-26T10:00:00.000+0000", Some("2027-02-26")),
            ("2027/02/26", Some("2027-02-26")),
            ("20270226", Some("2027-02-26")),
            ("26/Feb/27", Some("2027-02-26")),
            ("26/Feb/27 10:00 AM", Some("2027-02-26")),
            ("26/feb/2027", Some("2027-02-26")),
            ("26-Feb-2027", Some("2027-02-26")),
            ("Feb 26, 2027", Some("2027-02-26")),
            ("February 26th, 2027", Some("2027-02-26")),
            ("Friday, 26 February 2027", Some("2027-02-26")),
            ("2027 Feb 26", Some("2027-02-26")),
            ("26. Februar 2027", Some("2027-02-26")),
            ("1. März 2027", Some("2027-03-01")),
            ("3. Mrz. 27", Some("2027-03-03")),
            ("26.02.2027", Some("2027-02-26")),
            ("26.02.27", Some("2027-02-26")),
            ("02/26/2027", Some("2027-02-26")),
            ("03/02/2027", Some("2027-02-03")),
            ("31/Feb/27", None),
            ("Q1 2027", None),
            ("3.2", None),
            ("High", None),
            ("", None),
        ] {
            assert_eq!(parse_date(s).as_deref(), date, "{s}");
        }

        let rule = |project: &str, field: &str, label: &str| JiraDateField {
            project: project.into(),
            field: field.into(),
            label: label.into(),
        };
        // One field: the issue key identifies the date, the summary labels it.
        let rules = vec![rule("rel", "release date", ""), rule("AUTH", "duedate", "")];
        assert_eq!(
            project_dates(&rules, &issue),
            vec![ProjectDate {
                source: "REL-12".into(),
                field: "Release Date".into(),
                label: "Release 3.2".into(),
                date: "2027-03-01".into(),
            }]
        );
        // Several fields: the field name is added; unknown fields are left out.
        let rules = vec![
            rule("REL", "customfield_10050", "production"),
            rule("*", "Due date", ""),
            rule("REL", "Go-live", ""),
            rule("REL", "Not fetched", ""),
        ];
        let got: Vec<_> = project_dates(&rules, &issue)
            .into_iter()
            .map(|d| (d.source, d.label, d.date))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "REL-12 Release Date".into(),
                    "production".into(),
                    "2027-03-01".into()
                ),
                (
                    "REL-12 Due date".into(),
                    "Release 3.2 (Due date)".into(),
                    "2027-02-01".into()
                ),
                (
                    "REL-12 Go-live".into(),
                    "Release 3.2 (Go-live)".into(),
                    String::new()
                ),
            ]
        );
        assert!(project_dates(&[rule("OTHER", "duedate", "")], &issue).is_empty());
        // Two rules for the same field are one date.
        let rules = vec![
            rule("REL", "Release Date", ""),
            rule("*", "customfield_10050", ""),
        ];
        let sources: Vec<_> = project_dates(&rules, &issue)
            .into_iter()
            .map(|d| d.source)
            .collect();
        assert_eq!(sources, vec!["REL-12"]);
    }

    #[test]
    fn status_times() {
        assert_eq!(
            timestamp("2026-12-20T10:00:00.000+0100"),
            Some(1_797_757_200)
        );
        assert_eq!(timestamp("2026-12-20T09:00:00Z"), Some(1_797_757_200));
        assert_eq!(timestamp("2026-12-20T10:00:00+0100"), Some(1_797_757_200));
        assert_eq!(timestamp("yesterday"), None);
        let histories: Vec<Value> = serde_json::from_str(
            r#"[
              {"created":"2026-12-01T10:00:00.000+0000","items":[{"field":"status","toString":"Code Review"}]},
              {"created":"2026-12-05T10:00:00.000+0000","items":[{"field":"assignee","toString":"Code Review"}]},
              {"created":"2026-12-03T10:00:00.000+0000","items":[{"field":"status","toString":"In Progress"}]},
              {"created":"2026-12-04T10:00:00.000+0000","items":[{"field":"status","toString":"code review"}]}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            entered_status(&histories, "Code Review"),
            timestamp("2026-12-04T10:00:00Z")
        );
        assert_eq!(entered_status(&histories, "Done"), None);
    }

    #[test]
    fn status_todo_rules() {
        let rule =
            |project: &str, status: &str, days: u32, mine: bool, text: &str| JiraStatusTodo {
                project: project.into(),
                status: status.into(),
                days,
                assigned_to_me: mine,
                text: text.into(),
            };
        let me = User {
            name: "Me".into(),
            email: "me@example.com".into(),
            id: "acc-1".into(),
        };
        let day = 86_400;
        let mut issue = Issue {
            key: "IMPL-7".into(),
            status: "Code Review".into(),
            assignee: Some(User {
                id: "acc-1".into(),
                ..Default::default()
            }),
            status_since: 10 * day,
            ..Default::default()
        };
        let rules = vec![
            rule("IMPL", "code review", 5, true, "Finish Code Review"),
            rule("*", "Code Review", 0, false, "Watch it"),
            rule("OTHER", "Code Review", 0, false, "Not this"),
            rule("IMPL", "Done", 0, false, "Not this either"),
        ];
        assert!(status_watched(&rules, &issue));
        let texts = |now: u64, me: Option<&User>, issue: &Issue| -> Vec<String> {
            status_todos(&rules, issue, me, now)
                .into_iter()
                .map(|t| t.text)
                .collect()
        };
        // Not yet 5 days in the status.
        assert_eq!(texts(14 * day, Some(&me), &issue), vec!["Watch it"]);
        assert_eq!(
            texts(15 * day, Some(&me), &issue),
            vec!["Finish Code Review", "Watch it"]
        );
        // Not assigned to me (or unknown who I am).
        assert_eq!(texts(15 * day, None, &issue), vec!["Watch it"]);
        issue.assignee = Some(User {
            email: "ME@example.com".into(),
            id: "other".into(),
            ..Default::default()
        });
        assert_eq!(texts(15 * day, Some(&me), &issue).len(), 2);
        issue.assignee = None;
        assert_eq!(texts(15 * day, Some(&me), &issue), vec!["Watch it"]);
        // The time in the status is unknown, or the issue could not be read.
        issue.status_since = 0;
        assert!(texts(15 * day, Some(&me), &issue).is_empty());
        issue.status_since = 10 * day;
        issue.error = "403".into();
        assert!(texts(15 * day, Some(&me), &issue).is_empty());
        issue.error.clear();
        issue.status = "In Progress".into();
        assert!(!status_watched(&rules, &issue));
        assert!(texts(15 * day, Some(&me), &issue).is_empty());
    }

    #[test]
    fn handled_status_todos() {
        let mut state = TodoState::default();
        let todo = |since: u64| StatusTodo {
            status: "Code Review".into(),
            since,
            text: "Finish Code Review".into(),
        };
        assert!(!state.is_handled("P", "IMPL-7", &todo(100)));
        state.mark_handled("P", "IMPL-7", &todo(100), 1);
        assert!(state.is_handled("P", "IMPL-7", &todo(100)));
        // Other projects, and entering the status again, get the todo again.
        assert!(!state.is_handled("Q", "IMPL-7", &todo(100)));
        assert!(!state.is_handled("P", "IMPL-7", &todo(200)));
        state.mark_handled("P", "IMPL-7", &todo(200), 2);
        assert_eq!(state.handled["P"]["IMPL-7"].len(), 1);
        assert!(!state.forget_except(&|_, _| true));
        assert!(state.forget_except(&|p, k| p == "P" && k == "OTHER-1"));
        assert!(state.handled.is_empty());
    }
}
