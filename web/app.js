"use strict";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// The DOM's append/prepend/replaceChildren turn null and undefined into the
// text "null"/"undefined". Like h(), skip them (and false), and flatten
// arrays, so `cond ? node : null` can be passed everywhere.
for (const name of ["append", "prepend", "replaceChildren"]) {
  const original = Element.prototype[name];
  Element.prototype[name] = function (...nodes) {
    return original.apply(
      this,
      nodes.flat(Infinity).filter((n) => n !== null && n !== undefined && n !== false),
    );
  };
}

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

// The build of the web UI this page was loaded with (see the server's
// `x-medusa-build`): another build answering means Medusa was updated or
// restarted with a new version while the page was open.
let pageBuild = null;
let reloadAsked = false;
function checkBuild(res) {
  const build = res.headers.get("x-medusa-build");
  if (!build) return;
  if (pageBuild === null) pageBuild = build;
  else if (build !== pageBuild && !reloadAsked) {
    reloadAsked = true;
    const bar = h(
      "div",
      { class: "reload-bar", role: "alert" },
      "Medusa was updated. Reload the page to use the new version. ",
      h("button", { type: "button", class: "button primary", onclick: () => location.reload() }, "Reload"),
    );
    document.body.append(bar);
  }
}

async function api(method, path, body) {
  const opts = { method, headers: {} };
  if (body !== undefined) {
    opts.headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  checkBuild(res);
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || `${res.status} ${res.statusText}`);
  return data;
}

function toast(message, kind = "info") {
  const el = document.getElementById("toast");
  el.textContent = message;
  el.className = `toast ${kind}`;
  clearTimeout(toast.timer);
  // Long messages stay longer.
  const ms = kind === "error" ? 8000 : Math.min(10000, Math.max(3000, message.length * 50));
  toast.timer = setTimeout(() => el.classList.add("hidden"), ms);
}

const enc = encodeURIComponent;
const projectHref = (id) => `#/project/${enc(id)}`;
const isSafeUrl = (url) => /^(https?|obsidian):\/\//i.test(url);
const LINK_KINDS = ["wiki", "jira", "slack", "other"];
const LINK_KIND_LABELS = { wiki: "Wiki", jira: "JIRA", slack: "Slack", other: "Other" };

/**
 * The JIRA issue key in a URL, e.g. `AUTH-123` from `…/browse/AUTH-123` or
 * `…?selectedIssue=AUTH-123`; "" if there is none.
 */
function jiraKey(url) {
  let text = url;
  try {
    text = decodeURIComponent(url);
  } catch {}
  const m =
    text.match(/(?:\/browse\/|\/issues\/|[?&](?:selectedIssue|issueKey)=)([A-Za-z][A-Za-z0-9_]*-\d+)/) ||
    text.match(/\b([A-Z][A-Z0-9_]+-\d+)\b/);
  return m ? m[1].toUpperCase() : "";
}

/**
 * The issue URL on the configured JIRA for input that is just an issue key,
 * e.g. `AUTH-123` → `https://acme.atlassian.net/browse/AUTH-123`; "" for
 * anything else or without a JIRA URL (mirrors `jira::key_url`).
 */
function jiraKeyUrl(input, baseUrl) {
  const key = input.trim();
  const base = (baseUrl || "").trim().replace(/\/+$/, "");
  return base && /^[A-Za-z][A-Za-z0-9_]*-\d+$/.test(key) ? `${base}/browse/${key.toUpperCase()}` : "";
}

/** A clickable email address (opens the mail program). */
function mailLink(email, text = email, cls) {
  return h("a", { href: `mailto:${email}`, class: cls, title: `Write to ${email}` }, text);
}

/**
 * A modal dialog with a message and buttons. Resolves to the `value` of the
 * chosen button, or null (Esc, backdrop, Cancel).
 * choices: [{ label, value, primary, danger }]; cancelLabel: the button that resolves to null.
 */
function choose({ title, body, choices, cancelLabel = "Cancel" }) {
  return new Promise((resolve) => {
    let result = null;
    const dialog = h(
      "dialog",
      { class: "dialog" },
      h(
        "div",
        { class: "form" },
        h("h2", {}, title),
        body,
        h(
          "div",
          { class: "actions end" },
          h("button", { type: "button", class: `button ${choices.length ? "" : "primary"}`, onclick: () => dialog.close() }, cancelLabel),
          choices.map((c) =>
            h(
              "button",
              {
                type: "button",
                class: `button ${c.primary ? "primary" : ""} ${c.danger ? "danger" : ""}`,
                onclick: () => {
                  result = c.value;
                  dialog.close();
                },
              },
              c.label,
            ),
          ),
        ),
      ),
    );
    dialog.addEventListener("close", () => {
      dialog.remove();
      resolve(result);
    });
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) dialog.close(); // backdrop
    });
    document.body.append(dialog);
    dialog.showModal();
    dialog.querySelector(".button.primary")?.focus();
  });
}

/**
 * Asks for a confirmation (in-page, not the browser's confirm()).
 * Resolves to true or false.
 */
async function confirmDialog(title, message, { confirmLabel = "OK", danger = false } = {}) {
  const body = typeof message === "string" ? h("p", {}, message) : message;
  return (await choose({ title, body, choices: [{ label: confirmLabel, value: true, primary: true, danger }] })) === true;
}

/**
 * Asks for a line of text (in-page, not the browser's prompt()). Resolves to
 * the trimmed text, or null when cancelled. `validate(text)` may return an
 * error message, which keeps the dialog open.
 */
function askText({ title, message, label, value = "", placeholder = "", confirmLabel = "OK", validate = () => null }) {
  return new Promise((resolve) => {
    let result = null;
    const input = h("input", { type: "text", value, placeholder, autocomplete: "off" });
    const error = h("p", { class: "notice error small hidden", role: "alert" });
    const dialog = h(
      "dialog",
      { class: "dialog" },
      h(
        "form",
        {
          class: "form",
          onsubmit: (e) => {
            e.preventDefault();
            const text = input.value.trim();
            const problem = validate(text);
            if (problem) {
              error.textContent = problem;
              error.classList.remove("hidden");
              input.focus();
              return;
            }
            result = text;
            dialog.close();
          },
        },
        h("h2", {}, title),
        message ? h("p", { class: "muted small" }, message) : null,
        h("label", {}, label, input),
        error,
        h(
          "div",
          { class: "actions end" },
          h("button", { type: "button", class: "button", onclick: () => dialog.close() }, "Cancel"),
          h("button", { type: "submit", class: "button primary" }, confirmLabel),
        ),
      ),
    );
    dialog.addEventListener("close", () => {
      dialog.remove();
      resolve(result);
    });
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) dialog.close(); // backdrop
    });
    document.body.append(dialog);
    dialog.showModal();
    input.focus();
    input.select();
  });
}

/** A long URL (e.g. Outlook safe links) shortened for display. */
function shortUrl(url) {
  return url.length > 60 ? `${url.slice(0, 57)}…` : url;
}

function externalLink(url, text, cls) {
  if (!isSafeUrl(url)) return h("span", {}, text);
  return h("a", { href: url, target: "_blank", rel: "noopener noreferrer", class: cls }, text);
}

/** Renders a small, safe subset of Markdown into DOM nodes. */
/**
 * A small Markdown subset. `breaks`: single line breaks are kept (as in
 * Obsidian and in texts from Outlook).
 */
function renderMarkdown(text, { breaks = false } = {}) {
  text = String(text ?? "");
  const root = h("div", { class: "markdown" });
  let list = null;
  let para = [];
  const flush = () => {
    if (para.length) {
      root.append(h("p", {}, breaks ? para.flatMap((line, i) => (i ? [h("br"), inline(line)] : [inline(line)])) : inline(para.join(" "))));
    }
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
  const re = /(`[^`]+`)|(\*\*[^*]+\*\*)|(\[([^\]]+)\]\(([^)\s]+)\))|(\[\[([^\]]+)\]\])|(https?:\/\/[^\s<>()]+)|(<(https?:\/\/[^\s<>]+)>)|(<([^\s<>@]+@[^\s<>@]+\.[^\s<>@]+)>)/g;
  let last = 0;
  let m;
  while ((m = re.exec(text))) {
    if (m.index > last) nodes.push(text.slice(last, m.index));
    if (m[1]) nodes.push(h("code", {}, m[1].slice(1, -1)));
    else if (m[2]) nodes.push(h("strong", {}, m[2].slice(2, -2)));
    else if (m[3]) nodes.push(externalLink(m[5], m[4]));
    else if (m[6]) nodes.push(h("span", { class: "wikilink" }, m[7].split("|").pop()));
    else if (m[8]) nodes.push(externalLink(m[8], m[8]));
    else if (m[9]) nodes.push(externalLink(m[10], shortUrl(m[10])));
    else if (m[11]) nodes.push(mailLink(m[12]));
    last = re.lastIndex;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

const statusLabel = (s) => s.replace(/-/g, " ");

function statusBadge(status) {
  return h("span", { class: `badge status status-${status}` }, statusLabel(status));
}

function tagChips(tags, onClick) {
  return tags.map((t) =>
    onClick
      ? h("button", { class: "tag", type: "button", title: `Filter by #${t}`, onclick: () => onClick(t) }, `#${t}`)
      : h("span", { class: "tag" }, `#${t}`),
  );
}

function hostOf(url) {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

function initials(name) {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  return (parts.length > 1 ? parts[0][0] + parts[parts.length - 1][0] : (parts[0] || "?").slice(0, 2)).toUpperCase();
}

/**
 * Calls `fn` when the pointer is pressed outside `el`. Editors commit on this
 * as well as on focus loss: focus events are not reliable in every situation
 * (e.g. an unfocused browser window moves focus without firing blur).
 * Returns a function that removes the listener.
 */
function onPointerOutside(el, fn) {
  const handler = (e) => {
    if (el.isConnected && !el.contains(e.target)) fn();
  };
  document.addEventListener("pointerdown", handler, true);
  return () => document.removeEventListener("pointerdown", handler, true);
}

/**
 * An editor box: commits when focus leaves it or on Enter (Ctrl/⌘+Enter in
 * multi-line fields unless `enterCommits`), cancels on Escape. `commit`
 * may return false to keep the editor open (invalid input).
 */
function editorBox(fields, { commit, cancel, enterCommits = false, hint = null }) {
  const box = h("div", { class: "editor" }, h("div", { class: "editor-fields" }, fields), hint ? h("div", { class: "editor-hint" }, hint) : null);
  let done = false;
  const finish = (ok) => {
    if (done) return;
    if (ok && commit() === false) return;
    done = true;
    stopOutside();
    if (!ok) cancel();
  };
  box.addEventListener("focusout", (e) => {
    if (e.relatedTarget && !box.contains(e.relatedTarget)) finish(true);
  });
  const stopOutside = onPointerOutside(box, () => finish(true));
  box.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      finish(false);
    } else if (e.key === "Enter" && (enterCommits || e.target.tagName !== "TEXTAREA" || e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      finish(true);
    }
  });
  return box;
}

const field = (label, el) => h("label", { class: "field" }, h("span", {}, label), el);

/** What a todo's form saves: one line of text. */
const todoText = (input) => input.value.replace(/\s+/g, " ").trim();

/**
 * The form of a todo (null: a new one), used by the project page and the view
 * of all todos. `save(text, due)` is called if there is something to save,
 * `remove()` when the text was cleared; `close()` always follows.
 */
function todoEditor(t, { save, remove, close }) {
  const text = h("input", { type: "text", value: t ? t.text : "", placeholder: "What needs to be done?" });
  const due = h("input", { type: "date", value: t ? t.due : "" });
  const box = editorBox(
    [
      field("Todo", text),
      h(
        "div",
        { class: "field-row" },
        field("Due", due),
        !t || t.created
          ? h("div", { class: "field static" }, h("span", {}, "Created"), h("span", { class: "static-value" }, formatDate(t ? t.created : todayIso())))
          : null,
        t && t.done && t.completed
          ? h("div", { class: "field static" }, h("span", {}, "Done"), h("span", { class: "static-value" }, formatDate(t.completed)))
          : null,
      ),
    ],
    {
      enterCommits: true,
      hint: t ? "Enter to save · Esc to cancel · clear the text to delete" : "Enter to add · Esc to cancel",
      commit: () => {
        const v = todoText(text);
        if (!v) {
          if (t) remove();
        } else if (!t || v !== t.text || due.value !== t.due) {
          save(v, due.value);
        }
        close();
      },
      cancel: close,
    },
  );
  return h("li", { class: "todo-editor" }, box);
}

/** Puts the cursor into the todo form in `root` (after it was rendered). */
function focusTodoEditor(root) {
  requestAnimationFrame(() => {
    const inp = root.querySelector(".todo-editor input[type=text]");
    if (!inp) return;
    inp.focus();
    inp.setSelectionRange(inp.value.length, inp.value.length);
  });
}

/**
 * A todo as a row: checkbox, text, dates. Clicking it calls `edit()`.
 * opts: readOnly, handle (drag handle), origin (node, where the todo belongs),
 *       edit(), toggle(done), remove()
 */
function todoRow(t, { readOnly = false, handle = null, origin = null, edit, toggle, remove }) {
  const tone = t.due && !t.done ? dateTone(t.due) : "";
  const li = h(
    "li",
    {
      class: `todo ${t.done ? "done" : ""} ${readOnly ? "" : "clickable"}`,
      tabindex: readOnly ? null : 0,
      title: readOnly ? null : "Click to edit this todo",
      onclick: (e) => {
        if (!readOnly && !e.target.closest("input, button, a, .drag-handle")) edit();
      },
      onkeydown: (e) => {
        if (!readOnly && e.target === li && e.key === "Enter") {
          e.preventDefault();
          edit();
        }
      },
    },
    handle,
    h("input", {
      type: "checkbox",
      checked: t.done,
      disabled: readOnly,
      "aria-label": t.done ? "Mark as open" : "Mark as done",
      onchange: (e) => toggle(e.target.checked),
    }),
    h("span", { class: "todo-text" }, inline(t.text)),
    h(
      "span",
      { class: "todo-meta" },
      t.due ? h("span", { class: `todo-due ${tone}`, title: `Due ${formatDate(t.due)}` }, `due ${t.done ? formatDate(t.due) : relativeDate(t.due)}`) : null,
      t.done && t.completed
        ? h("span", { class: "todo-date", title: `Done ${formatDate(t.completed)}` }, `done ${formatDate(t.completed)}`)
        : t.created
          ? h("span", { class: "todo-date", title: `Created ${formatDate(t.created)}` }, formatDate(t.created))
          : null,
    ),
    origin,
    readOnly
      ? null
      : [
          h("button", { type: "button", class: "icon-button edit", title: "Edit todo", "aria-label": "Edit todo", onclick: edit }, "✎"),
          h("button", { type: "button", class: "icon-button remove", title: "Remove todo", "aria-label": "Remove todo", onclick: remove }, "✕"),
        ],
  );
  return li;
}

/**
 * Drag-and-drop reordering of the rows of `list`: its direct `li` children
 * with a `sortItem` (the data item). Rows are dragged by their
 * `.drag-handle`; a focused handle also moves its row with ↑/↓. Nested
 * sortable lists (e.g. the todos of a link) work independently.
 *
 * While dragging, the row's place is shown as a dashed, rounded box that
 * moves between the rows. Its position follows the pointer relative to the
 * middle of each row (gaps between rows and the list's edges count, too),
 * and dropping anywhere in the list's container puts the row there.
 * - `canSwap(a, b)`: whether `a` may be placed next to `b` (e.g. same group).
 * - `moved(item, target, after)`: updates the data; the row is moved here.
 */
function makeSortable(list, { moved, canSwap = () => true }) {
  let dragged = null;
  let placeholder = null;
  const isRow = (li) => li instanceof HTMLElement && li.parentElement === list && li.sortItem != null;
  // Drops just outside the list (e.g. below its last row) count as well:
  // the container listens while a row is dragged (it is only known then).
  let zone = null;

  const move = (li, other, after) => {
    if (after) other.after(li);
    else other.before(li);
    moved(li.sortItem, other.sortItem, after);
  };

  /** The rows the dragged row may be placed next to, in order. */
  const candidates = () => [...list.children].filter((li) => isRow(li) && li !== dragged && canSwap(dragged.sortItem, li.sortItem));

  /** Moves the placeholder to where the pointer is. */
  function place(clientY) {
    const rows = candidates();
    if (!rows.length) return;
    const next = rows.find((li) => {
      const box = li.getBoundingClientRect();
      return clientY < box.top + box.height / 2;
    });
    if (next) {
      if (placeholder.nextElementSibling !== next) next.before(placeholder);
    } else if (rows[rows.length - 1].nextElementSibling !== placeholder) {
      rows[rows.length - 1].after(placeholder);
    }
  }

  function cleanup() {
    zone?.removeEventListener("dragover", onDragOver);
    zone?.removeEventListener("drop", onDrop);
    zone = null;
    placeholder?.remove();
    placeholder = null;
    if (dragged) {
      dragged.classList.remove("dragging", "drag-hidden");
      dragged.draggable = false;
    }
    dragged = null;
  }

  list.addEventListener("pointerdown", (e) => {
    const handle = e.target instanceof Element ? e.target.closest(".drag-handle") : null;
    const li = handle?.closest("li");
    if (isRow(li)) li.draggable = true;
  });
  list.addEventListener("pointerup", (e) => {
    const li = e.target instanceof Element ? e.target.closest("li") : null;
    if (isRow(li) && li !== dragged) li.draggable = false;
  });
  list.addEventListener("dragstart", (e) => {
    if (!isRow(e.target)) return;
    e.stopPropagation();
    dragged = e.target;
    dragged.classList.add("dragging");
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setData("text/plain", "");
    zone = list.parentElement;
    zone?.addEventListener("dragover", onDragOver);
    zone?.addEventListener("drop", onDrop);
    // A box in the row's place, a bit taller than a one-line row at most.
    placeholder = h("li", { class: "drop-placeholder", "aria-hidden": "true" });
    placeholder.style.height = `${Math.max(40, Math.min(dragged.offsetHeight, 64))}px`;
    // After the browser took the drag image and started the drag (changing
    // the page during dragstart can cancel it in Chrome): the row makes room.
    setTimeout(() => {
      if (!dragged || !placeholder) return;
      if (!placeholder.isConnected) dragged.before(placeholder);
      dragged.classList.add("drag-hidden");
    }, 0);
  });
  function onDragOver(e) {
    if (!dragged || !placeholder) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
    place(e.clientY);
  }
  function onDrop(e) {
    if (!dragged || !placeholder) return;
    e.preventDefault();
    e.stopPropagation();
    const li = dragged;
    // The rows around the placeholder: the row goes before the next one,
    // else after the previous one.
    let next = placeholder.nextElementSibling;
    while (next && (!isRow(next) || next === li)) next = next.nextElementSibling;
    let prev = placeholder.previousElementSibling;
    while (prev && (!isRow(prev) || prev === li)) prev = prev.previousElementSibling;
    const nextOk = !!next && canSwap(li.sortItem, next.sortItem);
    const prevOk = !!prev && canSwap(li.sortItem, prev.sortItem);
    cleanup(); // the row is back in its old place
    const rowAfter = (x) => {
      let n = x.nextElementSibling;
      while (n && !isRow(n)) n = n.nextElementSibling;
      return n;
    };
    const rowBefore = (x) => {
      let n = x.previousElementSibling;
      while (n && !isRow(n)) n = n.previousElementSibling;
      return n;
    };
    // Dropped where it was: nothing to do.
    if (nextOk ? rowAfter(li) === next : prevOk && rowBefore(li) === prev) return;
    if (nextOk) move(li, next, false);
    else if (prevOk) move(li, prev, true);
  }
  list.addEventListener("dragover", onDragOver);
  list.addEventListener("drop", onDrop);
  list.addEventListener("dragend", cleanup);
  list.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
    const handle = e.target instanceof Element ? e.target.closest(".drag-handle") : null;
    const li = handle?.closest("li");
    if (!isRow(li)) return;
    e.preventDefault();
    e.stopPropagation();
    const up = e.key === "ArrowUp";
    let other = up ? li.previousElementSibling : li.nextElementSibling;
    while (other && !isRow(other)) other = up ? other.previousElementSibling : other.nextElementSibling;
    if (!other || !canSwap(li.sortItem, other.sortItem)) return;
    move(li, other, !up);
    handle.focus();
  });
}

function dragHandle(noun) {
  // A span, not a button: Firefox does not start drags on buttons.
  return h(
    "span",
    { class: "drag-handle", role: "button", tabindex: 0, title: `Drag to reorder (or ↑/↓)`, "aria-label": `Move ${noun}` },
    "⠿",
  );
}

/** Grows a textarea with its content. */
function autosize(ta) {
  const fit = () => {
    ta.style.height = "auto";
    ta.style.height = `${ta.scrollHeight + 2}px`;
  };
  ta.addEventListener("input", fit);
  requestAnimationFrame(fit);
  return ta;
}

// --- Dates ----------------------------------------------------------------

