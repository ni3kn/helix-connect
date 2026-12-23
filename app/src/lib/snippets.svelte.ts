import { Channel } from "@tauri-apps/api/core";
import { api } from "./api";
import {
  appendCapped,
  decodeBase64,
  emptyOutput,
  isActive,
  needsRunAgain,
  nextStatus,
  type Output,
  type TargetStatus,
} from "./snippets";
import type { ApiError, RunEventMessage, RunTarget, ScriptDialect, Snippet, SnippetId, TargetEvent } from "./types";

// ---- The library ----

let list = $state<Snippet[]>([]);
let loaded = $state(false);
// Bumped by clear(), so a load that finishes after a lock does not write its result back.
let epoch = 0;

function byName(a: Snippet, b: Snippet): number {
  const x = a.name.toLowerCase();
  const y = b.name.toLowerCase();
  return x < y ? -1 : x > y ? 1 : 0;
}

/** The saved snippets, loaded after unlock and emptied on lock. */
export const library = {
  /** By name, as `snippet_list` sorts them. */
  get list(): Snippet[] {
    return list;
  },
  get loaded(): boolean {
    return loaded;
  },
  get(id: SnippetId): Snippet | undefined {
    return list.find((s) => s.id === id);
  },
  async load(): Promise<void> {
    const mine = epoch;
    const fresh = await api.snippetList();
    if (mine !== epoch) return;
    list = fresh;
    loaded = true;
  },
  /** Saves a new or changed snippet; resolves to it as stored. */
  async save(snippet: Snippet): Promise<Snippet> {
    const saved = await api.snippetSave(snippet);
    list = [...list.filter((s) => s.id !== saved.id), saved].sort(byName);
    return saved;
  },
  async remove(id: SnippetId): Promise<void> {
    await api.snippetDelete(id);
    list = list.filter((s) => s.id !== id);
    lastValues.delete(id);
  },
  clear(): void {
    epoch++;
    list = [];
    loaded = false;
  },
};

// ---- The values last used, per snippet; only in memory, gone on lock ----

const last = new Map<SnippetId, Record<string, string>>();

export const lastValues = {
  get(id: SnippetId): Record<string, string> | undefined {
    return last.get(id);
  },
  set(id: SnippetId, values: Record<string, string>): void {
    last.set(id, { ...values });
  },
  delete(id: SnippetId): void {
    last.delete(id);
  },
  clear(): void {
    last.clear();
  },
};

// ---- Runs, one per runner tab ----

export interface RunRow {
  label: string;
  target: RunTarget;
  status: TargetStatus;
}

export interface RunState {
  /** The runner tab's key. */
  key: string;
  snippetId: SnippetId;
  /** The snippet's name when the run started (the tab title). */
  name: string;
  dialect: ScriptDialect;
  rows: RunRow[];
  /** The current run in the backend; null while it starts. */
  runId: number | null;
  /** The row of each target of the current run (Run again Failed runs only some rows). */
  rowOf: number[];
  /** The values for Run again; null after a lock, so Run again asks for them again. */
  values: Record<string, string> | null;
  /** Why Run again, or a retry after Trust host key…, could not start. */
  error: ApiError | null;
}

/** Called with new output of a row, or `null` when the row starts again (its output is cleared). */
export type OutputListener = (row: number, bytes: Uint8Array | null) => void;

interface Hidden {
  outputs: Output[];
  listeners: Set<OutputListener>;
  /** Events of an older run in the same tab are ignored. */
  generation: number;
  closed: boolean;
}

let runList = $state<RunState[]>([]);
const hidden = new Map<string, Hidden>();

function find(key: string): { run: RunState; h: Hidden } | null {
  const run = runList.find((r) => r.key === key);
  const h = hidden.get(key);
  return run && h ? { run, h } : null;
}

function apply(run: RunState, h: Hidden, row: number, event: TargetEvent) {
  const r = run.rows[row];
  if (!r) return;
  if (event.type === "output") {
    const bytes = decodeBase64(event.data);
    appendCapped(h.outputs[row], bytes);
    h.listeners.forEach((l) => l(row, bytes));
    return;
  }
  if (event.type === "queued") {
    h.outputs[row] = emptyOutput();
    h.listeners.forEach((l) => l(row, null));
  }
  r.status = nextStatus(r.status, event, Date.now());
}

function asApiError(e: unknown): ApiError {
  return typeof e === "object" && e !== null && "message" in e ? (e as ApiError) : { code: "unknown", message: String(e) };
}

