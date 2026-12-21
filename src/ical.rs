//! Reading meeting invitations: iCalendar (`.ics`) files and e-mails (`.eml`)
//! with an iCalendar part, as Outlook creates them.
//!
//! Times are converted to the local time zone. Outlook names its time zones
//! (e.g. `W. Europe Standard Time`) and defines them in a `VTIMEZONE`
//! component; IANA names (e.g. `Europe/Berlin`) are used directly.

use std::collections::HashMap;

use anyhow::{Result, bail};
use jiff::civil::{Date, DateTime};
use jiff::tz::{Offset, TimeZone};

/// A participant of a meeting.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Participant {
    pub name: String,
    pub email: String,
}

impl Participant {
    /// Parses `Name <email>`, `<email>`, `email` or `Name`.
    pub fn parse(s: &str) -> Self {
        let s = s.trim();
        if let Some(open) = s.rfind('<')
            && let Some(inner) = s[open + 1..].strip_suffix('>')
        {
            return Self {
                name: s[..open].trim().trim_matches('"').trim().to_string(),
                email: inner.trim().to_string(),
            };
        }
        if s.contains('@') && !s.contains(char::is_whitespace) {
            Self {
                name: String::new(),
                email: s.to_string(),
            }
        } else {
            Self {
                name: s.to_string(),
                email: String::new(),
            }
        }
    }

    /// `Name <email>`, or just one of them.
    pub fn render(&self) -> String {
        match (self.name.is_empty(), self.email.is_empty()) {
            (false, false) => format!("{} <{}>", self.name, self.email),
            (false, true) => self.name.clone(),
            _ => self.email.clone(),
        }
    }

    /// Same person: same email (case-insensitive), else same name.
    pub fn same(&self, other: &Participant) -> bool {
        if !self.email.is_empty() && !other.email.is_empty() {
            self.email.eq_ignore_ascii_case(&other.email)
        } else {
            !self.name.is_empty() && self.name == other.name
        }
    }
}

/// A meeting as read from an invitation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Invite {
    pub uid: String,
    /// Identifies one occurrence of a recurring meeting (raw value).
    pub recurrence_id: String,
    /// Incremented by the organizer's calendar on every update.
    pub sequence: i64,
    /// `LAST-MODIFIED`, else `DTSTAMP` (UTC, `YYYYMMDDTHHMMSSZ`).
    pub modified: String,
    pub cancelled: bool,
    pub title: String,
    /// Local `YYYY-MM-DD`.
    pub date: String,
    /// Local `HH:MM`; empty for all-day meetings.
    pub time: String,
    /// `HH:MM` (same day) or `YYYY-MM-DD HH:MM`; for all-day meetings the
    /// last day if it is not `date`. May be empty.
    pub end: String,
    pub location: String,
    /// Online meeting URL (Teams, Zoom, Meet), if any.
    pub online: String,
    pub organizer: Option<Participant>,
    /// Attendees (without rooms and resources).
    pub participants: Vec<Participant>,
    /// Markdown.
    pub description: String,
    /// Attached files: name and content.
    pub files: Vec<(String, Vec<u8>)>,
    /// Attached links: name and URL.
    pub links: Vec<(String, String)>,
}

/// Reads the meetings of a dropped file (`.ics` or `.eml`), converting times
/// to `local`.
pub fn read_invites(name: &str, data: &[u8], local: &TimeZone) -> Result<Vec<Invite>> {
    if data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        bail!(
            "{name}: Outlook .msg files cannot be read; save the meeting as .ics, or the invitation as .eml"
        );
    }
    let start = String::from_utf8_lossy(&data[..data.len().min(512)]);
    let start = start.trim_start_matches('\u{feff}').trim_start();
    let invites = if start.to_ascii_uppercase().starts_with("BEGIN:VCALENDAR") {
        read_calendar(&String::from_utf8_lossy(data), local)
    } else {
        read_mail(data, local)?
    };
    if invites.is_empty() {
        bail!("{name}: no meeting found (drop an .ics file or a meeting invitation e-mail)");
    }
    Ok(invites)
}

