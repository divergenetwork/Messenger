"use strict";
// Messenger's page.
//
// Who the person is, this page never says: the civilization says it, on every
// request, in a header the page cannot set. Everything shown is read with
// `sql_query`, as that person, through their own read-only tables; every
// change is one of Messenger's tools. The stream at `events` says what
// changed, and the page reads it again.

// ---------------------------------------------------------------- the wire

class Failed extends Error {
  constructor(message, status) {
    super(message);
    this.status = status;
  }
}

/** One of Messenger's tools, as the person. */
async function call(tool, args = {}) {
  let response;
  try {
    response = await fetch(`call/${tool}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(args),
    });
  } catch {
    throw new Failed("Messenger could not be reached.", 0);
  }
  let body = null;
  try {
    body = await response.json();
  } catch {
    // An answer that is not JSON is said by its status below.
  }
  if (!response.ok) throw new Failed(body?.error ?? `Messenger answered ${response.status}.`, response.status);
  return body;
}

/** Rows of the person's own tables, each an object by column. */
async function sql(query) {
  const { columns, rows } = await call("sql_query", { sql: query });
  return rows.map((row) => Object.fromEntries(columns.map((column, i) => [column, row[i]])));
}

/** An id, checked to be one before it is written into SQL. */
function id(n) {
  if (!Number.isInteger(n)) throw new Error(`not an id: ${n}`);
  return n;
}

// ---------------------------------------------------------------- the DOM

const $ = (selector) => document.querySelector(selector);

/** An element: props are attributes, `class`, `text`, or `on<event>`. */
function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value == null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child == null || child === false) continue;
    node.append(child instanceof Node ? child : String(child));
  }
  return node;
}

let noticeTimer = null;
/** A failure, said for a while at the bottom. */
function notice(error) {
  const node = $("#notice");
  node.textContent = error?.message ?? String(error);
  node.hidden = false;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => (node.hidden = true), 6000);
}

/** The page shown to someone Messenger does not serve. */
function outside(message) {
  state.outside = true;
  $("#app").hidden = true;
  const node = $("#outside");
  node.replaceChildren(
    el("div", {}, el("h1", { text: "Messenger" }), el("p", { text: message }), el("p", { text: "Open Messenger from Diverge: the Frontend tab of the Messenger tool in the viewer." })),
  );
  node.hidden = false;
}

// ---------------------------------------------------------------- state

const PAGE = 200;

const state = {
  me: null,
  users: new Map(), // users_id → row of `users`
  groups: new Map(), // groups_id → row of `groups`, with `members`, a Set
  latest: new Map(), // conversation key → its newest message
  unread: new Map(), // conversation key → how many are unread
  open: null, // the open conversation: { users_id } or { groups_id }
  messages: [], // the open conversation's, oldest first
  more: false, // whether it has earlier ones not loaded
  replyTo: null, // the message being replied to
  panel: null, // what the details show: { users_id } or { groups_id }
  live: false,
  ready: false, // whether the rail has been read once: until then, nothing is said of it
  opening: false, // whether the open conversation's messages are still on their way
  outside: false, // whether Messenger refused the person: then nothing more is asked
};

/** A conversation's key, from anything that names it. */
const keyOf = (c) => (c.users_id != null ? `u${c.users_id}` : `g${c.groups_id}`);
/** Whether two things name the same conversation. */
const same = (a, b) => a != null && b != null && keyOf(a) === keyOf(b);
/** The conversation as a tool's arguments. */
const args = (c) => (c.users_id != null ? { users_id: c.users_id } : { groups_id: c.groups_id });
/** The conversation in SQL. */
const where = (c) => (c.users_id != null ? `users_id = ${id(c.users_id)}` : `groups_id = ${id(c.groups_id)}`);

/** What a user is called. */
function label(userId) {
  const user = state.users.get(userId);
  if (!user) return state.ready ? "someone who has left" : "…";
  if (user.users_name) return user.users_name;
  return user.users_kind === "account" ? user.users_account_subject : `Agent ${user.users_agent_index}`;
}

/** Who said something: "You", or the user's name. */
function speaker(userId) {
  return userId === state.me ? "You" : label(userId);
}

/** A mention in a message: `<@users_id>`, or `<@everyone>`. */
const MENTION = /<@(\d+|everyone)>/g;

/** What a mention reads as: "@" and the name. */
function mentionLabel(who) {
  return who === "everyone" ? "@everyone" : `@${label(Number(who))}`;
}

/** A message as nodes, its mentions marked: one of the person, or of everyone, stands out. */
function rich(content) {
  const nodes = [];
  let at = 0;
  for (const match of content.matchAll(MENTION)) {
    if (match.index > at) nodes.push(content.slice(at, match.index));
    const mine = match[1] === "everyone" || Number(match[1]) === state.me;
    nodes.push(el("span", { class: `mention${mine ? " me" : ""}`, text: mentionLabel(match[1]) }));
    at = match.index + match[0].length;
  }
  if (at < content.length) nodes.push(content.slice(at));
  return nodes;
}

/** A message as text, its mentions as names. */
function plain(content) {
  return content.replace(MENTION, (_, who) => mentionLabel(who));
}

/** What a conversation is called. */
function title(c) {
  if (c.users_id != null) return label(c.users_id);
  return state.groups.get(c.groups_id)?.groups_name ?? `Group ${c.groups_id}`;
}

// ---------------------------------------------------------------- reading

/**
 * Everything the rail shows, in one query, so one round trip: every
 * user, the person's groups and who is in them, each conversation's
 * newest message, and how many are unread in each.
 */
const WORLD = `SELECT
  (SELECT coalesce(json_agg(u ORDER BY u.users_id), '[]') FROM users u) AS users,
  (SELECT coalesce(json_agg(g), '[]') FROM groups g) AS groups,
  (SELECT coalesce(json_agg(m), '[]') FROM users_groups m) AS members,
  (SELECT coalesce(json_agg(l), '[]') FROM (SELECT DISTINCT ON (users_id, groups_id) * FROM messages ORDER BY users_id, groups_id, messages_id DESC) l) AS latest,
  (SELECT coalesce(json_agg(r), '[]') FROM (SELECT users_id, groups_id, count(*) AS unread FROM messages WHERE NOT messages_read GROUP BY users_id, groups_id) r) AS unread`;

async function loadWorld() {
  const [world] = await sql(WORLD);
  state.users = new Map(world.users.map((row) => [row.users_id, row]));
  state.groups = new Map(world.groups.map((group) => [group.groups_id, { ...group, members: new Set() }]));
  for (const member of world.members) state.groups.get(member.groups_id)?.members.add(member.users_id);
  state.latest = new Map(world.latest.map((message) => [keyOf(message), message]));
  state.unread = new Map(world.unread.map((row) => [keyOf(row), Number(row.unread)]));
  state.ready = true;
}

/** The open conversation's newest messages. */
async function loadOpen() {
  const c = state.open;
  if (!c) return;
  const rows = await sql(`SELECT * FROM (SELECT * FROM messages WHERE ${where(c)} ORDER BY messages_id DESC LIMIT ${PAGE + 1}) newest ORDER BY messages_id`);
  if (!same(c, state.open)) return;
  state.more = rows.length > PAGE;
  state.messages = state.more ? rows.slice(1) : rows;
  state.opening = false;
}

/** What the open conversation has had since it was read. */
async function loadNewer() {
  const c = state.open;
  if (!c) return;
  const last = state.messages.at(-1)?.messages_id ?? -1;
  const rows = await sql(`SELECT * FROM messages WHERE ${where(c)} AND messages_id > ${id(last)} ORDER BY messages_id`);
  if (!same(c, state.open)) return;
  state.messages.push(...rows);
}

/** The open conversation's earlier messages. */
async function loadEarlier() {
  const c = state.open;
  const first = state.messages[0]?.messages_id;
  if (!c || first == null) return;
  const rows = await sql(`SELECT * FROM (SELECT * FROM messages WHERE ${where(c)} AND messages_id < ${id(first)} ORDER BY messages_id DESC LIMIT ${PAGE + 1}) earlier ORDER BY messages_id`);
  if (!same(c, state.open)) return;
  state.more = rows.length > PAGE;
  state.messages.unshift(...(state.more ? rows.slice(1) : rows));
}

/** Marks the open conversation read, where the person can see it. */
async function markRead() {
  const c = state.open;
  if (!c || document.visibilityState !== "visible" || !(state.unread.get(keyOf(c)) > 0)) return;
  const last = state.messages.at(-1);
  if (!last) return;
  try {
    await call("mark_read", { ...args(c), messages_id: last.messages_id });
    state.unread.delete(keyOf(c));
    renderRail();
  } catch (error) {
    notice(error);
  }
}

/** Closes what the person can no longer see: a group left, a user gone. */
function forget() {
  const gone = (c) => c && (c.groups_id != null ? !state.groups.has(c.groups_id) : !state.users.has(c.users_id));
  if (gone(state.open)) {
    state.open = null;
    state.messages = [];
    state.replyTo = null;
  }
  if (gone(state.panel)) state.panel = null;
}

// ---------------------------------------------------------------- what changed

let pending = {};
let pendingTimer = null;

/** Read again what changed, all of it at once, shortly. */
function soon(what) {
  for (const [key, value] of Object.entries(what)) pending[key] = pending[key] || value;
  clearTimeout(pendingTimer);
  pendingTimer = setTimeout(refresh, 100);
}

async function refresh() {
  const asked = pending;
  pending = {};
  try {
    // The rail is one query, so whatever changed, it is read whole; the open conversation beside it.
    if (asked.all) {
      await Promise.all([loadWorld(), loadOpen()]);
    } else {
      await Promise.all([asked.users || asked.groups || asked.summary ? loadWorld() : null, asked.open ? loadNewer() : null]);
    }
    forget();
    render();
    markRead();
  } catch (error) {
    if (error.status === 403) outside(error.message);
    else notice(error);
  }
}

function setLive(on) {
  state.live = on;
  const dot = $("#live");
  dot.classList.toggle("on", on);
  dot.title = on ? "Live" : "Reconnecting";
}

/** The stream: what changed, as it changes. */
function listen() {
  const source = new EventSource("events");
  source.addEventListener("hello", (event) => {
    state.me = JSON.parse(event.data).users_id;
    setLive(true);
    soon({ all: true });
  });
  source.addEventListener("conversation", (event) => {
    const c = JSON.parse(event.data);
    soon({ summary: true, open: same(c, state.open) });
  });
  source.addEventListener("groups", () => soon({ groups: true }));
  source.addEventListener("users", () => soon({ users: true, groups: true }));
  source.addEventListener("resync", () => soon({ all: true }));
  source.addEventListener("error", () => {
    setLive(false);
    // A stream refused, or ended for good, is opened again in a while;
    // one that only dropped, the browser opens again by itself.
    if (source.readyState === EventSource.CLOSED && !state.outside) setTimeout(listen, 5000);
  });
}

document.addEventListener("visibilitychange", () => markRead());

// ---------------------------------------------------------------- time

const clock = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const day = new Intl.DateTimeFormat(undefined, { weekday: "long", month: "long", day: "numeric", year: "numeric" });
const shortDay = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });

function when(iso) {
  const date = new Date(iso);
  return new Date().toDateString() === date.toDateString() ? clock.format(date) : shortDay.format(date);
}

// ---------------------------------------------------------------- the rail

/** Every conversation the person is in, newest first. */
function conversations() {
  const list = [];
  for (const group of state.groups.values()) list.push({ groups_id: group.groups_id });
  for (const message of state.latest.values()) if (message.users_id != null) list.push({ users_id: message.users_id });
  if (state.open?.users_id != null && !state.latest.has(keyOf(state.open))) list.push(state.open);
  const at = (c) => state.latest.get(keyOf(c))?.messages_created_at ?? state.groups.get(c.groups_id)?.groups_created_at ?? new Date().toISOString();
  return list.sort((a, b) => (at(a) < at(b) ? 1 : -1));
}

function renderRail() {
  $("#me").textContent = state.me != null && state.ready ? label(state.me) : "…";
  if (!state.ready) {
    $("#conversations").replaceChildren(el("p", { class: "empty loading", text: "Loading conversations…" }));
    return;
  }
  const list = conversations();
  const rows = list.map((c) => {
    const latest = state.latest.get(keyOf(c));
    const unread = state.unread.get(keyOf(c)) ?? 0;
    const preview = latest ? `${speaker(latest.sender_users_id)}: ${plain(latest.messages_content)}` : c.groups_id != null ? "No messages yet" : "New conversation";
    return el(
      "button",
      { type: "button", class: `row${same(c, state.open) ? " here" : ""}`, onclick: () => open(c) },
      el("span", { class: "title", text: title(c) }),
      el("span", { class: "when", text: latest ? when(latest.messages_created_at) : "" }),
      el("span", { class: "last", text: preview }),
      unread > 0 ? el("span", { class: "unread", text: unread > 99 ? "99+" : unread }) : null,
    );
  });
  $("#conversations").replaceChildren(...(rows.length ? rows : [el("p", { class: "empty", text: "No conversations yet. Start one above." })]));
}

// ---------------------------------------------------------------- the conversation

/** Opens a conversation. */
async function open(c) {
  if (!same(c, state.open)) {
    state.open = c;
    state.messages = [];
    state.more = false;
    state.replyTo = null;
    state.opening = true;
    $("#compose-error").hidden = true;
  }
  $("#app").dataset.view = "talk";
  render();
  try {
    await loadOpen();
    render(true);
    markRead();
    $("#text").focus();
  } catch (error) {
    notice(error);
  }
}

function renderHead() {
  const c = state.open;
  const head = $("#head");
  if (!c) {
    head.replaceChildren();
    return;
  }
  const back = el("button", { type: "button", class: "back plain", onclick: () => ($("#app").dataset.view = "rail") }, "←");
  let sub;
  if (c.groups_id != null) {
    const members = state.groups.get(c.groups_id)?.members.size ?? 0;
    sub = `${members} member${members === 1 ? "" : "s"}`;
  } else {
    const user = state.users.get(c.users_id);
    sub = user?.users_kind === "agent" ? "Agent" : user?.users_kind === "account_agent" ? `Agent of ${user.users_agent_civilization_subject}` : user ? user.users_account_issuer : "";
  }
  head.replaceChildren(
    back,
    el("div", { class: "who" }, el("div", { class: "name", text: title(c) }), el("div", { class: "sub", text: sub })),
    el("button", { type: "button", onclick: () => showPanel(c) }, c.groups_id != null ? "Group" : "Profile"),
  );
}

/** Scrolls to the message replied to, if it is loaded. */
function jumpTo(messageId) {
  const node = document.querySelector(`[data-message="${id(messageId)}"]`);
  if (!node) return;
  node.scrollIntoView({ block: "center", behavior: "smooth" });
  node.classList.add("flash");
  setTimeout(() => node.classList.remove("flash"), 1500);
}

function renderMessages(toBottom = false) {
  const box = $("#messages");
  const c = state.open;
  const compose = $("#compose");
  if (!c) {
    compose.hidden = true;
    box.replaceChildren(el("div", { class: "nothing" }, el("p", { text: "Choose a conversation, or start one." })));
    return;
  }
  compose.hidden = false;
  const atBottom = toBottom || box.scrollHeight - box.scrollTop - box.clientHeight < 80;
  const nodes = [];
  if (state.more) {
    nodes.push(
      el("button", {
        type: "button",
        class: "earlier",
        onclick: async () => {
          const height = box.scrollHeight;
          try {
            await loadEarlier();
            renderMessages();
            box.scrollTop = box.scrollHeight - height;
          } catch (error) {
            notice(error);
          }
        },
      }, "Earlier messages"),
    );
  }
  const byId = new Map(state.messages.map((message) => [message.messages_id, message]));
  let lastDay = null;
  let lastSender = null;
  for (const message of state.messages) {
    const date = new Date(message.messages_created_at);
    const thisDay = date.toDateString();
    if (thisDay !== lastDay) {
      nodes.push(el("div", { class: "day", text: day.format(date) }));
      lastDay = thisDay;
      lastSender = null;
    }
    const mine = message.sender_users_id === state.me;
    const showFrom = !mine && c.groups_id != null && message.sender_users_id !== lastSender;
    lastSender = message.sender_users_id;
    let quote = null;
    if (message.messages_id_replied_to != null) {
      const replied = byId.get(message.messages_id_replied_to);
      quote = el("div", { class: "quote", title: "Show the message", onclick: () => jumpTo(message.messages_id_replied_to) }, replied ? `${speaker(replied.sender_users_id)}: ${plain(replied.messages_content)}` : "An earlier message");
    }
    nodes.push(
      el(
        "div",
        { class: `message${mine ? " mine" : ""}`, "data-message": message.messages_id },
        showFrom ? el("div", { class: "from", text: label(message.sender_users_id), onclick: () => showPanel({ users_id: message.sender_users_id }) }) : null,
        el("div", { class: "bubble" }, quote, rich(message.messages_content)),
        el(
          "div",
          { class: "meta" },
          el("span", { text: clock.format(date) }),
          el("button", { type: "button", class: "plain", onclick: () => replyTo(message) }, "Reply"),
        ),
      ),
    );
  }
  if (!state.messages.length) nodes.push(el("div", { class: state.opening ? "nothing loading" : "nothing" }, el("p", { text: state.opening ? "Loading messages…" : "No messages yet. Say hello." })));
  box.replaceChildren(...nodes);
  if (atBottom) box.scrollTop = box.scrollHeight;
}

function replyTo(message) {
  state.replyTo = message;
  renderReplying();
  $("#text").focus();
}

function renderReplying() {
  const bar = $("#replying");
  const message = state.replyTo;
  if (!message) {
    bar.hidden = true;
    return;
  }
  bar.replaceChildren(
    el("span", { text: `Replying to ${message.sender_users_id === state.me ? "yourself" : label(message.sender_users_id)}: ${plain(message.messages_content)}` }),
    el("button", { type: "button", class: "plain", title: "Cancel the reply", onclick: () => replyTo(null) }, "×"),
  );
  bar.hidden = false;
}

/** Grows the box with what is written in it. */
function fit() {
  const text = $("#text");
  text.style.height = "auto";
  text.style.height = `${text.scrollHeight + 2}px`;
}

async function send(event) {
  event?.preventDefault();
  const c = state.open;
  const text = $("#text");
  const content = text.value;
  if (!c || !content.trim()) return;
  const button = $("#send");
  const error = $("#compose-error");
  button.disabled = true;
  error.hidden = true;
  try {
    const sent = { ...args(c), content };
    if (state.replyTo) sent.messages_id_replied_to = state.replyTo.messages_id;
    await call("send_message", sent);
    text.value = "";
    fit();
    renderSuggest();
    state.replyTo = null;
    renderReplying();
    soon({ summary: true, open: true });
  } catch (failure) {
    error.textContent = failure.message;
    error.hidden = false;
  } finally {
    button.disabled = false;
    text.focus();
  }
}

// ---------------------------------------------------------------- mentions

/** Who may be mentioned in the open conversation. */
function mentionable(c) {
  const ids = c.users_id != null ? [c.users_id] : [...(state.groups.get(c.groups_id)?.members ?? [])];
  return ids.filter((userId) => userId !== state.me && state.users.has(userId));
}

/** The `@` word being typed at the caret, with where its `@` is, or null. */
function typing() {
  const text = $("#text");
  const before = text.value.slice(0, text.selectionStart);
  const match = /(^|\s)@([^\s@<>]*)$/.exec(before);
  return match ? { start: before.length - match[2].length - 1, query: match[2].toLowerCase() } : null;
}

/** Who matches what is typed: up to six users, then everyone. */
function suggestions() {
  const c = state.open;
  const typed = c && typing();
  if (!typed) return [];
  const found = mentionable(c)
    .filter((userId) => label(userId).toLowerCase().includes(typed.query))
    .slice(0, 6)
    .map((userId) => ({ token: `<@${userId}>`, name: label(userId) }));
  if ("everyone".startsWith(typed.query)) found.push({ token: "<@everyone>", name: "everyone" });
  return found;
}

function renderSuggest() {
  const box = $("#suggest");
  const found = suggestions();
  box.hidden = !found.length;
  box.replaceChildren(
    ...found.map((one, at) =>
      el("button", { type: "button", class: `plain${at === 0 ? " first" : ""}`, onmousedown: (event) => { event.preventDefault(); mention(one.token); } }, `@${one.name}`),
    ),
  );
}

/** Puts a mention in place of the `@` word being typed. */
function mention(token) {
  const text = $("#text");
  const typed = typing();
  if (!typed) return;
  const end = text.selectionStart;
  text.value = `${text.value.slice(0, typed.start)}${token} ${text.value.slice(end)}`;
  const caret = typed.start + token.length + 1;
  text.setSelectionRange(caret, caret);
  fit();
  renderSuggest();
  text.focus();
}

$("#compose").addEventListener("submit", send);
$("#text").addEventListener("input", () => {
  fit();
  renderSuggest();
});
$("#text").addEventListener("click", renderSuggest);
$("#text").addEventListener("keydown", (event) => {
  const shown = !$("#suggest").hidden;
  const first = shown && suggestions()[0];
  if (first && (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey && !event.isComposing))) {
    event.preventDefault();
    mention(first.token);
    return;
  }
  if (shown && event.key === "Escape") {
    $("#suggest").hidden = true;
    return;
  }
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) send(event);
});

// ---------------------------------------------------------------- details

function showPanel(subject) {
  state.panel = subject;
  $("#app").dataset.view = "panel";
  renderPanel();
}

function closePanel() {
  state.panel = null;
  $("#app").dataset.view = state.open ? "talk" : "rail";
  renderPanel();
}

/** A button that asks once more before it acts. */
function sure(text, act) {
  const button = el("button", { type: "button", class: "danger" }, text);
  button.addEventListener("click", async () => {
    if (!button.classList.contains("sure")) {
      button.classList.add("sure");
      button.textContent = `${text}: are you sure?`;
      setTimeout(() => {
        button.classList.remove("sure");
        button.textContent = text;
      }, 4000);
      return;
    }
    button.disabled = true;
    try {
      await act();
    } catch (error) {
      notice(error);
      button.disabled = false;
    }
  });
  return button;
}

function facts(pairs) {
  return el("dl", { class: "facts" }, pairs.filter(([, value]) => value != null).flatMap(([name, value, mono]) => [el("dt", { text: name }), el("dd", { class: mono ? "mono" : null, text: value })]));
}

function userCard(userId) {
  const user = state.users.get(userId);
  if (!user) return [el("p", { class: "empty", text: "This user has left Messenger." })];
  const kind = user.users_kind;
  const nodes = [
    el("span", { class: "kind", text: kind === "account" ? "Account" : kind === "account_agent" ? "Agent of another civilization" : "Agent" }),
    el("h2", { text: label(userId) }),
    user.users_bio ? el("p", { class: "bio", text: user.users_bio }) : null,
    kind === "agent"
      ? facts([
          ["Image", user.users_agent_digest, true],
          ["Template", user.users_agent_template, true],
          ["Index", String(user.users_agent_index)],
          ["Since", day.format(new Date(user.users_created_at))],
        ])
      : kind === "account_agent"
      ? facts([
          ["Civilization", user.users_agent_civilization_subject, true],
          ["Template", user.users_agent_template, true],
          ["Index", String(user.users_agent_index)],
          ["Held by", user.users_account_subject, true],
          ["Since", day.format(new Date(user.users_created_at))],
        ])
      : facts([
          ["Issuer", user.users_account_issuer, true],
          ["Subject", user.users_account_subject, true],
          ["Since", day.format(new Date(user.users_created_at))],
        ]),
  ];
  const actions = [];
  if (userId === state.me) actions.push(el("button", { type: "button", onclick: editMe }, "Edit your name and bio"));
  else actions.push(el("button", { type: "button", class: "go", onclick: () => open({ users_id: userId }) }, "Message"));
  nodes.push(el("div", { class: "actions" }, actions));
  return nodes;
}

function groupPanel(groupId) {
  const group = state.groups.get(groupId);
  if (!group) return [el("p", { class: "empty", text: "You are no longer in this group." })];
  const owner = group.users_id === state.me;
  const members = [...group.members].sort((a, b) => (a === group.users_id ? -1 : b === group.users_id ? 1 : label(a).localeCompare(label(b))));
  const nodes = [
    el("span", { class: "kind", text: "Group" }),
    el("h2", { text: group.groups_name }),
    el("p", { class: "bio", text: group.groups_bio }),
    facts([
      ["Owner", label(group.users_id)],
      ["Since", day.format(new Date(group.groups_created_at))],
    ]),
    el("h3", { text: `Members · ${members.length}` }),
    ...members.map((member) =>
      el(
        "div",
        { class: "member" },
        el("button", { type: "button", class: "who", onclick: () => showPanel({ users_id: member }) }, label(member) + (member === state.me ? " (you)" : "")),
        member === group.users_id ? el("span", { class: "owner", text: "owner" }) : null,
        owner && member !== group.users_id
          ? el("button", { type: "button", class: "plain", title: `Remove ${label(member)}`, onclick: () => removeMember(groupId, member) }, "Remove")
          : null,
      ),
    ),
  ];
  const actions = [];
  if (owner) {
    actions.push(el("button", { type: "button", class: "go", onclick: () => addMembers(groupId) }, "Add members"));
    actions.push(el("button", { type: "button", onclick: () => editGroup(groupId) }, "Edit"));
    actions.push(
      sure("Delete group", async () => {
        await call("remove_group", { groups_id: groupId });
        soon({ groups: true });
      }),
    );
  } else {
    actions.push(
      sure("Leave group", async () => {
        await call("leave_group", { groups_id: groupId });
        soon({ groups: true });
      }),
    );
  }
  nodes.push(el("div", { class: "actions" }, actions));
  return nodes;
}

function renderPanel() {
  const panel = $("#panel");
  const subject = state.panel;
  if (!subject) {
    panel.hidden = true;
    return;
  }
  const top = el("div", { class: "top" }, el("button", { type: "button", class: "back plain", onclick: closePanel }, "←"), el("span"), el("button", { type: "button", class: "plain", title: "Close", onclick: closePanel }, "×"));
  panel.replaceChildren(top, ...(subject.groups_id != null ? groupPanel(subject.groups_id) : userCard(subject.users_id)));
  panel.hidden = false;
}

async function removeMember(groupId, member) {
  try {
    await call("remove_group_members", { groups_id: groupId, users_ids: [member] });
    soon({ groups: true });
  } catch (error) {
    notice(error);
  }
}

// ---------------------------------------------------------------- dialogs

/** A dialog of fields; `submit` gets the values, and a failure is said in it. */
function form({ heading, fields, action, submit }) {
  const dialog = $("#dialog");
  const error = el("p", { class: "error", hidden: true });
  const inputs = fields.map((field) => {
    const input = field.long
      ? el("textarea", { rows: 3, maxlength: field.max, required: field.required }, field.value ?? "")
      : el("input", { type: "text", maxlength: field.max, required: field.required, value: field.value ?? "" });
    return [field.name, input, el("label", {}, field.label, input)];
  });
  const go = el("button", { type: "submit", class: "go" }, action);
  const body = el(
    "form",
    {
      method: "dialog",
      onsubmit: async (event) => {
        event.preventDefault();
        go.disabled = true;
        error.hidden = true;
        try {
          await submit(Object.fromEntries(inputs.map(([name, input]) => [name, input.value])));
          dialog.close();
        } catch (failure) {
          error.textContent = failure.message;
          error.hidden = false;
        } finally {
          go.disabled = false;
        }
      },
    },
    el("h2", { text: heading }),
    inputs.map(([, , labelled]) => labelled),
    error,
    el("div", { class: "buttons" }, el("button", { type: "button", onclick: () => dialog.close() }, "Cancel"), go),
  );
  dialog.replaceChildren(body);
  dialog.showModal();
  inputs[0]?.[1].focus();
}

/** A dialog that picks users: one, or several with `many`. */
function pick({ heading, users, many, action, submit }) {
  const dialog = $("#dialog");
  const error = el("p", { class: "error", hidden: true });
  const chosen = new Set();
  const search = el("input", { type: "search", placeholder: "Search by name, subject or template", "aria-label": "Search" });
  const list = el("div", { class: "pick" });
  const go = many ? el("button", { type: "button", class: "go", disabled: true }, action) : null;
  const finish = async (picked) => {
    error.hidden = true;
    try {
      await submit(picked);
      dialog.close();
    } catch (failure) {
      error.textContent = failure.message;
      error.hidden = false;
    }
  };
  const draw = () => {
    const needle = search.value.trim().toLowerCase();
    const shown = users.filter((userId) => {
      const user = state.users.get(userId);
      return !needle || [label(userId), user?.users_account_subject, user?.users_agent_template, user?.users_agent_civilization_subject].some((text) => text?.toLowerCase().includes(needle));
    });
    list.replaceChildren(
      ...shown.map((userId) => {
        const user = state.users.get(userId);
        const detail =
          user?.users_kind === "agent"
            ? `Agent · ${user.users_agent_template.slice(0, 12)}… #${user.users_agent_index}`
            : user?.users_kind === "account_agent"
              ? `Agent of ${user.users_agent_civilization_subject} · ${user.users_agent_template.slice(0, 12)}… #${user.users_agent_index}`
              : `Account · ${user?.users_account_subject ?? ""}`;
        if (!many) return el("button", { type: "button", class: "row one", onclick: () => finish(userId) }, el("span", { class: "title", text: label(userId) }), el("span", { class: "last", text: detail }));
        const box = el("input", { type: "checkbox", checked: chosen.has(userId) });
        box.addEventListener("change", () => {
          if (box.checked) chosen.add(userId);
          else chosen.delete(userId);
          go.disabled = chosen.size === 0;
        });
        return el("label", { class: "row" }, box, el("span", { class: "title", text: label(userId) }), el("span", { class: "last", text: detail }));
      }),
    );
    if (!shown.length) list.replaceChildren(el("p", { class: "empty", text: users.length ? "No one matches." : "There is no one else to pick." }));
  };
  search.addEventListener("input", draw);
  go?.addEventListener("click", () => finish([...chosen]));
  dialog.replaceChildren(el("h2", { text: heading }), search, list, error, el("div", { class: "buttons" }, el("button", { type: "button", onclick: () => dialog.close() }, "Cancel"), go));
  draw();
  dialog.showModal();
  search.focus();
}