/** Starts the rows `rows` of `run` as one backend run; throws what `run_start` throws. */
async function launch(run: RunState, h: Hidden, rows: number[], values: Record<string, string>): Promise<void> {
  // Bumped before the call: the new run's first events can come before it answers.
  const previousGeneration = h.generation;
  const generation = ++h.generation;
  const channel = new Channel<RunEventMessage>();
  channel.onmessage = (m) => {
    if (h.closed || h.generation !== generation) return;
    const row = rows[m.target];
    if (row !== undefined) apply(run, h, row, m.event);
  };
  let id: number;
  try {
    id = await api.runStart(
      run.snippetId,
      values,
      rows.map((i) => $state.snapshot(run.rows[i].target) as RunTarget),
      channel,
    );
  } catch (e) {
    // No run started, so the old one stays current: a retry of it (Trust host key…)
    // must still show its events.
    if (h.generation === generation) h.generation = previousGeneration;
    throw e;
  }
  if (h.closed || h.generation !== generation) {
    api.runClose(id).catch(() => {});
    return;
  }
  const previous = run.runId;
  run.runId = id;
  run.rowOf = rows;
  if (previous !== null) api.runClose(previous).catch(() => {});
}

export const runs = {
  /** Every open runner tab's run. */
  get list(): RunState[] {
    return runList;
  },
  get(key: string): RunState | undefined {
    return runList.find((r) => r.key === key);
  },
  /** Starts `snippet` on `targets` for the tab `key`. Fails (and keeps nothing) when
   *  `run_start` fails: the dialog shows why and no tab opens. */
  async start(
    key: string,
    snippet: Snippet,
    values: Record<string, string>,
    targets: { label: string; target: RunTarget }[],
  ): Promise<void> {
    runList.push({
      key,
      snippetId: snippet.id,
      name: snippet.name,
      dialect: snippet.dialect,
      rows: targets.map((t) => ({ label: t.label, target: t.target, status: { state: "queued" } })),
      runId: null,
      rowOf: [],
      values: { ...values },
      error: null,
    });
    const h: Hidden = { outputs: targets.map(() => emptyOutput()), listeners: new Set(), generation: 0, closed: false };
    hidden.set(key, h);
    const run = runList[runList.length - 1];
    try {
      await launch(run, h, targets.map((_, i) => i), values);
    } catch (e) {
      h.closed = true;
      hidden.delete(key);
      runList = runList.filter((r) => r.key !== key);
      throw e;
    }
  },
  /** Run again: all rows, or those that failed, were killed or were cancelled. */
  async again(key: string, which: "all" | "failed", values: Record<string, string>): Promise<void> {
    const found = find(key);
    if (!found) return;
    const { run, h } = found;
    const rows = run.rows.flatMap((r, i) => (which === "all" || needsRunAgain(r.status) ? [i] : []));
    if (!rows.length) return;
    run.values = { ...values };
    run.error = null;
    try {
      await launch(run, h, rows, values);
    } catch (e) {
      run.error = asApiError(e);
    }
  },
  /** Cancels one row, or all with `row` undefined. */
  cancel(key: string, row?: number): void {
    const run = runs.get(key);
    if (!run || run.runId === null) return;
    const target = row === undefined ? null : run.rowOf.indexOf(row);
    if (target === -1) return;
    api.runCancel(run.runId, target).catch(() => {});
  },
  /** Runs one row again in the same run (after Trust host key…). After a lock the
   *  backend no longer has the script, and the run shows that Run again is needed. */
  async retry(key: string, row: number): Promise<void> {
    const run = runs.get(key);
    const target = run?.rowOf.indexOf(row) ?? -1;
    if (!run || run.runId === null || target === -1) return;
    run.error = null;
    try {
      await api.runRetry(run.runId, target);
    } catch (e) {
      run.error = asApiError(e);
    }
  },
  /** The tab closed: the run stops and its output goes. */
  close(key: string): void {
    const found = find(key);
    if (!found) return;
    found.h.closed = true;
    if (found.run.runId !== null) api.runClose(found.run.runId).catch(() => {});
    hidden.delete(key);
    runList = runList.filter((r) => r.key !== key);
  },
  /** A row's output so far. */
  output(key: string, row: number): Output | undefined {
    return hidden.get(key)?.outputs[row];
  },
  /** Follows new output of a tab's rows; returns the function that stops following. */
  listen(key: string, listener: OutputListener): () => void {
    const h = hidden.get(key);
    if (!h) return () => {};
    h.listeners.add(listener);
    return () => h.listeners.delete(listener);
  },
  /** Runs with a target that is queued or running (the quit dialog). */
  activeCount(): number {
    return runList.filter((r) => r.rows.some((row) => isActive(row.status))).length;
  },
  /** Forgets every run (tests). */
  clear(): void {
    for (const h of hidden.values()) h.closed = true;
    hidden.clear();
    runList = [];
  },
};

/** The vault locked: the library empties, and remembered values go (they may hold secrets). */
export function snippetsLocked(): void {
  library.clear();
  lastValues.clear();
  for (const run of runList) run.values = null;
}
