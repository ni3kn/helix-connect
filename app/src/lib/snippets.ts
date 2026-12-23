// Snippets without Svelte: the template rules (the same as helix_scripts::template, tested
// against the same fixture), which dialect runs where, the status of a run's targets, the
// capped output, and the run dialog's checklist.

import { buildTree, k8sScope, parseK8sKey, type TreeItem } from "./tree";
import type { ApiError, Container, HostRef, K8sScope, Node, Pod, RunTarget, ScriptDialect, TargetEvent } from "./types";

// ---- Templates ----

/** A variable of a body: its name and the default of its first occurrence that has one. */
export interface Variable {
  name: string;
  default: string | null;
}

interface Occurrence {
  start: number;
  end: number;
  name: string;
  default: string | null;
}

const NAME_START = /[A-Za-z_]/;
const NAME_PART = /[A-Za-z0-9_]/;

/** The variable that starts at `start` (at a `{{`), if there is one. */
function occurrenceAt(body: string, start: number): Occurrence | null {
  let i = start + 2;
  while (body[i] === " ") i++;
  const nameStart = i;
  if (i >= body.length || !NAME_START.test(body[i])) return null;
  i++;
  while (i < body.length && NAME_PART.test(body[i])) i++;
  const name = body.slice(nameStart, i);
  while (body[i] === " ") i++;
  if (body.startsWith("}}", i)) return { start, end: i + 2, name, default: null };
  if (body[i] !== ":") return null;
  const close = body.indexOf("}}", i + 1);
  if (close === -1) return null;
  return { start, end: close + 2, name, default: body.slice(i + 1, close) };
}

/** Every occurrence in order. After a `{{` that starts no variable the search goes on at
 *  the next character, so `{{{x}}}` holds `x`. */
function occurrences(body: string): Occurrence[] {
  const found: Occurrence[] = [];
  let from = 0;
  for (;;) {
    const start = body.indexOf("{{", from);
    if (start === -1) return found;
    const o = occurrenceAt(body, start);
    if (o) {
      found.push(o);
      from = o.end;
    } else from = start + 1;
  }
}

/** The variables of `body` in the order they first appear, each once. */
export function variables(body: string): Variable[] {
  const list: Variable[] = [];
  for (const o of occurrences(body)) {
    const known = list.find((v) => v.name === o.name);
    if (!known) list.push({ name: o.name, default: o.default });
    else if (known.default === null) known.default = o.default;
  }
  return list;
}

export type Rendered = { ok: true; text: string } | { ok: false; missing: string };

/** Replaces every variable by its value, or else its default; no quoting, and a value is
 *  never replaced again. An empty value counts only for a variable with a default. */
export function render(body: string, values: Record<string, string>): Rendered {
  const vars = variables(body);
  let out = "";
  let from = 0;
  for (const o of occurrences(body)) {
    const def = vars.find((v) => v.name === o.name)?.default ?? null;
    const value = Object.hasOwn(values, o.name) ? values[o.name] : undefined;
    let text: string;
    if (value !== undefined && (def !== null || value !== "")) text = value;
    else if (def !== null) text = def;
    else return { ok: false, missing: o.name };
    out += body.slice(from, o.start) + text;
    from = o.end;
  }
  return { ok: true, text: out + body.slice(from) };
}

/** The message for a variable without a value (helix_scripts::template::MissingValue). */
export function missingText(name: string): string {
  return `Enter a value for ${name}`;
}

/** The first variable that still needs a value: no default and an empty field. */
export function firstMissing(vars: readonly Variable[], values: Record<string, string>): string | null {
  return vars.find((v) => v.default === null && !(values[v.name] ?? ""))?.name ?? null;
}

/** The fields of the variables dialog: the last value used for this snippet, else the default. */
export function initialValues(vars: readonly Variable[], last: Record<string, string> | undefined): Record<string, string> {
  return Object.fromEntries(
    vars.map((v) => [v.name, last && Object.hasOwn(last, v.name) ? last[v.name] : (v.default ?? "")]),
  );
}

