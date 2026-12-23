import { listen } from "@tauri-apps/api/event";
import { SvelteMap } from "svelte/reactivity";
import { api } from "./api";
import { readSetting, writeSetting } from "./theme.svelte";
import type { ConflictCopy, ItemKind, ItemRef, Node, Snippet, SyncReport, SyncStatus } from "./types";

/** After every successful sync, with the `SyncReport` (commands/sync.rs `SYNCED_EVENT`). */
export const SYNCED_EVENT = "vault-synced";
/** Whenever `sync_status` would answer differently (commands/sync.rs `STATUS_EVENT`). */
export const STATUS_EVENT = "sync-status";

/** How long ago `at` was, both in unix seconds: "just now", "4 min ago", "2 h ago". */
export function ago(at: number, now: number): string {
  const secs = Math.max(0, now - at);
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)} min ago`;
  return `${Math.floor(secs / 3600)} h ago`;
}

/** The status bar text; null when sync is off (no button then). */
export function statusText(status: SyncStatus | null, now: number): string | null {
  if (!status?.enabled) return null;
  switch (status.state) {
    case "off":
      return null;
    case "idle":
      return "Not synced yet";
    case "syncing":
      return "Syncing…";
    case "ok":
      return status.last_ok_at === null ? "Synced" : `Synced ${ago(status.last_ok_at, now)}`;
    case "offline":
      return "Sync: offline";
    case "failed":
      return "Sync failed";
    case "paused":
      return "Sync paused";
  }
}

/** The status bar button's tooltip: the error for "Sync failed" and "Sync: offline". */
export function statusTitle(status: SyncStatus | null): string {
  if ((status?.state === "failed" || status?.state === "offline") && status.last_error) return status.last_error.message;
  return "Vault sync";
}

/** What a screen reader hears when a background sync goes wrong; empty otherwise (no
 *  announcement every few minutes for a sync that worked). */
export function statusAnnouncement(status: SyncStatus | null): string {
  if (!status?.enabled) return "";
  if (status.state === "failed") return `Sync failed: ${status.last_error?.message ?? "unknown error"}`;
  if (status.state === "offline") return "Sync: offline";
  return "";
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

/** What the Sync view shows: the state, the error, whether Sync now can run (null: not
 *  shown), the dialog button and the conflicts (null: none). */
export function syncView(
  status: SyncStatus | null,
  now: number,
): { text: string; error: string | null; syncNow: "enabled" | "disabled" | null; settings: "Set up sync…" | "Sync settings…"; conflicts: string | null } {
  const text = statusText(status, now);
  if (!status || text === null) return { text: "Sync is off.", error: null, syncNow: null, settings: "Set up sync…", conflicts: null };
  const trouble = status.state === "failed" || status.state === "offline";
  return {
    text,
    error: trouble ? (status.last_error?.message ?? null) : null,
    syncNow: status.state === "paused" || status.state === "syncing" ? "disabled" : "enabled",
    settings: "Sync settings…",
    conflicts: status.conflicts > 0 ? plural(status.conflicts, "conflict") : null,
  };
}

/** A failed Sync now: its message, and the last successful sync at that time. */
export interface SyncFailure {
  message: string;
  okAt: number | null;
}

/** The failure the Sync view still shows itself; null once the status holds the same message
 *  (the backend recorded it), a sync succeeded or sync is off. */
export function keptSyncError(failure: SyncFailure, status: SyncStatus | null): SyncFailure | null {
  if (!status?.enabled || status.last_ok_at !== failure.okAt || status.last_error?.message === failure.message) return null;
  return failure;
}

/** The summary of a sync: "Received 2 changes, sent 1 change. 1 conflict." */
export function reportText(report: SyncReport): string {
  const parts: string[] = [];
  if (report.pulled) parts.push(`received ${plural(report.pulled, "change")}`);
  if (report.pushed) parts.push(`sent ${plural(report.pushed, "change")}`);
  let text = parts.length ? parts.join(", ") : "nothing to sync";
  text = `${text[0].toUpperCase()}${text.slice(1)}.`;
  if (report.conflicts) text += ` ${plural(report.conflicts, "conflict")}.`;
  return text;
}

/** How the conflict list names a kind of item. */
export function kindLabel(kind: ItemKind): string {
  return kind === "node" ? "Host" : kind === "secret" ? "Secret" : "Snippet";
}

/** Whether a sync changed anything on this device. A sync that only sent changes (or
 *  none) needs no reload: the reload reads the vault, and every background sync then
 *  would look like activity to the auto-lock. */
export function broughtIn(report: SyncReport): boolean {
  return (
    report.pulled > 0 || report.changed_ids.length > 0 || report.restored.length > 0 || report.conflicts > 0 || report.password_changed
  );
}

/** The items a sync brought back, by name where the app knows it ("Host nas"). */
export function restoredNames(restored: readonly ItemRef[], nodes: readonly Node[], snippets: readonly Snippet[]): string[] {
  return restored.map(({ kind, id }) => {
    const name =
      kind === "node" ? nodes.find((n) => n.id === id)?.name : kind === "snippet" ? snippets.find((s) => s.id === id)?.name : undefined;
    return name ? `${kindLabel(kind)} ${name}` : kindLabel(kind);
  });
}

/** The banner of an open editor whose item a sync changed (`exists`: still in the vault). */
export function editorBanner(changed: boolean, exists: boolean): { text: string; reload: boolean } | null {
  if (!changed) return null;
  return exists
    ? { text: "Changed on another device.", reload: true }
    : { text: "Deleted on another device. Saving creates it again.", reload: false };
}

/** The question before Turn off sync. */
export const TURN_OFF_TEXT =
  "Helix stops syncing and forgets the repository URL and the token. The vault and its Git history stay on this computer, so turning sync on again keeps the history.";

/** The banner after `vault.json` came in with another master password. */
export const PASSWORD_CHANGED_TEXT =
  "The master password was changed on another device. Use that password the next time you unlock.";

function nowSecs(): number {
  return Math.floor(Date.now() / 1000);
}

let status = $state<SyncStatus | null>(null);
// Events that arrive while `sync_status` loads: the newest one wins over its answer.
let pending: SyncStatus[] | null = null;
let clock = $state(nowSecs());
let passwordChanged = $state(false);
// The registry id of the open vault (VaultStatus.active); "" until App.svelte reads the status.
let activeVault = "";
// A password-changed event that arrived before the first useVault(): stored under the first vault id.
let pendingPassword = false;
const pwKey = (active: string) => `helix-sync-pwchanged:${active}`;

function storePasswordChanged(on: boolean): void {
  pendingPassword = on && !activeVault;
  if (!activeVault) return;
  if (on) {
    writeSetting(pwKey(activeVault), "1");
    return;
  }
  try {
    localStorage.removeItem(pwKey(activeVault));
  } catch {
    // No storage: nothing was persisted.
  }
}
// The items the last sync could not open (file paths); in memory only.
let unreadable = $state<string[]>([]);
// Per item id: the number of the last sync that changed it (open editors compare).
const changes = new SvelteMap<string, number>();
let generation = 0;
let conflictList = $state<ConflictCopy[]>([]);
// The reload of the current follower: "Use this version" changes an item right away.
let reloadVault: (() => Promise<void>) | null = null;

/** Vault sync as the status bar, the sync dialog and the editors see it. */
export const sync = {
  get status(): SyncStatus | null {
    return status;
  },
  get enabled(): boolean {
    return status?.enabled ?? false;
  },
  /** A sync runs (the quit dialog counts it). */
  get running(): boolean {
    return status?.state === "syncing";
  },
  /** Unix seconds, updated every few seconds while following (for "N min ago"). */
  get now(): number {
    return clock;
  },
  get text(): string | null {
    return statusText(status, clock);
  },
  get passwordChanged(): boolean {
    return passwordChanged;
  },
  dismissPassword(): void {
    passwordChanged = false;
    storePasswordChanged(false);
  },
  /** The vault that is open now (`VaultStatus.active`): the password banner is kept per vault
   *  and read back here, so it survives a restart. Call it whenever the status is read. */
  useVault(active: string): void {
    if (active === activeVault) return; // same vault: keep the in-memory flag
    activeVault = active;
    if (active !== "" && pendingPassword) {
      passwordChanged = true;
      storePasswordChanged(true);
    } else {
      passwordChanged = active !== "" && readSetting(pwKey(active)) === "1";
    }
  },
  /** Vault items the last sync could not read; empty when it read everything. */
  get unreadable(): string[] {
    return unreadable;
  },
  dismissUnreadable(): void {
    unreadable = [];
  },
  /** The number of the last sync that changed item `id`; 0 when none did. */
  changeOf(id: string): number {
    return changes.get(id) ?? 0;
  },
  get conflicts(): ConflictCopy[] {
    return conflictList;
  },
  /** One `sync-status` event. */
  apply(next: SyncStatus): void {
    pending?.push(next);
    status = next;
  },
  /** One `vault-synced` event, after the tree and the snippets were reloaded. */
  synced(report: SyncReport): void {
    generation++;
    unreadable = report.unreadable;
    for (const id of report.changed_ids) changes.set(id, generation);
    if (report.password_changed) {
      passwordChanged = true;
      storePasswordChanged(true);
    }
  },
  async load(): Promise<void> {
    const mine: SyncStatus[] = [];
    pending = mine;
    try {
      const fresh = await api.syncStatus();
      status = mine.length ? mine[mine.length - 1] : fresh;
    } finally {
      if (pending === mine) pending = null;
    }
  },
  /** Follows both events, then loads. `reload` brings the tree and the snippets up to
   *  date after a sync that brought something in, before open editors are told.
   *  Resolves to the stop function. */
  async follow(reload: () => Promise<void>): Promise<() => void> {
    const offStatus = await listen<SyncStatus>(STATUS_EVENT, (e) => sync.apply(e.payload));
    const offSynced = await listen<SyncReport>(SYNCED_EVENT, async (e) => {
      // Also for a sync that brought nothing in (it returns below): every report replaces the list.
      unreadable = e.payload.unreadable;
      if (!broughtIn(e.payload)) return;
      try {
        await reload();
      } catch {
        // The tree shows its own error; the editors are told anyway.
      }
      sync.synced(e.payload);
      if (conflictList.length || e.payload.conflicts) await sync.loadConflicts().catch(() => {});
    });
    const timer = setInterval(() => (clock = nowSecs()), 15_000);
    reloadVault = reload;
    await sync.load();
    return () => {
      if (reloadVault === reload) reloadVault = null;
      offStatus();
      offSynced();
      clearInterval(timer);
    };
  },
  async loadConflicts(): Promise<void> {
    conflictList = await api.syncConflicts();
  },
  /** "Keep current" or "Use this version"; the list and the status follow. "Use this
   *  version" replaced the item here, so the tree and the snippets reload too (the sync
   *  that sends it brings nothing in, so it reloads nothing). */
  async resolve(path: string, keep: "current" | "copy"): Promise<void> {
    await api.syncResolve(path, keep);
    if (keep === "copy") await reloadVault?.().catch(() => {});
    await sync.loadConflicts();
    await sync.load();
  },
  async enable(url: string, token: string): Promise<SyncReport> {
    try {
      return await api.syncEnable(url, token);
    } finally {
      await sync.load().catch(() => {});
    }
  },
  async disable(): Promise<void> {
    try {
      await api.syncDisable();
      sync.dismissPassword();
    } finally {
      conflictList = [];
      unreadable = [];
      await sync.load().catch(() => {});
    }
  },
  async syncNow(): Promise<SyncReport> {
    try {
      return await api.syncNow();
    } finally {
      await sync.load().catch(() => {});
    }
  },
  async setToken(token: string): Promise<void> {
    await api.syncSetToken(token);
  },
  /** The vault locked: forget what the editors and the conflict list knew. The status
   *  ("Sync paused") comes from the backend. The password banner stays until closed, also in storage. */
  locked(): void {
    changes.clear();
    conflictList = [];
    unreadable = [];
  },
  /** Forgets everything (tests). */
  clear(): void {
    status = null;
    pending = null;
    passwordChanged = false;
    activeVault = "";
    pendingPassword = false;
    changes.clear();
    generation = 0;
    conflictList = [];
    unreadable = [];
    clock = nowSecs();
  },
};
