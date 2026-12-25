// The Vaultline dashboard: a client of `vaultline serve` (API v1).
// Every value from the server is rendered with textContent, never as
// HTML, and the token lives in this tab's sessionStorage only (ADR-014).
"use strict";

const API_MAJOR = 1;
const TOKEN_KEY = "vaultline-token";
const $ = (id) => document.getElementById(id);

let config = { base: null, writable: false };
let polling = null;

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined && text !== null) node.textContent = String(text);
  if (className) node.className = className;
  return node;
}

function row(cells) {
  const tr = document.createElement("tr");
  for (const cell of cells) {
    const td = document.createElement("td");
    if (cell instanceof Node) td.appendChild(cell);
    else td.textContent = cell === null || cell === undefined ? "" : String(cell);
    tr.appendChild(td);
  }
  return tr;
}

function fill(id, nodes) {
  $(id).replaceChildren(...nodes);
}

function banner(text) {
  const node = $("banner");
  node.textContent = text || "";
  node.hidden = !text;
}

async function api(method, path, body) {
  const headers = { Authorization: "Bearer " + (sessionStorage.getItem(TOKEN_KEY) || "") };
  const init = { method, headers, cache: "no-store", credentials: "omit" };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  const response = await fetch("/api/v1/" + path, init);
  const data = await response.json().catch(() => null);
  if (response.status === 401) {
    sessionStorage.removeItem(TOKEN_KEY);
    show(false);
    throw new Error("the token was refused");
  }
  return { status: response.status, data };
}

function failure(reply) {
  const message = reply.data && reply.data.error ? reply.data.error.message : "HTTP " + reply.status;
  return new Error(message);
}

function show(connected) {
  $("connect").hidden = connected;
  $("app").hidden = !connected;
}

function app() {
  return encodeURIComponent($("app-select").value);
}

async function checkVersion() {
  const response = await fetch("/api/v1/version", { cache: "no-store", credentials: "omit" });
  const data = await response.json();
  $("server-version").textContent = "vaultline " + data.vaultline + " · API v" + data.api;
  if (data.api !== API_MAJOR) {
    banner("This dashboard speaks API v" + API_MAJOR + "; the server speaks v" + data.api +
      ". Use a dashboard image of the same major version. Nothing can be done from here.");
    return false;
  }
  return true;
}

async function loadApps() {
  const reply = await api("GET", "apps");
  if (reply.status !== 200) throw failure(reply);
  const select = $("app-select");
  const current = select.value;
  select.replaceChildren(...reply.data.apps.map((a) => {
    const option = el("option", a.name);
    option.value = a.name;
    return option;
  }));
  if (current) select.value = current;
}

function when(record) {
  if (!record) return "never";
  return (record.at || "") + " (" + (record.outcome || "") + (record.level ? ", level " + record.level : "") + ")";
}

async function loadHealth() {
  const reply = await api("GET", "apps/" + app() + "/status");
  const doc = reply.data || {};
  const health = doc.health;
  if (!health) {
    $("health-state").textContent = "unknown: " + (doc.message || "status did not run");
    $("health-state").dataset.state = "unknown";
    fill("health-reasons", []);
    fill("policies", []);
    return;
  }
  $("health-state").textContent = health.state.toUpperCase() + (health.offline ? " (offline)" : "");
  $("health-state").dataset.state = health.state;
  fill("health-reasons", health.reasons.map((r) => el("li", r.state + ": " + r.message)));
  fill("policies", health.policies.map((p) => row([
    p.policy, p.state, when(p.last_backup), when(p.last_verified), p.missed_runs,
    p.recoverable + (p.recoverable_reason ? ": " + p.recoverable_reason : ""),
  ])));
}

async function loadHistory() {
  const reply = await api("GET", "apps/" + app() + "/history?limit=20");
  const ops = (reply.data && reply.data.operations) || [];
  fill("history", ops.map((o) => row([
    o.started_at, o.kind, o.policy, o.status, o.level_reached, o.message,
  ])));
}

async function loadSnapshots() {
  const reply = await api("GET", "apps/" + app() + "/snapshots");
  const snapshots = (reply.data && reply.data.snapshots) || [];
  fill("snapshots", snapshots.slice().reverse().map((s) => row([
    s.id, s.timestamp, s.policy,
    s.completeness_unknown ? "unknown" : (s.incomplete && s.incomplete.length ? "incomplete" : "yes"),
  ])));
}