function daysUntil(iso) {
  const [y, m, d] = iso.split("-").map(Number);
  const t = new Date();
  return Math.round((Date.UTC(y, m - 1, d) - Date.UTC(t.getFullYear(), t.getMonth(), t.getDate())) / 86400000);
}

/** "just now", "5 min ago", "3 h ago", "2 days ago" for unix seconds. */
function relativeTime(secs) {
  const s = Math.max(0, Date.now() / 1000 - secs);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  const d = Math.round(s / 86400);
  return `${d} day${d === 1 ? "" : "s"} ago`;
}

/**
 * People from the directory matching a query: every word must occur in the
 * name or email (case-insensitive). Names starting with the query come first.
 */
function matchPeople(people, query, limit = 8) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const first = words[0];
  return people
    .filter((m) => {
      const hay = `${m.name || ""} ${m.email || ""}`.toLowerCase();
      return words.every((w) => hay.includes(w));
    })
    .map((m, i) => [m, i])
    .sort((a, b) => {
      const starts = (m) => ((m.name || m.email || "").toLowerCase().startsWith(first) ? 0 : 1);
      return starts(a[0]) - starts(b[0]) || a[1] - b[1];
    })
    .map(([m]) => m)
    .slice(0, limit);
}

/** Today in local time as `YYYY-MM-DD`. */
function todayIso() {
  const t = new Date();
  return `${t.getFullYear()}-${String(t.getMonth() + 1).padStart(2, "0")}-${String(t.getDate()).padStart(2, "0")}`;
}

/**
 * Whether a todo is hidden by default (Settings): done ones some days after
 * they were done, and Slack todos from @-mentions when their message is old.
 */
function isOldTodo(t) {
  const st = state.status || {};
  const after = (days, iso) => days > 0 && !!iso && daysUntil(iso) <= -days;
  if (t.done && after(st.hide_done_after_days ?? 14, t.completed)) return true;
  return t.via === "mention" && after(st.hide_mentions_after_days ?? 14, t.created);
}

/**
 * All todos of a project with where they are: { todo, index, owner, origin }.
 * `owner` and `index` (the position in the owner's list) address the todo in
 * the API; `origin` is the title of its link or meeting ("" for the
 * project's own todos).
 */
function projectTodos(p) {
  const from = (todos, owner, origin) => (todos || []).map((todo, index) => ({ todo, index, owner, origin }));
  return [
    ...from(p.todos, {}, ""),
    ...p.links.flatMap((l) => from(l.todos, { link: l.url }, l.title || shortUrl(l.url))),
    ...(p.meetings || []).flatMap((m) => from(m.todos, { meeting: m.key }, m.title)),
  ];
}

/** Open todos of a project (its own, its links' and its meetings'), with overdue and due-soon ones. */
function todoStats(p) {
  const open = projectTodos(p)
    .map((x) => x.todo)
    .filter((t) => !t.done && !isOldTodo(t));
  const overdue = open.filter((t) => t.due && daysUntil(t.due) < 0);
  const soon = open.filter((t) => t.due && dateTone(t.due) === "soon");
  const rest = open.filter((t) => !overdue.includes(t) && !soon.includes(t));
  return { open, overdue, soon, rest };
}

/** A coloured dot and a number (project cards); nothing for zero. */
function tally(kind, n, title) {
  return n ? h("span", { class: `todo-tally ${kind}`, title }, h("span", { class: "dot", "aria-hidden": "true" }), n) : null;
}

function formatDate(iso) {
  const [y, m, d] = iso.split("-").map(Number);
  if (!y || !m || !d) return iso;
  return new Date(y, m - 1, d).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function relativeDate(iso) {
  const n = daysUntil(iso);
  if (Number.isNaN(n)) return "";
  if (n === 0) return "today";
  if (n === 1) return "tomorrow";
  if (n === -1) return "yesterday";
  const a = Math.abs(n);
  const span = a < 14 ? `${a} days` : a < 60 ? `${Math.round(a / 7)} weeks` : a < 730 ? `${Math.round(a / 30.4)} months` : `${Math.round(a / 365)} years`;
  return n > 0 ? `in ${span}` : `${span} ago`;
}

/** The next date that is today or later. */
function nextDate(p) {
  return p.dates
    .filter((d) => daysUntil(d.date) >= 0)
    .sort((a, b) => a.date.localeCompare(b.date))[0];
}

const dateTone = (iso) => {
  const n = daysUntil(iso);
  return n < 0 ? "past" : n <= 7 ? "soon" : "later";
};

// ---------------------------------------------------------------------------
// State and routing
// ---------------------------------------------------------------------------

const state = {
  status: null,
  scan: null,
  filter: { text: "", tags: new Set(), group: "", status: "" },
  todoFilter: { text: "", tags: new Set(), group: "", status: "", all: false },
  view: "",
};

async function loadStatus() {
  state.status = await api("GET", "/api/status");
  document.title = "Medusa";
  showUpdateBadge();
  return state.status;
}

/** "Update available" in the header (leads to Settings → Updates). */
function showUpdateBadge() {
  const badge = document.getElementById("update-badge");
  const u = state.status?.update;
  if (!badge) return;
  badge.classList.toggle("hidden", !u?.available);
  if (u?.available) {
    badge.textContent = `Update available: ${u.latest}`;
    badge.title = `Medusa ${state.status.version} is installed. Click to update.`;
  }
}

async function loadScan() {
  state.scan = await api("GET", "/api/projects");
  return state.scan;
}

/** All active group names, including implicit parents of project groups. */
function groupNames(scan) {
  const set = new Set(scan.groups);
  for (const p of scan.projects) {
    if (p.archived) continue;
    let g = p.group;
    while (g) {
      set.add(g);
      g = g.includes("/") ? g.slice(0, g.lastIndexOf("/")) : "";
    }
  }
  return [...set].sort((a, b) => a.localeCompare(b));
}

/**
 * A list of suggestions below text inputs (used instead of a `<datalist>`,
 * whose popup cannot be styled). `find(input)` gives the matches for the
 * input's text (may be a promise), `render(match)` the content of an entry,
 * `take(match, input)` uses a chosen one. While typing (or on ↓), the list
 * shows; ↑/↓ choose, Enter or a click takes a suggestion, Esc closes the
 * list. Returns the list element (to be placed below the inputs).
 */
function suggestionList(inputs, { find, render, take }) {
  const list = h("ul", { class: "suggestions hidden", role: "listbox" });
  let matches = [];
  let active = -1;

  const close = () => {
    matches = [];
    active = -1;
    list.classList.add("hidden");
    list.replaceChildren();
  };
  const choose = (match, input) => {
    close();
    take(match, input);
  };
  const show = (input) => {
    list.replaceChildren(
      ...matches.map((m, i) =>
        h(
          "li",
          {
            class: i === active ? "active" : "",
            role: "option",
            onmousedown: (e) => e.preventDefault(), // keep the focus in the input
            onclick: () => choose(m, input),
          },
          ...[render(m)].flat(),
        ),
      ),
    );
    list.classList.toggle("hidden", !matches.length);
  };
  const update = async (input) => {
    const q = input.value;
    const found = await find(input);
    if (input.value !== q) return; // typed on meanwhile
    matches = found;
    active = matches.length ? 0 : -1;
    show(input);
  };
  for (const input of inputs) {
    input.setAttribute("autocomplete", "off");
    input.addEventListener("input", () => update(input));
    input.addEventListener("keydown", (e) => {
      if (!matches.length) {
        if (e.key === "ArrowDown") {
          e.preventDefault();
          update(input);
        }
        return;
      }
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        active = (active + (e.key === "ArrowDown" ? 1 : matches.length - 1)) % matches.length;
        show(input);
      } else if (e.key === "Enter" && active >= 0) {
        e.preventDefault();
        e.stopPropagation(); // do not save or submit yet
        choose(matches[active], input);
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation(); // close the list, not the editor or dialog
        close();
      }
    });
    input.addEventListener("blur", () => setTimeout(close, 150));
  }
  return list;
}

/**
 * Suggestions of words (e.g. groups) for a text input: those containing the
 * typed text, the ones starting with it first; not the text itself.
 * `options` is a list or a promise of one.
 */
function wordSuggestions(input, options, limit = 8) {
  return suggestionList([input], {
    find: async () => {
      const q = input.value.trim().toLowerCase();
      const all = (await Promise.resolve(options).catch(() => [])) || [];
      const hits = all.filter((o) => o.toLowerCase().includes(q) && o.toLowerCase() !== q);
      const starts = (o) => (o.toLowerCase().startsWith(q) ? 0 : 1);
      return hits.sort((a, b) => starts(a) - starts(b)).slice(0, limit);
    },
    render: (o) => h("span", { class: "suggestion-name" }, o),
    take: (o) => {
      input.value = o;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.focus();
    },
  });
}

const app = () => document.getElementById("app");

function setView(nav, ...nodes) {
  state.view = nav;
  for (const a of document.querySelectorAll("[data-nav]")) {
    a.classList.toggle("active", a.dataset.nav === nav);
  }
  app().replaceChildren(...nodes);
}

// Files dragged onto the window: the project page takes them (meetings);
// elsewhere they are ignored instead of being opened by the browser.
const MONTHS = {
  jan: 1, january: 1, januar: 1, "jän": 1, jaenner: 1, "jänner": 1,
  feb: 2, february: 2, februar: 2,
  mar: 3, march: 3, "mär": 3, "märz": 3, maerz: 3,
  apr: 4, april: 4,
  may: 5, mai: 5,
  jun: 6, june: 6, juni: 6,
  jul: 7, july: 7, juli: 7,
  aug: 8, august: 8,
  sep: 9, sept: 9, september: 9,
  oct: 10, october: 10, okt: 10, oktober: 10,
  nov: 11, november: 11,
  dec: 12, december: 12, dez: 12, dezember: 12,
};

/**
 * A calendar entry dragged out of Outlook arrives as text, e.g.
 * "Title\nWhen: Tuesday, 22. December 2026 at 10:05-10:30.\nLocation: Room 1"
 * (English or German labels and month names; 12- or 24-hour times). Returns
 * { title, date, time, end, location } or null.
 */
function parseOutlookText(text) {
  const lines = String(text || "")
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  const value = (re) => {
    const line = lines.find((l) => re.test(l));
    return line ? line.replace(/^[^:]*:\s*/, "").trim() : null;
  };
  const when = value(/^(when|wann|date|datum|zeit|time)\s*:/i);
  if (!when) return null;
  const title = lines.find((l) => !/^(when|wann|date|datum|zeit|time|location|where|ort)\s*:/i.test(l)) || "";
  const location = (value(/^(location|where|ort)\s*:/i) || "").replace(/\.$/, "");

  let year, month, day;
  const iso = when.match(/\b(\d{4})-(\d{1,2})-(\d{1,2})\b/);
  const dotted = when.match(/\b(\d{1,2})\.(\d{1,2})\.(\d{4})\b/);
  const slashed = when.match(/\b(\d{1,2})\/(\d{1,2})\/(\d{4})\b/);
  if (iso) [, year, month, day] = iso.map(Number);
  else if (dotted) [, day, month, year] = dotted.map(Number);
  else if (slashed) [, month, day, year] = slashed.map(Number);
  else {
    const words = when.toLowerCase().match(/[\p{L}]+|\d+/gu) || [];
    const at = words.findIndex((w) => MONTHS[w] || MONTHS[w.slice(0, 3)]);
    if (at < 0) return null;
    month = MONTHS[words[at]] || MONTHS[words[at].slice(0, 3)];
    const num = (w) => (w && /^\d{1,2}$/.test(w) ? Number(w) : 0);
    day = num(words[at - 1]) || num(words[at + 1]);
    year = Number(words.find((w) => /^\d{4}$/.test(w)));
  }
  if (!(year && month >= 1 && month <= 12 && day >= 1 && day <= 31)) return null;
  const pad = (n) => String(n).padStart(2, "0");
  const times = [...when.matchAll(/\b(\d{1,2})[:.](\d{2})\s*(a\.?m\.?|p\.?m\.?)?/gi)]
    .filter((m) => !(Number(m[1]) === day && Number(m[2]) === month && dotted))
    .map((m) => {
      let h = Number(m[1]);
      const ampm = (m[3] || "").toLowerCase().replace(/\./g, "");
      if (ampm === "pm" && h < 12) h += 12;
      if (ampm === "am" && h === 12) h = 0;
      return `${pad(h)}:${m[2]}`;
    })
    .filter((t) => Number(t.slice(0, 2)) < 24 && Number(t.slice(3)) < 60);
  // "10:05 AM-10:30 AM" and "10:05-10:30 PM": a lone AM/PM applies to both.
  const loneMeridiem = when.match(/\d{1,2}[:.]\d{2}\s*[-–]\s*\d{1,2}[:.]\d{2}\s*(pm)/i);
  if (loneMeridiem && times.length === 2 && Number(times[0].slice(0, 2)) < 12 && Number(times[1].slice(0, 2)) >= 12) {
    const start = Number(times[0].slice(0, 2)) + 12;
    if (start <= Number(times[1].slice(0, 2))) times[0] = `${pad(start)}${times[0].slice(2)}`;
  }
  return {
    title,
    date: `${year}-${pad(month)}-${pad(day)}`,
    time: times[0] || "",
    end: times[1] || "",
    location,
  };
}

/** The kind the server gives a link without one (mirrors `detect_link_kind`). */
function guessLinkKind(url) {
  const lower = url.toLowerCase();
  const host = (lower.split("://")[1] ?? lower).split(/[/?#]/)[0];
  if (host.endsWith("slack.com")) return "slack";
  if (host.includes("jira") || (host.endsWith("atlassian.net") && lower.includes("/browse/"))) return "jira";
  if (host.includes("wiki") || host.includes("confluence") || lower.includes("/wiki/")) return "wiki";
  return "other";
}

/**
 * The links in data dragged from another browser window (its address bar or
 * links on a page) or from a text editor: [{ url, title }] in order, without
 * duplicates. Plain text may hold URLs, Markdown links `[Title](https://…)`
 * and, with a JIRA URL set, lines that are just an issue key (`AUTH-123`).
 */
function droppedLinks(data, jiraBase) {
  const get = (type) => data.find((d) => d.type === type)?.value || "";
  const lines = (text) =>
    text
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean);
  // Bare URLs in text end before trailing punctuation (and an unbalanced ")").
  const count = (s, c) => s.split(c).length - 1;
  const trim = (url) => {
    let u = url;
    for (;;) {
      const next = u.replace(/[.,;:!?'"\]>]+$/, "");
      if (next.endsWith(")") && count(next, ")") > count(next, "(")) u = next.slice(0, -1);
      else if (next === u) return u;
      else u = next;
    }
  };
  const sources = [
    // Firefox: URL and title on alternating lines.
    () => {
      const l = get("text/x-moz-url").split(/\r?\n/);
      const out = [];
      for (let i = 0; i < l.length; i += 2) if (l[i].trim()) out.push({ url: l[i].trim(), title: (l[i + 1] || "").trim() });
      return out;
    },
    () => lines(get("text/uri-list"))
      .filter((l) => !l.startsWith("#"))
      .map((url) => ({ url, title: "" })),
    () => {
      const html = get("text/html");
      if (!html) return [];
      const doc = new DOMParser().parseFromString(html, "text/html");
      return [...doc.querySelectorAll("a[href]")].map((a) => ({ url: a.getAttribute("href").trim(), title: a.textContent.replace(/\s+/g, " ").trim() }));
    },
    () =>
      lines(get("text/plain")).flatMap((line) => {
        const key = jiraKeyUrl(line, jiraBase);
        if (key) return [{ url: key, title: "" }];
        const out = [];
        const rest = line.replace(/\[([^\]]*)\]\(((?:https?|obsidian):\/\/[^\s)]+(?:\([^\s)]*\)[^\s)]*)*)\)/gi, (_, title, url) => {
          out.push({ url, title: title.trim(), at: line.indexOf(_) });
          return " ".repeat(_.length);
        });
        for (const m of rest.matchAll(/(?:https?|obsidian):\/\/[^\s<>"]+/gi)) out.push({ url: trim(m[0]), title: "", at: m.index });
        return out.sort((a, b) => a.at - b.at).map(({ url, title }) => ({ url, title }));
      }),
  ].map((source) => source().filter((l) => isSafeUrl(l.url)));
  // The first source with links decides which; any source may know a title.
  const titles = new Map();
  for (const l of sources.flat()) if (l.title && l.title !== l.url && !titles.has(l.url)) titles.set(l.url, l.title);
  const seen = new Set();
  return (sources.find((s) => s.length) || [])
    .filter((l) => !seen.has(l.url) && seen.add(l.url))
    .map((l) => ({ url: l.url, title: titles.get(l.url) || "" }));
}

// Drags from outside the page (files, Outlook, links, other apps): the project
// page takes them (meetings, links); elsewhere they are ignored instead of
// being opened by the browser. Text dropped on a text field goes into it.
// Drags inside the page (reordering rows) start a dragstart here.
let internalDrag = false;
// Capture phase: the lists stop the propagation of their dragstart.
window.addEventListener("dragstart", () => (internalDrag = true), true);
window.addEventListener("dragend", () => (internalDrag = false), true);
const isExternal = (e) => !internalDrag && !!e.dataTransfer;
const hasFiles = (e) => !!e.dataTransfer && [...e.dataTransfer.types].includes("Files");
const hasUrl = (e) => !!e.dataTransfer && [...e.dataTransfer.types].some((t) => t === "text/uri-list" || t === "text/x-moz-url");
const TEXT_FIELD =
  "textarea, [contenteditable=''], [contenteditable=true], input:not([type=checkbox], [type=radio], [type=button], [type=submit], [type=reset], [type=file], [type=date], [type=time], [type=color], [type=range])";
const onTextField = (e) => !hasFiles(e) && e.target instanceof Element && !!e.target.closest(TEXT_FIELD);
const DRAG_CLASSES = ["dragging-files", "dragging-links", "dragging-text"];
window.addEventListener("dragover", (e) => {
  // Handled by the page (e.g. reordering rows): leave its drop effect alone.
  if (e.defaultPrevented || !isExternal(e) || (!state.fileDrop && !hasFiles(e) && !hasUrl(e)) || onTextField(e)) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = state.fileDrop ? "copy" : "none";
  if (!state.fileDrop) return;
  // Highlights where it goes: files to the meetings, links to the links, text
  // (an Outlook event or links from an editor) to either.
  const kind = hasFiles(e) ? "dragging-files" : hasUrl(e) ? "dragging-links" : "dragging-text";
  document.body.classList.remove(...DRAG_CLASSES.filter((c) => c !== kind));
  document.body.classList.add(kind);
  clearTimeout(state.fileDragTimer);
  state.fileDragTimer = setTimeout(() => document.body.classList.remove(...DRAG_CLASSES), 200);
});
window.addEventListener("drop", (e) => {
  if (e.defaultPrevented || !isExternal(e) || (!state.fileDrop && !hasFiles(e) && !hasUrl(e)) || onTextField(e)) return;
  e.preventDefault();
  document.body.classList.remove(...DRAG_CLASSES);
  if (!state.fileDrop) return;
  const files = [...e.dataTransfer.files];
  // Everything else that was dropped, by type (read now: the data is only
  // available during the drop event).
  const data = [...e.dataTransfer.types].filter((t) => t !== "Files").map((type) => ({ type, value: e.dataTransfer.getData(type) }));
  if (!files.length) {
    // Calendar data as text (some apps hand over iCalendar instead of a file).
    const ics = data.find((d) => /BEGIN:VCALENDAR/i.test(d.value));
    if (ics) files.push(new File([ics.value.slice(ics.value.search(/BEGIN:VCALENDAR/i))], "dropped.ics", { type: "text/calendar" }));
  }
  state.fileDrop(files, e.target, data);
});

/**
 * Something was dropped that is no file, no calendar data and no link (e.g.
 * an event dragged out of Outlook on the web). Shows what was received, so
 * the source can be supported.
 */
function unusableDrop(data) {
  console.info("Medusa: dropped data", data);
  const shown = data.map((d) => `${d.type}:\n${d.value.length > 600 ? `${d.value.slice(0, 600)}…` : d.value}`).join("\n\n") || "(nothing)";
  choose({
    title: "No meeting or link in what was dropped",
    body: [
      h(
        "p",
        {},
        "The dropped item contains no file and no meeting details. Outlook creates the file (",
        h("code", {}, ".ics"),
        ", ",
        h("code", {}, ".eml"),
        ") only when you drop on the desktop or a folder; browsers never receive it. Drag the email or meeting to the desktop first, then drag that file onto Medusa.",
      ),
      h("p", {}, "Links can be dropped from the address bar of another browser window, or as text with URLs from an editor."),
      h("details", { class: "small" }, h("summary", {}, "What was received"), h("pre", { class: "drop-data" }, shown)),
    ],
    choices: [],
    cancelLabel: "Close",
  });
}

async function route() {
  state.fileDrop = null;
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
      case "todos":
        return await viewTodos();
      case "archive":
        return await viewArchive();
      case "settings":
        return await viewSettings();
      case "new":
        // Old bookmark: show the list and open the dialog on top.
        history.replaceState(null, "", "#/");
        await viewProjects();
        return openNewProject(params.get("group") || "");
      case "project":
        return await viewProject(parts[1]);
      default:
        setView("", h("p", {}, "Not found."));
    }
  } catch (e) {
    setView("", h("div", { class: "notice error" }, e.message));
  }
}