// --- E-mail -----------------------------------------------------------------

fn read_mail(data: &[u8], local: &TimeZone) -> Result<Vec<Invite>> {
    let Some(message) = mail_parser::MessageParser::default().parse(data) else {
        bail!("not an iCalendar file or e-mail");
    };
    let mut invites = Vec::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for part in message.parts() {
        if part.is_multipart() || part.is_message() {
            continue;
        }
        let name = part
            .attachment_name()
            .unwrap_or_default()
            .trim()
            .to_string();
        let is_calendar = part.is_content_type("text", "calendar")
            || part.is_content_type("application", "ics")
            || name.to_ascii_lowercase().ends_with(".ics");
        if is_calendar {
            let text = part
                .text()
                .map(|t| t.into_owned())
                .unwrap_or_else(|| String::from_utf8_lossy(&part.decoded()).into_owned());
            invites.extend(read_calendar(&text, local));
            continue;
        }
        let image = part
            .content_type()
            .is_some_and(|ct| ct.ctype().eq_ignore_ascii_case("image"));
        // Pictures in the text (e.g. signatures) are not attachments.
        if name.is_empty()
            || (image && part.is_inline())
            || part.in_text_body()
            || part.in_html_body()
        {
            continue;
        }
        if !files.iter().any(|(n, _)| *n == name) {
            files.push((name, part.decoded().into_owned()));
        }
    }
    let root = message.root();
    let subject = root
        .subject()
        .map(strip_subject_prefixes)
        .unwrap_or_default();
    let body = root
        .body_text(0)
        .map(|t| clean_description(&t))
        .unwrap_or_default();
    for invite in &mut invites {
        if invite.title.is_empty() {
            invite.title = subject.clone();
        }
        if invite.description.is_empty() {
            if invite.online.is_empty() {
                invite.online = find_online_url(&body);
            }
            invite.description = body.clone();
        }
        for (name, content) in &files {
            if !invite.files.iter().any(|(n, _)| n == name) {
                invite.files.push((name.clone(), content.clone()));
            }
        }
    }
    Ok(invites)
}

/// Removes `FW:`, `Fwd:`, `AW:`, `WG:` and similar prefixes of a subject.
fn strip_subject_prefixes(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(prefix) = ["fw:", "fwd:", "wg:", "aw:", "re:"]
            .iter()
            .find(|p| lower.starts_with(**p))
        else {
            return s.to_string();
        };
        s = s[prefix.len()..].trim_start();
    }
}

// --- iCalendar ----------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Prop {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn text(&self) -> String {
        unescape_text(&self.value)
    }
}

#[derive(Debug, Clone, Default)]
struct Component {
    name: String,
    props: Vec<Prop>,
    children: Vec<Component>,
}

impl Component {
    fn prop(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == name)
    }

    fn all(&self, name: &str) -> impl Iterator<Item = &Prop> {
        self.props.iter().filter(move |p| p.name == name)
    }

    fn value(&self, name: &str) -> String {
        self.prop(name)
            .map(|p| p.value.trim().to_string())
            .unwrap_or_default()
    }
}

/// Parses the components of an iCalendar text (lenient: unknown or broken
/// lines are skipped).
fn parse_components(text: &str) -> Vec<Component> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(rest);
        } else if !line.trim().is_empty() {
            lines.push(line.to_string());
        }
    }
    let mut stack: Vec<Component> = vec![Component::default()];
    for line in lines {
        let Some(prop) = parse_prop(&line) else {
            continue;
        };
        match prop.name.as_str() {
            "BEGIN" => stack.push(Component {
                name: prop.value.trim().to_ascii_uppercase(),
                ..Default::default()
            }),
            "END" if stack.len() > 1 => {
                let done = stack.pop().expect("checked");
                stack.last_mut().expect("root").children.push(done);
            }
            "END" => {}
            _ => stack.last_mut().expect("root").props.push(prop),
        }
    }
    // Unterminated components still count.
    while stack.len() > 1 {
        let done = stack.pop().expect("checked");
        stack.last_mut().expect("root").children.push(done);
    }
    stack.pop().map(|root| root.children).unwrap_or_default()
}