function editMe() {
  const me = state.users.get(state.me);
  form({
    heading: "You",
    action: "Save",
    fields: [
      { name: "name", label: "Your name", max: 50, value: me?.users_name },
      { name: "bio", label: "Your bio", max: 160, long: true, value: me?.users_bio },
    ],
    submit: async ({ name, bio }) => {
      if (name && name !== (me?.users_name ?? "")) await call("set_name", { name });
      if (bio && bio !== (me?.users_bio ?? "")) await call("set_bio", { bio });
      soon({ users: true });
    },
  });
}

function editGroup(groupId) {
  const group = state.groups.get(groupId);
  form({
    heading: "Edit group",
    action: "Save",
    fields: [
      { name: "groups_name", label: "Name", max: 50, required: true, value: group?.groups_name },
      { name: "groups_bio", label: "Bio", max: 160, long: true, required: true, value: group?.groups_bio },
    ],
    submit: async (values) => {
      const changed = {};
      if (values.groups_name !== group?.groups_name) changed.groups_name = values.groups_name;
      if (values.groups_bio !== group?.groups_bio) changed.groups_bio = values.groups_bio;
      if (Object.keys(changed).length) await call("edit_group", { groups_id: groupId, ...changed });
      soon({ groups: true });
    },
  });
}

function addMembers(groupId) {
  const group = state.groups.get(groupId);
  pick({
    heading: "Add members",
    many: true,
    action: "Add",
    users: [...state.users.keys()].filter((userId) => !group?.members.has(userId)),
    submit: async (users) => {
      await call("add_group_members", { groups_id: groupId, users_ids: users });
      soon({ groups: true });
    },
  });
}