window.addEventListener("hashchange", route);
window.addEventListener("DOMContentLoaded", () => {
  document.getElementById("new-project").addEventListener("click", () =>
    openNewProject(state.view === "projects" && !location.hash.startsWith("#/project/") ? state.filter.group : ""),
  );
  route();
});

// ---------------------------------------------------------------------------
// New project dialog
// ---------------------------------------------------------------------------

async function openNewProject(group = "") {
  if (!state.status?.configured) return;
  const scan = state.scan || (await loadScan().catch(() => ({ groups: [], projects: [] })));
  const title = h("input", { type: "text", required: true, placeholder: "What are you working on?" });
  const groupInput = h("input", { type: "text", value: group, placeholder: "No group" });
  const groupSuggestions = wordSuggestions(groupInput, groupNames(scan));
  // Toasts render below the modal dialog, so errors are shown inside it.
  const error = h("p", { class: "notice error small hidden", role: "alert" });
  const dialog = h(
    "dialog",
    { class: "dialog" },
    h(
      "form",
      {
        class: "form",
        onsubmit: async (e) => {
          e.preventDefault();
          try {
            const saved = await api("POST", "/api/projects", { title: title.value, group: groupInput.value });
            dialog.close();
            toast("Project created");
            location.hash = projectHref(saved.id);
          } catch (err) {
            error.textContent = err.message;
            error.classList.remove("hidden");
          }
        },
      },
      h("h2", {}, "New project"),
      error,
      h("label", {}, "Title", title),
      h(
        "div",
        {},
        h("label", {}, "Group", groupInput),
        groupSuggestions,
        h("small", { class: "hint" }, "Optional. Use / for nesting, e.g. Platform/Identity."),
      ),
      h("p", { class: "muted small" }, "Everything else can be filled in on the project page."),
      h(
        "div",
        { class: "actions end" },
        h("button", { type: "button", class: "button", onclick: () => dialog.close() }, "Cancel"),
        h("button", { type: "submit", class: "button primary" }, "Create project"),
      ),
    ),
  );
  dialog.addEventListener("close", () => dialog.remove());
  dialog.addEventListener("click", (e) => {
    if (e.target === dialog) dialog.close(); // backdrop
  });
  document.body.append(dialog);
  dialog.showModal();
  title.focus();
}

// ---------------------------------------------------------------------------
// Projects list
// ---------------------------------------------------------------------------

/** Whether a project is in a group or one of its subgroups ("": any). */
const inGroup = (p, group) => !group || p.group === group || p.group.startsWith(group + "/");

function matchesFilter(p, f) {
  if (!inGroup(p, f.group)) return false;
  if (f.status && p.status !== f.status) return false;
  for (const t of f.tags) if (!p.tags.includes(t)) return false;
  if (f.text) {
    const hay = [
      p.title,
      p.group,
      p.description,
      ...p.tags,
      ...p.people.map((x) => `${x.name} ${x.email} ${x.role}`),
      ...p.dates.map((d) => d.label),
    ]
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

/**
 * The sidebar that filters by group, status and tag (projects, todos).
 * opts: filter { group, status, tags }, groups (names),
 *       count(test) -> number shown for the projects that pass `test`,
 *       tags (names), changed() after a click, groupActions() -> nodes below
 *       the groups (optional), groupTarget(button, group) -> button (optional)
 * Returns { el, render }.
 */
function filterSidebar({ filter: f, groups, count, tags, changed, groupActions = null, groupTarget = (el) => el }) {
  const el = h("aside", { class: "sidebar" });
  const update = (change) => () => {
    change();
    render();
    changed();
  };
  const button = (selected, label, n, attrs, change) =>
    h(
      "button",
      { type: "button", class: `group ${selected ? "selected" : ""}`, ...attrs, onclick: update(change) },
      h("span", { class: "group-name" }, label),
      h("span", { class: "count" }, n),
    );
  const groupButton = (g, label, title) =>
    groupTarget(
      button(f.group === g, label, count((p) => inGroup(p, g)), { title }, () => (f.group = g)),
      g,
    );
  const statusButton = (st, label) =>
    button(
      f.status === st,
      [st ? h("span", { class: `status-dot status-${st}`, "aria-hidden": "true" }) : null, label],
      count((p) => !st || p.status === st),
      {},
      () => (f.status = st),
    );

  function render() {
    const tagCounts = tags.map((t) => [t, count((p) => p.tags.includes(t))]).filter(([t, n]) => n || f.tags.has(t));
    el.replaceChildren(
      h(
        "div",
        { class: "panel sidebar-panel reveal-scope" },
        h("h3", {}, "Groups"),
        h(
          "ul",
          { class: "groups" },
          h("li", {}, groupButton("", "All projects", groupActions ? "All projects (drop a project here to take it out of its group)" : "All projects")),
          groups.map((g) => h("li", { class: `depth-${Math.min(g.split("/").length - 1, 6)}` }, groupButton(g, g.split("/").pop(), g))),
        ),
        groupActions ? groupActions() : null,
        h("h3", {}, "Status"),
        h(
          "ul",
          { class: "groups statuses" },
          h("li", {}, statusButton("", "Any status")),
          state.status.statuses.map((st) => h("li", {}, statusButton(st, statusLabel(st)))),
        ),
        tagCounts.length
          ? [
              h("h3", {}, "Tags"),
              h(
                "div",
                { class: "tags" },
                tagCounts.map(([t, n]) =>
                  h(
                    "button",
                    {
                      type: "button",
                      class: `tag ${f.tags.has(t) ? "selected" : ""}`,
                      onclick: update(() => (f.tags.has(t) ? f.tags.delete(t) : f.tags.add(t))),
                    },
                    `#${t}`,
                    h("span", { class: "tag-count" }, n),
                  ),
                ),
              ),
            ]
          : null,
      ),
    );
  }
  render();
  return { el, render };
}

/** All tags of the projects, sorted. */
const tagNames = (projects) => [...new Set(projects.flatMap((p) => p.tags))].sort((a, b) => a.localeCompare(b));

async function viewProjects() {
  const scan = await loadScan();
  const active = scan.projects.filter((p) => !p.archived);
  const f = state.filter;
  const groups = groupNames(scan);
  if (f.group && !groups.includes(f.group)) f.group = "";

  const content = h("section", { class: "content" });

  const searchBox = h("input", {
    type: "search",
    class: "search",
    placeholder: "Search projects, people, tags…",
    value: f.text,
    oninput: (e) => {
      f.text = e.target.value;
      renderList();
    },
  });

  const sidebar = filterSidebar({
    filter: f,
    groups,
    count: (test) => active.filter(test).length,
    tags: tagNames(active),
    changed: () => renderList(),
    groupTarget: (button, g) => projectDropTarget(button, g),
    groupActions: () =>
      h(
        "div",
        { class: "group-actions" },
        h("button", { class: "link-button reveal-action", type: "button", onclick: newGroup }, "+ New group"),
        f.group
          ? h("button", { class: "link-button reveal-action", type: "button", title: `Rename ${f.group}`, onclick: () => renameGroup(f.group) }, "Rename")
          : null,
        // Only empty groups can be deleted (the server also refuses folders with other files).
        f.group && !active.some((p) => inGroup(p, f.group))
          ? h("button", { class: "link-button danger reveal-action", type: "button", title: `Delete ${f.group}`, onclick: () => deleteGroup(f.group) }, "Delete")
          : null,
      ),
  });

  // --- Moving projects to another group by drag and drop ---------------------

  const PROJECT_TYPE = "application/x-medusa-project";
  const isProjectDrag = (e) => !!e.dataTransfer && [...e.dataTransfer.types].includes(PROJECT_TYPE);

  /** A card that can be dragged onto a group. */
  function draggableCard(card, p) {
    card.draggable = true;
    card.addEventListener("dragstart", (e) => {
      e.dataTransfer.setData(PROJECT_TYPE, p.id);
      e.dataTransfer.effectAllowed = "move";
      card.classList.add("dragging");
      document.body.classList.add("dragging-project");
    });
    card.addEventListener("dragend", () => {
      card.classList.remove("dragging");
      document.body.classList.remove("dragging-project");
      for (const el of document.querySelectorAll(".project-drop-target.drop-over")) el.classList.remove("drop-over");
    });
    return card;
  }

  /** An element that takes dropped projects into `group` ("" for no group). */
  function projectDropTarget(el, group) {
    el.classList.add("project-drop-target");
    el.addEventListener("dragover", (e) => {
      if (!isProjectDrag(e)) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = "move";
      el.classList.add("drop-over");
    });
    el.addEventListener("dragleave", (e) => {
      if (!el.contains(e.relatedTarget)) el.classList.remove("drop-over");
    });
    el.addEventListener("drop", async (e) => {
      if (!isProjectDrag(e)) return;
      e.preventDefault();
      el.classList.remove("drop-over");
      const id = e.dataTransfer.getData(PROJECT_TYPE);
      const project = active.find((x) => x.id === id);
      if (!project || project.group === group) return;
      try {
        await api("POST", `/api/project/move?id=${enc(id)}`, { group });
        toast(`Moved "${project.title}" to ${group ? group.split("/").join(" › ") : "no group"}`);
      } catch (err) {
        toast(err.message, "error");
      }
      route();
    });
    return el;
  }

  function toggleTag(t) {
    if (f.tags.has(t)) f.tags.delete(t);
    else f.tags.add(t);
    sidebar.render();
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
              projectDropTarget(
                h("h2", { class: "section-title" }, h("span", { class: "section-name" }, g || "Ungrouped"), h("span", { class: "pill-count" }, ps.length)),
                g,
              ),
              h("div", { class: "cards" }, ps.map((p) => draggableCard(projectCard(p, toggleTag), p))),
            ),
          )
        : [
            h(
              "div",
              { class: "empty" },
              active.length ? "No projects match the current filter." : "No projects yet.",
              active.length
                ? null
                : h("div", {}, h("button", { type: "button", class: "button primary", onclick: () => openNewProject(f.group) }, "Create your first project")),
            ),
          ]),
    );
  }

  renderList();
  content.append(issuesNotice(scan) || "", h("div", { class: "filters" }, searchBox), list);
  setView("projects", h("div", { class: "layout" }, sidebar.el, content));
  searchBox.focus();
}

/**
 * A project card. The title link is stretched over the whole card (see CSS),
 * so clicking anywhere opens the project, while tags and links stay clickable.
 */
function projectCard(p, onTag, { showGroup = false } = {}) {
  const next = nextDate(p);
  const todos = todoStats(p);
  const list = (ts) => ts.map((t) => `• ${t.text.replace(/\s*\[[^\]]*\]\([^)]*\)/g, "")} (due ${formatDate(t.due)})`).join("\n");
  const desc = p.description
    .replace(/^\s*[-*+]\s+\[[ xX]\]\s+/gm, "")
    .replace(/[#*`>\[\]]/g, "")
    .trim();
  return h(
    "article",
    { class: "card" },
    h(
      "div",
      { class: "card-head" },
      h("a", { href: projectHref(p.id), class: "card-title", title: p.title }, h("span", {}, p.title)),
      statusBadge(p.status),
    ),
    showGroup && p.group ? h("div", { class: "card-group" }, p.group) : null,
    desc ? h("p", { class: "card-desc" }, desc.slice(0, 240)) : null,
    p.tags.length ? h("div", { class: "card-tags" }, tagChips(p.tags, onTag)) : null,
    next || todos.open.length
      ? h(
          "div",
          { class: "card-foot" },
          next
            ? h(
                "span",
                { class: `date-chip ${dateTone(next.date)}`, title: `${next.label}: ${formatDate(next.date)}` },
                h("span", { class: "date-chip-label" }, next.label),
                ` ${relativeDate(next.date)}`,
              )
            : h("span"),
          h(
            "span",
            { class: "card-links" },
            tally("overdue", todos.overdue.length, `Overdue:\n${list(todos.overdue)}`),
            tally("soon", todos.soon.length, `Due within a week:\n${list(todos.soon)}`),
            tally("open", todos.rest.length, `${todos.rest.length} other open todo${todos.rest.length === 1 ? "" : "s"}`),
          ),
        )
      : null,
  );
}

async function newGroup() {
  const input = await askText({
    title: "New group",
    label: "Name",
    placeholder: "e.g. Platform/Identity",
    message: "Use / for nesting.",
    confirmLabel: "Create group",
    validate: (v) => (v.replace(/^\/+|\/+$/g, "") ? null : "Enter a name"),
  });
  const path = input?.replace(/^\/+|\/+$/g, "");
  if (!path) return;
  try {
    await api("POST", "/api/groups", { path });
    toast(`Group ${path} created`);
    route();
  } catch (e) {
    toast(e.message, "error");
  }
}

async function renameGroup(from) {
  const input = await askText({
    title: `Rename ${from}`,
    label: "New name",
    value: from,
    message: "Use / for nesting. Its projects and subgroups move along.",
    confirmLabel: "Rename",
    validate: (v) => (v.replace(/^\/+|\/+$/g, "") ? null : "Enter a name"),
  });
  const to = input?.replace(/^\/+|\/+$/g, "");
  if (!to || to === from) return;
  try {
    await api("POST", "/api/groups/rename", { from, to });
    state.filter.group = to;
    toast(`Group ${from} renamed to ${to}`);
    route();
  } catch (e) {
    toast(e.message, "error");
  }
}

async function deleteGroup(path) {
  if (!(await confirmDialog(`Delete ${path}?`, `The group is empty; its folder is deleted.`, { confirmLabel: "Delete group", danger: true }))) return;
  try {
    await api("POST", "/api/groups/delete", { path });
    state.filter.group = "";
    toast(`Group ${path} deleted`);
    route();
  } catch (e) {
    toast(e.message, "error");
  }
}

// ---------------------------------------------------------------------------
// Todos of all projects
// ---------------------------------------------------------------------------

async function viewTodos() {
  const f = state.todoFilter;
  let items = []; // { project, todo, index, owner, origin, saved, touched }
  let editing = null; // an item
  let chain = Promise.resolve(); // saves run one after another
  let inflight = 0;
  let outdated = false; // a save failed: load the list again when idle

  const list = h("div", { class: "all-todos" });
  const notice = h("div");

  function load(scan) {
    items = scan.projects
      .filter((p) => !p.archived)
      // `saved` is the todo as it is in the file, `todo` as it is shown.
      .flatMap((project) => projectTodos(project).map((x) => ({ ...x, project, saved: x.todo })));
    notice.replaceChildren(issuesNotice(scan) || "");
  }

  const first = await loadScan();
  load(first);
  const active = first.projects.filter((p) => !p.archived);
  const groups = groupNames(first);
  const tags = tagNames(active);
  if (!groups.includes(f.group)) f.group = "";
  for (const t of f.tags) if (!tags.includes(t)) f.tags.delete(t);

  /** Shown unless filtered out: open todos, with "Show done and older" all. */
  const listed = ({ todo }) => f.all || (!todo.done && !isOldTodo(todo));
  const sidebar = filterSidebar({
    filter: f,
    groups,
    // The numbers are todos, not projects.
    count: (test) => items.filter((x) => listed(x) && test(x.project)).length,
    tags,
    changed: () => render(),
  });

  async function reload() {
    const scan = await loadScan();
    if (editing || inflight) return;
    outdated = false;
    load(scan);
    render();
  }

  const reloadIfOutdated = () => {
    if (outdated && !editing && !inflight) reload().catch(() => {});
  };

  /** Changes one todo in its file: `next` is how it is shown (null: removed). */
  function save(item, next, change) {
    item.touched = true;
    if (next) item.todo = next;
    else items = items.filter((x) => x !== item);
    inflight++;
    chain = chain.then(async () => {
      try {
        // An earlier save of this todo failed: it is not what is shown.
        if (item.failed) return;
        await api("POST", `/api/project/todo?id=${enc(item.project.id)}`, {
          owner: item.owner,
          index: item.index,
          todo: item.saved,
          change,
        });
        item.saved = next;
        if (!next) {
          const sameList = (x) => x.project === item.project && x.owner.link === item.owner.link && x.owner.meeting === item.owner.meeting;
          for (const x of items) if (sameList(x) && x.index > item.index) x.index--;
        }
      } catch (e) {
        item.failed = outdated = true;
        toast(`Not saved: ${e.message}`, "error");
      } finally {
        inflight--;
      }
      reloadIfOutdated();
    });
  }

  function matches({ project, todo, origin }) {
    if (!matchesFilter(project, { ...f, text: "" })) return false;
    const hay = `${todo.text} ${project.title} ${origin}`.toLowerCase();
    return f.text.toLowerCase().split(/\s+/).every((word) => hay.includes(word));
  }

  function row(item) {
    const { project, todo } = item;
    const remove = () => save(item, null, { delete: true });
    if (editing === item) {
      return todoEditor(todo, {
        save: (text, due) => save(item, { ...todo, text, due }, { text, due }),
        remove,
        close: () => {
          editing = null;
          render();
          reloadIfOutdated();
        },
      });
    }
    return todoRow(todo, {
      origin: h(
        "span",
        { class: "todo-origin" },
        h("a", { href: projectHref(project.id), title: project.group ? `${project.group}/${project.title}` : project.title }, project.title),
        item.origin ? h("span", { class: "todo-source", title: item.origin }, ` › ${item.origin}`) : null,
        project.status === "active" ? null : statusBadge(project.status),
      ),
      edit: () => {
        if (editing) return;
        editing = item;
        render();
        focusTodoEditor(list);
      },
      toggle: (done) => {
        const completed = done ? todayIso() : "";
        save(item, { ...todo, done, completed }, { done, completed });
        render();
      },
      remove: () => {
        remove();
        render();
      },
    });
  }

  function render() {
    sidebar.render();
    // Todos changed here stay where they are (e.g. checked off by mistake)
    // until the list is loaded again.
    const shown = items.filter((x) => x === editing || (matches(x) && (x.touched || listed(x))));
    const isDone = (x) => x.todo.done && !x.touched;
    const tone = (x) => (x.todo.due ? dateTone(x.todo.due) : "none");
    const byDue = (a, b) => a.todo.due.localeCompare(b.todo.due) || a.todo.created.localeCompare(b.todo.created);
    const section = (title, xs) =>
      xs.length
        ? h(
            "section",
            { class: "group-section" },
            h("h2", { class: "section-title" }, h("span", { class: "section-name" }, title), h("span", { class: "pill-count" }, xs.filter((x) => isDone(x) || !x.todo.done).length)),
            h("ul", { class: "todo-list panel" }, xs.map(row)),
          )
        : null;
    const due = (kind) => shown.filter((x) => !isDone(x) && tone(x) === kind).sort(byDue);
    const sections = [
      section("Overdue", due("past")),
      section("Due within a week", due("soon")),
      section("Later", due("later")),
      section("No due date", due("none")),
      section("Done", shown.filter(isDone).sort((a, b) => b.todo.completed.localeCompare(a.todo.completed))),
    ].filter(Boolean);
    const filtered = f.text.trim() || f.group || f.status || f.tags.size;
    list.replaceChildren(
      ...(sections.length
        ? sections
        : [h("div", { class: "empty" }, filtered ? "No todos match the current filter." : f.all ? "No todos yet." : "No open todos.")]),
    );
  }

  const search = h("input", {
    type: "search",
    class: "search",
    placeholder: "Search todos, projects…",
    value: f.text,
    oninput: (e) => {
      f.text = e.target.value;
      render();
    },
  });
  const root = h(
    "section",
    { class: "content todos-page" },
    notice,
    h(
      "div",
      { class: "filters" },
      search,
      h(
        "label",
        { class: "show-all", title: "Also done todos and Slack todos from old @-mentions" },
        h("input", {
          type: "checkbox",
          checked: f.all,
          onchange: (e) => {
            f.all = e.target.checked;
            render();
          },
        }),
        "Show done and older",
      ),
    ),
    list,
  );

  // Changes made elsewhere (e.g. in Obsidian) show up when coming back.
  const onVisible = () => {
    if (!root.isConnected) return document.removeEventListener("visibilitychange", onVisible);
    if (!document.hidden && !editing && !inflight) reload().catch(() => {});
  };
  document.addEventListener("visibilitychange", onVisible);

  render();
  setView("todos", h("div", { class: "layout" }, sidebar.el, root));
  search.focus();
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
    class: "search",
    placeholder: "Search archived projects…",
    oninput: () => render(),
  });
  function render() {
    const f = { text: search.value, tags: new Set(), group: "", status: "" };
    const shown = archived.filter((p) => matchesFilter(p, f));
    list.replaceChildren(
      ...(shown.length
        ? shown.map((p) => projectCard(p, null, { showGroup: true }))
        : [h("div", { class: "empty" }, "No archived projects.")]),
    );
  }
  render();
  setView(
    "archive",
    h(
      "section",
      { class: "content page" },
      h("h1", { class: "page-title" }, "Archive"),
      h("p", { class: "muted" }, "Archived projects are not monitored and are hidden from the project list."),
      h("div", { class: "filters" }, search),
      list,
    ),
  );
}