/// Parses `NAME;PARAM=value;PARAM="quoted":value`.
fn parse_prop(line: &str) -> Option<Prop> {
    let end = line.find([';', ':'])?;
    let name = line[..end].trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    let mut rest = &line[end..];
    while let Some(after) = rest.strip_prefix(';') {
        let eq = after.find('=')?;
        let key = after[..eq].trim().to_ascii_uppercase();
        let mut value = String::new();
        let mut chars = after[eq + 1..].char_indices();
        let mut consumed = after.len() - eq - 1;
        let mut quoted = false;
        for (i, c) in chars.by_ref() {
            match c {
                '"' => quoted = !quoted,
                ';' | ':' if !quoted => {
                    consumed = i;
                    break;
                }
                c => value.push(c),
            }
        }
        params.push((key, value));
        rest = &after[eq + 1 + consumed..];
    }
    let value = rest.strip_prefix(':')?.to_string();
    Some(Prop {
        name,
        params,
        value,
    })
}

fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn read_calendar(text: &str, local: &TimeZone) -> Vec<Invite> {
    let mut invites = Vec::new();
    for calendar in parse_components(text) {
        let method = calendar.value("METHOD").to_ascii_uppercase();
        let zones: HashMap<String, TimeZone> = calendar
            .children
            .iter()
            .filter(|c| c.name == "VTIMEZONE")
            .filter_map(|c| Some((c.value("TZID"), vtimezone(c)?)))
            .collect();
        for event in calendar.children.iter().filter(|c| c.name == "VEVENT") {
            if let Some(invite) = read_event(event, &method, &zones, local) {
                invites.push(invite);
            }
        }
    }
    invites
}

