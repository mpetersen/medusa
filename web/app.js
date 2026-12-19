"use strict";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** Creates a DOM element. `attrs` may contain `on*` handlers, `class`, etc. */
function h(tag, attrs, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs || {})) {
    if (value === null || value === undefined || value === false) continue;
    if (key.startsWith("on") && typeof value === "function") {
      el.addEventListener(key.slice(2), value);
    } else if (key === "class") {
      el.className = value;
    } else if (key === "value") {
      el.value = value;
    } else if (key === "checked" || key === "disabled" || key === "selected") {
      el[key] = !!value;
    } else {
      el.setAttribute(key, value === true ? "" : value);
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    el.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return el;
}

async function api(method, path, body) {
  const opts = { method, headers: {} };
  if (body !== undefined) {
    opts.headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || `${res.status} ${res.statusText}`);
  return data;
}

function toast(message, kind = "info") {
  const el = document.getElementById("toast");
  el.textContent = message;
  el.className = `toast ${kind}`;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => el.classList.add("hidden"), kind === "error" ? 8000 : 3000);
}

const enc = encodeURIComponent;
const projectHref = (id) => `#/project/${enc(id)}`;
const isSafeUrl = (url) => /^(https?|obsidian):\/\//i.test(url);
const LINK_KINDS = ["wiki", "jira", "slack", "other"];
const KIND_ICONS = { wiki: "📄", jira: "🎫", slack: "💬", other: "🔗" };

function externalLink(url, text, cls) {
  if (!isSafeUrl(url)) return h("span", {}, text);
  return h("a", { href: url, target: "_blank", rel: "noopener noreferrer", class: cls }, text);
}