// ---------------------------------------------------------------------------
// Project detail (every field is edited in place)
// ---------------------------------------------------------------------------

async function viewProject(id) {
  let p = await api("GET", `/api/project?id=${enc(id)}`);
  const st = state.status;
  const readOnly = p.archived;

  // Saving: the local copy `p` is the truth while editing. Every change sends
  // the full set of editable fields; saves run one after another. The server's
  // normalized answer is applied (re-render) only once nothing is being edited.
  let currentId = p.id;
  let openEditors = 0;
  let inflight = 0;
  let pending = null;
  let chain = Promise.resolve();
  const saveState = h("span", { class: "save-state" });

  function input() {
    return {
      title: p.title,
      group: p.group,
      status: p.status,
      tags: p.tags,
      description: p.description,
      todos: p.todos.map(({ text, done, due, created, completed, slack }) => ({ text, done, due, created, completed, slack })),
      links: p.links.map(({ title, url, kind, authors, monitor, description, todos }) => ({
        title,
        url,
        kind,
        authors: authors || [],
        monitor: !!monitor,
        description,
        todos: todos.map(({ text, done, due, created, completed, slack }) => ({ text, done, due, created, completed, slack })),
      })),
      people: p.people.map(({ name, email, role }) => ({ name, email, role })),
      dates: p.dates.map(({ label, date, jira }) => ({ label, date, jira: jira || "" })),
      meetings: p.meetings.map((m) => ({
        key: m.key || "",
        title: m.title,
        date: m.date,
        time: m.time || "",
        end: m.end || "",
        location: m.location || "",
        online: m.online || "",
        status: m.status || "",
        organizer: m.organizer || null,
        participants: (m.participants || []).map(({ name, email }) => ({ name, email })),
        description: m.description || "",
        attachments: (m.attachments || []).map(({ name, url }) => ({ name, url })),
        todos: m.todos.map(({ text, done, due, created, completed, slack }) => ({ text, done, due, created, completed, slack })),
      })),
      // Lets the server keep todos it added (Slack) after this data was loaded.
      loaded_at: p.loaded_at || 0,
    };
  }

  /** Reloads the project from the server (e.g. after Slack added todos). */
  async function reloadProject() {
    await chain;
    pending = await api("GET", `/api/project?id=${enc(currentId)}`);
    settle();
  }

  function save() {
    const body = input();
    inflight++;
    saveState.textContent = "Saving…";
    saveState.className = "save-state busy";
    chain = chain.then(async () => {
      try {
        const saved = await api("PUT", `/api/project?id=${enc(currentId)}`, body);
        if (saved.id !== currentId) {
          currentId = saved.id;
          history.replaceState(null, "", projectHref(saved.id));
        }
        pending = saved;
        saveState.textContent = "Saved";
        saveState.className = "save-state done";
      } catch (e) {
        toast(`Not saved: ${e.message}`, "error");
        saveState.textContent = "";
        pending = await api("GET", `/api/project?id=${enc(currentId)}`).catch(() => null);
      } finally {
        inflight--;
        settle();
      }
    });
  }

  function settle() {
    if (openEditors || inflight || !pending) return;
    p = pending;
    pending = null;
    render();
  }

  /** Wraps a value that turns into an editor when clicked (links and buttons inside still work). */
  function editable(tag, cls, renderView, renderEditor) {
    const wrap = h(tag, { class: `editable ${cls}` });
    const show = () => {
      wrap.classList.remove("editing");
      if (!readOnly) wrap.tabIndex = 0;
      wrap.replaceChildren(...[renderView()].flat(Infinity).filter((n) => n !== null && n !== undefined));
    };
    /** Re-renders the view (e.g. after data that is not edited here changed). */
    wrap.show = () => {
      if (!wrap.classList.contains("editing")) show();
    };
    wrap.open = () => {
      if (readOnly || wrap.classList.contains("editing")) return;
      openEditors++;
      wrap.classList.add("editing");
      wrap.removeAttribute("tabindex");
      let closed = false;
      const close = () => {
        if (closed) return;
        closed = true;
        openEditors--;
        show();
        settle();
      };
      wrap.replaceChildren(renderEditor(close));
      const first = wrap.querySelector("input, textarea, select");
      if (first) {
        first.focus();
        if (first.setSelectionRange && first.type !== "email" && first.type !== "url" && first.type !== "date") {
          first.setSelectionRange(first.value.length, first.value.length);
        }
      }
    };
    if (!readOnly) {
      wrap.addEventListener("click", (e) => {
        // composedPath(), not e.target.closest(): a nested handler (e.g. a todo
        // opening its own form) may already have detached the target.
        const path = e.composedPath();
        const inside = path.slice(0, path.indexOf(wrap));
        const interactive = inside.some((n) => n instanceof Element && n.matches("a, button, select, input, textarea, summary, .todos, .drag-handle"));
        if (!wrap.classList.contains("editing") && !interactive) wrap.open();
      });
      wrap.addEventListener("keydown", (e) => {
        if (e.target === wrap && (e.key === "Enter" || e.key === " ")) {
          e.preventDefault();
          wrap.open();
        }
      });
    }
    show();
    return wrap;
  }

  const hintKeys = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl";

  // --- Header fields --------------------------------------------------------

  function titleField() {
    return editable(
      "h1",
      "project-title",
      () => p.title,
      (close) => {
        const ta = autosize(h("textarea", { rows: 1, class: "title-input", "aria-label": "Title" }));
        ta.value = p.title;
        return editorBox([ta], {
          enterCommits: true,
          commit: () => {
            const v = ta.value.replace(/\s+/g, " ").trim();
            if (!v) {
              toast("The title must not be empty", "error");
              return false;
            }
            if (v !== p.title) {
              p.title = v;
              save();
            }
            close();
          },
          cancel: close,
        });
      },
    );
  }

  function groupField() {
    return editable(
      "span",
      "group-field",
      () => (p.group ? p.group.split("/").join(" › ") : h("span", { class: "placeholder" }, readOnly ? "No group" : "Add to a group")),
      (close) => {
        const inp = h("input", { type: "text", value: p.group, placeholder: "No group (e.g. Platform/Identity)", "aria-label": "Group" });
        const list = wordSuggestions(inp, loadScan().then(groupNames));
        return editorBox([inp, list], {
          commit: () => {
            const v = inp.value.trim().replace(/^\/+|\/+$/g, "");
            if (v !== p.group) {
              p.group = v;
              save();
            }
            close();
          },
          cancel: close,
          hint: "Changing the group moves the project folder.",
        });
      },
    );
  }

  function statusField() {
    if (readOnly) return statusBadge(p.status);
    const sel = h(
      "select",
      {
        class: `status-select status-${p.status}`,
        title: "Status",
        "aria-label": "Status",
        onchange: () => {
          p.status = sel.value;
          sel.className = `status-select status-${p.status}`;
          save();
        },
      },
      st.statuses.map((s) => h("option", { value: s, selected: s === p.status }, statusLabel(s))),
    );
    return sel;
  }

  function tagsField() {
    const chips = h("span", { class: "chips" });
    const renderChips = () =>
      chips.replaceChildren(
        ...p.tags.map((t) =>
          h(
            "span",
            { class: "tag" },
            `#${t}`,
            readOnly
              ? null
              : h(
                  "button",
                  {
                    type: "button",
                    class: "tag-remove",
                    title: `Remove #${t}`,
                    onclick: () => {
                      p.tags = p.tags.filter((x) => x !== t);
                      save();
                      renderChips();
                    },
                  },
                  "×",
                ),
          ),
        ),
      );
    renderChips();
    const box = h("div", { class: "tag-editor" }, chips);
    if (readOnly) return box;

    const addButton = h("button", { type: "button", class: "tag add reveal-action", onclick: () => startAdding() }, "+ Add tag");
    box.append(addButton);

    function startAdding() {
      openEditors++;
      let done = false;
      const inp = h("input", { type: "text", class: "tag-input", placeholder: "new tag", "aria-label": "New tag" });
      const take = () => {
        const added = inp.value
          .split(/[,\s]+/)
          .map((s) => s.replace(/^#+/, "").trim())
          .filter((t) => t && !p.tags.includes(t));
        inp.value = "";
        if (!added.length) return false;
        p.tags = [...p.tags, ...new Set(added)];
        save();
        renderChips();
        return true;
      };
      const finish = (keep) => {
        if (done) return;
        done = true;
        stopOutside();
        if (keep) take();
        inp.replaceWith(addButton);
        openEditors--;
        settle();
      };
      inp.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === ",") {
          e.preventDefault();
          if (!take() && e.key === "Enter") finish(false);
        } else if (e.key === "Escape") {
          e.preventDefault();
          finish(false);
        }
      });
      inp.addEventListener("blur", () => finish(true));
      const stopOutside = onPointerOutside(inp, () => finish(true));
      addButton.replaceWith(inp);
      inp.focus();
    }
    return box;
  }

  /** Whether Markdown has a heading outside code fences (it would start a new section of the file). */
  function hasHeading(text) {
    let fence = null;
    for (const line of text.split("\n")) {
      const [, marker, rest] = line.trim().match(/^(`{3,}|~{3,})(.*)$/) || [];
      if (fence) {
        if (marker && marker[0] === fence[0] && marker.length >= fence.length && !rest) fence = null;
      } else if (marker && !(marker[0] === "`" && rest.includes("`"))) {
        fence = marker;
      } else if (/^#{1,6}(\s|$)/.test(line)) {
        return true;
      }
    }
    return false;
  }

  function descriptionField() {
    return editable(
      "div",
      "description",
      () => (p.description ? renderMarkdown(p.description) : h("p", { class: "placeholder" }, readOnly ? "No description." : "Add a description…")),
      (close) => {
        const ta = autosize(h("textarea", { class: "description-input", placeholder: "Markdown is supported.", "aria-label": "Description" }));
        ta.value = p.description;
        return editorBox([ta], {
          hint: `Markdown · ${hintKeys}+Enter or click outside to save · Esc to cancel`,
          commit: () => {
            const v = ta.value.trim();
            if (hasHeading(v)) {
              toast("The description cannot contain headings (lines starting with #)", "error");
              return false;
            }
            if (v !== p.description) {
              p.description = v;
              save();
            }
            close();
          },
          cancel: close,
        });
      },
    );
  }

  /**
   * A list of items where each row is edited in place.
   * opts: key (field of p) or items: { get() -> array, set(array) } (any owner,
   *       e.g. the participants of a meeting), noun (for button labels), cls, empty, add, blank(), view(item),
   *       editor(draft) -> { fields, read() }, isEmpty(value), validate(value) -> error | null,
   *       actions(item, row) (optional): extra buttons shown before edit/remove;
   *       `row()` returns the row element (not available while the view is first
   *       rendered, so only call it from event handlers),
   *       sortable (default true): rows can be reordered by drag and drop,
 *       committed(value) (optional): called after an edited or new item was stored,
 *       removed(item) (optional): called after an item was removed (before saving),
 *       confirmRemove(item) (optional): false (or a promise of false) keeps the item,
   *       groups (optional): { of(item) -> key, label(key), order: [key] } shows items
   *       grouped under headings (display only; the stored order is kept)
   */
  function editableList(opts) {
    const items = opts.items || {
      get: () => p[opts.key],
      set: (v) => {
        p[opts.key] = v;
      },
    };
    const ul = h("ul", { class: `item-list ${opts.cls}` });
    const emptyRow = h("li", { class: "empty-row" }, opts.empty);
    const refreshEmpty = () => {
      if (items.get().length || ul.querySelector(".editing")) emptyRow.remove();
      else if (!emptyRow.isConnected) ul.append(emptyRow);
    };

    function row(item) {
      let current = item;
      const li = editable(
        "li",
        "item reveal-scope",
        () =>
          current
            ? [
                readOnly || opts.sortable === false ? null : dragHandle(opts.noun),
                opts.view(current),
                opts.actions ? opts.actions(current, () => li) : null,
                readOnly
                  ? null
                  : h(
                      "button",
                      {
                        type: "button",
                        class: "icon-button edit",
                        title: `Edit ${opts.noun}`,
                        "aria-label": `Edit ${opts.noun}`,
                        onmousedown: (e) => e.preventDefault(),
                        onclick: () => li.open(),
                      },
                      "✎",
                    ),
                readOnly
                  ? null
                  : h(
                      "button",
                      {
                        type: "button",
                        class: "icon-button remove",
                        title: `Remove ${opts.noun}`,
                        "aria-label": `Remove ${opts.noun}`,
                        onmousedown: (e) => e.preventDefault(),
                        onclick: async () => {
                          if (opts.confirmRemove && !(await opts.confirmRemove(current))) return;
                          items.set(items.get().filter((x) => x !== current));
                          opts.removed?.(current);
                          li.remove();
                          save();
                          refreshEmpty();
                        },
                      },
                      "✕",
                    ),
              ]
            : [],
        (close) => {
          const draft = current ? { ...current } : opts.blank();
          const { fields, read } = opts.editor(draft);
          const drop = () => {
            li.remove();
            close();
            refreshEmpty();
          };
          return editorBox(fields, {
            commit: () => {
              const value = read();
              if (opts.isEmpty(value)) {
                if (current) close();
                else drop();
                return;
              }
              const error = opts.validate(value);
              if (error) {
                toast(error, "error");
                return false;
              }
              const changed = !current || Object.keys(value).some((k) => value[k] !== current[k]);
              if (changed) {
                items.set(current ? items.get().map((x) => (x === current ? value : x)) : [...items.get(), value]);
                current = value;
                opts.committed?.(value);
                save();
              }
              close();
            },
            cancel: () => (current ? close() : drop()),
          });
        },
      );
      // The data item of the row, for drag and drop (null while a new row is edited).
      Object.defineProperty(li, "sortItem", { get: () => current });
      return li;
    }

    if (opts.groups) {
      const { of, label, order } = opts.groups;
      const rank = (item) => {
        const i = order.indexOf(of(item));
        return i < 0 ? order.length : i;
      };
      const sorted = items.get().map((item, i) => [item, i]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]);
      let last;
      for (const [item] of sorted) {
        if (of(item) !== last) {
          last = of(item);
          ul.append(h("li", { class: "list-group" }, label(last)));
        }
        ul.append(row(item));
      }
    } else {
      for (const item of items.get()) ul.append(row(item));
    }
    refreshEmpty();
    if (!readOnly && opts.sortable !== false) {
      makeSortable(ul, {
        // Links stay grouped by kind: they are reordered within their group.
        canSwap: (a, b) => !opts.groups || opts.groups.of(a) === opts.groups.of(b),
        moved: (item, target, after) => {
          const list = items.get().filter((x) => x !== item);
          list.splice(list.indexOf(target) + (after ? 1 : 0), 0, item);
          items.set(list);
          save();
        },
      });
    }
    const addButton = readOnly
      ? null
      : h(
          "button",
          {
            type: "button",
            class: "link-button add-item reveal-action",
            onclick: () => {
              const li = row(null);
              ul.append(li);
              li.open();
              refreshEmpty();
            },
          },
          opts.add,
        );
    return [ul, addButton];
  }

  /** Title line of a link; JIRA links lead with their issue key. */
  function linkTitleRow(l) {
    const key = l.kind === "jira" ? jiraKey(l.url) : "";
    // The title is filled in from JIRA / the wiki when empty; until the server
    // has saved it, show the fetched one.
    const title = l.title || l.jira?.summary || l.wiki?.title || "";
    return h(
      "span",
      { class: "item-title-row" },
      key ? externalLink(l.url, key, "jira-key") : null,
      title || !key ? externalLink(l.url, title || hostOf(l.url), "item-title") : null,
    );
  }

  /** A person as a small avatar and name (JIRA assignee, link authors). */
  function personChip(name, { title = name, cls = "" } = {}) {
    return h(
      "span",
      { class: `person-chip ${cls}`, title },
      name ? h("span", { class: "avatar mini", "aria-hidden": "true" }, initials(name)) : null,
      name || "Unassigned",
    );
  }

  /** Status, assignee and more of a JIRA link (cached data from the server). */
  function jiraInfo(l) {
    const j = l.jira;
    if (!j) return [];
    const parts = [];
    if (j.status) parts.push(h("span", { class: `jira-status cat-${j.status_category || "new"}` }, j.status));
    if (j.summary || j.status) {
      const who = j.assignee?.name || j.assignee?.email || "";
      parts.push(personChip(who, { title: who ? `Assignee: ${who}` : "Unassigned", cls: who ? "" : "unassigned" }));
    }
    if (j.issue_type) parts.push(h("span", { class: "jira-meta" }, j.issue_type));
    if (j.due) parts.push(h("span", { class: `todo-due ${dateTone(j.due)}`, title: `Due ${formatDate(j.due)}` }, `due ${relativeDate(j.due)}`));
    return parts;
  }

  /** Conversation, replies and monitoring state of a Slack link. */
  function slackInfo(l) {
    const t = l.slack;
    const parts = [];
    if (t) {
      const where = {
        dm: "Direct message",
        group: "Group DM",
        private: t.channel_name ? `🔒 ${t.channel_name}` : "Private channel",
        channel: t.channel_name ? `#${t.channel_name}` : "Channel",
        thread: t.channel_name ? `Thread in #${t.channel_name}` : "Thread",
      }[t.kind];
      if (where) parts.push(h("span", { class: "jira-meta", title: t.workspace || "" }, where));
      if (t.kind === "unknown") parts.push(h("span", { class: "jira-meta" }, "Conversation"));
      if (t.info_error) {
        parts.push(
          h(
            "span",
            {
              class: "link-error",
              title: "Slack's answer when asked for the conversation's name and members. Settings → Slack shows the scopes the token really has.",
            },
            `⚠ No name/members: ${t.info_error}`,
          ),
        );
      }
      if (t.kind === "thread") parts.push(h("span", { class: "jira-meta" }, `${t.reply_count} repl${t.reply_count === 1 ? "y" : "ies"}`));
      if (t.last_activity) {
        parts.push(
          h("span", { class: "jira-meta", title: new Date(t.last_activity * 1000).toLocaleString() }, `last message ${relativeTime(t.last_activity)}`),
        );
      }
    }
    if (l.monitor) {
      const check = t?.fetched_at
        ? `\nLast check ${new Date(t.fetched_at * 1000).toLocaleString()}: ${t.reaction_matches || 0} message(s) here with one of your todo reactions (they become todos once).`
        : "\nNot checked yet.";
      parts.push(
        h(
          "span",
          { class: "monitor-badge", title: `Monitored: @-mentions of you and your todo reactions become todos.${check}` },
          "monitored",
        ),
      );
      if (t?.reactions_error) {
        parts.push(h("span", { class: "link-error", title: t.reactions_error }, `⚠ Your reactions cannot be read: ${t.reactions_error}`));
      }
    }
    return parts;
  }

  /** The info line of a link: JIRA/Slack data, authors, fetch errors and age. */
  function linkInfo(l) {
    const fetched = l.jira || l.wiki || l.slack;
    const authors = l.authors?.length ? l.authors : (l.wiki?.authors || []).map((a) => a.name).filter(Boolean);
    const parts = [
      ...(l.kind === "jira" ? jiraInfo(l) : []),
      ...(l.kind === "slack" ? slackInfo(l) : []),
      ...authors.map((a) => personChip(a, { title: `Author: ${a}` })),
    ];
    if (fetched?.error) parts.push(h("span", { class: "link-error", title: fetched.error }, `⚠ ${fetched.error}`));
    if (fetched?.fetched_at && (l.kind === "jira" || (l.kind === "slack" && l.monitor) || fetched.error)) {
      parts.push(h("span", { class: "link-fetched", title: new Date(fetched.fetched_at * 1000).toLocaleString() }, `updated ${relativeTime(fetched.fetched_at)}`));
    }
    return parts.length ? h("div", { class: "link-info" }, parts) : null;
  }

  const sameHost = (url, base) => !!base && hostOf(url).toLowerCase() === hostOf(base).toLowerCase();
  const isOnJira = (l) => l.kind === "jira" && !!jiraKey(l.url) && sameHost(l.url, st.jira?.base_url);
  const isOnWiki = (l) => l.kind === "wiki" && sameHost(l.url, st.wiki?.base_url);
  // Links to a channel, DM, group DM or thread (not e.g. a profile).
  const isSlackLink = (l) => l.kind === "slack" && /\/archives\/[A-Z0-9]{2,}|\/client\/[A-Z0-9]{2,}\/[A-Z0-9]{2,}/.test(l.url);

  /**
   * Fetches a link's data now (JIRA issue or wiki page). The server fills an
   * empty title and empty authors into the project; the same is done here.
   */
  async function refreshLink(l) {
    const r = await api("POST", "/api/links/refresh", { url: l.url, kind: l.kind, id: currentId });
    if (r.jira) l.jira = r.jira;
    if (r.wiki) l.wiki = r.wiki;
    if (r.slack) l.slack = r.slack;
    if (!l.title && r.title) l.title = r.title;
    if (!l.authors?.length && r.authors?.length) l.authors = r.authors;
    // Slack todos were written to the project file: load them.
    if (r.todos_added) {
      toast(`${r.todos_added} new todo${r.todos_added === 1 ? "" : "s"} from ${l.kind === "jira" ? "JIRA" : "Slack"}`);
      reloadProject().catch(() => {});
    } else if (r.dates_changed) {
      // Dates were taken from the JIRA issue.
      reloadProject().catch(() => {});
    }
    return r;
  }

  /** What a manual check of a monitored Slack link found. */
  function slackCheckToast(r) {
    const found = r.todos_found || 0;
    const added = r.todos_added || 0;
    if (r.slack?.reactions_error) {
      toast(`Slack: your reactions cannot be read: ${r.slack.reactions_error}`, "error");
    } else if (!found) {
      toast("Slack: no @-mentions of you or todo reactions found here");
    } else if (found > added) {
      const old = found - added;
      toast(
        `Slack: ${old} message${old === 1 ? " was" : "s were"} already turned into todos before. ` +
          "To get a new todo from a reaction, remove the reaction, refresh, then add it again.",
      );
    }
    // New todos: refreshLink already said so.
  }

  async function refreshLinkButton(l, li, button) {
    button?.classList.add("spinning");
    try {
      const result = await refreshLink(l);
      const data = result.jira || result.wiki || result.slack;
      if (data?.error) toast(`${{ jira: "JIRA", wiki: "Wiki", slack: "Slack" }[l.kind] || "Link"}: ${data.error}`, "error");
      else if (l.kind === "slack" && l.monitor) slackCheckToast(result);
    } catch (e) {
      toast(e.message, "error");
    } finally {
      button?.classList.remove("spinning");
      li?.show();
    }
  }

  /** Links whose content Medusa can fetch for an AI summary. */
  const canSummarize = (l) => isOnJira(l) || isOnWiki(l) || isSlackLink(l);

  // Summaries are written by background jobs on the server. While one runs,
  // the link's ✨ pulses; the jobs are checked every 2 s, and when one ends
  // the button and (unless its popup is open) a message tell the result.
  const summaryJobs = new Set(p.links.filter((l) => l.summarizing).map((l) => l.url));
  const summaryPopups = new Set(); // links with an open popup
  let summaryTimer = null;
  const linkTitle = (l) => l.title || l.jira?.summary || l.wiki?.title || hostOf(l.url);

  function markSummaryButtons(url) {
    const l = p.links.find((x) => x.url === url);
    for (const button of document.querySelectorAll(".ai-summary")) {
      if (button.dataset.url !== url) continue;
      button.classList.toggle("summarizing", summaryJobs.has(url));
      button.classList.toggle("has-summary", !!l?.has_summary);
      button.title = summaryJobs.has(url) ? "AI summary (being written…)" : l?.has_summary ? "AI summary" : "AI summary (creates one)";
    }
  }

  function watchSummaryJobs() {
    if (summaryTimer || !summaryJobs.size) return;
    summaryTimer = setInterval(async () => {
      if (location.hash !== projectHref(currentId)) {
        clearInterval(summaryTimer);
        summaryTimer = null;
        return;
      }
      let jobs;
      try {
        jobs = await api("GET", `/api/project/summary/jobs?id=${enc(currentId)}`);
      } catch {
        return; // e.g. restarting: try again
      }
      for (const url of [...summaryJobs]) {
        const job = jobs.find((j) => j.url === url);
        if (job && !job.done) continue;
        summaryJobs.delete(url);
        const l = p.links.find((x) => x.url === url);
        if (l) {
          l.summarizing = false;
          if (job && !job.error) l.has_summary = true;
        }
        markSummaryButtons(url);
        if (!summaryPopups.has(url)) {
          const name = l ? linkTitle(l) : url;
          if (job?.error) toast(`No summary of "${name}": ${job.error}`, "error");
          else toast(`The AI summary of "${name}" is ready`);
        }
      }
      if (!summaryJobs.size) {
        clearInterval(summaryTimer);
        summaryTimer = null;
      }
    }, 2000);
  }
  watchSummaryJobs();

  /**
   * The AI summary of a link, in a popup: the stored one, else a new one is
   * written in the background (the popup can be closed meanwhile; ✨ pulses
   * on the page). While it is written, the popup shows the steps, the
   * model's thinking and the answer so far. "Refresh" writes a new one.
   */
  async function openSummary(l) {
    const body = h("div", { class: "summary-body" });
    const meta = h("p", { class: "muted small summary-meta" });
    const refresh = h("button", { type: "button", class: "button", onclick: () => start(true) }, "↻ Refresh");
    const close = h("button", { type: "button", class: "button primary", onclick: () => dialog.close() }, "Close");
    const dialog = h(
      "dialog",
      { class: "dialog summary-dialog" },
      h(
        "div",
        { class: "form" },
        h("h2", {}, "AI summary"),
        h("p", { class: "summary-source" }, externalLink(l.url, linkTitle(l))),
        body,
        meta,
        h("div", { class: "actions end" }, readOnly ? null : refresh, close),
      ),
    );
    let poll = null;
    let watched = false; // a job ran while this popup was open
    let thinkingOpen = true; // the user may fold the thinking away
    const stopPolling = () => {
      clearInterval(poll);
      poll = null;
    };
    summaryPopups.add(l.url);
    dialog.addEventListener("close", () => {
      stopPolling();
      summaryPopups.delete(l.url);
      dialog.remove();
    });
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) dialog.close(); // backdrop
    });
    document.body.append(dialog);
    dialog.showModal();
    close.focus();

    const problem = (message, { toSettings = false, retry = false } = {}) => {
      meta.replaceChildren();
      body.replaceChildren(
        h(
          "div",
          { class: "notice warn" },
          message,
          toSettings ? h("div", {}, h("a", { href: "#/settings", onclick: () => dialog.close() }, "Set up the AI in Settings → AI")) : null,
          retry && !readOnly ? h("div", {}, h("button", { type: "button", class: "link-button inline", onclick: () => start(true) }, "Try again")) : null,
        ),
      );
    };

    function showSummary(summary, note) {
      refresh.disabled = false;
      body.replaceChildren(note ? h("p", { class: "notice warn small" }, note) : null, h("div", { class: "summary-text" }, renderMarkdown(summary.text)));
      meta.replaceChildren(
        `Written ${summary.created} by ${summary.model || "the AI"}. Stored in `,
        h("code", { class: "path-code" }, summary.path || `summaries/${summary.file}`),
        ".",
      );
    }

    /** A job at work: its step, the model's thinking and the answer so far. */
    function showJob(job) {
      refresh.disabled = true;
      meta.replaceChildren(`Started ${relativeTime(job.started_at)}. You can close this window; the summary is written in the background.`);
      const previous = body.querySelector(".summary-thinking");
      const atBottom = !previous || previous.scrollTop + previous.clientHeight >= previous.scrollHeight - 8;
      const thinking = job.thinking
        ? h(
            "details",
            {
              class: "summary-thinking-box",
              open: thinkingOpen,
              ontoggle: (e) => (thinkingOpen = e.currentTarget.open),
            },
            h("summary", {}, "Thinking"),
            h("pre", { class: "summary-thinking" }, job.thinking),
          )
        : null;
      body.replaceChildren(
        h("div", { class: "summary-progress" }, h("span", { class: "spinner", "aria-hidden": "true" }), h("strong", {}, `${job.step}…`)),
        thinking,
        job.answer ? h("div", { class: "summary-text partial" }, renderMarkdown(job.answer)) : null,
      );
      const pre = body.querySelector(".summary-thinking");
      if (pre && atBottom) pre.scrollTop = pre.scrollHeight;
    }

    /** Shows the current state; returns whether a job is still running. */
    async function update() {
      const state = await api("GET", `/api/project/summary?id=${enc(currentId)}&url=${enc(l.url)}`);
      const job = state.job;
      if (job && !job.done) {
        watched = true;
        showJob(job);
        return true;
      }
      if (job?.error && watched) {
        if (state.summary) showSummary(state.summary, `A new summary could not be written: ${job.error}`);
        else problem(`No summary: ${job.error}`, { retry: true });
      } else if (state.summary) {
        showSummary(state.summary);
      } else if (job?.error) {
        problem(`The last attempt failed: ${job.error}`, { retry: true });
      } else {
        return null; // nothing yet
      }
      l.has_summary = !!state.summary || l.has_summary;
      return false;
    }

    function startPolling() {
      stopPolling();
      poll = setInterval(async () => {
        try {
          if (!(await update())) stopPolling();
        } catch (e) {
          stopPolling();
          problem(e.message);
        }
      }, 700);
    }

    async function start(again) {
      if (!st.ai?.ready) return problem(st.ai?.problem ? `The AI is not working yet: ${st.ai.problem}.` : "No AI is set up yet.", { toSettings: true });
      if (readOnly) return problem("Archived projects are read-only: no new summaries.");
      try {
        const state = await api("POST", `/api/project/summary?id=${enc(currentId)}`, {
          url: l.url,
          kind: l.kind,
          title: l.title,
          refresh: again,
        });
        if (state.job && !state.job.done) {
          watched = true;
          summaryJobs.add(l.url);
          markSummaryButtons(l.url);
          watchSummaryJobs();
          showJob(state.job);
          startPolling();
        } else if (state.summary) {
          showSummary(state.summary);
        }
      } catch (e) {
        problem(`No summary: ${e.message}`, { toSettings: !st.ai?.ready });
      }
    }

    body.replaceChildren(h("div", { class: "summary-progress" }, h("span", { class: "spinner", "aria-hidden": "true" }), "Loading…"));
    try {
      const running = await update();
      if (running) startPolling();
      else if (running === null) await start(false);
    } catch (e) {
      problem(e.message);
    }
  }

  function linksField() {
    return editableList({
      key: "links",
      noun: "link",
      cls: "links",
      empty: "No links yet.",
      add: "+ Add link",
      // New Slack threads are monitored unless switched off.
      blank: () => ({ title: "", url: "", kind: "", authors: [], monitor: true, description: "", todos: [] }),
      groups: { of: (l) => l.kind || "other", label: (k) => LINK_KIND_LABELS[k] || k, order: LINK_KINDS },
      view: (l) => [
        h(
          "span",
          { class: "item-main" },
          linkTitleRow(l),
          h("span", { class: "item-sub" }, hostOf(l.url)),
          linkInfo(l),
          l.description ? h("div", { class: "link-description" }, renderMarkdown(l.description)) : null,
        ),
        todoList(l),
      ],
      actions: (l, row) => [
        canSummarize(l)
          ? h(
              "button",
              {
                type: "button",
                class: `icon-button edit ai-summary ${l.has_summary ? "has-summary" : ""} ${summaryJobs.has(l.url) ? "summarizing" : ""}`,
                "data-url": l.url,
                title: summaryJobs.has(l.url) ? "AI summary (being written…)" : l.has_summary ? "AI summary" : "AI summary (creates one)",
                "aria-label": "AI summary",
                onmousedown: (e) => e.preventDefault(),
                onclick: () => openSummary(l),
              },
              "✨",
            )
          : null,
        (l.kind === "jira" && jiraKey(l.url)) || l.kind === "wiki" || isSlackLink(l)
          ? h(
              "button",
              {
                type: "button",
                class: "icon-button edit refresh",
                title: { jira: "Refresh from JIRA", wiki: "Refresh from the wiki", slack: "Refresh from Slack (and check for new todos)" }[l.kind],
                "aria-label": "Refresh",
                onmousedown: (e) => e.preventDefault(),
                onclick: (e) => refreshLinkButton(l, row(), e.currentTarget),
              },
              "↻",
            )
          : null,
      ],
      editor: (d) => {
        const url = h("input", {
          type: "text",
          inputmode: "url",
          value: d.url,
          placeholder: st.jira?.base_url ? "https://… or a JIRA issue key, e.g. AUTH-123" : "https://…",
        });
        const urlValue = () => jiraKeyUrl(url.value, st.jira?.base_url) || url.value.trim();
        const title = h("input", { type: "text", value: d.title, placeholder: "Optional; JIRA and wiki links: fetched if empty" });
        const authors = h("input", {
          type: "text",
          value: (d.authors || []).join(", "),
          placeholder: "Optional, comma-separated; wiki/JIRA: fetched if empty",
        });
        const kind = h(
          "select",
          {},
          h("option", { value: "" }, "auto-detect"),
          LINK_KINDS.map((k) => h("option", { value: k, selected: d.kind === k }, LINK_KIND_LABELS[k] || k)),
        );
        const monitor = h("input", { type: "checkbox", checked: !!d.monitor });
        const monitorField = h(
          "label",
          { class: "checkbox monitor-field" },
          monitor,
          h("span", {}, " Monitor: @-mentions of you and your todo reactions in this conversation or thread become todos"),
        );
        const isSlack = () => kind.value === "slack" || (!kind.value && /(^|\.)slack\.com$/i.test(hostOf(urlValue())));
        const syncMonitor = () => monitorField.classList.toggle("hidden", !isSlack());
        url.addEventListener("input", syncMonitor);
        kind.addEventListener("change", syncMonitor);
        syncMonitor();
        const description = autosize(h("textarea", { rows: 5, class: "link-description-input", placeholder: `Optional, Markdown. ${hintKeys}+Enter saves.` }));
        description.value = d.description || "";
        return {
          fields: [
            field("URL", url),
            h("div", { class: "field-row" }, field("Title", title), field("Kind", kind)),
            field("Authors", authors),
            monitorField,
            field("Description", description),
          ],
          read: () => {
            const names = [...new Set(authors.value.split(",").map((a) => a.trim()).filter(Boolean))];
            const sameUrl = urlValue() === d.url;
            return {
              url: urlValue(),
              title: title.value.trim(),
              kind: kind.value,
              // Keep the array if unchanged, so the editor does not see a change.
              authors: names.join("\n") === (d.authors || []).join("\n") ? d.authors || [] : names,
              monitor: isSlack() && monitor.checked,
              description: description.value.trim(),
              todos: d.todos || [],
              jira: sameUrl ? d.jira : undefined,
              wiki: sameUrl ? d.wiki : undefined,
              slack: sameUrl ? d.slack : undefined,
            };
          },
        };
      },
      isEmpty: (v) => !v.url && !v.title,
      validate: (v) => (!v.url ? "A link needs a URL" : isSafeUrl(v.url) ? null : "Links must start with http(s):// or obsidian://"),
    });
  }

  /**
   * The todos of a link, ordered by creation date. Each todo is shown as a
   * row (checkbox, text, dates); clicking the row turns it into a small form.
   * `owner.todos` is read and replaced (a link object from `p.links`, or an
   * accessor for the project's own todos); every change saves.
   */
  function todoList(owner) {
    const wrap = h("div", { class: "todos" });
    // Todos handle their own clicks; they must not open the link's form.
    wrap.addEventListener("click", (e) => e.stopPropagation());
    let editing = null; // a todo, "new", or null
    let showOld = false; // show the todos hidden by isOldTodo()

    const change = (todos) => {
      owner.todos = todos;
      save();
    };

    function startEditing(what) {
      if (readOnly || editing) return;
      editing = what;
      openEditors++;
      render();
      focusTodoEditor(wrap);
    }

    function editor(t) {
      let closed = false;
      const close = () => {
        if (closed) return;
        closed = true;
        editing = null;
        openEditors--;
        render();
        settle();
      };
      return todoEditor(t, {
        save: (text, due) =>
          change(
            t
              ? owner.todos.map((x) => (x === t ? { ...x, text, due } : x))
              : [...owner.todos, { text, done: false, due, created: todayIso(), completed: "" }],
          ),
        remove: () => change(owner.todos.filter((x) => x !== t)),
        close,
      });
    }

    function row(t) {
      if (editing === t) return editor(t);
      const li = todoRow(t, {
        readOnly,
        handle: readOnly ? null : dragHandle("todo"),
        edit: () => startEditing(t),
        toggle: (done) => {
          change(owner.todos.map((x) => (x === t ? { ...x, done, completed: done ? todayIso() : "" } : x)));
          render();
        },
        remove: () => {
          change(owner.todos.filter((x) => x !== t));
          render();
        },
      });
      li.sortItem = t;
      return li;
    }

    function render() {
      // The one being edited stays visible.
      const old = owner.todos.filter((t) => isOldTodo(t) && t !== editing);
      const items = owner.todos.filter((t) => showOld || !old.includes(t)).map(row);
      if (editing === "new") items.push(editor(null));
      const list = h("ul", { class: "todo-list" }, items);
      if (!readOnly) {
        makeSortable(list, {
          moved: (item, target, after) => {
            const todos = owner.todos.filter((x) => x !== item);
            todos.splice(todos.indexOf(target) + (after ? 1 : 0), 0, item);
            change(todos);
          },
        });
      }
      const nodes = items.length ? [list] : [];
      const actions = [];
      if (!readOnly && editing !== "new") {
        actions.push(h("button", { type: "button", class: "link-button add-todo reveal-action", onclick: () => startEditing("new") }, "+ Add todo"));
      }
      if (old.length) {
        const mentions = old.filter((t) => !t.done).length;
        const done = old.length - mentions;
        const what = [done ? `${done} done` : "", mentions ? `${mentions} old mention${mentions === 1 ? "" : "s"}` : ""].filter(Boolean).join(", ");
        actions.push(
          h(
            "button",
            {
              type: "button",
              class: "link-button old-todos",
              title: "Done todos and Slack todos from old @-mentions are hidden after some days (Settings)",
              onclick: () => {
                showOld = !showOld;
                render();
              },
            },
            showOld ? `Hide older todos (${what})` : `Show older todos (${what})`,
          ),
        );
      }
      if (actions.length) nodes.push(h("div", { class: "todo-actions" }, actions));
      wrap.replaceChildren(...nodes);
    }

    render();
    return wrap;
  }

  /** The project's own todos (the `## Todos` section). */
  function projectTodosField() {
    const owner = {
      get todos() {
        return p.todos;
      },
      set todos(v) {
        p.todos = v;
      },
    };
    const list = todoList(owner);
    list.classList.add("project-todos");
    if (!p.todos.length) list.prepend(h("p", { class: "empty-row" }, "No todos yet."));
    return list;
  }


  /**
   * Suggestions from the people directory while typing a name or email.
   * ↑/↓ choose, Enter or a click takes a suggestion (fills name and email),
   * Esc closes the list. Returns the list element (placed below the name).
   */
  function peopleSuggestions(name, email, next) {
    // The people directory (~/.medusa/people.json), loaded fresh for each
    // editor: JIRA refreshes may have added people since the page was opened.
    const directory = api("GET", "/api/people").catch(() => []);
    return suggestionList([name, email], {
      find: async (input) => matchPeople(await directory, input.value),
      render: (m) => [
        h("span", { class: "avatar mini", "aria-hidden": "true" }, initials(m.name || m.email)),
        h("span", { class: "suggestion-name" }, m.name || m.email),
        m.name && m.email ? h("span", { class: "suggestion-email" }, m.email) : null,
        (m.sources || []).includes("jira") ? h("span", { class: "suggestion-source" }, "JIRA") : null,
      ],
      take: (person) => {
        name.value = person.name;
        email.value = person.email;
        next.focus();
      },
    });
  }

  /**
   * A list of people (avatar, name, email; optionally a role), edited in
   * place like every list: add, edit, remove, reorder. Name and email are
   * completed from the people directory. Used for the project's people and
   * for the participants of a meeting.
   * opts: items { get, set }, withRole, noun, cls, empty, add,
   *       badges(person) -> nodes (optional, e.g. "organizer"),
   *       committed(person), removed(person) (optional)
   */
  function personList(opts) {
    const { withRole = false } = opts;
    return editableList({
      items: opts.items,
      noun: opts.noun || "person",
      cls: `people ${opts.cls || ""}`,
      empty: opts.empty || "No people yet.",
      add: opts.add || "+ Add person",
      blank: () => (withRole ? { name: "", email: "", role: "" } : { name: "", email: "" }),
      view: (x) => [
        h("span", { class: "avatar", "aria-hidden": "true" }, initials(x.name || x.email)),
        h(
          "span",
          { class: "item-main" },
          h("span", { class: "item-title" }, x.name || x.email),
          x.email ? mailLink(x.email, x.email, "item-sub") : null,
        ),
        opts.badges ? opts.badges(x) : null,
        withRole && x.role ? h("span", { class: "badge role" }, x.role) : null,
      ],
      editor: (d) => {
        const name = h("input", { type: "text", value: d.name, placeholder: "Start typing a name or email", autocomplete: "off" });
        const email = h("input", { type: "email", value: d.email, placeholder: "name@example.com", autocomplete: "off" });
        if (!withRole) {
          const suggestions = peopleSuggestions(name, email, email);
          return {
            fields: [field("Name", name), suggestions, field("Email", email)],
            read: () => ({ name: name.value.trim(), email: email.value.trim() }),
          };
        }
        const roleOptions = [...new Set([...st.roles, ...(d.role ? [d.role] : [])])];
        const role = h(
          "select",
          {},
          h("option", { value: "" }, "—"),
          roleOptions.map((r) => h("option", { value: r, selected: d.role === r }, r)),
        );
        const suggestions = peopleSuggestions(name, email, role);
        return {
          fields: [field("Name", name), suggestions, h("div", { class: "field-row" }, field("Email", email), field("Role", role))],
          read: () => ({ name: name.value.trim(), email: email.value.trim(), role: role.value }),
        };
      },
      committed: opts.committed,
      removed: opts.removed,
      isEmpty: (v) => !v.name && !v.email,
      validate: () => null,
    });
  }

  function peopleField() {
    return personList({
      items: {
        get: () => p.people,
        set: (v) => {
          p.people = v;
        },
      },
      withRole: true,
      empty: "No people yet.",
      add: "+ Add person",
    });
  }

  // --- Meetings ----------------------------------------------------------------

  const myEmails = new Set((st.my_emails || []).map((e) => e.toLowerCase()));

  /** "Thu, Dec 17, 2026 · 14:00–15:00" */
  function meetingWhen(m) {
    const [y, mo, d] = m.date.split("-").map(Number);
    const day = y && mo && d ? new Date(y, mo - 1, d).toLocaleDateString(undefined, { weekday: "short", year: "numeric", month: "short", day: "numeric" }) : m.date;
    const otherDay = /^\d{4}-\d{2}-\d{2}/.test(m.end);
    let time = m.time || "all day";
    if (m.end && !otherDay) time += `–${m.end}`;
    if (otherDay) time += ` – ${formatDate(m.end.slice(0, 10))}${m.end.length > 10 ? ` ${m.end.slice(11)}` : ""}`;
    return `${day} · ${time}`;
  }

  const attachmentHref = (a) => a.url || `/api/project/meetings/attachment?id=${enc(currentId)}&name=${enc(a.name)}`;
  const samePerson = (a, b) => (a.email && b.email ? a.email.toLowerCase() === b.email.toLowerCase() : !!a.name && a.name === b.name);
  const isMe = (x) => !!x.email && myEmails.has(x.email.toLowerCase());

  /** "Thu, Dec 17, 2026 14:00" for `YYYY-MM-DD HH:MM`. */
  function formatWhen(when) {
    if (!when) return "";
    const [date, time] = when.split(" ");
    const [y, mo, d] = date.split("-").map(Number);
    const day = y && mo && d ? new Date(y, mo - 1, d).toLocaleDateString(undefined, { weekday: "short", year: "numeric", month: "short", day: "numeric" }) : date;
    return time ? `${day} ${time}` : day;
  }

  function meetingView(m) {
    const cancelled = m.status === "cancelled";
    return [
      h("span", { class: `date-dot ${cancelled ? "past" : dateTone(m.date)}`, "aria-hidden": "true" }),
      h(
        "span",
        { class: `item-main ${cancelled ? "cancelled" : ""}` },
        h(
          "span",
          { class: "item-title-row" },
          h("span", { class: "item-title meeting-title" }, m.title),
          cancelled ? h("span", { class: "badge cancelled" }, "cancelled") : null,
        ),
        h(
          "span",
          { class: "item-sub meeting-when" },
          meetingWhen(m),
          h("span", { class: "faint" }, ` · ${relativeDate(m.date)}`),
          m.location && m.location !== m.online ? ` · ${m.location}` : "",
        ),
        m.online ? h("div", { class: "link-info" }, externalLink(m.online, "Join online", "join-link")) : null,
        m.attachments.length
          ? h(
              "div",
              { class: "meeting-attachments" },
              m.attachments.map((a) =>
                h("a", { href: attachmentHref(a), target: "_blank", rel: "noopener noreferrer", class: "attachment", title: a.url || a.name }, `📎 ${a.name}`),
              ),
            )
          : null,
        m.description
          ? h(
              "details",
              { class: "meeting-description" },
              h("summary", {}, "Description"),
              h("div", { class: "link-description" }, renderMarkdown(m.description, { breaks: true })),
            )
          : null,
      ),
      participantsField(m),
      todoList(m),
    ];
  }

  /** The participants of a meeting: the same list as the project's people, without roles. */
  function participantsField(m) {
    const wrap = h("div", { class: "participants reveal-scope" });
    // The list handles its own clicks; they must not open the meeting's form.
    wrap.addEventListener("click", (e) => e.stopPropagation());
    wrap.addEventListener("keydown", (e) => e.stopPropagation());
    const [list, addButton] = personList({
      items: {
        get: () => m.participants,
        // The same objects: rows find their item by identity.
        set: (v) => {
          m.participants = v;
        },
      },
      noun: "participant",
      cls: "participant-list",
      empty: "No participants.",
      add: "+ Add participant",
      badges: (x) => [
        m.organizer && samePerson(x, m.organizer) ? h("span", { class: "badge role" }, "organizer") : null,
        isMe(x) ? h("span", { class: "badge role" }, "you") : null,
      ],
      committed: () => addParticipantsToPeople(m),
      removed: (x) => {
        if (m.organizer && samePerson(x, m.organizer)) m.organizer = null;
      },
    });
    wrap.append(h("div", { class: "participants-title" }, `Participants (${m.participants.length})`), list, addButton);
    return wrap;
  }

  /** Adds participants of a meeting that are not among the project's people (except you). */
  function addParticipantsToPeople(m) {
    const known = (x) => p.people.some((q) => samePerson(q, x) || (!!x.name && q.name === x.name && (!q.email || !x.email)));
    const fresh = m.participants.filter((x) => !isMe(x) && !known(x));
    if (fresh.length) p.people = [...p.people, ...fresh.map((x) => ({ name: x.name, email: x.email, role: "" }))];
  }

  function meetingEditor(d) {
    const title = h("input", { type: "text", value: d.title, placeholder: "e.g. Kickoff" });
    const date = h("input", { type: "date", value: d.date });
    const time = h("input", { type: "time", value: d.time || "" });
    const sameDayEnd = /^\d{2}:\d{2}$/.test(d.end || "");
    const end = h("input", { type: "time", value: sameDayEnd ? d.end : "" });
    const location = h("input", { type: "text", value: d.location || "", placeholder: "Optional" });
    const online = h("input", { type: "url", value: d.online || "", placeholder: "Optional, e.g. a Teams link" });
    const cancelled = h("input", { type: "checkbox", checked: d.status === "cancelled" });
    const description = autosize(h("textarea", { rows: 5, class: "link-description-input", placeholder: `Optional, Markdown. ${hintKeys}+Enter saves.` }));
    description.value = d.description || "";
    // Attachments: existing ones can be removed; links can be added.
    let attachments = [...(d.attachments || [])];
    const attachmentList = h("ul", { class: "attachment-edit" });
    const renderAttachments = () =>
      attachmentList.replaceChildren(
        ...attachments.map((a) =>
          h(
            "li",
            {},
            h("span", { class: "attachment-name", title: a.url || a.name }, `📎 ${a.name}`),
            h(
              "button",
              {
                type: "button",
                class: "icon-button remove",
                title: a.url ? "Remove link" : "Remove file (it is deleted when saved)",
                "aria-label": "Remove attachment",
                onclick: () => {
                  attachments = attachments.filter((x) => x !== a);
                  renderAttachments();
                },
              },
              "✕",
            ),
          ),
        ),
      );
    renderAttachments();
    const links = autosize(h("textarea", { rows: 1, placeholder: "Add links, one per line: Title https://…" }));
    return {
      fields: [
        field("Title", title),
        h("div", { class: "field-row" }, field("Date", date), field("Start", time), field("End", end)),
        h("div", { class: "field-row" }, field("Location", location), field("Online link", online)),
        h("label", { class: "checkbox meeting-cancelled" }, cancelled, h("span", {}, " Cancelled")),
        field("Description", description),
        h(
          "div",
          { class: "field" },
          h("span", {}, "Attachments"),
          attachmentList,
          links,
          h("small", { class: "muted" }, "Files: drop them on the meeting, or use 📎."),
        ),
      ],
      read: () => {
        const added = links.value
          .split("\n")
          .map((l) => l.trim())
          .filter(Boolean)
          .map((l) => {
            const m = l.match(/^(.*?)\s*(https?:\/\/\S+)$/);
            // Without a URL: rejected by validate().
            return m ? { name: m[1] || m[2], url: m[2] } : { name: l, url: l };
          });
        return {
          key: d.key || "",
          title: title.value.replace(/\s+/g, " ").trim(),
          date: date.value,
          time: time.value,
          // An end on another day (from Outlook) is kept unless a time is entered.
          end: end.value || (sameDayEnd ? "" : d.end || ""),
          location: location.value.trim(),
          online: online.value.trim(),
          status: cancelled.checked ? "cancelled" : "",
          organizer: d.organizer || null,
          participants: d.participants || [],
          description: description.value.trim(),
          attachments: [...attachments, ...added],
          todos: d.todos || [],
        };
      },
    };
  }

  function meetingsField() {
    return editableList({
      key: "meetings",
      noun: "meeting",
      cls: "meetings",
      sortable: false, // always newest first (sorted by the server)
      empty: "No meetings yet.",
      add: "+ Add meeting",
      blank: () => ({
        key: "",
        title: "",
        date: todayIso(),
        time: "",
        end: "",
        location: "",
        online: "",
        status: "",
        organizer: null,
        participants: [],
        description: "",
        attachments: [],
        todos: [],
      }),
      view: meetingView,
      actions: (m, row) =>
        m.key && !readOnly
          ? h(
              "button",
              {
                type: "button",
                class: "icon-button edit",
                title: "Attach files",
                "aria-label": "Attach files",
                onmousedown: (e) => e.preventDefault(),
                onclick: () => {
                  const picker = h("input", { type: "file", multiple: true });
                  picker.addEventListener("change", () => attachFiles(row().sortItem || m, [...picker.files]));
                  picker.click();
                },
              },
              "📎",
            )
          : null,
      editor: meetingEditor,
      committed: addParticipantsToPeople,
      confirmRemove: (m) => {
        const files = m.attachments.filter((a) => !a.url).length;
        const extra = files ? ` Its ${files} attached file${files === 1 ? " is" : "s are"} deleted as well.` : "";
        return confirmDialog(`Delete "${m.title}"?`, `The meeting of ${formatDate(m.date)} and its todos are deleted.${extra}`, {
          confirmLabel: "Delete meeting",
          danger: true,
        });
      },
      isEmpty: (v) => !v.title && !v.description && !v.participants.length && !v.todos.length,
      validate: (v) =>
        !v.title
          ? "A meeting needs a title"
          : !v.date
            ? "A meeting needs a date"
            : v.online && !/^https?:\/\//i.test(v.online)
              ? "The online link must start with https://"
              : v.attachments.some((a) => a.url && !/^https?:\/\//i.test(a.url))
                ? "Links must start with https://"
                : null,
    });
  }

  /**
   * A calendar entry dragged out of Outlook: only title, date, time and
   * location arrive (as text). The meeting is created from these; dropping
   * its .ics later fills in the rest (it is matched by title and date).
   */
  function addMeetingFromText(entry) {
    const title = entry.title || "Meeting";
    const existing = p.meetings.find((m) => m.date === entry.date && m.title.toLowerCase() === title.toLowerCase());
    if (existing) {
      return toast(`"${title}" (${formatDate(entry.date)}) is already in the project`);
    }
    p.meetings = [
      ...p.meetings,
      {
        key: "",
        title,
        date: entry.date,
        time: entry.time,
        end: entry.end,
        location: entry.location,
        online: "",
        status: "",
        organizer: null,
        participants: [],
        description: "",
        attachments: [],
        todos: [],
      },
    ];
    save();
    if (!openEditors) render();
    toast(
      `Added "${title}" (${formatDate(entry.date)}). Outlook hands the browser only title, time and location: for participants and description, drag the meeting to the desktop and drop that .ics file here.`,
    );
  }

  /**
   * Links dragged from another browser window or an editor: added to the
   * meeting they were dropped on (as attachments), else to the project's
   * links. Links that are there already are skipped.
   */
  function addDroppedLinks(links, target) {
    const row = target instanceof Element ? target.closest(".meetings > li.item") : null;
    const meeting = row?.sortItem;
    const have = new Set((meeting ? meeting.attachments || [] : p.links).map((x) => x.url));
    const added = links.filter((l) => !have.has(l.url));
    const where = meeting ? `"${meeting.title}"` : "the project";
    if (!added.length) {
      return toast(links.length === 1 ? `The link is already in ${where}` : `The links are already in ${where}`);
    }
    if (meeting) {
      // Changed in place: the meeting's row (maybe being edited) keeps it.
      meeting.attachments = [...(meeting.attachments || []), ...added.map((l) => ({ name: l.title || l.url, url: l.url }))];
    } else {
      // Titles of JIRA issues, wiki pages and Slack threads are fetched (empty
      // ones are filled in); other links keep the dropped page title.
      const fetched = (url) => {
        const kind = sameHost(url, st.jira?.base_url) ? "jira" : sameHost(url, st.wiki?.base_url) ? "wiki" : guessLinkKind(url);
        return !!st[kind]?.ready;
      };
      p.links = [
        ...p.links,
        ...added.map((l) => ({
          title: fetched(l.url) ? "" : l.title,
          url: l.url,
          kind: "",
          authors: [],
          monitor: /(^|\.)slack\.com$/i.test(hostOf(l.url)),
          description: "",
          todos: [],
        })),
      ];
    }
    save();
    if (!openEditors) render();
    else row?.show?.();
    const name = (l) => `"${l.title || hostOf(l.url)}"`;
    const skipped = links.length - added.length;
    toast(
      `Added ${added.length === 1 ? `link ${name(added[0])}` : `${added.length} links`} to ${where}` +
        (skipped ? ` (${skipped} ${skipped === 1 ? "was" : "were"} there already)` : ""),
    );
  }

  /** Attaches files to a saved meeting. */
  async function attachFiles(m, files) {
    if (readOnly || !files.length) return;
    if (!m.key) return toast("Save the meeting first", "error");
    let payload;
    try {
      payload = await Promise.all(files.map(async (f) => ({ name: f.name, data: await fileBase64(f) })));
    } catch (e) {
      return toast(e.message, "error");
    }
    inflight++;
    saveState.textContent = "Attaching…";
    saveState.className = "save-state busy";
    chain = chain.then(async () => {
      try {
        pending = await api("POST", `/api/project/meetings/attach?id=${enc(currentId)}&key=${enc(m.key)}`, { files: payload });
        saveState.textContent = "Saved";
        saveState.className = "save-state done";
        toast(`${files.length} file${files.length === 1 ? "" : "s"} attached to "${m.title}"`);
      } catch (e) {
        saveState.textContent = "";
        toast(e.message, "error");
      } finally {
        inflight--;
        settle();
      }
    });
  }

  const fileBase64 = (file) =>
    new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
      reader.onerror = () => reject(new Error(`${file.name} could not be read`));
      reader.readAsDataURL(file);
    });

  /** What dropping files did, as one message. */
  function importReport(results) {
    const label = (r) => (r.title ? `"${r.title}"${r.date ? ` (${formatDate(r.date)})` : ""}` : r.source);
    const text = {
      created: (r) => `Added ${label(r)}`,
      updated: (r) => `Updated ${label(r)}`,
      unchanged: (r) => `${label(r)} is up to date`,
      older: (r) => `${label(r)}: the saved meeting is newer, the dropped invitation was ignored`,
      error: (r) => r.message || `${r.source} could not be read`,
    };
    const lines = results.map((r) => (text[r.outcome] || ((x) => `${label(x)}: ${x.outcome}`))(r));
    const failed = results.some((r) => r.outcome === "error" || r.outcome === "older");
    toast(lines.join(" · ") || "Nothing found", failed ? "error" : "info");
  }

  /**
   * Dropped files: invitations (.ics, .eml) create or update meetings; other
   * files are attached to the meeting they were dropped on.
   */
  function dropFiles(files, target, data = []) {
    if (readOnly) return;
    if (!files.length) {
      const text = data.find((d) => d.type === "text/plain")?.value || "";
      const entry = parseOutlookText(text);
      if (entry) return addMeetingFromText(entry);
      const links = droppedLinks(data, st.jira?.base_url);
      return links.length ? addDroppedLinks(links, target) : unusableDrop(data);
    }
    const isInvite = (f) => /\.(ics|eml|vcs)$/i.test(f.name);
    const others = files.filter((f) => !isInvite(f));
    if (others.length) {
      const row = target instanceof Element ? target.closest(".meetings > li.item") : null;
      if (row?.sortItem?.key) attachFiles(row.sortItem, others);
      else toast("Drop files on a saved meeting to attach them; Outlook meetings are .ics or .eml files", "error");
    }
    importFiles(files.filter(isInvite));
  }

  /** Creates or updates meetings from dropped or chosen files. */
  async function importFiles(files) {
    if (readOnly || !files.length) return;
    let payload;
    try {
      payload = await Promise.all(files.map(async (f) => ({ name: f.name, data: await fileBase64(f) })));
    } catch (e) {
      return toast(e.message, "error");
    }
    // First a dry run: meetings that exist already may only get their new
    // date and time, or everything from the invitation. Ask if that differs.
    let update = "all";
    try {
      await chain;
      const preview = await api("POST", `/api/project/meetings?id=${enc(currentId)}`, { files: payload, dry_run: true });
      const asks = preview.results.filter((r) => r.ask);
      if (asks.length) {
        update = await choose({
          title: asks.length === 1 ? "Update the meeting?" : `Update ${asks.length} meetings?`,
          body: [
            h("p", {}, asks.length === 1 ? "This meeting is already in the project:" : "These meetings are already in the project:"),
            h(
              "ul",
              { class: "update-list" },
              asks.map((r) =>
                h(
                  "li",
                  {},
                  h("strong", {}, r.title || r.source),
                  h(
                    "span",
                    { class: "muted small" },
                    r.previous_when === r.when ? ` · ${formatWhen(r.when)}` : ` · ${formatWhen(r.previous_when)} → ${formatWhen(r.when)}`,
                  ),
                ),
              ),
            ),
            h(
              "p",
              { class: "muted small" },
              "Date and time only keeps your title, location, participants, description and attachments. All information replaces them with the invitation's. Todos are kept either way.",
            ),
          ],
          choices: [
            { label: "Date and time only", value: "schedule" },
            { label: "All information", value: "all", primary: true },
          ],
        });
        if (!update) return;
      }
    } catch (e) {
      return toast(e.message, "error");
    }
    inflight++;
    saveState.textContent = "Reading meetings…";
    saveState.className = "save-state busy";
    chain = chain.then(async () => {
      try {
        const r = await api("POST", `/api/project/meetings?id=${enc(currentId)}`, { files: payload, update });
        pending = r.project;
        saveState.textContent = "Saved";
        saveState.className = "save-state done";
        importReport(r.results);
      } catch (e) {
        saveState.textContent = "";
        toast(e.message, "error");
      } finally {
        inflight--;
        settle();
      }
    });
  }

  function meetingsPanel() {
    const picker = h("input", {
      type: "file",
      multiple: true,
      accept: ".ics,.eml,.vcs,text/calendar,message/rfc822",
      class: "hidden",
      onchange: () => {
        importFiles([...picker.files]);
        picker.value = "";
      },
    });
    return h(
      "section",
      { class: "panel reveal-scope meetings-panel" },
      h("h2", { class: "panel-title" }, "Meetings"),
      ...meetingsField(),
      readOnly
        ? null
        : [
            picker,
            h(
              "p",
              { class: "drop-hint small muted" },
              "Drop meetings from Outlook here (",
              h("code", {}, ".ics"),
              " files or invitation e-mails, ",
              h("code", {}, ".eml"),
              "); dropping a meeting again updates it. Other files dropped on a meeting are attached to it. ",
              h("button", { type: "button", class: "link-button inline", onclick: () => picker.click() }, "Import files…"),
            ),
          ],
    );
  }

  function datesField() {
    return editableList({
      key: "dates",
      noun: "date",
      sortable: false, // always chronological (sorted by the server)
      cls: "dates",
      empty: "No dates yet.",
      add: "+ Add date",
      blank: () => ({ label: "", date: "", jira: "" }),
      view: (d) => [
        h("span", { class: `date-dot ${dateTone(d.date)}`, "aria-hidden": "true" }),
        h(
          "span",
          { class: "item-main" },
          h("span", { class: "item-title" }, d.label),
          h("span", { class: "item-sub" }, relativeDate(d.date), d.jira ? h("span", { title: "Kept up to date from this JIRA issue (Settings → JIRA → Date fields)" }, ` · from ${d.jira}`) : null),
        ),
        h("span", { class: `date-value ${dateTone(d.date)}` }, formatDate(d.date)),
      ],
      editor: (d) => {
        const label = h("input", { type: "text", value: d.label, placeholder: "e.g. production" });
        const labels = wordSuggestions(label, st.date_labels || []);
        const date = h("input", { type: "date", value: d.date });
        return {
          fields: [
            h("div", { class: "field-row" }, field("What", label), field("Date", date)),
            labels,
            d.jira ? h("p", { class: "muted small" }, `The date is taken from ${d.jira} in JIRA and updated from there; the label is yours.`) : null,
          ],
          read: () => ({ label: label.value.trim(), date: date.value, jira: d.jira || "" }),
        };
      },
      isEmpty: (v) => !v.label && !v.date,
      validate: (v) => (!v.label ? "A date needs a label, e.g. production" : !v.date ? `Pick a date for ${v.label}` : null),
    });
  }

  // --- Layout ---------------------------------------------------------------

  function archiveButton() {
    return h(
      "button",
      {
        type: "button",
        class: "button",
        onclick: async () => {
          const action = p.archived ? "unarchive" : "archive";
          if (
            !p.archived &&
            !(await confirmDialog(`Archive "${p.title}"?`, "The project is moved to the archive folder and becomes read-only. You can unarchive it at any time.", {
              confirmLabel: "Archive",
            }))
          )
            return;
          try {
            await chain;
            const moved = await api("POST", `/api/project/${action}?id=${enc(currentId)}`, {});
            toast(p.archived ? "Project restored" : "Project archived");
            location.hash = projectHref(moved.id);
          } catch (e) {
            toast(e.message, "error");
          }
        },
      },
      p.archived ? "Unarchive" : "Archive",
    );
  }

  /**
   * Archived projects: delete. The folder goes to the system trash, or is
   * deleted permanently (chosen directly, or offered when the trash refuses
   * it, as for folders in OneDrive or iCloud Drive on macOS).
   */
  function deleteButton() {
    const folder = () => `${st.root}/${p.id}`;
    const remove = async (permanent) => {
      await chain;
      const r = await api("POST", `/api/project/delete?id=${enc(currentId)}${permanent ? "&permanent=true" : ""}`, {});
      toast(permanent ? `"${p.title}" was deleted` : `"${p.title}" was moved to the trash (${r.trashed_to})`);
      location.hash = "#/archive";
    };
    const permanentNote = h(
      "p",
      { class: "muted small" },
      "Deleting permanently cannot be undone in Medusa. Folders in OneDrive or iCloud Drive usually stay in their recycle bin for a while.",
    );
    return h(
      "button",
      {
        type: "button",
        class: "button danger",
        onclick: async () => {
          const how = await choose({
            title: `Delete "${p.title}"?`,
            body: [
              h("p", {}, "The project folder is deleted with everything in it (project.md, attachments and any other files):"),
              h("p", {}, h("code", { class: "path-code" }, folder())),
              h("p", { class: "muted small" }, "Moved to the trash, it can be restored from there."),
              permanentNote,
            ],
            choices: [
              { label: "Delete permanently", value: "permanent", danger: true },
              { label: "Move to trash", value: "trash", primary: true, danger: true },
            ],
          });
          if (!how) return;
          try {
            await remove(how === "permanent");
          } catch (e) {
            if (how === "permanent") return toast(e.message, "error");
            // The trash refused: offer to delete permanently.
            const again = await choose({
              title: "Could not move to the trash",
              body: [
                h("p", {}, "The system did not move the project folder to the trash:"),
                h("p", {}, h("code", { class: "path-code" }, e.message)),
                h("p", {}, "Delete it permanently instead?"),
                permanentNote,
              ],
              choices: [{ label: "Delete permanently", value: true, primary: true, danger: true }],
            });
            if (!again) return;
            try {
              await remove(true);
            } catch (err) {
              toast(err.message, "error");
            }
          }
        },
      },
      "Delete…",
    );
  }

  const panel = (title, ...body) => h("section", { class: "panel reveal-scope" }, h("h2", { class: "panel-title" }, title), ...body);

  function render() {
    const root = st.root;
    setView(
      p.archived ? "archive" : "projects",
      h(
        "div",
        { class: "project-page" },
        h(
          "header",
          { class: "panel project-header" },
          h(
            "div",
            { class: "breadcrumb" },
            h("a", { href: p.archived ? "#/archive" : "#/" }, p.archived ? "Archive" : "Projects"),
            h("span", { class: "sep" }, "/"),
            groupField(),
          ),
          titleField(),
          h(
            "div",
            { class: "header-row reveal-scope" },
            statusField(),
            p.archived ? h("span", { class: "badge archived" }, "archived") : null,
            tagsField(),
          ),
          h(
            "div",
            { class: "header-actions" },
            saveState,
            st.open_in_obsidian
              ? h(
                  "a",
                  {
                    class: "button",
                    href: `obsidian://open?path=${enc(`${root}/${p.id}/project.md`)}`,
                    title: "Open project.md in Obsidian (the root folder must be in an Obsidian vault)",
                  },
                  "Open in Obsidian",
                )
              : null,
            archiveButton(),
            p.archived ? deleteButton() : null,
          ),
          readOnly ? h("p", { class: "notice small" }, "Archived projects are read-only. Unarchive to make changes.") : null,
        ),
        h(
          "div",
          { class: "project-grid" },
          h(
            "div",
            { class: "column" },
            panel("Description", descriptionField()),
            panel("Todos", projectTodosField()),
            h("section", { class: "panel reveal-scope links-panel" }, h("h2", { class: "panel-title" }, "Links"), ...linksField()),
            meetingsPanel(),
          ),
          h("div", { class: "column" }, panel("Dates", ...datesField()), panel("People", ...peopleField())),
        ),
        h("p", { class: "muted path" }, `${root}/${p.id}/project.md`),
      ),
    );
    fetchUnfetchedLinks();
  }

  if (!readOnly) state.fileDrop = dropFiles;

  // Links that were never fetched (e.g. just added) are fetched right away,
  // once per page: JIRA links, and wiki links without title or authors.
  // Everything else is refreshed in the background by the server.
  const fetchAttempted = new Set();
  function fetchUnfetchedLinks() {
    if (readOnly) return;
    const todo = p.links.filter(
      (l) =>
        !fetchAttempted.has(l.url) &&
        ((st.jira?.ready && isOnJira(l) && !l.jira) ||
          (st.wiki?.ready && isOnWiki(l) && !l.wiki && (!l.title || !l.authors?.length)) ||
          (st.slack?.ready && isSlackLink(l) && !l.slack && (l.monitor || !l.title || !l.authors?.length))),
    );
    if (!todo.length) return;
    todo.forEach((l) => fetchAttempted.add(l.url));
    Promise.all(todo.map((l) => refreshLink(l).catch(() => {}))).then(() => {
      const samePage = location.hash === projectHref(currentId);
      if (samePage && todo.some((l) => p.links.includes(l)) && !openEditors && !inflight && !pending) render();
    });
  }

  render();

  // Todos that Medusa adds in the background (e.g. from Slack) show up
  // without reloading: check every minute while the page is open and idle.
  const todoSignature = (proj) =>
    [...(proj.todos || []), ...proj.links.flatMap((l) => l.todos || []), ...(proj.meetings || []).flatMap((m) => m.todos || [])]
      .map((t) => `${t.slack || ""}|${t.text}`)
      .join("\n") + `\n${(proj.meetings || []).map((m) => m.key).join("\n")}`;
  const live = setInterval(async () => {
    if (location.hash !== projectHref(currentId)) return clearInterval(live);
    if (openEditors || inflight || pending || document.hidden) return;
    try {
      const fresh = await api("GET", `/api/project?id=${enc(currentId)}`);
      if (openEditors || inflight || pending || location.hash !== projectHref(currentId)) return;
      if (todoSignature(fresh) !== todoSignature(p)) {
        pending = fresh;
        settle();
      }
    } catch {
      // Offline for a moment (e.g. during an update): try again later.
    }
  }, 60000);
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/** Settings → Updates: version check and "Update now" (runs the installer). */
function updatesPanel() {
  const info = h("div", { class: "update-info" });
  const actions = h("div", { class: "actions" });
  const render = () => {
    const u = state.status.update || {};
    info.replaceChildren(
      h("p", {}, "Installed: ", h("strong", {}, `Medusa ${state.status.version}`)),
      u.error ? h("p", { class: "notice warn small" }, `Last check failed: ${u.error}`) : null,
      u.latest
          ? h(
              "p",
              {},
              "Latest release: ",
              u.url ? externalLink(u.url, u.latest) : u.latest,
              u.available ? h("span", { class: "badge update" }, "update available") : h("span", { class: "muted" }, " — up to date"),
            )
          : u.error
            ? null
            : h("p", { class: "muted" }, "Not checked yet."),
      u.checked_at ? h("p", { class: "muted small" }, `Checked ${relativeTime(u.checked_at)}. Medusa checks twice a day.`) : null,
    );
    actions.replaceChildren(
      h("button", { type: "button", class: "button", onclick: checkNow }, "Check now"),
      u.available ? h("button", { type: "button", class: "button primary", onclick: updateNow }, `Update to ${u.latest}`) : null,
    );
  };
  async function checkNow(e) {
    e.currentTarget.disabled = true;
    try {
      state.status.update = await api("POST", "/api/update/check", {});
      showUpdateBadge();
      toast(state.status.update.available ? `Medusa ${state.status.update.latest} is available` : state.status.update.error || "Medusa is up to date");
    } catch (err) {
      toast(err.message, "error");
    }
    render();
  }
  async function updateNow() {
    const target = state.status.update.latest;
    if (
      !(await confirmDialog(`Update Medusa to ${target}?`, "The installer is downloaded again and Medusa restarts. Your settings and projects are kept.", {
        confirmLabel: "Update",
      }))
    )
      return;
    const from = state.status.version;
    try {
      await api("POST", "/api/update", {});
    } catch (err) {
      return toast(err.message, "error");
    }
    info.replaceChildren(h("p", { class: "notice" }, `Updating to ${target}… Medusa restarts; this page reloads when it is back.`));
    actions.replaceChildren();
    // Wait for the restarted server with the new version (up to 3 minutes).
    const started = Date.now();
    const poll = async () => {
      try {
        const s = await api("GET", "/api/status");
        if (s.version !== from) {
          toast(`Medusa ${s.version} is installed`);
          setTimeout(() => location.reload(), 800);
          return;
        }
      } catch {
        // Restarting: not reachable for a moment.
      }
      if (Date.now() - started < 180000) setTimeout(poll, 2000);
      else {
        info.replaceChildren(
          h("p", { class: "notice warn" }, "The update did not finish in time. Details are in ~/.medusa/logs/update.log; you can also run `medusa update` in a terminal."),
        );
        render();
      }
    };
    setTimeout(poll, 3000);
  }
  render();
  return h(
    "section",
    { class: "panel", id: "updates" },
    h("h2", { class: "panel-title" }, "Updates"),
    info,
    actions,
    h("p", { class: "muted small" }, "In a terminal: ", h("code", {}, "medusa update"), "."),
  );
}