fn read_event(
    event: &Component,
    method: &str,
    zones: &HashMap<String, TimeZone>,
    local: &TimeZone,
) -> Option<Invite> {
    let start = when(event.prop("DTSTART")?, zones, local)?;
    let end = event.prop("DTEND").and_then(|p| when(p, zones, local));
    let (date, time, end) = match (start, end) {
        (When::Day(day), end) => {
            // The end of an all-day meeting is exclusive.
            let last = match end {
                Some(When::Day(e)) => e.yesterday().ok().filter(|e| *e > day),
                _ => None,
            };
            (
                day.to_string(),
                String::new(),
                last.map(|d| d.to_string()).unwrap_or_default(),
            )
        }
        (When::At(at), end) => {
            let end = match end {
                Some(When::At(e)) if e.date() == at.date() => hh_mm(e),
                Some(When::At(e)) if e > at => format!("{} {}", e.date(), hh_mm(e)),
                _ => String::new(),
            };
            (at.date().to_string(), hh_mm(at), end)
        }
    };
    let cancelled = method == "CANCEL" || event.value("STATUS").eq_ignore_ascii_case("CANCELLED");
    let mut title = event.prop("SUMMARY").map(Prop::text).unwrap_or_default();
    title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if cancelled {
        for prefix in ["Canceled:", "Cancelled:", "Abgesagt:"] {
            if let Some(rest) = title.strip_prefix(prefix) {
                title = rest.trim().to_string();
            }
        }
    }
    let raw_description = event
        .prop("DESCRIPTION")
        .map(Prop::text)
        .unwrap_or_default();
    let location = event
        .prop("LOCATION")
        .map(Prop::text)
        .unwrap_or_default()
        .trim()
        .to_string();
    let online = [
        "X-MICROSOFT-SKYPETEAMSMEETINGURL",
        "X-MICROSOFT-ONLINEMEETINGCONFLINK",
        "X-GOOGLE-CONFERENCE",
    ]
    .iter()
    .map(|n| event.value(n))
    .find(|v| v.starts_with("https://"))
    .unwrap_or_else(|| {
        let found = find_online_url(&raw_description);
        if found.is_empty() {
            find_online_url(&location)
        } else {
            found
        }
    });
    let organizer = event.prop("ORGANIZER").map(participant);
    let mut participants: Vec<Participant> = Vec::new();
    for attendee in event.all("ATTENDEE") {
        let kind = attendee.param("CUTYPE").unwrap_or("").to_ascii_uppercase();
        if kind == "ROOM" || kind == "RESOURCE" {
            continue;
        }
        let p = participant(attendee);
        if (!p.name.is_empty() || !p.email.is_empty()) && !participants.iter().any(|x| x.same(&p)) {
            participants.push(p);
        }
    }
    let mut files = Vec::new();
    let mut links = Vec::new();
    for attach in event.all("ATTACH") {
        let name = attach
            .param("X-FILENAME")
            .or_else(|| attach.param("FILENAME"))
            .unwrap_or("")
            .trim()
            .to_string();
        if attach
            .param("ENCODING")
            .is_some_and(|e| e.eq_ignore_ascii_case("BASE64"))
        {
            if let Some(bytes) = decode_base64(&attach.value) {
                let name = if name.is_empty() {
                    format!("attachment-{}", files.len() + 1)
                } else {
                    name
                };
                files.push((name, bytes));
            }
        } else {
            let url = attach.value.trim().to_string();
            if url.starts_with("https://") || url.starts_with("http://") {
                let name = if name.is_empty() { url.clone() } else { name };
                links.push((name, url));
            }
        }
    }
    let modified = Some(event.value("LAST-MODIFIED"))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| event.value("DTSTAMP"));
    Some(Invite {
        uid: event.value("UID"),
        recurrence_id: event.value("RECURRENCE-ID"),
        sequence: event.value("SEQUENCE").parse().unwrap_or(0),
        modified,
        cancelled,
        title,
        date,
        time,
        end,
        location,
        online,
        organizer,
        participants,
        description: clean_description(&raw_description),
        files,
        links,
    })
}