/** Renders a small, safe subset of Markdown into DOM nodes. */
function renderMarkdown(text) {
  const root = h("div", { class: "markdown" });
  let list = null;
  let para = [];
  const flush = () => {
    if (para.length) root.append(h("p", {}, inline(para.join(" "))));
    para = [];
  };
  for (const raw of text.split("\n")) {
    const line = raw.trimEnd();
    let m;
    if (!line.trim()) {
      flush();
      list = null;
    } else if ((m = line.match(/^(#{1,6})\s+(.*)$/))) {
      flush();
      list = null;
      root.append(h(`h${Math.min(m[1].length + 1, 6)}`, {}, inline(m[2])));
    } else if ((m = line.match(/^\s*(?:[-*+]|\d+\.)\s+(.*)$/))) {
      flush();
      if (!list) root.append((list = h("ul")));
      const task = m[1].match(/^\[([ xX])\]\s+(.*)$/);
      list.append(
        task
          ? h("li", { class: "task" }, task[1] === " " ? "☐ " : "☑ ", inline(task[2]))
          : h("li", {}, inline(m[1])),
      );
    } else {
      list = null;
      para.push(line.trim());
    }
  }
  flush();
  return root;
}

function inline(text) {
  const nodes = [];
  const re = /(`[^`]+`)|(\*\*[^*]+\*\*)|(\[([^\]]+)\]\(([^)\s]+)\))|(\[\[([^\]]+)\]\])|(https?:\/\/[^\s<>()]+)/g;
  let last = 0;
  let m;
  while ((m = re.exec(text))) {
    if (m.index > last) nodes.push(text.slice(last, m.index));
    if (m[1]) nodes.push(h("code", {}, m[1].slice(1, -1)));
    else if (m[2]) nodes.push(h("strong", {}, m[2].slice(2, -2)));
    else if (m[3]) nodes.push(externalLink(m[5], m[4]));
    else if (m[6]) nodes.push(h("span", { class: "wikilink" }, m[7].split("|").pop()));
    else if (m[8]) nodes.push(externalLink(m[8], m[8]));
    last = re.lastIndex;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

function statusBadge(status) {
  return h("span", { class: `badge status-${status}` }, status);
}

function tagChips(tags, onClick) {
  return tags.map((t) =>
    onClick
      ? h("button", { class: "tag", type: "button", onclick: () => onClick(t) }, `#${t}`)
      : h("span", { class: "tag" }, `#${t}`),
  );
}

// ---------------------------------------------------------------------------
// State and routing
// ---------------------------------------------------------------------------

const state = {
  status: null,
  scan: null,
  filter: { text: "", tags: new Set(), group: "", status: "" },
};

async function loadStatus() {
  state.status = await api("GET", "/api/status");
  document.title = "Medusa";
  return state.status;
}

async function loadScan() {
  state.scan = await api("GET", "/api/projects");
  return state.scan;
}

const app = () => document.getElementById("app");

function setView(nav, ...nodes) {
  for (const a of document.querySelectorAll("[data-nav]")) {
    a.classList.toggle("active", a.dataset.nav === nav);
  }
  app().replaceChildren(...nodes);
}

async function route() {
  const hash = location.hash.replace(/^#/, "") || "/";
  const [path, query] = hash.split("?");
  const params = new URLSearchParams(query || "");
  const parts = path.split("/").filter(Boolean).map(decodeURIComponent);
  try {
    const status = await loadStatus();
    if (!status.configured && parts[0] !== "settings") {
      location.hash = "#/settings";
      return;
    }
    switch (parts[0] || "") {
      case "":
        return await viewProjects();
      case "archive":
        return await viewArchive();
      case "settings":
        return await viewSettings();
      case "new":
        return await viewEdit(null, params.get("group") || "");
      case "project":
        return parts[2] === "edit" ? await viewEdit(parts[1]) : await viewProject(parts[1]);
      default:
        setView("", h("p", {}, "Not found."));
    }
  } catch (e) {
    setView("", h("div", { class: "notice error" }, e.message));
  }
}

window.addEventListener("hashchange", route);
window.addEventListener("DOMContentLoaded", route);

// ---------------------------------------------------------------------------
// Projects list
// ---------------------------------------------------------------------------

function matchesFilter(p, f) {
  if (f.group && p.group !== f.group && !p.group.startsWith(f.group + "/")) return false;
  if (f.status && p.status !== f.status) return false;
  for (const t of f.tags) if (!p.tags.includes(t)) return false;
  if (f.text) {
    const hay = [p.title, p.group, p.description, ...p.tags, ...p.people.map((x) => `${x.name} ${x.email} ${x.role}`)]
      .join(" ")
      .toLowerCase();
    for (const word of f.text.toLowerCase().split(/\s+/).filter(Boolean)) {
      if (!hay.includes(word)) return false;
    }
  }
  return true;
}

function issuesNotice(scan) {
  if (!scan.issues.length) return null;
  return h(
    "details",
    { class: "notice warn" },
    h("summary", {}, `${scan.issues.length} folder(s) could not be read`),
    h("ul", {}, scan.issues.map((i) => h("li", {}, h("code", {}, i.path || "/"), ": ", i.message))),
  );
}

async function viewProjects() {
  const scan = await loadScan();
  const active = scan.projects.filter((p) => !p.archived);
  const f = state.filter;

  const sidebar = h("aside", { class: "sidebar" });
  const content = h("section", { class: "content" });

  const groupSet = new Set(scan.groups);
  for (const p of active) {
    let g = p.group;
    while (g) {
      groupSet.add(g);
      g = g.includes("/") ? g.slice(0, g.lastIndexOf("/")) : "";
    }
  }
  const groups = [...groupSet].sort((a, b) => a.localeCompare(b));
  const tagCounts = new Map();
  for (const p of active) for (const t of p.tags) tagCounts.set(t, (tagCounts.get(t) || 0) + 1);

  const searchBox = h("input", {
    type: "search",
    placeholder: "Search title, description, people, tags…",
    value: f.text,
    oninput: (e) => {
      f.text = e.target.value;
      renderList();
    },
  });
  const statusSelect = h(
    "select",
    {
      onchange: (e) => {
        f.status = e.target.value;
        renderList();
      },
    },
    h("option", { value: "" }, "Any status"),
    state.status.statuses.map((s) => h("option", { value: s, selected: f.status === s }, s)),
  );

  function renderSidebar() {
    const count = (g) => active.filter((p) => !g || p.group === g || p.group.startsWith(g + "/")).length;
    sidebar.replaceChildren(
      h("h3", {}, "Groups"),
      h(
        "ul",
        { class: "groups" },
        h("li", {}, groupButton("", "All projects", count(""))),
        groups.map((g) => {
          const depth = g.split("/").length - 1;
          return h("li", { class: `depth-${Math.min(depth, 5)}` }, groupButton(g, g.split("/").pop(), count(g)));
        }),
      ),
      h("button", { class: "link-button", type: "button", onclick: newGroup }, "+ New group"),
      tagCounts.size ? h("h3", {}, "Tags") : null,
      h(
        "div",
        { class: "tags" },
        [...tagCounts.entries()]
          .sort((a, b) => a[0].localeCompare(b[0]))
          .map(([t, n]) =>
            h(
              "button",
              {
                type: "button",
                class: `tag ${f.tags.has(t) ? "selected" : ""}`,
                onclick: () => toggleTag(t),
              },
              `#${t} `,
              h("span", { class: "muted" }, n),
            ),
          ),
      ),
    );
  }

  function groupButton(g, label, n) {
    return h(
      "button",
      {
        type: "button",
        class: `group ${f.group === g ? "selected" : ""}`,
        title: g || "All projects",
        onclick: () => {
          f.group = g;
          renderSidebar();
          renderList();
        },
      },
      label,
      h("span", { class: "count" }, n),
    );
  }

  function toggleTag(t) {
    if (f.tags.has(t)) f.tags.delete(t);
    else f.tags.add(t);
    renderSidebar();
    renderList();
  }

  const list = h("div", { class: "project-list" });
  function renderList() {
    const shown = active.filter((p) => matchesFilter(p, f));
    const byGroup = new Map();
    for (const p of shown) {
      if (!byGroup.has(p.group)) byGroup.set(p.group, []);
      byGroup.get(p.group).push(p);
    }
    const sections = [...byGroup.entries()].sort((a, b) => a[0].localeCompare(b[0]));
    list.replaceChildren(
      ...(shown.length
        ? sections.map(([g, ps]) =>
            h(
              "section",
              { class: "group-section" },
              h("h2", {}, g || "Ungrouped", " ", h("span", { class: "muted" }, ps.length)),
              h("div", { class: "cards" }, ps.map((p) => projectCard(p, toggleTag))),
            ),
          )
        : [
            h(
              "div",
              { class: "empty" },
              active.length ? "No projects match the current filter." : "No projects yet. ",
              active.length ? null : h("a", { href: "#/new" }, "Create your first project"),
            ),
          ]),
    );
  }

  renderSidebar();
  renderList();
  content.append(
    issuesNotice(scan) || "",
    h("div", { class: "filters" }, searchBox, statusSelect),
    list,
  );
  setView("projects", h("div", { class: "layout" }, sidebar, content));
  searchBox.focus();
}

function projectCard(p, onTag) {
  return h(
    "article",
    { class: "card" },
    h("div", { class: "card-head" }, h("a", { href: projectHref(p.id), class: "card-title" }, p.title), statusBadge(p.status)),
    p.description ? h("p", { class: "card-desc" }, p.description.replace(/^\s*[-*+]\s+\[[ xX]\]\s+/gm, "").replace(/[#*`>\[\]]/g, "").slice(0, 160)) : null,
    h("div", { class: "card-meta" }, tagChips(p.tags, onTag)),
    p.links.length || p.people.length
      ? h(
          "div",
          { class: "card-foot" },
          h(
            "span",
            { class: "card-links" },
            p.links.slice(0, 6).map((l) => externalLink(l.url, KIND_ICONS[l.kind] || "🔗", "icon-link")),
          ),
          p.people.length ? h("span", { class: "muted" }, `${p.people.length} 👤`) : null,
        )
      : null,
  );
}

async function newGroup() {
  const path = prompt("New group (use / for nesting, e.g. Platform/Identity):");
  if (!path) return;
  try {
    await api("POST", "/api/groups", { path });
    toast(`Group ${path} created`);
    route();
  } catch (e) {
    toast(e.message, "error");
  }
}

// ---------------------------------------------------------------------------
// Archive
// ---------------------------------------------------------------------------

async function viewArchive() {
  const scan = await loadScan();
  const archived = scan.projects.filter((p) => p.archived);
  const list = h("div", { class: "cards" });
  const search = h("input", {
    type: "search",
    placeholder: "Search archived projects…",
    oninput: () => render(),
  });
  function render() {
    const f = { text: search.value, tags: new Set(), group: "", status: "" };
    const shown = archived.filter((p) => matchesFilter(p, f));
    list.replaceChildren(...(shown.length ? shown.map((p) => projectCard(p)) : [h("div", { class: "empty" }, "No archived projects.")]));
  }
  render();
  setView(
    "archive",
    h(
      "section",
      { class: "content narrow" },
      h("h1", {}, "Archive"),
      h("p", { class: "muted" }, "Archived projects are not monitored and are hidden from the project list."),
      h("div", { class: "filters" }, search),
      list,
    ),
  );
}

// ---------------------------------------------------------------------------
// Project detail
// ---------------------------------------------------------------------------

async function viewProject(id) {
  const p = await api("GET", `/api/project?id=${enc(id)}`);
  const root = state.status.root;
  const obsidianUrl = `obsidian://open?path=${enc(`${root}/${p.id}/project.md`)}`;

  const archiveButton = h(
    "button",
    {
      type: "button",
      class: "button",
      onclick: async () => {
        const action = p.archived ? "unarchive" : "archive";
        if (!p.archived && !confirm(`Archive "${p.title}"? It will be moved to the archive folder.`)) return;
        try {
          const moved = await api("POST", `/api/project/${action}?id=${enc(p.id)}`, {});
          toast(p.archived ? "Project restored" : "Project archived");
          location.hash = projectHref(moved.id);
        } catch (e) {
          toast(e.message, "error");
        }
      },
    },
    p.archived ? "Unarchive" : "Archive",
  );

  const linksByKind = LINK_KINDS.map((k) => [k, p.links.filter((l) => (l.kind || "other") === k || (k === "other" && !LINK_KINDS.includes(l.kind)))]);

  setView(
    p.archived ? "archive" : "projects",
    h(
      "section",
      { class: "content narrow" },
      h(
        "div",
        { class: "breadcrumb" },
        h("a", { href: p.archived ? "#/archive" : "#/" }, p.archived ? "Archive" : "Projects"),
        p.group ? ` / ${p.group}` : "",
      ),
      h(
        "div",
        { class: "title-row" },
        h("h1", {}, p.title),
        statusBadge(p.status),
        p.archived ? h("span", { class: "badge archived" }, "archived") : null,
      ),
      h("div", { class: "card-meta" }, tagChips(p.tags)),
      h(
        "div",
        { class: "actions" },
        p.archived ? null : h("a", { class: "button primary", href: `${projectHref(p.id)}/edit` }, "Edit"),
        archiveButton,
        h("a", { class: "button", href: obsidianUrl }, "Open in Obsidian"),
      ),
      h("h2", {}, "Description"),
      p.description ? renderMarkdown(p.description) : h("p", { class: "muted" }, "No description."),
      h("h2", {}, "Links"),
      p.links.length
        ? h(
            "div",
            { class: "link-groups" },
            linksByKind
              .filter(([, ls]) => ls.length)
              .map(([k, ls]) =>
                h(
                  "div",
                  { class: "link-group" },
                  h("h3", {}, `${KIND_ICONS[k]} ${k}`),
                  h("ul", {}, ls.map((l) => h("li", {}, externalLink(l.url, l.title || l.url)))),
                ),
              ),
          )
        : h("p", { class: "muted" }, "No links."),
      h("h2", {}, "People"),
      p.people.length
        ? h(
            "table",
            { class: "people" },
            h("tbody", {}, p.people.map((x) =>
              h(
                "tr",
                {},
                h("td", {}, x.name),
                h("td", {}, x.role ? h("span", { class: "badge" }, x.role) : ""),
                h("td", {}, x.email ? h("a", { href: `mailto:${x.email}` }, x.email) : ""),
              ),
            )),
          )
        : h("p", { class: "muted" }, "No people assigned."),
      h("p", { class: "muted path" }, `${root}/${p.id}/project.md`),
    ),
  );
}

// ---------------------------------------------------------------------------
// Create / edit
// ---------------------------------------------------------------------------

async function viewEdit(id, group) {
  const [scan, project] = await Promise.all([
    loadScan(),
    id ? api("GET", `/api/project?id=${enc(id)}`) : Promise.resolve(null),
  ]);
  const p = project || { title: "", group, status: "active", tags: [], people: [], links: [], description: "" };
  const roles = state.status.roles;

  const groupsList = h(
    "datalist",
    { id: "groups-list" },
    [...new Set([...scan.groups, ...scan.projects.filter((x) => !x.archived).map((x) => x.group).filter(Boolean)])]
      .sort()
      .map((g) => h("option", { value: g })),
  );
  const title = h("input", { type: "text", required: true, value: p.title, placeholder: "Project title" });
  const groupInput = h("input", { type: "text", value: p.group, list: "groups-list", placeholder: "e.g. Platform/Identity (optional)" });
  const status = h("select", {}, state.status.statuses.map((s) => h("option", { value: s, selected: s === p.status }, s)));
  const tags = h("input", { type: "text", value: p.tags.join(", "), placeholder: "security, platform" });
  const description = h("textarea", { rows: 10, placeholder: "Markdown is supported." });
  description.value = p.description;

  const linkRows = h("tbody");
  const addLink = (l = { title: "", url: "", kind: "" }) =>
    linkRows.append(
      h(
        "tr",
        {},
        h("td", {}, h("input", { type: "text", value: l.title, placeholder: "Title", "data-field": "title" })),
        h("td", {}, h("input", { type: "url", value: l.url, placeholder: "https://…", "data-field": "url" })),
        h(
          "td",
          {},
          h(
            "select",
            { "data-field": "kind" },
            h("option", { value: "" }, "auto"),
            LINK_KINDS.map((k) => h("option", { value: k, selected: l.kind === k }, k)),
          ),
        ),
        h("td", {}, removeButton()),
      ),
    );
  p.links.forEach(addLink);

  const peopleRows = h("tbody");
  const addPerson = (x = { name: "", email: "", role: "" }) => {
    const roleOptions = [...new Set([...roles, ...(x.role ? [x.role] : [])])];
    peopleRows.append(
      h(
        "tr",
        {},
        h("td", {}, h("input", { type: "text", value: x.name, placeholder: "Name", "data-field": "name" })),
        h("td", {}, h("input", { type: "email", value: x.email, placeholder: "Email", "data-field": "email" })),
        h(
          "td",
          {},
          h(
            "select",
            { "data-field": "role" },
            h("option", { value: "" }, "—"),
            roleOptions.map((r) => h("option", { value: r, selected: x.role === r }, r)),
          ),
        ),
        h("td", {}, removeButton()),
      ),
    );
  };
  p.people.forEach(addPerson);

  function removeButton() {
    return h("button", { type: "button", class: "link-button", title: "Remove", onclick: (e) => e.target.closest("tr").remove() }, "✕");
  }

  const rows = (tbody) =>
    [...tbody.querySelectorAll("tr")].map((tr) =>
      Object.fromEntries([...tr.querySelectorAll("[data-field]")].map((el) => [el.dataset.field, el.value])),
    );

  const form = h(
    "form",
    {
      class: "edit-form",
      onsubmit: async (e) => {
        e.preventDefault();
        const input = {
          title: title.value,
          group: groupInput.value,
          status: status.value,
          tags: tags.value.split(/[,\s]+/).filter(Boolean),
          description: description.value,
          links: rows(linkRows),
          people: rows(peopleRows),
        };
        try {
          const saved = id
            ? await api("PUT", `/api/project?id=${enc(id)}`, input)
            : await api("POST", "/api/projects", input);
          toast(id ? "Project saved" : "Project created");
          location.hash = projectHref(saved.id);
        } catch (err) {
          toast(err.message, "error");
        }
      },
    },
    groupsList,
    h("label", {}, "Title", title),
    h("div", { class: "row" }, h("label", {}, "Group", groupInput), h("label", {}, "Status", status)),
    h("label", {}, "Tags", tags),
    h("label", {}, "Description", description),
    h("h2", {}, "Links"),
    h("table", { class: "edit-table" }, linkRows),
    h("button", { type: "button", class: "link-button", onclick: () => addLink() }, "+ Add link"),
    h("h2", {}, "People"),
    h("table", { class: "edit-table" }, peopleRows),
    h("button", { type: "button", class: "link-button", onclick: () => addPerson() }, "+ Add person"),
    h(
      "div",
      { class: "actions" },
      h("button", { type: "submit", class: "button primary" }, id ? "Save" : "Create project"),
      h("a", { class: "button", href: id ? projectHref(id) : "#/" }, "Cancel"),
    ),
  );

  setView(
    "projects",
    h("section", { class: "content narrow" }, h("h1", {}, id ? `Edit ${p.title}` : "New project"), form),
  );
  title.focus();
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

async function viewSettings() {
  const config = await api("GET", "/api/settings");
  const st = state.status;

  const root = h("input", { type: "text", value: config.storage.root, placeholder: "~/Obsidian/Work/Projects", required: true });
  const ignore = h("textarea", { rows: 4 });
  ignore.value = config.storage.ignore.join("\n");
  const archive = h("input", { type: "text", value: config.storage.archive_folder });
  const roles = h("textarea", { rows: 4 });
  roles.value = config.roles.available.join("\n");
  const port = h("input", { type: "number", min: 1024, max: 65535, value: config.port });
  const autostart = h("input", { type: "checkbox", checked: config.autostart, disabled: !st.autostart_supported });

  const lines = (el) => el.value.split("\n").map((s) => s.trim()).filter(Boolean);

  const form = h(
    "form",
    {
      class: "edit-form",
      onsubmit: async (e) => {
        e.preventDefault();
        const next = structuredClone(config);
        next.storage.root = root.value;
        next.storage.ignore = lines(ignore);
        next.storage.archive_folder = archive.value;
        next.roles.available = lines(roles);
        next.port = Number(port.value);
        next.autostart = autostart.checked;
        try {
          const result = await api("PUT", "/api/settings", next);
          if (result.new_port) {
            toast(`Moving to port ${result.new_port}…`);
            setTimeout(() => (location.href = `http://localhost:${result.new_port}/#/settings`), 1200);
            return;
          }
          toast("Settings saved");
          if (!st.configured) location.hash = "#/";
          else route();
        } catch (err) {
          toast(err.message, "error");
        }
      },
    },
    h("h2", {}, "Storage"),
    h("label", {}, "Root folder", root, h("small", {}, "All projects live below this folder, e.g. your Obsidian vault or a subfolder of it.")),
    h("label", {}, "Ignored folders", ignore, h("small", {}, "One per line. Folder names or relative paths; * matches anything. Hidden folders are always skipped.")),
    h("label", {}, "Archive folder", archive, h("small", {}, "Archived projects are moved here (below the root folder).")),
    h("h2", {}, "Roles"),
    h("label", {}, "Available roles", roles, h("small", {}, "One per line.")),
    h("h2", {}, "Server"),
    h("label", {}, "Port", port),
    h(
      "label",
      { class: "checkbox" },
      autostart,
      " Launch Medusa automatically on login",
      st.autostart_supported ? null : h("small", {}, "Not supported on this system."),
    ),
    h("div", { class: "actions" }, h("button", { type: "submit", class: "button primary" }, "Save settings")),
  );

  setView(
    "settings",
    h(
      "section",
      { class: "content narrow" },
      h("h1", {}, st.configured ? "Settings" : "Welcome to Medusa"),
      st.configured
        ? null
        : h("div", { class: "notice" }, "Choose the folder where Medusa should keep your projects. It is created as plain Markdown, so pointing it into your Obsidian vault works great."),
      form,
      h("p", { class: "muted" }, `Medusa ${st.version}`),
    ),
  );
}