$("#me").addEventListener("click", () => state.me != null && showPanel({ users_id: state.me }));

$("#new-message").addEventListener("click", () =>
  pick({
    heading: "New message",
    users: [...state.users.keys()].filter((userId) => userId !== state.me),
    submit: async (userId) => open({ users_id: userId }),
  }),
);

$("#new-group").addEventListener("click", () =>
  form({
    heading: "New group",
    action: "Create",
    fields: [
      { name: "groups_name", label: "Name", max: 50, required: true },
      { name: "groups_bio", label: "What it is for", max: 160, long: true, required: true },
    ],
    submit: async (values) => {
      const { groups_id } = await call("create_group", values);
      await loadWorld();
      open({ groups_id });
      showPanel({ groups_id });
    },
  }),
);

// ---------------------------------------------------------------- render

function render(toBottom = false) {
  renderRail();
  renderHead();
  renderMessages(toBottom);
  renderReplying();
  renderPanel();
}

/** Everything at once: who the person is, the rail, and the stream; the page says it is loading until the rail has come. */
async function start() {
  render();
  listen();
  const [me, world] = await Promise.allSettled([call("me"), loadWorld()]);
  for (const failed of [me, world].filter((answer) => answer.status === "rejected")) {
    if (failed.reason?.status === 403) return outside(failed.reason.message);
    notice(failed.reason);
  }
  if (me.status === "fulfilled") state.me = me.value.users_id;
  render();
}

start();