fn hh_mm(dt: DateTime) -> String {
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

/// `CN=...:mailto:...` of an `ORGANIZER` or `ATTENDEE`.
fn participant(prop: &Prop) -> Participant {
    let value = prop.value.trim();
    let email = if value.len() > 7 && value[..7].eq_ignore_ascii_case("mailto:") {
        value[7..].trim().to_string()
    } else if value.contains('@') {
        value.to_string()
    } else {
        String::new()
    };
    let mut name = prop.param("CN").unwrap_or("").trim().to_string();
    if name.eq_ignore_ascii_case(&email) {
        name.clear();
    }
    Participant {
        name: natural_name(&name),
        email,
    }
}

/// `Doe, Jane` (directory order) → `Jane Doe`.
fn natural_name(name: &str) -> String {
    let parts: Vec<&str> = name.split(',').map(str::trim).collect();
    match parts.as_slice() {
        [last, first] if !last.is_empty() && !first.is_empty() => format!("{first} {last}"),
        _ => name.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    Day(Date),
    /// Local time.
    At(DateTime),
}

/// Reads a `DTSTART`/`DTEND` value and converts it to local time.
fn when(prop: &Prop, zones: &HashMap<String, TimeZone>, local: &TimeZone) -> Option<When> {
    let value = prop.value.trim();
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    let (day, rest) = value.split_at_checked(8)?;
    if !digits(day) {
        return None;
    }
    let date = Date::new(
        day[..4].parse().ok()?,
        day[4..6].parse().ok()?,
        day[6..8].parse().ok()?,
    )
    .ok()?;
    let Some(time) = rest.strip_prefix(['T', 't']) else {
        return Some(When::Day(date));
    };
    let (time, utc) = match time.strip_suffix(['Z', 'z']) {
        Some(t) => (t, true),
        None => (time, false),
    };
    if time.len() < 4 || !digits(time) {
        return None;
    }
    let second = time.get(4..6).and_then(|s| s.parse().ok()).unwrap_or(0);
    let civil = date.at(time[..2].parse().ok()?, time[2..4].parse().ok()?, second, 0);
    let zone = if utc {
        TimeZone::UTC
    } else if let Some(tzid) = prop.param("TZID") {
        zone_for(tzid, zones).unwrap_or_else(|| local.clone())
    } else {
        // Floating time: as is.
        return Some(When::At(civil));
    };
    let zoned = civil.to_zoned_datetime(zone).ok()?;
    Some(When::At(
        zoned
            .timestamp()
            .to_zoned_datetime(local.clone())
            .datetime(),
    ))
}

fn zone_for(tzid: &str, zones: &HashMap<String, TimeZone>) -> Option<TimeZone> {
    let tzid = tzid.trim().trim_start_matches('/');
    TimeZone::get(tzid)
        .ok()
        .or_else(|| zones.get(tzid).cloned())
}

/// A `VTIMEZONE` as a time zone: its current standard and daylight saving
/// rules (as a POSIX TZ string), or a fixed offset.
fn vtimezone(component: &Component) -> Option<TimeZone> {
    let latest = |kind: &str| {
        component
            .children
            .iter()
            .filter(|c| c.name == kind)
            .max_by_key(|c| c.value("DTSTART"))
    };
    let standard = latest("STANDARD");
    let daylight = latest("DAYLIGHT");
    let std_offset = parse_offset(&standard.or(daylight)?.value("TZOFFSETTO"))?;
    let fixed = || Some(TimeZone::fixed(Offset::from_seconds(std_offset).ok()?));
    let (Some(standard), Some(daylight)) = (standard, daylight) else {
        return fixed();
    };
    let Some(dst_offset) = parse_offset(&daylight.value("TZOFFSETTO")) else {
        return fixed();
    };
    let (Some(to_dst), Some(to_std)) = (posix_rule(daylight), posix_rule(standard)) else {
        return fixed();
    };
    let posix = format!(
        "STD{}DST{},{to_dst},{to_std}",
        posix_offset(std_offset),
        posix_offset(dst_offset)
    );
    TimeZone::posix(&posix).ok().or_else(fixed)
}

/// `+0100`, `-0530`, `+013000` → seconds east of UTC.
fn parse_offset(value: &str) -> Option<i32> {
    let value = value.trim();
    let (sign, digits) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.strip_prefix('+').unwrap_or(value)),
    };
    if digits.len() < 4 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let h: i32 = digits[..2].parse().ok()?;
    let m: i32 = digits[2..4].parse().ok()?;
    let s: i32 = digits.get(4..6).and_then(|s| s.parse().ok()).unwrap_or(0);
    Some(sign * (h * 3600 + m * 60 + s))
}

/// POSIX offsets are west of UTC: +01:00 is `-1:00:00`.
fn posix_offset(east: i32) -> String {
    let west = -east;
    let sign = if west < 0 { "-" } else { "" };
    let a = west.abs();
    format!("{sign}{}:{:02}:{:02}", a / 3600, a % 3600 / 60, a % 60)
}

/// `RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10` with `DTSTART:16010101T030000`
/// → `M10.5.0/3:00:00`.
fn posix_rule(block: &Component) -> Option<String> {
    let rule = block.value("RRULE").to_ascii_uppercase();
    let part = |key: &str| {
        rule.split(';')
            .find_map(|p| p.strip_prefix(key)?.strip_prefix('='))
            .map(str::to_string)
    };
    if part("FREQ")? != "YEARLY" {
        return None;
    }
    let month: u8 = part("BYMONTH")?.parse().ok()?;
    let byday = part("BYDAY")?;
    let (week, day) = byday.split_at(byday.len().checked_sub(2)?);
    let week = match week.trim_start_matches('+') {
        "-1" => 5,
        w => w.parse::<u8>().ok().filter(|w| (1..=4).contains(w))?,
    };
    let day = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"]
        .iter()
        .position(|d| *d == day)?;
    let start = block.value("DTSTART");
    let time = start.split_once('T').map(|(_, t)| t).unwrap_or("000000");
    let num =
        |r: std::ops::Range<usize>| time.get(r).and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
    Some(format!(
        "M{month}.{week}.{day}/{}:{:02}:{:02}",
        num(0..2),
        num(2..4),
        num(4..6)
    ))
}