async function viewSettings() {
  const config = await api("GET", "/api/settings");
  const st = state.status;

  const root = h("input", { type: "text", value: config.storage.root, placeholder: "~/Obsidian/Work/Projects", required: true });
  const ignore = autosize(h("textarea", { rows: 3 }));
  ignore.value = config.storage.ignore.join("\n");
  const archive = h("input", { type: "text", value: config.storage.archive_folder });
  const openInObsidian = h("input", { type: "checkbox", checked: config.storage.open_in_obsidian !== false });
  const roles = autosize(h("textarea", { rows: 3 }));
  roles.value = config.roles.available.join("\n");
  const dateLabels = autosize(h("textarea", { rows: 3 }));
  dateLabels.value = (config.dates?.labels || []).join("\n");
  const myEmails = autosize(h("textarea", { rows: 2, placeholder: "you@example.com" }));
  myEmails.value = (config.meetings?.my_emails || []).join("\n");
  const port = h("input", { type: "number", min: 1024, max: 65535, value: config.port });
  const autostart = h("input", { type: "checkbox", checked: config.autostart, disabled: !st.autostart_supported });
  const jiraUrl = h("input", { type: "url", value: config.jira.base_url, placeholder: "https://acme.atlassian.net" });
  const jiraEmail = h("input", { type: "email", value: config.jira.email, placeholder: "you@example.com (Jira Cloud only)" });
  const jiraToken = h("input", {
    type: "password",
    autocomplete: "off",
    placeholder: st.jira.token_stored ? "•••••••• stored — type to replace" : "API token or personal access token",
  });
  const jiraTokenEnv = h("input", { type: "text", value: config.jira.token_env, placeholder: "Optional, e.g. MEDUSA_JIRA_TOKEN" });
  // A named environment variable replaces the stored token entirely.
  const tokenField = h("label", {});
  const envNote = h("p", { class: "small muted env-note" });
  const syncTokenSource = () => {
    const variable = jiraTokenEnv.value.trim();
    tokenField.classList.toggle("hidden", !!variable);
    envNote.classList.toggle("hidden", !variable);
    envNote.replaceChildren(
      "The token is read from ",
      h("code", {}, variable),
      ": add ",
      h("code", {}, `${variable}=…`),
      " to ",
      h("code", {}, "~/.medusa/medusa.env"),
      " (no restart needed). Variables from your shell are only seen when Medusa was started from that shell.",
    );
  };
  jiraTokenEnv.addEventListener("input", syncTokenSource);
  const jiraMinutes = h("input", { type: "number", min: 5, value: config.jira.refresh_minutes });
  const jiraPeopleFields = autosize(h("textarea", { rows: 4, placeholder: "PdM Lead\nArchitect\nEngineering Lead\nPgM Lead" }));
  jiraPeopleFields.value = (config.jira.people_fields || []).join("\n");
  const jiraDateFields = autosize(h("textarea", { rows: 3, placeholder: "REL Release Date = production\nAUTH Due date" }));
  jiraDateFields.value = (config.jira.date_fields || []).map((r) => `${r.project} ${r.field}${r.label ? ` = ${r.label}` : ""}`).join("\n");
  /** "REL Release Date = production" → { project, field, label }. */
  const dateFieldRules = () =>
    lines(jiraDateFields).map((line) => {
      const [rule, ...label] = line.split("=");
      const [project, ...field] = rule.trim().split(/\s+/);
      return { project, field: field.join(" "), label: label.join("=").trim() };
    });
  const jiraStatusTodos = autosize(h("textarea", { rows: 2, placeholder: 'IMPL "Code Review" 5 true "Finish Code Review"' }));
  const quoted = (s) => (/^[^\s"]+$/.test(s) ? s : `"${s}"`);
  jiraStatusTodos.value = (config.jira.status_todos || [])
    .map((r) => `${r.project} ${quoted(r.status)} ${r.days} ${r.assigned_to_me} ${quoted(r.text)}`)
    .join("\n");
  /** 'IMPL "Code Review" 5 true "Finish Code Review"' → { project, status, days, assigned_to_me, text }. */
  const statusTodoRules = () =>
    lines(jiraStatusTodos).map((line, i) => {
      const words = [...line.matchAll(/"([^"]*)"|(\S+)/g)].map((m) => m[1] ?? m[2]);
      const [project, status, days, mine, ...text] = words;
      const bad = (why) => new Error(`Status todos, line ${i + 1}: ${why} (e.g. IMPL "Code Review" 5 true "Finish Code Review").`);
      if (!/^\d+$/.test(days || "")) throw bad("the days must be a number");
      const assigned = { true: true, yes: true, me: true, false: false, no: false, all: false }[(mine || "").toLowerCase()];
      if (assigned === undefined) throw bad("after the days: true (only issues assigned to you) or false");
      if (!text.length) throw bad("the todo's text is missing");
      return { project, status, days: Number(days), assigned_to_me: assigned, text: text.join(" ") };
    });

  const wikiUrl = h("input", { type: "url", value: config.wiki.base_url, placeholder: "https://acme.atlassian.net/wiki" });
  const wikiEmail = h("input", { type: "email", value: config.wiki.email, placeholder: "you@example.com (Confluence Cloud only)" });
  const wikiToken = h("input", {
    type: "password",
    autocomplete: "off",
    placeholder: st.wiki.token_stored ? "•••••••• stored — type to replace" : "Optional if the wiki is on the JIRA site",
  });
  const wikiTokenEnv = h("input", { type: "text", value: config.wiki.token_env, placeholder: "Optional, e.g. MEDUSA_WIKI_TOKEN" });
  const wikiTokenField = h("label", {});
  const syncWikiTokenSource = () => wikiTokenField.classList.toggle("hidden", !!wikiTokenEnv.value.trim());
  wikiTokenEnv.addEventListener("input", syncWikiTokenSource);

  const slackToken = h("input", { type: "password", autocomplete: "off", placeholder: "xoxp-… (user token)" });
  const slackTokenEnv = h("input", { type: "text", value: config.slack.token_env, placeholder: "Optional, e.g. MEDUSA_SLACK_ACME, MEDUSA_SLACK_OTHER" });
  const slackAddField = h("div", { class: "slack-add" });
  const syncSlackTokenSource = () => slackAddField.classList.toggle("hidden", !!slackTokenEnv.value.trim());
  slackTokenEnv.addEventListener("input", syncSlackTokenSource);
  // One token per workspace: the list shows which workspace each belongs to.
  const slackList = h("ul", { class: "slack-workspaces" }, h("li", { class: "muted small" }, "Checking tokens…"));
  async function loadSlackWorkspaces() {
    let list;
    try {
      list = await api("GET", "/api/slack/workspaces");
    } catch (err) {
      slackList.replaceChildren(h("li", { class: "notice warn small" }, err.message));
      return;
    }
    if (!list.length) {
      slackList.replaceChildren(h("li", { class: "muted small" }, "No Slack token yet."));
      return;
    }
    slackList.replaceChildren(
      ...list.map((w) => {
        const me = w.identity;
        const label = w.source.type === "env" ? `from ${w.source.name}` : `token ${w.source.name + 1}`;
        const missing = me?.missing_scopes || [];
        const optional = me?.missing_optional_scopes || [];
        return h(
          "li",
          { class: "slack-workspace" },
          h(
            "div",
            { class: "slack-workspace-main" },
            me
              ? h("span", {}, h("strong", {}, me.url ? hostOf(me.url) : me.team), ` — ${me.team}, as ${me.user || me.user_id}`)
              : h("span", { class: "link-error" }, `⚠ ${w.error}`),
            h("span", { class: "muted small" }, ` (${label})`),
            missing.length ? h("div", { class: "link-error small" }, `Missing scopes: ${missing.join(", ")}`) : null,
            optional.length ? h("div", { class: "muted small" }, `Optional scopes not granted: ${optional.join(", ")}`) : null,
            missing.length || optional.length
              ? h(
                  "div",
                  { class: "muted small" },
                  "Scopes must be User Token Scopes (not Bot Token Scopes). After adding them in the Slack app, reinstall the app to the workspace and add the new user token here; existing tokens keep their old scopes.",
                )
              : null,
            me
              ? h(
                  "details",
                  { class: "small muted" },
                  h("summary", {}, "Scopes this token has"),
                  me.scopes?.length
                    ? me.scopes.join(", ")
                    : "Slack did not report the scopes (the token may still work).",
                )
              : null,
          ),
          w.source.type === "stored"
            ? h("button", { type: "button", class: "link-button danger", onclick: () => removeSlackToken(w.source.name, me) }, "Remove")
            : null,
        );
      }),
    );
  }
  const slackMinutes = h("input", { type: "number", min: 15, value: config.slack.poll_minutes });

  // AI
  const ai = config.ai || {};
  const aiBackend = h(
    "select",
    {},
    [
      ["", "None"],
      ["openai", "OpenAI-compatible API (Ollama, MLX, LM Studio, OpenAI, GitHub Models)"],
      ["anthropic", "Claude API (Anthropic)"],
      ["command", "Local command (Claude Code, GitHub Copilot CLI, …)"],
    ].map(([v, label]) => h("option", { value: v, selected: (ai.backend || "") === v }, label)),
  );
  const aiUrl = h("input", { type: "url", value: ai.base_url || "", placeholder: "http://localhost:11434/v1" });
  const aiModel = h("input", { type: "text", value: ai.model || "", placeholder: "e.g. llama3.2" });
  const aiKey = h("input", {
    type: "password",
    autocomplete: "off",
    placeholder: st.ai?.key_stored ? "•••••••• stored — type to replace" : "Not needed for local models",
  });
  const aiKeyEnv = h("input", { type: "text", value: ai.api_key_env || "", placeholder: "Optional, e.g. MEDUSA_AI_KEY" });
  const aiCommand = h("input", { type: "text", value: ai.command || "", placeholder: "claude -p" });
  const aiTimeout = h("input", { type: "number", min: 10, value: ai.timeout_seconds || 300 });
  const AI_PRESETS = {
    ollama: { label: "Ollama (local)", backend: "openai", base_url: "http://localhost:11434/v1", model: "llama3.2" },
    mlx: { label: "MLX (mlx_lm.server, local)", backend: "openai", base_url: "http://localhost:8080/v1", model: "mlx-community/Llama-3.2-3B-Instruct-4bit" },
    lmstudio: { label: "LM Studio (local)", backend: "openai", base_url: "http://localhost:1234/v1", model: "" },
    openai: { label: "OpenAI", backend: "openai", base_url: "https://api.openai.com/v1", model: "" },
    github: { label: "GitHub Models (Copilot models; GitHub token)", backend: "openai", base_url: "https://models.github.ai/inference", model: "openai/gpt-4.1" },
    claude: { label: "Claude API", backend: "anthropic", base_url: "", model: "claude-sonnet-5-5" },
    claudeCode: { label: "Claude Code (claude CLI)", backend: "command", command: "claude -p" },
    copilotCli: { label: "GitHub Copilot CLI", backend: "command", command: 'copilot -p "$(cat)"' },
  };
  const aiPreset = h(
    "select",
    {
      onchange: () => {
        const preset = AI_PRESETS[aiPreset.value];
        aiPreset.value = "";
        if (!preset) return;
        aiBackend.value = preset.backend;
        if (preset.backend === "command") aiCommand.value = preset.command;
        else {
          aiUrl.value = preset.base_url;
          aiModel.value = preset.model;
        }
        syncAi();
      },
    },
    h("option", { value: "" }, "Fill in for…"),
    Object.entries(AI_PRESETS).map(([k, p]) => h("option", { value: k }, p.label)),
  );
  const aiApiFields = h("div", {});
  const aiCommandFields = h("div", {});
  const syncAi = () => {
    aiApiFields.classList.toggle("hidden", !["openai", "anthropic"].includes(aiBackend.value));
    aiCommandFields.classList.toggle("hidden", aiBackend.value !== "command");
    aiUrl.placeholder = aiBackend.value === "anthropic" ? "https://api.anthropic.com (default)" : "http://localhost:11434/v1";
  };
  aiBackend.addEventListener("change", syncAi);
  const aiSettings = () => ({
    backend: aiBackend.value,
    base_url: aiUrl.value.trim().replace(/\/+$/, ""),
    model: aiModel.value.trim(),
    api_key_env: aiKeyEnv.value.trim(),
    command: aiCommand.value.trim(),
    timeout_seconds: Math.max(10, Number(aiTimeout.value) || 300),
  });
  async function testAi(e) {
    const button = e.currentTarget;
    button.disabled = true;
    toast("Asking the AI…");
    try {
      const r = await api("POST", "/api/ai/test", { ...aiSettings(), api_key: aiKey.value.trim() });
      toast(`The AI answered: ${r.answer.slice(0, 200)} — save the settings to use it.`);
    } catch (err) {
      toast(err.message, "error");
    } finally {
      button.disabled = false;
    }
  }
  async function removeAiKey() {
    if (!(await confirmDialog("Remove the AI API key?", "The AI can no longer be used if it needs the key.", { confirmLabel: "Remove key", danger: true }))) return;
    try {
      await api("PUT", "/api/secrets/ai_api_key", { value: "" });
      toast("AI API key removed");
      route();
    } catch (err) {
      toast(err.message, "error");
    }
  }
  const slackReactions = h("input", { type: "text", value: (config.slack.todo_reactions || []).join(", "), placeholder: "eyes" });
  const hideMentions = h("input", { type: "number", min: 0, value: config.slack.hide_mentions_after_days ?? 14 });
  const hideDone = h("input", { type: "number", min: 0, value: config.todos?.hide_done_after_days ?? 14 });

  const lines = (el) => el.value.split("\n").map((s) => s.trim()).filter(Boolean);

  /** Saves the form; returns false on errors (already reported). */
  async function saveSettings({ quiet = false } = {}) {
    let statusTodos;
    try {
      statusTodos = statusTodoRules();
    } catch (err) {
      toast(err.message, "error");
      return false;
    }
    const next = structuredClone(config);
    next.storage.root = root.value;
    next.storage.ignore = lines(ignore);
    next.storage.archive_folder = archive.value;
    next.storage.open_in_obsidian = openInObsidian.checked;
    next.roles.available = lines(roles);
    next.dates = { ...(next.dates || {}), labels: lines(dateLabels) };
    next.meetings = { ...(next.meetings || {}), my_emails: lines(myEmails) };
    next.todos = { ...(next.todos || {}), hide_done_after_days: Math.max(0, Number(hideDone.value) || 0) };
    next.port = Number(port.value);
    next.autostart = autostart.checked;
    next.jira = {
      ...next.jira,
      base_url: jiraUrl.value.trim().replace(/\/+$/, ""),
      email: jiraEmail.value.trim(),
      token_env: jiraTokenEnv.value.trim(),
      refresh_minutes: Number(jiraMinutes.value) || 60,
      people_fields: lines(jiraPeopleFields),
      date_fields: dateFieldRules(),
      status_todos: statusTodos,
    };
    next.slack = {
      ...next.slack,
      token_env: slackTokenEnv.value.trim(),
      poll_minutes: Number(slackMinutes.value) || 240,
      todo_reactions: slackReactions.value.split(",").map((r) => r.trim().replace(/^:|:$/g, "")).filter(Boolean),
      hide_mentions_after_days: Math.max(0, Number(hideMentions.value) || 0),
    };
    next.ai = { ...(next.ai || {}), ...aiSettings() };
    next.wiki = {
      ...next.wiki,
      base_url: wikiUrl.value.trim().replace(/\/+$/, ""),
      email: wikiEmail.value.trim(),
      token_env: wikiTokenEnv.value.trim(),
    };
    try {
      if (aiKey.value.trim() && !aiKeyEnv.value.trim()) {
        await api("PUT", "/api/secrets/ai_api_key", { value: aiKey.value.trim() });
        aiKey.value = "";
      }
      if (wikiToken.value.trim() && !wikiTokenEnv.value.trim()) {
        await api("PUT", "/api/secrets/wiki_token", { value: wikiToken.value.trim() });
        wikiToken.value = "";
      }
      if (jiraToken.value.trim() && !jiraTokenEnv.value.trim()) {
        await api("PUT", "/api/secrets/jira_token", { value: jiraToken.value.trim() });
        jiraToken.value = "";
      }
      const result = await api("PUT", "/api/settings", next);
      Object.assign(config, result.config);
      await loadStatus();
      if (result.new_port) {
        toast(`Moving to port ${result.new_port}…`);
        setTimeout(() => (location.href = `http://localhost:${result.new_port}/#/settings`), 1200);
        return false;
      }
      if (!quiet) toast("Settings saved");
      return true;
    } catch (err) {
      toast(err.message, "error");
      return false;
    }
  }

  /** Tests the values in the form as they are (nothing is saved). */
  async function testJira(e) {
    const button = e.currentTarget;
    button.disabled = true;
    try {
      const me = await api("POST", "/api/jira/test", {
        base_url: jiraUrl.value.trim().replace(/\/+$/, ""),
        email: jiraEmail.value.trim(),
        token_env: jiraTokenEnv.value.trim(),
        token: jiraToken.value.trim(),
        people_fields: lines(jiraPeopleFields),
        date_fields: dateFieldRules().map((r) => r.field).filter(Boolean),
      });
      const named = (f) => (f.id.startsWith("customfield_") ? `${f.name} (${f.id})` : f.name);
      const found = me.people_fields.found.map(named);
      const foundDates = me.date_fields.found.map(named);
      const unknown = [...me.people_fields.unknown, ...me.date_fields.unknown];
      toast(
        [
          `Connected to JIRA as ${me.name || me.email || me.id}.`,
          found.length ? `People fields found: ${found.join(", ")}.` : "",
          foundDates.length ? `Date fields found: ${foundDates.join(", ")}.` : "",
          unknown.length ? `Not found in JIRA: ${unknown.join(", ")} (check the spelling).` : "",
          "Save the settings to use it.",
        ]
          .filter(Boolean)
          .join(" "),
        unknown.length ? "error" : "info",
      );
    } catch (err) {
      toast(err.message, "error");
    } finally {
      button.disabled = false;
    }
  }

  /** Tests the wiki values in the form as they are (nothing is saved). */
  async function testWiki(e) {
    const button = e.currentTarget;
    button.disabled = true;
    try {
      const me = await api("POST", "/api/wiki/test", {
        base_url: wikiUrl.value.trim().replace(/\/+$/, ""),
        email: wikiEmail.value.trim(),
        token_env: wikiTokenEnv.value.trim(),
        token: wikiToken.value.trim(),
      });
      toast(`Connected to the wiki as ${me.name || me.email || me.id}. Save the settings to use it.`);
    } catch (err) {
      toast(err.message, "error");
    } finally {
      button.disabled = false;
    }
  }

  /** Tests a token and stores it if it works. */
  async function addSlackToken(e) {
    const button = e.currentTarget;
    if (!slackToken.value.trim()) return toast("Paste a Slack user token (xoxp-…) first", "error");
    button.disabled = true;
    try {
      const me = await api("POST", "/api/slack/tokens", { token: slackToken.value.trim() });
      slackToken.value = "";
      toast(`Token added for ${me.url ? hostOf(me.url) : me.team} (as ${me.user || me.user_id})`);
      await loadStatus();
      loadSlackWorkspaces();
    } catch (err) {
      toast(err.message, "error");
    } finally {
      button.disabled = false;
    }
  }

  async function removeSlackToken(index, me) {
    const name = me?.url ? hostOf(me.url) : `token ${index + 1}`;
    if (!(await confirmDialog(`Remove the Slack token for ${name}?`, "Slack links of this workspace are no longer fetched or monitored until you add a token again.", { confirmLabel: "Remove token", danger: true })))
      return;
    try {
      await api("POST", "/api/slack/tokens/remove", { index });
      toast("Slack token removed");
      await loadStatus();
      loadSlackWorkspaces();
    } catch (err) {
      toast(err.message, "error");
    }
  }

  async function removeWikiToken() {
    if (!(await confirmDialog("Remove the wiki token?", "Wiki pages are no longer fetched until you add a token again (unless the wiki uses the JIRA credentials).", { confirmLabel: "Remove token", danger: true })))
      return;
    try {
      await api("PUT", "/api/secrets/wiki_token", { value: "" });
      toast("Wiki token removed");
      route();
    } catch (err) {
      toast(err.message, "error");
    }
  }

  async function removeJiraToken() {
    if (!(await confirmDialog("Remove the JIRA token?", "JIRA issues are no longer fetched until you add a token again.", { confirmLabel: "Remove token", danger: true })))
      return;
    try {
      await api("PUT", "/api/secrets/jira_token", { value: "" });
      toast("JIRA token removed");
      route();
    } catch (err) {
      toast(err.message, "error");
    }
  }

  const form = h(
    "form",
    {
      class: "form",
      onsubmit: async (e) => {
        e.preventDefault();
        if (!(await saveSettings())) return;
        if (!st.configured) location.hash = "#/";
        else route();
      },
    },
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "Storage"),
      h("label", {}, "Root folder", root, h("small", {}, "All projects live below this folder, e.g. your Obsidian vault or a subfolder of it.")),
      h("label", {}, "Ignored folders", ignore, h("small", {}, "One per line. Folder names or relative paths; * matches anything. Hidden folders are always skipped.")),
      h("label", {}, "Archive folder", archive, h("small", {}, "Archived projects are moved here (below the root folder).")),
      h(
        "label",
        { class: "checkbox" },
        openInObsidian,
        h("span", {}, " Show “Open in Obsidian” on project pages", h("small", {}, "Opens the project's project.md in Obsidian. The root folder must be inside an Obsidian vault.")),
      ),
    ),
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "Projects"),
      h("label", {}, "Roles", roles, h("small", {}, "One per line. Offered when adding people to a project.")),
      h("label", {}, "Date labels", dateLabels, h("small", {}, "One per line, e.g. testing, stage, production. Suggested when adding dates; any other label works too.")),
      h(
        "label",
        {},
        "Your email addresses",
        myEmails,
        h("small", {}, "One per line. When you drop a meeting on a project, its participants are added to the project's people — except you. Your JIRA and wiki emails count as well."),
      ),
      h(
        "label",
        {},
        "Hide done todos after (days)",
        hideDone,
        h("small", {}, "Done todos are hidden this many days after they were done (0: never). They stay in the file; “Show older todos” shows them."),
      ),
    ),
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "JIRA"),
      h("p", { class: "muted small" }, "Medusa shows status, assignee and more for JIRA links. The token is only sent to this JIRA server."),
      st.jira.problem ? h("p", { class: "notice warn small" }, `JIRA is not working yet: ${st.jira.problem}.`) : null,
      h("label", {}, "JIRA URL", jiraUrl, h("small", {}, "Links to other hosts are not fetched.")),
      h(
        "label",
        {},
        "Email",
        jiraEmail,
        h("small", {}, "Jira Cloud: your account email (used with an API token). Jira Server/Data Center: leave empty and use a personal access token."),
      ),
      (tokenField.replaceChildren(
        "Token",
        jiraToken,
        h(
          "small",
          {},
          st.jira.token_stored ? "A token is stored in ~/.medusa/secrets/jira_token. " : "Stored in ~/.medusa/secrets/jira_token (only readable by you). ",
          st.jira.token_stored ? h("button", { type: "button", class: "link-button danger inline", onclick: removeJiraToken }, "Remove token") : null,
        ),
      ),
      tokenField),
      h("label", {}, "Token from environment variable", jiraTokenEnv, h("small", {}, "Optional. If set, the token is read only from this variable.")),
      envNote,
      h("label", {}, "Refresh every (minutes)", jiraMinutes),
      h(
        "label",
        {},
        "People fields",
        jiraPeopleFields,
        h(
          "small",
          {},
          "One per line: JIRA fields that hold people, as named in JIRA (e.g. PdM Lead) or by id (e.g. customfield_10042). The assignee is always included. Test connection shows which fields were found.",
        ),
      ),
      h(
        "label",
        {},
        "Date fields",
        jiraDateFields,
        h(
          "small",
          {},
          "One per line: a JIRA project (its key, or * for all) and a date field, as named in JIRA (e.g. Release Date, Due date) or by id (e.g. customfield_10050); optionally = a label (default: the issue's summary). The field's value of linked issues of that JIRA project is added to the project's dates and kept up to date.",
        ),
      ),
      h(
        "label",
        {},
        "Status todos",
        jiraStatusTodos,
        h(
          "small",
          {},
          'One per line: a JIRA project (its key, or * for all), a status, days, true or false, and a todo, e.g. IMPL "Code Review" 5 true "Finish Code Review". When a linked issue of that JIRA project has been in the status for that many days (0: right away), and — with true — is assigned to you, the todo is added to its link, once each time the issue enters the status. Quote values with spaces.',
        ),
      ),
      h("div", { class: "actions" }, h("button", { type: "button", class: "button", onclick: testJira }, "Test connection")),
    ),
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "Wiki (Confluence)"),
      h("p", { class: "muted small" }, "For wiki links, Medusa fetches the page title and authors (only if the link has none yet)."),
      st.wiki.problem ? h("p", { class: "notice warn small" }, `The wiki is not working yet: ${st.wiki.problem}.`) : null,
      h("label", {}, "Wiki URL", wikiUrl, h("small", {}, "Confluence Cloud: your site with /wiki. Links to other hosts are not fetched.")),
      h("label", {}, "Email", wikiEmail, h("small", {}, "Confluence Cloud: your account email. Server/Data Center: leave empty and use a personal access token.")),
      (wikiTokenField.replaceChildren(
        "Token",
        wikiToken,
        h(
          "small",
          {},
          st.wiki.credentials === "jira"
            ? "No wiki token: the wiki is on the JIRA site, so the JIRA credentials are used. "
            : "Stored in ~/.medusa/secrets/wiki_token. If the wiki is on the same site as JIRA, this can stay empty. ",
          st.wiki.token_stored ? h("button", { type: "button", class: "link-button danger inline", onclick: removeWikiToken }, "Remove token") : null,
        ),
      ),
      wikiTokenField),
      h("label", {}, "Token from environment variable", wikiTokenEnv, h("small", {}, "Optional. If set, the token is read only from this variable (define it in ~/.medusa/medusa.env).")),
      h("div", { class: "actions" }, h("button", { type: "button", class: "button", onclick: testWiki }, "Test connection")),
    ),
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "Slack"),
      h("p", { class: "muted small" }, "Details of Slack errors (e.g. missing scopes or workspace access) are logged to ", h("code", {}, st.log_file || "~/.medusa/logs/medusa.log"), "."),
      h(
        "p",
        { class: "muted small" },
        "For links to Slack channels, DMs and threads, Medusa shows who is involved and the latest activity. Monitored links are checked regularly: messages that @-mention you, or that you react to with one of the reactions below, become todos.",
      ),
      st.slack.problem ? h("p", { class: "notice warn small" }, `Slack is not working yet: ${st.slack.problem}.`) : null,
      h("h3", {}, "Workspaces"),
      slackList,
      (slackAddField.replaceChildren(
        h(
          "label",
          {},
          "Add a token",
          h("div", { class: "inline-input" }, slackToken, h("button", { type: "button", class: "button", onclick: addSlackToken }, "Add")),
          h(
            "small",
            {},
            "One user token (xoxp-…) per workspace; a token of an Enterprise Grid organization covers its workspaces. Needed scopes: channels:history, groups:history, im:history, mpim:history, users:read, reactions:read; optional: users:read.email, channels:read, groups:read, im:read, mpim:read (emails, channel names, DM members). Bot tokens do not work. Stored in ~/.medusa/secrets/slack_tokens.",
          ),
        ),
      ),
      slackAddField),
      h(
        "label",
        {},
        "Tokens from environment variables",
        slackTokenEnv,
        h("small", {}, "Optional, comma-separated variable names (define them in ~/.medusa/medusa.env). If set, only these tokens are used."),
      ),
      h(
        "label",
        {},
        "Check monitored links every (minutes)",
        slackMinutes,
        h("small", {}, "Or check a link right away with its ↻ button."),
      ),
      h("label", {}, "Todo reactions", slackReactions, h("small", {}, "Comma-separated reaction names without colons, e.g. eyes. Messages you react to with one of these become todos.")),
      h(
        "label",
        {},
        "Hide mention todos after (days)",
        hideMentions,
        h("small", {}, "Todos from @-mentions are hidden when their message is older (0: never). Reaction todos are not hidden. Hidden todos stay in the file; “Show older todos” shows them. The first check of a newly monitored link also only makes todos of messages this recent (0: of all)."),
      ),
      h("div", { class: "actions" }, h("button", { type: "button", class: "button", onclick: loadSlackWorkspaces }, "Check tokens again")),
    ),
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "AI"),
      h(
        "p",
        { class: "muted small" },
        "Writes summaries of JIRA issues, wiki pages and Slack conversations (✨ on a link). Their content is sent to this AI; local models (Ollama, MLX, LM Studio) keep it on your machine.",
      ),
      st.ai?.problem ? h("p", { class: "notice warn small" }, `The AI is not working yet: ${st.ai.problem}.`) : null,
      h("label", {}, "Backend", h("div", { class: "field-row ai-backend" }, aiBackend, aiPreset)),
      (aiApiFields.replaceChildren(
        h("label", {}, "URL", aiUrl, h("small", {}, "The API's base URL (…/v1 for OpenAI-compatible servers).")),
        h("label", {}, "Model", aiModel, h("small", {}, "As the server names it, e.g. llama3.2 (Ollama: ollama list).")),
        h(
          "label",
          {},
          "API key",
          aiKey,
          h(
            "small",
            {},
            "Stored in ~/.medusa/secrets/ai_api_key. GitHub Models: a GitHub token with the models scope. ",
            st.ai?.key_stored ? h("button", { type: "button", class: "link-button danger inline", onclick: removeAiKey }, "Remove key") : null,
          ),
        ),
        h("label", {}, "API key variable", aiKeyEnv, h("small", {}, "Optional: read the key from this environment variable instead (e.g. set in ~/.medusa/medusa.env).")),
      ),
      aiApiFields),
      (aiCommandFields.replaceChildren(
        h(
          "label",
          {},
          "Command",
          aiCommand,
          h(
            "small",
            {},
            "Run with sh; it gets the prompt on stdin and writes the answer to stdout. Medusa runs as a service: if the program is not found, use its full path or set PATH in ~/.medusa/medusa.env.",
          ),
        ),
      ),
      aiCommandFields),
      h("label", {}, "Timeout (seconds)", aiTimeout, h("small", {}, "Local models can take a while for long conversations.")),
      h("div", { class: "actions" }, h("button", { type: "button", class: "button", onclick: testAi }, "Test")),
    ),
    h(
      "section",
      { class: "panel" },
      h("h2", { class: "panel-title" }, "Server"),
      h("label", {}, "Port", port),
      h(
        "label",
        { class: "checkbox" },
        autostart,
        h("span", {}, " Launch Medusa automatically on login", st.autostart_supported ? null : h("small", {}, "Not supported on this system.")),
      ),
    ),
    h("div", { class: "actions" }, h("button", { type: "submit", class: "button primary" }, "Save settings")),
  );

  syncTokenSource();
  syncWikiTokenSource();
  syncSlackTokenSource();
  syncAi();
  loadSlackWorkspaces();
  setView(
    "settings",
    h(
      "section",
      { class: "content page" },
      h("h1", { class: "page-title" }, st.configured ? "Settings" : "Welcome to Medusa"),
      st.configured
        ? null
        : h("div", { class: "notice" }, "Choose the folder where Medusa should keep your projects. They are stored as plain Markdown, so pointing it into your Obsidian vault works great."),
      form,
      updatesPanel(),
    ),
  );
}