/** The editor's line under the body: "Variables: host, port (default 22)"; null without any. */
export function variablesLine(vars: readonly Variable[]): string | null {
  if (!vars.length) return null;
  const shown = vars.map((v) => (v.default === null ? v.name : v.default === "" ? `${v.name} (empty default)` : `${v.name} (default ${v.default})`));
  return `Variables: ${shown.join(", ")}`;
}

/** Without its trailing line breaks, so Paste never runs it by itself. */
export function trimTrailingNewlines(text: string): string {
  return text.replace(/[\r\n]+$/, "");
}

// ---- Dialects and targets ----

export type TargetKind = "local" | "ssh" | "wsl" | "container" | "pod";
export type Platform = "windows" | "unix";

/** Why `dialect` does not run on `target` (helix_scripts::launch::compatible); null when it does. */
export function compatible(target: TargetKind, dialect: ScriptDialect, platform: Platform): string | null {
  switch (dialect) {
    case "sh":
      return target === "local" && platform === "windows" ? "sh doesn't run on Windows itself; use a WSL entry" : null;
    case "pwsh":
      return target === "local" || target === "ssh" ? null : "PowerShell runs only on this PC and SSH hosts";
    case "cmd":
      if (target !== "local") return "cmd runs only on this PC";
      return platform === "windows" ? null : "cmd runs only on Windows";
  }
}

/** The badge in the snippet list. */
export function dialectBadge(dialect: ScriptDialect): string {
  return dialect === "pwsh" ? "ps" : dialect;
}

/** What the badge stands for (its aria-label). */
export function dialectName(dialect: ScriptDialect): string {
  return dialect === "sh" ? "Shell script" : dialect === "pwsh" ? "PowerShell script" : "Command Prompt script";
}

/** The editor's choices. */
export const DIALECTS: { value: ScriptDialect; label: string }[] = [
  { value: "sh", label: "Shell (sh)" },
  { value: "pwsh", label: "PowerShell" },
  { value: "cmd", label: "Command Prompt (cmd)" },
];

/** Snippets whose name or body holds `query`, case-insensitive. */
export function searchSnippets<T extends { name: string; body: string }>(list: readonly T[], query: string): T[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...list];
  return list.filter((s) => s.name.toLowerCase().includes(q) || s.body.toLowerCase().includes(q));
}

// ---- Run status ----

/** A target's state in a runner tab. `since`: when it started running (ms, `Date.now()`). */
export type TargetStatus =
  | { state: "queued" }
  | { state: "running"; since: number }
  | { state: "exited"; code: number | null; durationMs: number }
  | { state: "failed"; error: ApiError; durationMs: number }
  | { state: "cancelled"; durationMs: number | null };

/** The status after `event`; output events leave it as it is. */
export function nextStatus(status: TargetStatus, event: TargetEvent, now: number): TargetStatus {
  switch (event.type) {
    case "queued":
      return { state: "queued" };
    case "running":
      return { state: "running", since: now };
    case "output":
      return status;
    case "exited":
      return { state: "exited", code: event.code, durationMs: event.durationMs };
    case "failed":
      return { state: "failed", error: event.error, durationMs: event.durationMs };
    case "cancelled":
      return { state: "cancelled", durationMs: event.durationMs };
  }
}

/** The status in words: Queued, Running…, Exit 0, Exit 3, Killed, Failed: <error>, Cancelled. */
export function statusText(status: TargetStatus): string {
  switch (status.state) {
    case "queued":
      return "Queued";
    case "running":
      return "Running…";
    case "exited":
      return status.code === null ? "Killed" : `Exit ${status.code}`;
    case "failed":
      return `Failed: ${status.error.message}`;
    case "cancelled":
      return "Cancelled";
  }
}

/** succeeded (exit 0), failed (another exit, killed, failed), cancelled, running, queued. */
export function outcome(status: TargetStatus): "succeeded" | "failed" | "cancelled" | "running" | "queued" {
  switch (status.state) {
    case "exited":
      return status.code === 0 ? "succeeded" : "failed";
    case "failed":
      return "failed";
    default:
      return status.state;
  }
}

/** Still queued or running. */
export function isActive(status: TargetStatus): boolean {
  return status.state === "queued" || status.state === "running";
}