/// The first Teams, Zoom, Google Meet or Webex meeting URL in a text.
fn find_online_url(text: &str) -> String {
    const MARKERS: &[&str] = &[
        "https://teams.microsoft.com/l/meetup-join/",
        "https://teams.microsoft.com/meet/",
        "https://meet.google.com/",
        ".zoom.us/j/",
        "https://zoom.us/j/",
        ".webex.com/",
    ];
    let mut best: Option<(usize, String)> = None;
    for marker in MARKERS {
        let Some(at) = text.find(marker) else {
            continue;
        };
        // Back to the start of the URL (for `.zoom.us`, `.webex.com`).
        let start = text[..at].rfind("https://").filter(|s| {
            !text[*s..at].contains(|c: char| c.is_whitespace() || c == '<' || c == '>')
        });
        let start = if marker.starts_with("https://") {
            Some(at)
        } else {
            start
        };
        let Some(start) = start else {
            continue;
        };
        let url: String = text[start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '<' | '>' | '"' | ')' | ']'))
            .collect();
        if best.as_ref().is_none_or(|(s, _)| start < *s) {
            best = Some((start, url));
        }
    }
    best.map(|(_, url)| url).unwrap_or_default()
}

/// Turns an invitation text into Markdown: removes the online meeting block
/// (Teams/Zoom dial-in details between `____` lines), surplus blank lines and
/// trailing spaces, and escapes lines that would be headings.
pub fn clean_description(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = text.lines().collect();
    let is_separator = |l: &str| {
        let t = l.trim();
        t.len() >= 10 && t.chars().all(|c| c == '_' || c == '-') && t.starts_with('_')
    };
    let is_online = |block: &[&str]| {
        let joined = block.join("\n").to_ascii_lowercase();
        [
            "teams.microsoft.com",
            "zoom.us",
            "meet.google.com",
            "webex.com",
            "microsoft teams",
        ]
        .iter()
        .any(|m| joined.contains(m))
    };
    let separators: Vec<usize> = (0..lines.len())
        .filter(|i| is_separator(lines[*i]))
        .collect();
    let mut removed = false;
    for pair in separators.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if is_online(&lines[a..=b]) {
            lines.drain(a..=b);
            removed = true;
            break;
        }
    }
    if !removed
        && let Some(&a) = separators.last()
        && is_online(&lines[a..])
    {
        lines.truncate(a);
    }
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        let line = line.trim_end().replace('\u{a0}', " ");
        if line.trim().is_empty() {
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        if line.trim_start().starts_with('#') {
            out.push(format!("\\{}", line.trim_start()));
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n").trim().to_string()
}

/// Decodes base64 (standard alphabet; whitespace and padding are ignored).
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin_posix() -> TimeZone {
        TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
    }

    const OUTLOOK: &str = "BEGIN:VCALENDAR\r
METHOD:REQUEST\r
PRODID:Microsoft Exchange Server 2010\r
VERSION:2.0\r
BEGIN:VTIMEZONE\r
TZID:W. Europe Standard Time\r
BEGIN:STANDARD\r
DTSTART:16010101T030000\r
TZOFFSETFROM:+0200\r
TZOFFSETTO:+0100\r
RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\r
END:STANDARD\r
BEGIN:DAYLIGHT\r
DTSTART:16010101T020000\r
TZOFFSETFROM:+0100\r
TZOFFSETTO:+0200\r
RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\r
END:DAYLIGHT\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
ORGANIZER;CN=\"Doe, Jane\":mailto:jane.doe@example.com\r
ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=John Smith\r
 :mailto:john@example.com\r
ATTENDEE;CUTYPE=ROOM;CN=Room 1:mailto:room1@example.com\r
ATTENDEE;CN=rita@example.com:mailto:rita@example.com\r
DESCRIPTION;LANGUAGE=en-US:Agenda:\\n- Rollout\\, team B\\n\\n# not a heading\\n\\n_\r
 _______________________________________________________________________________\\n\r
 Microsoft Teams meeting\\nJoin: https://teams.microsoft.com/l/meetup-join/abc?x=1\\n\r
 ________________________________________________________________________________\\n\r
UID:040000008200E00074C5B7101A82E008000000\r
RECURRENCE-ID;TZID=W. Europe Standard Time:20270617T140000\r
SUMMARY;LANGUAGE=en-US:PM  Check-in\r
DTSTART;TZID=W. Europe Standard Time:20270617T140000\r
DTEND;TZID=W. Europe Standard Time:20270617T150000\r
LOCATION:Room 1\r
SEQUENCE:2\r
DTSTAMP:20270601T080000Z\r
ATTACH;ENCODING=BASE64;VALUE=BINARY;X-FILENAME=notes.txt:aGVsbG8=\r
ATTACH;FILENAME=Spec:https://wiki.example.com/spec\r
END:VEVENT\r
END:VCALENDAR\r
";

    #[test]
    fn reads_outlook_invitation() {
        let invites = read_invites("x.ics", OUTLOOK.as_bytes(), &TimeZone::UTC).unwrap();
        assert_eq!(invites.len(), 1);
        let i = &invites[0];
        assert_eq!(i.title, "PM Check-in");
        // 14:00 CEST is 12:00 UTC.
        assert_eq!(
            (i.date.as_str(), i.time.as_str(), i.end.as_str()),
            ("2027-06-17", "12:00", "13:00")
        );
        assert_eq!(i.uid, "040000008200E00074C5B7101A82E008000000");
        assert_eq!(i.recurrence_id, "20270617T140000");
        assert_eq!(i.sequence, 2);
        assert_eq!(i.modified, "20270601T080000Z");
        assert!(!i.cancelled);
        assert_eq!(i.location, "Room 1");
        assert_eq!(
            i.online,
            "https://teams.microsoft.com/l/meetup-join/abc?x=1"
        );
        assert_eq!(
            i.organizer,
            Some(Participant {
                name: "Jane Doe".into(),
                email: "jane.doe@example.com".into()
            })
        );
        assert_eq!(
            i.participants,
            vec![
                Participant {
                    name: "John Smith".into(),
                    email: "john@example.com".into()
                },
                Participant {
                    name: String::new(),
                    email: "rita@example.com".into()
                },
            ]
        );
        assert_eq!(
            i.description,
            "Agenda:\n- Rollout, team B\n\n\\# not a heading"
        );
        assert_eq!(i.files, vec![("notes.txt".to_string(), b"hello".to_vec())]);
        assert_eq!(
            i.links,
            vec![(
                "Spec".to_string(),
                "https://wiki.example.com/spec".to_string()
            )]
        );

        // Winter time: 14:00 CET is 13:00 UTC; in Berlin it stays 14:00.
        let winter = OUTLOOK.replace("20270617T1", "20271217T1");
        let i = &read_invites("x.ics", winter.as_bytes(), &TimeZone::UTC).unwrap()[0];
        assert_eq!((i.date.as_str(), i.time.as_str()), ("2027-12-17", "13:00"));
        let i = &read_invites("x.ics", winter.as_bytes(), &berlin_posix()).unwrap()[0];
        assert_eq!(i.time, "14:00");
    }

    #[test]
    fn cancellation_utc_and_all_day() {
        let text = "BEGIN:VCALENDAR\nMETHOD:CANCEL\nBEGIN:VEVENT\nUID:u1\nSUMMARY:Canceled: Kickoff\n\
DTSTART:20270105T090000Z\nDTEND:20270105T100000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:u2\nSUMMARY:Offsite\n\
DTSTART;VALUE=DATE:20270110\nDTEND;VALUE=DATE:20270112\nEND:VEVENT\nEND:VCALENDAR\n";
        let invites = read_invites("x.ics", text.as_bytes(), &berlin_posix()).unwrap();
        assert!(invites[0].cancelled);
        assert_eq!(invites[0].title, "Kickoff");
        assert_eq!(
            (invites[0].time.as_str(), invites[0].end.as_str()),
            ("10:00", "11:00")
        );
        assert_eq!(invites[1].date, "2027-01-10");
        assert_eq!(invites[1].time, "");
        assert_eq!(invites[1].end, "2027-01-11");
    }

    #[test]
    fn iana_time_zone_ids() {
        let text = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:u\nSUMMARY:S\n\
DTSTART;TZID=America/New_York:20270105T090000\nEND:VEVENT\nEND:VCALENDAR\n";
        if TimeZone::get("America/New_York").is_ok() {
            let i = &read_invites("x.ics", text.as_bytes(), &TimeZone::UTC).unwrap()[0];
            assert_eq!(i.time, "14:00");
        }
    }

    #[test]
    fn reads_invitation_mail() {
        let mail = format!(
            "From: Jane <jane.doe@example.com>\r
Subject: FW: PM Check-in\r
MIME-Version: 1.0\r
Content-Type: multipart/mixed; boundary=\"b1\"\r
\r
--b1\r
Content-Type: multipart/alternative; boundary=\"b2\"\r
\r
--b2\r
Content-Type: text/plain; charset=utf-8\r
\r
Body text\r
--b2\r
Content-Type: text/calendar; charset=utf-8; method=REQUEST\r
Content-Transfer-Encoding: 7bit\r
\r
{}\r
--b2--\r
--b1\r
Content-Type: application/pdf; name=\"Slides.pdf\"\r
Content-Disposition: attachment; filename=\"Slides.pdf\"\r
Content-Transfer-Encoding: base64\r
\r
JVBERg==\r
--b1\r
Content-Type: image/png; name=\"image001.png\"\r
Content-Disposition: inline; filename=\"image001.png\"\r
Content-ID: <image001.png@01>\r
Content-Transfer-Encoding: base64\r
\r
iVBORw==\r
--b1--\r
",
            OUTLOOK.replace("ATTACH;", "X-NO;").trim_end()
        );
        let invites = read_invites("x.eml", mail.as_bytes(), &TimeZone::UTC).unwrap();
        assert_eq!(invites.len(), 1);
        let names: Vec<&str> = invites[0].files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["Slides.pdf"]);
        assert_eq!(invites[0].files[0].1, b"%PDF");
        assert_eq!(invites[0].title, "PM Check-in");
    }

    #[test]
    fn errors_and_helpers() {
        assert!(read_invites("x.msg", &[0xD0, 0xCF, 0x11, 0xE0, 0, 0], &TimeZone::UTC).is_err());
        assert!(read_invites("x.eml", b"Subject: hi\r\n\r\nno meeting", &TimeZone::UTC).is_err());
        assert_eq!(strip_subject_prefixes("FW: Fwd: AW: Sync"), "Sync");
        assert_eq!(decode_base64("aGVs\nbG8="), Some(b"hello".to_vec()));
        assert_eq!(
            Participant::parse("Jane Doe <j@x.com>").render(),
            "Jane Doe <j@x.com>"
        );
        assert_eq!(Participant::parse("j@x.com").email, "j@x.com");
        assert_eq!(Participant::parse("Jane").name, "Jane");
        assert_eq!(posix_offset(3600), "-1:00:00");
        assert_eq!(posix_offset(-19800), "5:30:00");
        assert_eq!(parse_offset("-0530"), Some(-19800));
        assert_eq!(
            find_online_url("Join https://acme.zoom.us/j/123?pwd=x now"),
            "https://acme.zoom.us/j/123?pwd=x"
        );
    }
}