async function loadConfig() {
  const reply = await api("GET", "apps/" + app() + "/config");
  if (reply.status !== 200) throw failure(reply);
  config = { base: reply.data.text, writable: reply.data.writable };
  $("config-path").textContent = reply.data.path;
  $("config-text").value = reply.data.text;
  $("config-text").readOnly = !config.writable;
  $("config-save").hidden = !config.writable;
  $("config-note").textContent = config.writable
    ? "Only retention, schedule and verification level and schedule can be changed here."
    : "Read-only: serve was started without --allow-config-write.";
  showValidation(reply.data.validation);
}

function showValidation(validation) {
  const items = [];
  if (validation.valid) items.push(el("li", "valid", "ok"));
  for (const e of validation.errors) items.push(el("li", (e.path ? e.path + ": " : "") + e.message, "error"));
  for (const w of validation.warnings) items.push(el("li", "warning: " + w, "warn"));
  fill("config-messages", items);
}

async function loadOperations() {
  const reply = await api("GET", "operations");
  const ops = (reply.data && reply.data.operations) || [];
  fill("operations", ops.map((o) => {
    let action = "";
    if (o.state === "running") {
      action = el("button", "Cancel");
      action.type = "button";
      action.addEventListener("click", () => cancel(o.id));
    }
    const message = o.error || (o.result && o.result.message) || "";
    return row([o.id + " (" + o.app + ")", o.kind, o.started_at, o.state, o.outcome, message, action]);
  }));
  const running = ops.some((o) => o.state !== "finished");
  if (running && !polling) polling = setInterval(() => refreshOperations(), 2000);
  if (!running && polling) {
    clearInterval(polling);
    polling = null;
    refresh();
  }
}

async function refreshOperations() {
  try {
    await loadOperations();
  } catch (e) {
    banner(e.message);
  }
}

async function start(body) {
  banner("");
  const reply = await api("POST", "apps/" + app() + "/operations", body);
  if (reply.status !== 202) throw failure(reply);
  await loadOperations();
}

async function cancel(id) {
  const reply = await api("POST", "operations/" + encodeURIComponent(id) + "/cancel");
  if (reply.status !== 202) banner(failure(reply).message);
  await loadOperations();
}

function restoreBody(kind) {
  const body = {
    kind,
    snapshot: $("restore-snapshot").value.trim(),
    target: $("restore-target").value.trim(),
    overwrite: $("restore-overwrite").value,
  };
  if (kind === "restore" && $("restore-yes").checked) body.yes = true;
  return body;
}

async function refresh() {
  banner("");
  try {
    await Promise.all([loadHealth(), loadHistory(), loadSnapshots(), loadConfig(), loadOperations()]);
  } catch (e) {
    banner(e.message);
  }
}

function guard(action) {
  return async () => {
    try {
      await action();
    } catch (e) {
      banner(e.message);
    }
  };
}

async function connect() {
  if (!(await checkVersion())) return;
  if (!sessionStorage.getItem(TOKEN_KEY)) {
    show(false);
    return;
  }
  try {
    await loadApps();
    show(true);
    await refresh();
  } catch (e) {
    banner(e.message);
  }
}

document.addEventListener("DOMContentLoaded", () => {
  $("connect-form").addEventListener("submit", (event) => {
    event.preventDefault();
    sessionStorage.setItem(TOKEN_KEY, $("token").value.trim());
    $("token").value = "";
    connect();
  });
  $("disconnect").addEventListener("click", () => {
    sessionStorage.removeItem(TOKEN_KEY);
    show(false);
  });
  $("refresh").addEventListener("click", refresh);
  $("app-select").addEventListener("change", refresh);
  $("run-backup").addEventListener("click", guard(() => start({ kind: "backup" })));
  $("run-verify").addEventListener("click", guard(() => start({ kind: "verify", snapshot: "latest" })));
  $("run-preview").addEventListener("click", guard(() => start(restoreBody("restore-preview"))));
  $("run-restore").addEventListener("click", guard(() => start(restoreBody("restore"))));
  $("config-validate").addEventListener("click", guard(async () => {
    const reply = await api("POST", "apps/" + app() + "/config/validate", { text: $("config-text").value });
    if (reply.status !== 200) throw failure(reply);
    showValidation(reply.data);
  }));
  $("config-save").addEventListener("click", guard(async () => {
    const reply = await api("PUT", "apps/" + app() + "/config", { base: config.base, text: $("config-text").value });
    if (reply.status === 422 && reply.data.validation) showValidation(reply.data.validation);
    if (reply.status !== 200) throw failure(reply);
    await loadConfig();
  }));
  connect().catch((e) => banner(e.message));
});
