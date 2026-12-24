# Medusa

> Keep an eye on many small projects at once.

Medusa is a local, single-user project tracker for people who juggle many small
projects in parallel. It is a single Rust binary that runs on your laptop,
serves a web UI on `localhost`, and stores **everything as plain Markdown
files** — ideally inside an Obsidian vault, so you can read and edit your data
with any editor.

> **Status:** Early development. This README describes the intended design.
> Implemented so far (roadmap step 1): projects stored as Markdown, groups,
> tags, links, people with roles, project dates, archiving, the web UI, settings, and
> install / start / stop / uninstall with auto-launch; todos for projects and
> links; JIRA, wiki and Slack data for links (Slack: todos from monitored
> threads) and people autocomplete; todos from JIRA status changes; meetings dropped from Outlook; links dropped from browsers and editors; AI summaries
> of links. Everything else is
> planned; see the [Roadmap](#roadmap).

---

## Table of Contents

- [Goals and Non-Goals](#goals-and-non-goals)
- [Installation](#installation)
- [Command-Line Interface](#command-line-interface)
- [Concepts](#concepts)
- [Data Storage](#data-storage)
- [Integrations](#integrations)
  - [Secrets](#secrets)
  - [Links](#links)
  - [JIRA](#jira)
  - [Wiki (Confluence)](#wiki-confluence)
  - [People Autocomplete](#people-autocomplete)
  - [Slack](#slack)
  - [Calendar (Outlook)](#calendar-outlook)
  - [AI Agents](#ai-agents)
- [Todos](#todos)
- [Meetings](#meetings)
- [Project Check-ins](#project-check-ins)
- [Web UI](#web-ui)
- [Configuration](#configuration)
- [Updating](#updating)
- [Uninstalling](#uninstalling)
- [Architecture](#architecture)
- [Roadmap](#roadmap)
- [Open Questions](#open-questions)
- [Development](#development)
- [License](#license)

---

## Goals and Non-Goals

### Goals

- **Track many small projects** in parallel without losing track of people,
  meetings, links, and open todos.
- **Plain files as the source of truth.** All data lives as Markdown files in a
  folder structure you control (e.g. an Obsidian vault or a subfolder of one).
- **Zero external dependencies.** No database, no cache server, no separate web
  server, no runtime. One binary.
- **Local and single-user.** Runs on `localhost`; no authentication needed.
- **Smart links.** JIRA and Slack links fetch live information, and Slack
  threads turn into todos.
- **Optional AI.** Summaries and smarter todo extraction when an AI agent is
  configured; sensible plain-text fallbacks when not.

### Non-Goals

- Multi-user collaboration, sharing, or hosting Medusa on a server.
- Replacing JIRA, Slack, or Outlook. Medusa links to and reads from them; it is
  not the system of record for tickets, chats, or calendars.
- Heavy project management (Gantt charts, resource planning, budgets).

---

## Installation

Install with a single command (Linux and macOS):

```bash
curl -fsSL https://raw.githubusercontent.com/mpetersen/medusa/main/install.sh | bash
```

The installer:

1. Detects OS and CPU architecture and downloads the matching release binary
   from GitHub Releases (with checksum verification).
2. Installs everything into `~/.medusa`:
   ```
   ~/.medusa/
   ├── bin/medusa          # the binary
   ├── config.toml         # configuration (managed through the web UI)
   ├── secrets/            # API tokens (file permissions 0600)
   ├── medusa.env          # optional environment variables (e.g. secrets)
   ├── people.json         # people directory for autocomplete
   ├── slack.json          # Slack messages already turned into todos
   ├── jira_todos.json     # JIRA status todos already added
   ├── index/              # derived data, e.g. jira.json (safe to delete)
   └── logs/               # medusa.log: errors and warnings (rotated at 5 MB)
   ```
3. Adds `~/.medusa/bin` to your `PATH` (via a symlink in `~/.local/bin` or a
   shell profile entry).
4. Registers Medusa to **auto-launch on login**:
   - Linux: systemd user service (`~/.config/systemd/user/medusa.service`)
   - macOS: LaunchAgent (`~/Library/LaunchAgents/com.github.mpetersen.medusa.plist`)
5. Starts Medusa and prints the URL, e.g. `http://localhost:4567`.

On first launch, the web UI walks you through the initial setup: choosing the
root folder (e.g. your Obsidian vault), and optionally connecting JIRA, Slack,
and an AI agent.

---

## Command-Line Interface

The CLI is deliberately minimal. Everything else is configured in the web UI.

| Command            | Description                                                        |
| ------------------ | ------------------------------------------------------------------ |
| `medusa start`     | Start Medusa in the background (via the OS service if registered). |
| `medusa stop`      | Stop the running Medusa instance.                                  |
| `medusa update`    | Update to the latest release (`--force`: reinstall anyway).        |
| `medusa uninstall` | Stop Medusa, remove the auto-launch entry, and delete `~/.medusa`. |

Two more commands are used internally: `medusa serve` runs the server in the
foreground (this is what systemd/launchd execute), and `medusa install` sets up
`~/.medusa`, auto-launch and the `PATH` link (run by `install.sh`).

Medusa never deletes your Markdown project files — those live in your root
folder, not in `~/.medusa`.

---

## Concepts

### Project

A project is a **directory** containing a `project.md` file. Each project has:

- **Title**
- **Description**
- **Status** (e.g. `active`, `on-hold`)
- **Tags** — to find related projects across different folders
- **Links** — wiki pages (architecture, requirements, …), JIRA, Slack, and any
  other URL
- **People with roles** — e.g. architect, product manager, program manager
  (the set of roles is configurable)
- **Dates** — milestones such as testing, stage, or production (labels are
  free text; suggested labels are configurable)
- **Meetings** — dropped from Outlook (`.ics` or invitation e-mail), with
  participants, description, attachments and todos
- **Todos** — manual or derived from Slack and meetings
- **Check-in history** — periodic status updates

### Groups (Folder Hierarchy)

Projects can be grouped by nesting them in folders. Any folder that does **not**
contain a `project.md` is a group. Groups can be nested arbitrarily:

```
Projects/
├── Platform/
│   ├── Auth Migration/
│   │   └── project.md
│   └── Logging Revamp/
│       └── project.md
└── Customer/
    └── ACME Onboarding/
        └── project.md
```

### Tags

Tags cut across the folder hierarchy. A project in `Platform/` and one in
`Customer/` can both be tagged `#security` and show up together in search and
filtered views. Tags use Obsidian-compatible syntax.

### Archived Projects

Archiving a project **moves its directory into a configurable archive folder**
(default: `_Archive/` below the root folder), keeping its group path, e.g.
`Platform/Auth Migration/` → `_Archive/Platform/Auth Migration/`.

Archived projects are:

- excluded from search and default views,
- not monitored (no JIRA polling, no Slack monitoring, no meeting tracking, no
  check-ins).

They can be viewed in a separate "Archive" view. Un-archiving moves the project
back to its original location.

---

## Data Storage

### Root Folder

Medusa reads and writes Markdown below one configurable root folder, e.g.
`~/Obsidian/Work/Projects`. On startup, Medusa scans the root folder recursively
and loads all projects. Configurable **ignore patterns** let you skip
subdirectories (e.g. `.obsidian`, `templates`, `attachments`). The archive
folder is not scanned for active projects.

Medusa watches the folder for changes, so edits made in Obsidian or any other
editor are picked up while Medusa is running.

### File Layout per Project

```
Auth Migration/
├── project.md               # metadata, description, people, todos, links, meetings
├── attachments/             # files attached to meetings
│   └── Slides.pdf
├── summaries/               # AI summaries of links, one file per link
│   └── AUTH-123 Migrate services 3f2a9c1e.md
├── checkins/
│   └── 2026-12-15.md        # periodic check-in answers
└── slack/
    └── <thread-id>.md       # captured thread summaries
```

### `project.md` Example

The front matter (readable by Obsidian's Properties and Dataview) holds the
title, status and tags; everything else lives in sections of the body, in
this order: description, `## Dates`, `## People`, `## Todos`, `## Links`,
`## Meetings`. They read naturally in Obsidian, and todos are regular
Markdown tasks.

Dates and people are tables. A person is written as `Name <email>` (the
email is a link in Obsidian and easy to copy), as are meeting participants.
Other columns (e.g. `slack`, added in Obsidian) are kept. Earlier formats are
read and written as these tables on the next save: dates and people in the
front matter, a `## Persons` heading, the table with Name/Email/Role
columns, and the list formats.

```markdown
---
title: Auth Migration
status: active
tags: [security, platform]
checkin:
  interval: weekly
---

# Auth Migration

Move all internal services from the legacy auth server to Okta.

## Dates

| What | Date |
| --- | --- |
| testing | 2027-01-15 |
| production | 2027-03-01 |

## People

| Who | Role | slack |
| --- | --- | --- |
| Jane Doe <jane.doe@example.com> | architect | U012ABCDEF |
| John Smith <john.smith@example.com> | product-manager | |

## Todos

- [ ] Book the kickoff room (created: 2026-12-20, due: 2027-01-08)

## Links

- [Architecture](https://wiki.example.com/display/ARCH/Auth+Migration)
  - kind: wiki
  - authors: Jane Doe, John Smith
  - description:
    Target architecture, still a draft.
  - todos:
    - [ ] Review section 3 (created: 2026-12-15, due: 2026-12-22)
    - [x] Read the intro (created: 2026-12-15, done: 2026-12-16)
- [Migrate internal services to Okta](https://example.atlassian.net/browse/AUTH-123)
  - kind: jira
  - authors: John Smith
- [Kickoff thread](https://example.slack.com/archives/C0123/p1700000000000000)
  - kind: slack
  - monitor: true
```

### Meetings Section

Meetings live in the `## Meetings` section of `project.md`, newest first. Each
meeting is a list item with its properties nested below it; the calendar ids
(`uid`, `recurrence_id`, `sequence`, `modified`) follow the date, as they
identify the meeting when it is dropped from Outlook again. Attached files are
stored in the project's `attachments/` folder and linked from the meeting.

```markdown
## Meetings

- PM Check-in
  - date: 2026-12-17 14:00
  - uid: 040000008200E00074C5B7101A82E008...   # Outlook's id of the meeting
  - recurrence_id: 20261217T140000             # occurrence of a series
  - sequence: 2                                # Outlook's update counter
  - modified: 20261216T100000Z
  - end: 15:00
  - location: Room 1
  - online: https://teams.microsoft.com/l/meetup-join/...
  - organizer: Jane Doe <jane.doe@example.com>
  - participants:
    - Jane Doe <jane.doe@example.com>
    - John Smith <john.smith@example.com>
  - description:
    Agenda: rollout plan for team B.
  - attachments:
    - [Slides.pdf](attachments/Slides.pdf)
    - [Spec](https://wiki.example.com/spec)
  - todos:
    - [ ] Send updated timeline to John (created: 2026-12-17, due: 2026-12-19)
```

`date` is `YYYY-MM-DD HH:MM` (just the date for an all-day meeting); `end` is
`HH:MM`, or a date (and time) on another day. A cancelled meeting gets
`- status: cancelled`. Meetings created in Medusa get a generated `uid`.
Unknown properties are kept.

### Todo Format

Todos are Markdown tasks with their dates in parentheses. The project's own
todos live in the `## Todos` section of `project.md` (between the description
and `## Links`); todos of a link live below that link (see [Links](#links)):

```markdown
## Todos

- [ ] Book the kickoff room (created: 2026-12-20, due: 2027-01-08)
  Lines indented below a todo are kept as notes.
- [x] Draft the rollout plan (created: 2026-12-18, done: 2026-12-19)
```

`created` is set when the todo is added and `done:` when it is checked off;
`due` is optional. Other `key: value` attributes in the parentheses are kept.
Todos keep the order you give them (drag and drop in the web UI); new todos
are added at the end.

### Index

If needed for performance (e.g. full-text search, people directory cache),
Medusa may build an index in `~/.medusa/index/`. The index is **derived data
only**: it can be deleted at any time and is rebuilt from the Markdown files
and the integrations.

---

## Integrations

All integrations are optional and configured in the web UI.

### Secrets

Secrets (API tokens) are resolved in this order:

1. **Environment variable** — a setting can reference a variable by name, e.g.
   `token_env = "MEDUSA_SLACK_TOKEN"`.
2. **Secrets file** — `~/.medusa/secrets/<name>`, file permissions `0600`.
   This is the default when you enter a token in the web UI.

Because Medusa is launched on login by systemd/launchd, it does **not** see
variables exported in your shell profile (`.bashrc`, `.zshrc`). To make
environment variables available, put them into `~/.medusa/medusa.env`
(`KEY=value` lines, `0600`), which Medusa loads at startup. When started with
`medusa start` from a shell, the shell's environment is used as well.

More sophisticated storage (macOS Keychain, Linux Secret Service) may follow
later.

### Links

Every link is clickable and opens in the default browser. Links are typed
(`wiki`, `jira`, `slack`, `other`), detected automatically from the URL where
possible (including the configured JIRA and wiki servers). JIRA, wiki and
Slack links are "intelligent" — see below.

Besides title, type and URL, every link (of any type) has optional
**authors**, an optional **description** (Markdown, may span several lines)
and a list of **todos**. All of it is stored in Markdown.
Links are stored in the `## Links` section of `project.md` (see the example
above):

- One list item per link: `[Title](url)`, or `<url>` without a title.
- Instead of a URL, a JIRA issue key can be entered (`{Project}-{Number}`,
  e.g. `AUTH-123`): it becomes a link to the issue on the configured JIRA
  (`…/browse/AUTH-123`).
- Sub-items `kind:`, `authors:` (comma-separated names), `description:` (text
  indented below it) and `todos:` (tasks indented below it). Other sub-items,
  e.g. `monitor: true`, are kept.
- For JIRA and wiki links, an empty title and empty authors are filled in from
  JIRA / the wiki and saved. Values you entered are never overwritten; clear a
  field to have it fetched again.
- Each todo is a task with its dates in parentheses:
  `- [ ] text (created: 2026-12-15, due: 2026-12-22)`. `created` is set when
  the todo is added, `done:` when it is checked off. `due` is optional.
  Lines indented below a todo are kept as notes.
- Medusa writes links grouped by kind (wiki, JIRA, Slack, other); within a
  kind, and for todos, your order is kept (drag and drop in the web UI). The
  section is always written last, after the description and `## Todos`.

In the web UI, links are grouped by kind. Todos are shown below their link;
clicking a todo turns it into a small form (text, due date), the checkbox
marks it done. Project cards show the open todos as coloured dots with numbers:
red for overdue, orange for due within a week, grey for the others.

**Adding links by drag and drop:** drag a page from the address bar of
another browser window (or a link on a page), or plain text from an editor,
onto a project. Text may hold any number of URLs, Markdown links
(`[Title](https://…)`) and lines that are just a JIRA issue key. The page
title that comes along is used as the link's title, except for JIRA, wiki
and Slack links when these are set up (their titles are fetched). Dropped on
a meeting, the links are attached to the meeting instead. Links that are
there already are skipped; text dropped on a text field goes into the field.

Links in the front matter (written by earlier versions) are still read and
moved into the `## Links` section on the next save.

### JIRA

Set up in **Settings → JIRA**:

- **JIRA URL**, e.g. `https://acme.atlassian.net`. The token is only ever sent
  to this server; links to other hosts are not fetched.
- **Email + API token** for Jira Cloud (basic auth), or **no email + personal
  access token** for Jira Server/Data Center (bearer auth).
- The token is stored in `~/.medusa/secrets/jira_token` (mode `0600`).
  Alternatively, name an environment variable: the token is then read only
  from that variable, no token needs to be entered. Define it in
  `~/.medusa/medusa.env` (read when needed, no restart required); variables
  from your shell are only seen if Medusa was started from that shell.
- **People fields:** JIRA fields that hold people besides the assignee, e.g. `PdM Lead`, `Architect`, `Engineering Lead`, `PgM Lead`.
  These are usually custom fields with instance-specific ids, so they are
  configured by the name shown in JIRA (Medusa looks up the id) or by id
  (`customfield_10042`). Single- and multi-user fields are supported.
- **Date fields:** dates of issues that become dates of the projects linking
  them, one per line: a JIRA project (its key, or `*` for all) and a date
  field, by name (`Release Date`, `Due date`) or id (`customfield_10050`,
  `duedate`), optionally followed by `= label`, e.g.
  `REL Release Date = production`. See below.
- **Status todos:** todos added to JIRA links when the issue has been in a
  status for a while, one per line: a JIRA project (key, or `*`), the
  status, the days, `true` (only issues assigned to you) or `false`, and
  the todo's text, e.g. `IMPL "Code Review" 5 true "Finish Code Review"`.
  See below.
- **Test connection** checks the values in the form, without saving them,
  and reports which people and date fields were found.

For each JIRA link (`…/browse/KEY-123`, `…?selectedIssue=KEY-123`, …), Medusa
fetches the issue's **summary, status, assignee, type, due date, and the
configured people fields** (not the priority or the author):

- The **summary becomes the link title** if the link has none (saved in
  `project.md`, see [Links](#links)).
- Shown with the link: the issue key, a status pill, the assignee, type,
  due date, and when it was last updated. Errors (e.g. no access)
  are shown at the link; the last good data is kept.
- Refreshed in the background (interval configurable, default 60 minutes),
  right away for new links, and on demand with the link's **↻** button.
- Status, assignee etc. are cached in `~/.medusa/index/jira.json` (derived
  data) and not written to `project.md`.
- Uses the system's certificate store, so company CAs work.

**Dates from JIRA:** for each JIRA link to an issue of a JIRA project with a
configured date field, the field's value is added to the project's dates
(labelled with the configured label, else the issue's summary; with several
date fields for one issue, the field name is added). The field may be a
date, a date-time, a text or select field with a date in about any format
(`2027-02-26`, `26/Feb/27`, `Feb 26, 2027`, `26.02.2027`, …; two-digit
years are this century, numeric dates are day first unless that cannot be),
or a version field (its release date; the earliest of several). The `jira` column of
the `## Dates` table names the issue (`REL-12`, or `REL-12 Release Date`
with several fields):

```markdown
| What | Date | jira |
| --- | --- | --- |
| testing | 2027-01-15 | |
| Release 3.2 | 2027-03-01 | REL-12 |
```

Such dates are kept up to date with each refresh of the issue: a changed
date in JIRA changes the project's date, and the date is removed when the
field is cleared in JIRA or the link is removed from the project. The label
is yours to change. When date fields are added or removed, the `jira`
column of existing rows is adjusted (e.g. `REL-12` → `REL-12 Release
Date`) instead of the date being added again. Rows without an issue in the
`jira` column are never touched.

**Todos from JIRA status changes:** for each JIRA link to an issue of a
JIRA project with a configured status todo, the todo is added to the link
once the issue has been in the status for the configured number of days
(`0`: right away; counted from the issue's last change to that status in
its history, or its creation). With `true`, only issues assigned to you
(the user of the JIRA token) get the todo. Each todo is added once each
time the issue enters the status, even if you delete it (remembered in
`~/.medusa/jira_todos.json`; forgotten when the link is removed). The todo
names the issue:

```markdown
- [ ] Finish Code Review (created: 2026-12-23, jira: IMPL-7)
```

The status is checked with each refresh of the issue (and with **↻**), the
delay every minute.

Everyone found (assignee, people fields) is added to the **people
directory**, see
[People Autocomplete](#people-autocomplete).

### Wiki (Confluence)

Set up in **Settings → Wiki**: the wiki URL (Confluence Cloud:
`https://acme.atlassian.net/wiki`), and email + API token (Cloud) or a personal
access token (Server/Data Center), stored in `~/.medusa/secrets/wiki_token` or
read from an environment variable. If the wiki is on the same site as JIRA
and has no token of its own, the **JIRA credentials are used**. The token is
only sent to the wiki's host. **Test connection** checks the form's values.

For wiki links (`…/pages/123456/…`, `…viewpage.action?pageId=…`,
`…/display/SPACE/Page+Title`), Medusa fetches the **page title** and the
**authors** (creator and everyone who published changes) and fills them into
the link's empty title and authors (saved in `project.md`). This happens
right away for new links, in the background for links still missing them,
and on demand with the link's **↻** button. Authors are shown at the link and
added to the people directory. Fetched data is cached in
`~/.medusa/index/wiki.json`.

### People Autocomplete

`~/.medusa/people.json` collects people (name, email, JIRA/wiki/Slack id,
where they were seen) from JIRA issues, wiki page authors, Slack threads, and
the people added to projects. When adding
a person to a project, typing a name or email suggests matching people;
picking one fills in name and email. The directory lives in the Medusa home,
not in the projects folder.

### Slack

Set up in **Settings → Slack**: add a **user token** (`xoxp-…`) **per
workspace**. A token belongs to exactly one workspace (a token of an
Enterprise Grid organization covers the organization's workspaces). Adding a
token tests it; the list shows which workspace each token belongs to and
which scopes are missing. Tokens are stored in `~/.medusa/secrets/slack_tokens`;
alternatively, name environment variables (comma-separated) to read them
from. For each link, the token of the link's workspace is used (by host, or
by team id in `app.slack.com` links); if none matches (e.g. Enterprise Grid
links on other hosts), the other tokens are tried. If no token can read a
link, the error names the link's workspace and the ones that are set up.

Supported links:

- conversations: channels, private channels, DMs and group DMs
  (`https://acme.slack.com/archives/C…`, `G…`, `D…`,
  `https://app.slack.com/client/T…/C…`),
- messages and threads (`…/archives/C…/p…`, a reply with `?thread_ts=…`,
  `app.slack.com/client/…/thread/…`).

For these links:

- An empty title is filled in: `#channel`, for DMs the names of the other
  members (`Jane Doe, Bob Builder`), or for threads `#channel: start of the
  first message`. Empty authors: the members
  of a DM, the person who started a thread, or the channel's creator. Values
  you entered are never overwritten.
- Shown at the link: the kind of conversation, replies (threads), and the
  time of the last message. Every Slack link has a **↻** button.
- **Monitoring** (checkbox in the link form, stored as `- monitor: true`; on
  by default for new Slack links): monitored links are checked every polling
  interval (default 4 hours) and with **↻**. An open project page shows new
  todos within a minute. Messages that **@-mention you**
  or that **you react to** with one of the configured reactions (default 👀
  `eyes`) become **todos of the link**: `Author: message [↗](link to the
  message)`, with the first message of the thread as a note (in the file).
  Threads: all messages are checked. Conversations: new messages since the
  last check, including replies in threads with new activity. Your todo
  reactions are found on messages of any age (via the list of your
  reactions; needs `reactions:read`). The first check of a monitored link
  (threads, too) makes todos only of messages as recent as mention todos are
  shown (`hide_mentions_after_days`, 14 by default; 0: all): older mentions,
  and reactions you added before, are skipped (remove the reaction and add
  it again to get a todo). If your reactions cannot be read, the link says
  why; the tooltip of "monitored" shows the last check and how many of your
  todo reactions it found.
- Each such todo carries the message id (`slack: 1700000123.000200`); its
  `created` date is the date of the Slack message (UTC). A message becomes a
  todo only once, even if you delete the todo (remembered per link in
  `~/.medusa/slack.json`; forgotten when the link is removed). For a todo
  from a reaction: remove the reaction, check (↻), and add it again to get a
  new todo.
- Posters, thread starters, and DM members are added to the people directory
  (with email if the token has `users:read.email`).

Planned: summaries and quick links with AI (see [AI Agents](#ai-agents)).

**Authentication:** Slack **user tokens** (`xoxp-…`) with read-only scopes:
`channels:history`, `groups:history`, `im:history`, `mpim:history`,
`users:read`, `reactions:read` (your todo reactions, also on older
messages); optionally `users:read.email` (emails for people autocomplete) and
`channels:read`, `groups:read`, `im:read`, `mpim:read` (channel names and
group DM members; without them, a group DM cannot be told apart from a
private channel).

The scopes must be **User Token Scopes** (in an app manifest:
`oauth_config.scopes.user`, not `…scopes.bot`). A token keeps the scopes it
was created with: after adding scopes to the app, **reinstall the app** to
the workspace and add the new user token in Medusa (and remove the old one).
Settings → Slack shows the scopes each token really has. Enterprise Grid
organization tokens work as well: where Slack needs the workspace (e.g. for
your reactions), Medusa asks for each workspace of the organization.

**Errors** are shown at the link and logged with Slack's details (method,
workspace, the conversation, missing and granted scopes) to
`~/.medusa/logs/medusa.log`. `team_access_not_granted` means the token's
Slack app is not granted access to the workspace of that conversation (in an
Enterprise Grid organization, the app is installed for the organization but
not added to every workspace): ask an admin to add the app to that
workspace, or add a token installed in that workspace in Settings → Slack.

You can **reuse an existing token**, e.g. one you already created for a Slack
MCP server, as long as it is a user token with these scopes. Bot tokens
(`xoxb-…`) are not sufficient: they only see channels the bot was added to
and do not act as you. Browser session tokens (`xoxc-…`/`xoxd-…`) are not
supported.

### Calendar (Outlook)

Meetings are managed in Outlook, not in Medusa. Medusa **avoids a Microsoft
Graph / M365 integration** (and with it Entra ID app registration and
Okta-backed OAuth), and it cannot receive mail: Outlook sends through
Microsoft's servers, which cannot reach `localhost`. Instead, meetings are
**dragged from Outlook (or the file manager) onto a project** in the web UI —
see [Meetings](#meetings).

Medusa reads iCalendar files (`.ics`) and e-mails (`.eml`) with an invitation
in them, as Outlook and other clients create them. Outlook's `.msg` format is
not supported: save the meeting as `.ics` (or the invitation as `.eml`)
instead. Times are converted to your local time zone (Outlook's Windows time
zone names are understood).

**People autocomplete:** people come from **JIRA**, wiki and **Slack** users
and from your projects (name, email, IDs), see
[People Autocomplete](#people-autocomplete). No directory/Graph access is
needed.

A full Microsoft Graph integration (directory search, calendar sync, RSVP
status of attendees) may be added later.

### AI Agents

Medusa can delegate text work to an AI agent; one is active at a time
(Settings → AI, with presets):

- **OpenAI-compatible API** — local models via **Ollama**
  (`http://localhost:11434/v1`), **MLX** (`mlx_lm.server`,
  `http://localhost:8080/v1`), LM Studio or llama.cpp; or OpenAI; or
  **GitHub Models** (`https://models.github.ai/inference`, the models of GitHub Copilot, with a
  GitHub token).
- **Claude API** (Anthropic; API key).
- **A local command** that reads the prompt on stdin and writes the answer to
  stdout, e.g. **Claude Code** (`claude -p`) or the **GitHub Copilot CLI**
  (`copilot -p "$(cat)"`). Medusa runs as a service: if the program is not
  found, use its full path or set `PATH` in `~/.medusa/medusa.env`.

API keys are stored in `~/.medusa/secrets/ai_api_key` (or read from an
environment variable). "Test" in the settings asks the AI for a short answer.

**AI summaries of links:** JIRA, wiki and Slack links have a ✨ button. It
opens a popup with the link's summary; if there is none yet, Medusa fetches
the content and asks the AI:

- JIRA: the issue's fields, description and comments.
- Wiki: the page's text.
- Slack: the whole thread (links to a thread or message), else the
  conversation's last 14 days.

A summary is written in the background: the popup can be closed (or the
page left) meanwhile; ✨ pulses on the link until it is done, and a message
says when it is ready. While it is written, the popup shows the current
step, the model's thinking (if it shows it, e.g. reasoning models on Ollama
or MLX) and the answer as it streams in.

Summaries are stored in the project's `summaries/` folder, one Markdown file
per link, named after its title and a short hash of the URL (the URL in the
front matter identifies the summary). An existing summary is shown, not
written again; "Refresh" in the popup writes a new one. ✨ is in color when a
link has a summary. Content is sent to the configured AI — local models keep
it on your machine.

Planned: summarizing Slack threads in which you are mentioned, extracting
action items, and check-in summaries.

---

## Todos

- Todos belong to a project (or to a global inbox if they cannot be assigned).
- Sources: manual entry, Slack mentions, Slack reactions, JIRA status
  changes, meeting action items, check-ins.
- Each todo links back to its source (Slack thread, meeting note, check-in).
- Todos can have a due date and be completed in the web UI or directly in
  Obsidian.
- Todos also have a created date.
- Todos live in `project.md`: the project's own todos in the `## Todos`
  section, todos attached to a link below that link in `## Links` (see
  [Todo Format](#todo-format)). On the project page they are shown below the
  description, above the links.
- **Older todos are hidden** (they stay in the file): done todos 14 days after
  they were done, and Slack todos from @-mentions when their message is older
  than 14 days (todos from your reactions are not hidden). "Show older
  todos" below a todo list shows them. Both periods are configurable in
  Settings (0: never hide). Hidden todos do not count as open on the
  project cards.
- Slack todos record why they were created: `via: mention` or
  `via: reaction`, e.g.
  `- [ ] Can you review? (created: 2026-12-01, slack: 1700000000.000100, via: mention)`.
- A global todo view aggregates todos across all active projects.

---

## Meetings

Meetings are part of a project: they are stored in its `project.md` (see
[Meetings Section](#meetings-section)) and listed in its **Meetings** section
below the links, **newest first**. Each meeting has:

- **Title**, **date and time** (and an end, a location, and a link to join
  online, e.g. Teams)
- **Participants** — the organizer and the attendees (rooms are left out)
- **Description** — Markdown; for meetings from Outlook, the invitation text
  (dial-in details of Teams, Zoom and the like are left out)
- **Attachments** — files (in the project's `attachments/` folder) and links
- **Todos** — its own todo list, like the todos of the project and its links
- **Status** — cancelled or not

**Editing:** meetings are fully editable in place, like links: click a
meeting to edit its title, date and time, location, online link,
description, attachments and status. The participants of a meeting are a
list like the project's people (without roles): add, edit, remove and
reorder them in place, with names and emails completed from the people
directory; the organizer and you are marked. "+ Add meeting" creates a
meeting from scratch. Files are attached by
dropping them on a meeting or with 📎; removing a file from a meeting (or
deleting the meeting) deletes it from `attachments/` unless another meeting
lists it.

**From Outlook:** drop an `.ics` file or an invitation e-mail (`.eml`) on
the project page (several files at once work, too); "Import files…" in the
Meetings section does the same without drag and drop. Each occurrence of a
recurring meeting is dropped on its own.

Outlook creates these files only when you drag a meeting or e-mail to the
desktop or a folder — browsers never receive them. So drag it to the desktop
first, then drag that file onto Medusa. Dragging a calendar entry from
Outlook straight onto the page still works partly: Outlook then hands over
only its title, date, time and location (as text), and Medusa creates the
meeting from these. Dropping its `.ics` later fills in participants,
description and attachments: the meeting is matched by title and date. An
e-mail dragged straight from Outlook carries nothing Medusa can use.

**Updates:** a meeting from Outlook is identified by its Outlook id (and the
occurrence, for a series). Dropping it again — e.g. the update after the
organizer moved it — updates the meeting. If the invitation differs in more
than the date and time, Medusa asks what to take over:

- **Date and time only** — the new date, time and end (and a
  cancellation); your title, location, participants, description and
  attachments stay as they are.
- **All information** — title, time, location, participants and description
  are taken over (your edits of these are replaced), and new attachments are
  added.

Todos are kept either way. An invitation that
is older than the saved meeting (by Outlook's update counter and
modification time) is ignored. A cancellation marks the meeting as
cancelled.

**Participants become people:** participants that are not yet among the
project's people are added (matched by email, else by name; without a role),
both for dropped meetings and when you edit participants. You are not: enter
your email addresses in Settings → Projects (your JIRA and wiki emails count
as well).

---

## Project Check-ins

Medusa periodically asks you about each active project (interval configurable
per project, e.g. weekly):

- What is the current progress and state?
- Did the regular meetings take place? (pre-filled from the project's meetings)
- Are there new action items or todos?

Prompts appear **in the web UI** and as **desktop notifications**. Answers are
stored as Markdown in `checkins/` and shown as a timeline in the project view.
Projects without recent check-ins are highlighted.

---

## Web UI

The web UI is served by the Medusa binary itself (assets embedded in the
binary) at `http://localhost:<port>`.

Main views:

- **Dashboard** — projects needing attention, open todos, upcoming meetings,
  pending check-ins.
- **Projects** — tree view by folder, filter by tag and status, full-text
  search. Drag a project card onto a group (in the sidebar or a group
  heading) to move it there; onto "All projects" to take it out of its
  group. The project folder is moved accordingly.
- **Project detail** — description, people, links with live JIRA/Slack info,
  dates, meetings, todos, check-in history. Every field is edited in place:
  click it, change it, and it is saved when you press Enter or click
  elsewhere (Esc cancels). Links (within their kind), people and todos are
  reordered by drag and drop (grip on the left; ↑/↓ on a focused grip;
  a dashed box shows where the row will go); links are added by dropping
  them from another browser window or a text editor;
  dates are always chronological, projects and groups alphabetical.
  Archived projects are read-only; they can be deleted ("Delete…"), which
  moves the project folder with everything in it to the system trash
  (Linux: the desktop's trash, restorable from the file manager; macOS: the
  Trash, restorable with Finder's "Put Back"), or deletes it permanently.
  Where the trash refuses the folder (e.g. on macOS for folders in OneDrive
  or iCloud Drive), Medusa offers to delete it permanently; those folders
  usually stay in the cloud's recycle bin for a while. "Open in Obsidian" opens the project's
  `project.md` in Obsidian (can be turned off in Settings → Storage).
- **Todos** — all todos across projects.
- **Archive** — archived projects.
- **Settings** — root folder, ignore patterns, port, auto-launch, integrations,
  AI backend, polling intervals, roles, date labels, update.

Planned later: urgent projects, overdue projects, and other attention views
(to be specified).

---

## Configuration

All configuration is done in the web UI and persisted to
`~/.medusa/config.toml`. Example:

```toml
port = 4567
autostart = true

[storage]
root = "~/Obsidian/Work/Projects"
ignore = [".obsidian", "templates", "attachments"]
open_in_obsidian = true   # "Open in Obsidian" button on project pages
archive_folder = "_Archive"

[roles]
available = ["architect", "product-manager", "program-manager"]

[dates]
labels = ["testing", "stage", "production"]   # suggestions for project dates

[jira]
base_url = "https://example.atlassian.net"
people_fields = ["PdM Lead", "Architect"]
refresh_minutes = 60
token_env = "MEDUSA_JIRA_TOKEN"   # optional; otherwise ~/.medusa/secrets/jira

[[jira.date_fields]]          # dates of linked issues become project dates
project = "REL"               # JIRA project key, or "*" for all
field = "Release Date"        # name as shown in JIRA, or id (customfield_10050, duedate)
label = "production"          # optional; default: the issue's summary

[[jira.status_todos]]         # todos for linked issues in a status
project = "IMPL"              # JIRA project key, or "*" for all
status = "Code Review"        # as named in JIRA
days = 5                      # days in the status before the todo is added (0: right away)
assigned_to_me = true         # only issues assigned to you
text = "Finish Code Review"

[slack]
token_env = ""            # optional, comma-separated variables; otherwise ~/.medusa/secrets/slack_tokens
poll_minutes = 240
todo_reactions = ["eyes"]
hide_mentions_after_days = 14   # hide todos from older @-mentions (0: never); also how far the first check of a link looks back

[todos]
hide_done_after_days = 14       # hide done todos after this many days (0: never)

[meetings]
my_emails = ["me@example.com"]   # not added to a project's people from meetings

[notifications]
desktop = true

[ai]
backend = "openai"                       # "" (none) | "openai" | "anthropic" | "command"
base_url = "http://localhost:11434/v1"   # Ollama; MLX: http://localhost:8080/v1
model = "llama3.2"
# api_key_env = "MEDUSA_AI_KEY"          # else ~/.medusa/secrets/ai_api_key
# command = "claude -p"                  # backend = "command": prompt on stdin
timeout_seconds = 300
```

---

## Updating

Medusa checks GitHub Releases for a new version shortly after it starts and
then twice a day. If there is one, the header shows **Update available**.
Updating runs the installer again — the same procedure as the first
installation: `install.sh` is downloaded, it downloads the new binary,
verifies its checksum, replaces `~/.medusa/bin/medusa`, and restarts the
service. Settings and projects are kept.

- **Web UI:** Settings → **Updates** shows the installed and the latest
  version, **Check now**, and **Update to …**. The page reloads once Medusa is
  back with the new version. The installer's output goes to
  `~/.medusa/logs/update.log`.
- **Terminal:** `medusa update` (checks first; `--force` reinstalls anyway).
- **Manually:** run the install command again (see
  [Installation](#installation)); `MEDUSA_VERSION=v0.1.0` installs a specific
  version.

---

## Uninstalling

```bash
medusa uninstall
```

Stops Medusa, removes the auto-launch entry, removes the `PATH` entry, and
deletes `~/.medusa` (after confirmation). Your Markdown files in the root
folder are **not** touched.

---

## Architecture

- **Language:** Rust, single statically linked binary.
- **Web server:** embedded HTTP server (e.g. `axum`), bound to `127.0.0.1`
  only.
- **Frontend:** static assets embedded into the binary at build time.
- **Storage:** Markdown + YAML front matter in the root folder; file watcher for
  external changes.
- **Background jobs:** in-process scheduler for JIRA refresh, Slack polling,
  and check-in reminders. No external queue or cron.
- **Notifications:** in-app and desktop notifications.
- **Platforms:** Linux and macOS.

---

## Roadmap

1. **MVP:** project model, Markdown storage, folder groups, tags, links,
   archiving, web UI, install/start/stop/uninstall, auto-launch.
2. **Todos and check-ins.**
3. **JIRA integration** (incl. people autocomplete).
4. **Slack monitoring** and todo extraction (incl. people autocomplete).
5. ~~**Calendar:**~~ Done differently: meetings are dropped from Outlook onto
   a project (`.ics` / `.eml`), see [Meetings](#meetings).
6. **AI agents** for summaries. Done: AI summaries of JIRA, wiki and Slack
   links (Ollama, MLX, LM Studio, OpenAI, GitHub Models, Claude, local
   commands); more AI features planned.
7. **Attention views:** urgent and overdue projects.
8. ~~**In-app updates.**~~ Done: update notification, Settings → Updates,
   `medusa update`.
9. **Later:** Microsoft Graph integration, OS keychain for secrets.

---

## Open Questions

- **Dragging meetings out of Outlook:** which Outlook client is used (web,
  new Outlook, classic)? Classic Outlook on Windows drags `.msg` files, which
  Medusa cannot read; there, meetings have to be saved as `.ics` first.
- **Definitions for "urgent" and "overdue" projects:** to be specified.

---

## Development

```bash
cargo test                        # unit tests
cargo run -- serve                # run in the foreground on the configured port
MEDUSA_HOME=/tmp/medusa-dev cargo run -- serve   # use a separate config/home
```

- The web UI lives in `web/` (plain HTML/CSS/JS, no build step) and is
  embedded into the binary at compile time.
- The server binds to `127.0.0.1` only. Requests must use a loopback `Host`
  header, and state-changing requests must be same-origin JSON requests (DNS
  rebinding and CSRF protection for the unauthenticated local API).
- Releases are built by GitHub Actions when a `v*` tag matching the version in
  `Cargo.toml` is pushed. `scripts/release.sh [patch|minor|major|X.Y.Z]` bumps
  the version, runs the CI checks, commits, tags and pushes. `install.sh` honours `MEDUSA_VERSION` (install a
  specific tag), `MEDUSA_HOME`, and `MEDUSA_DOWNLOAD_URL` (alternative download
  location, e.g. for testing).

---

## License

See [LICENSE](LICENSE).