/** Run again "Failed targets": an exit other than 0, killed, failed or cancelled. */
export function needsRunAgain(status: TargetStatus): boolean {
  const o = outcome(status);
  return o === "failed" || o === "cancelled";
}

/** For the live region: "3 succeeded, 1 failed, 1 running". */
export function summary(statuses: readonly TargetStatus[]): string {
  const counts = { succeeded: 0, failed: 0, cancelled: 0, running: 0, queued: 0 };
  for (const s of statuses) counts[outcome(s)]++;
  const parts = (Object.keys(counts) as (keyof typeof counts)[]).filter((k) => counts[k]).map((k) => `${counts[k]} ${k}`);
  return parts.join(", ");
}

/** "0.4 s", "12 s", "2 min 5 s", "1 h 3 min". */
export function durationText(ms: number): string {
  if (ms < 10_000) return `${(Math.max(0, ms) / 1000).toFixed(1)} s`;
  const s = Math.floor(ms / 1000);
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`;
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
}

/** The duration column: a finished target's duration, a running one's time so far. */
export function statusDuration(status: TargetStatus, now: number): string {
  switch (status.state) {
    case "running":
      return durationText(now - status.since);
    case "exited":
    case "failed":
      return durationText(status.durationMs);
    case "cancelled":
      return status.durationMs === null ? "" : durationText(status.durationMs);
    default:
      return "";
  }
}

// ---- Output ----

/** At most this much output is kept per target; the start goes first. */
export const OUTPUT_CAP = 1024 * 1024;
/** The line above output that lost its start. */
export const DROPPED_LINE = "earlier output dropped";

export interface Output {
  chunks: Uint8Array[];
  size: number;
  /** The start was dropped to stay under the cap. */
  dropped: boolean;
}

export function emptyOutput(): Output {
  return { chunks: [], size: 0, dropped: false };
}

/** Appends `bytes`; above `cap` the oldest bytes go, up to the next UTF-8 character. */
export function appendCapped(out: Output, bytes: Uint8Array, cap = OUTPUT_CAP): Output {
  if (!bytes.length) return out;
  out.chunks.push(bytes);
  out.size += bytes.length;
  while (out.size > cap && out.chunks.length) {
    const first = out.chunks[0];
    let cut = out.size - cap;
    if (cut >= first.length) {
      out.chunks.shift();
      out.size -= first.length;
    } else {
      // Not in the middle of a character: continuation bytes are 10xxxxxx.
      while (cut < first.length && (first[cut] & 0xc0) === 0x80) cut++;
      out.chunks[0] = first.subarray(cut);
      out.size -= cut;
    }
    out.dropped = true;
  }
  return out;
}

/** The output as one array. */
export function outputBytes(out: Output): Uint8Array {
  const all = new Uint8Array(out.size);
  let at = 0;
  for (const c of out.chunks) {
    all.set(c, at);
    at += c.length;
  }
  return all;
}

/** Bytes from an output event. */
export function decodeBase64(data: string): Uint8Array {
  const bin = atob(data);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

const ANSI = /\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;

/** The output as plain text for Copy output: no colours, LF line endings, the dropped line on top. */
export function outputText(out: Output): string {
  const text = new TextDecoder().decode(outputBytes(out)).replace(ANSI, "").replace(/\r\n/g, "\n");
  return out.dropped ? `${DROPPED_LINE}\n${text}` : text;
}

// ---- The run dialog's checklist ----

/** A row of the target checklist: a group (tri-state), a parent without a checkbox, or a target. */
export interface CheckRow {
  /** The node id, or the sidebar's live row id (`live:<key>:<name>`). */
  id: string;
  /** The name in the checklist. */
  text: string;
  kind: "group" | "parent" | "target";
  target: RunTarget | null;
  /** The name in the runner tab, e.g. `web @ nas` or `api-7f9 (container: app)`. */
  label: string;
  /** Why the target can't run this snippet; it is greyed out with this text. */
  reason: string | null;
  children: CheckRow[];
}

/** A loaded live list: running containers, or the pods of a namespace (live.svelte.ts states). */
export interface LiveList {
  containers?: Container[];
  pods?: Pod[];
}

function row(r: Pick<CheckRow, "id" | "text" | "kind"> & Partial<CheckRow>): CheckRow {
  return { target: null, label: r.text, reason: null, children: [], ...r };
}

/** The checklist for `dialect`: This computer's live containers and pods, then the saved tree.
 *  Rows without a checkbox stay only when something under them has one. `lists`: the live
 *  lists that are loaded now, by their live key. */
export function checklist(
  nodes: Node[],
  lists: Record<string, LiveList>,
  dialect: ScriptDialect | null,
  platform: Platform,
): CheckRow[] {
  const reasonFor = (kind: TargetKind) => (dialect ? compatible(kind, dialect, platform) : null);
  const byId = new Map(nodes.map((n) => [n.id, n]));

  const containerRows = (key: string, host: HostRef, hostName: string | null): CheckRow[] =>
    (lists[key]?.containers ?? []).map((c) =>
      row({
        id: `live:${key}:${c.name}`,
        text: c.name,
        kind: "target",
        label: hostName ? `${c.name} @ ${hostName}` : c.name,
        target: { type: "container", host, name: c.name, sudo: false },
        reason: c.state === "running" ? reasonFor("container") : "Not running",
      }),
    );

  const podRows = (podsKey: string, scope: K8sScope, namespace: string, pods: Pod[]): CheckRow[] =>
    pods.flatMap((p) => {
      const c = p.containers[0];
      if (!c) return [];
      const text = `${p.name} (container: ${c.name})`;
      return [
        row({
          id: `live:${podsKey}:${p.name}`,
          text,
          kind: "target",
          target: { type: "pod", scope, namespace, pod: p.name, container: c.name },
          reason: c.running ? reasonFor("pod") : "Not running",
        }),
      ];
    });

  // The loaded pod lists by scope ("local" or an entry id), then context, then namespace.
  const podLists = Object.keys(lists)
    .map((key) => ({ key, k: parseK8sKey(key) }))
    .filter((x) => x.k?.level === "pods" && lists[x.key].pods?.length)
    .sort((a, b) => a.key.localeCompare(b.key));
  const podsUnder = (scopeKey: string, fixed: string | null): CheckRow[] => {
    const mine = podLists.filter((x) => x.k!.scopeKey === scopeKey);
    if (fixed !== null) {
      return mine.flatMap(({ key, k }) =>
        k!.level === "pods" && k!.namespace === fixed ? podRows(key, k8sScope(scopeKey, k!.context), fixed, lists[key].pods!) : [],
      );
    }
    return mine.map(({ key, k }) => {
      const ns = k!.level === "pods" ? k!.namespace : "";
      return row({
        id: `live:${key}`,
        text: ns,
        kind: "parent",
        children: podRows(key, k8sScope(scopeKey, k!.context), ns, lists[key].pods!),
      });
    });
  };

  const kindOf = (node: Node): TargetKind | null => {
    switch (node.kind.type) {
      case "local_shell":
        return "local";
      case "ssh":
        return "ssh";
      case "wsl":
        return "wsl";
      case "docker_container":
        return "container";
      default:
        return null;
    }
  };

  const savedRow = (item: TreeItem): CheckRow => {
    const node = item.node;
    const children = item.children.map(savedRow);
    const kind = kindOf(node);
    if (kind) {
      return row({ id: node.id, text: node.name, kind: "target", target: { type: "node", id: node.id }, reason: reasonFor(kind), children });
    }
    if (node.kind.type === "docker_host") {
      const parent = node.parent ? byId.get(node.parent) : undefined;
      children.push(...containerRows(node.id, { type: "node", id: node.id }, (parent ?? node).name));
    }
    if (node.kind.type === "k8s_context") children.push(...podsUnder(node.id, node.kind.namespace));
    return row({ id: node.id, text: node.name, kind: node.kind.type === "group" ? "group" : "parent", children });
  };

  const prune = (rows: CheckRow[]): CheckRow[] =>
    rows.flatMap((r) => {
      const children = prune(r.children);
      return r.kind === "target" || children.length ? [{ ...r, children }] : [];
    });

  const contexts = new Map<string, CheckRow[]>();
  for (const { key, k } of podLists) {
    if (k!.scopeKey !== "local" || k!.level !== "pods") continue;
    const ctx = k!.context ?? "";
    const ns = row({ id: `live:${key}`, text: k!.namespace, kind: "parent", children: podRows(key, k8sScope("local", k!.context), k!.namespace, lists[key].pods!) });
    contexts.set(ctx, [...(contexts.get(ctx) ?? []), ns]);
  }
  const computer = row({
    id: "live:local",
    text: "This computer",
    kind: "parent",
    children: [
      row({ id: "live:local:docker", text: "Docker", kind: "parent", children: containerRows("local:docker", { type: "local" }, null) }),
      row({
        id: "live:local:k8s",
        text: "Kubernetes",
        kind: "parent",
        children: [...contexts].map(([ctx, children]) =>
          row({ id: `live:local:k8s:${ctx}`, text: ctx || "current context", kind: "parent", children }),
        ),
      }),
    ],
  });
  return prune([computer, ...buildTree(nodes).map(savedRow)]);
}

/** Saved shell entries under a group (live rows are not part of a group's choice). */
function groupTargets(r: CheckRow): CheckRow[] {
  return r.children.flatMap((c) => [...(c.kind === "target" && c.target?.type === "node" ? [c] : []), ...groupTargets(c)]);
}

/** The group's checkbox: every, none, or some of the targets under it that can run the snippet. */
export function groupState(r: CheckRow, selected: ReadonlySet<string>): "checked" | "unchecked" | "mixed" {
  const ids = groupTargets(r)
    .filter((t) => !t.reason)
    .map((t) => t.id);
  const on = ids.filter((id) => selected.has(id)).length;
  if (!on) return "unchecked";
  return on === ids.length ? "checked" : "mixed";
}

/** Checking a group selects every target under it that can run the snippet; unchecking a
 *  checked group clears them. */
export function toggleGroup(r: CheckRow, selected: ReadonlySet<string>): Set<string> {
  const next = new Set(selected);
  const targets = groupTargets(r).filter((t) => !t.reason);
  if (groupState(r, selected) === "checked") targets.forEach((t) => next.delete(t.id));
  else targets.forEach((t) => next.add(t.id));
  return next;
}

/** What "Run snippet…" on a row selects: the row itself, or a group's saved shell entries. */
export function preselect(rows: readonly CheckRow[], id: string): Set<string> {
  const found = findRow(rows, id);
  if (!found) return new Set();
  if (found.kind === "target") return new Set([id]);
  return new Set(groupTargets(found).map((t) => t.id));
}

export function findRow(rows: readonly CheckRow[], id: string): CheckRow | null {
  for (const r of rows) {
    if (r.id === id) return r;
    const inner = findRow(r.children, id);
    if (inner) return inner;
  }
  return null;
}

/** The chosen targets in checklist order; a greyed-out one never counts. */
export function chosenTargets(rows: readonly CheckRow[], selected: ReadonlySet<string>): { id: string; label: string; target: RunTarget }[] {
  const out: { id: string; label: string; target: RunTarget }[] = [];
  const walk = (list: readonly CheckRow[]) => {
    for (const r of list) {
      if (r.kind === "target" && r.target && !r.reason && selected.has(r.id) && !out.some((o) => o.id === r.id)) {
        out.push({ id: r.id, label: r.label, target: r.target });
      }
      walk(r.children);
    }
  };
  walk(rows);
  return out;
}

/** The rows whose name holds `query`, with their parents; a match shows everything under it. */
export function filterChecklist(rows: readonly CheckRow[], query: string): CheckRow[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...rows];
  return rows.flatMap((r) => {
    if (r.text.toLowerCase().includes(q)) return [r];
    const children = filterChecklist(r.children, q);
    return children.length ? [{ ...r, children }] : [];
  });
}

/** Saved entries whose menu has "Run snippet…": groups and the shell entries. */
export function isRunnable(node: Node): boolean {
  return ["group", "local_shell", "ssh", "wsl", "docker_container"].includes(node.kind.type);
}
