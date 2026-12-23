import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const handlers = new Map<string, (e: { payload: unknown }) => unknown>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, handler: (e: { payload: unknown }) => unknown) => {
    handlers.set(event, handler);
    return () => handlers.delete(event);
  }),
}));
vi.mock("./api", () => ({
  api: {
    syncStatus: vi.fn(),
    syncEnable: vi.fn(),
    syncDisable: vi.fn(async () => {}),
    syncNow: vi.fn(),
    syncSetToken: vi.fn(async () => {}),
    syncConflicts: vi.fn(async () => []),
    syncResolve: vi.fn(async () => {}),
  },
}));

import { api } from "./api";
import {
  STATUS_EVENT,
  SYNCED_EVENT,
  ago,
  editorBanner,
  keptSyncError,
  kindLabel,
  reportText,
  restoredNames,
  statusAnnouncement,
  statusText,
  statusTitle,
  sync,
  syncView,
} from "./sync.svelte";
import type { ConflictCopy, Node, Snippet, SyncReport, SyncState, SyncStatus } from "./types";

const syncStatus = vi.mocked(api.syncStatus);
const syncConflicts = vi.mocked(api.syncConflicts);
const syncResolve = vi.mocked(api.syncResolve);
const syncEnable = vi.mocked(api.syncEnable);

function st(state: SyncState, extra: Partial<SyncStatus> = {}): SyncStatus {
  return {
    enabled: state !== "off",
    url: state === "off" ? null : "https://git.example.com/vault.git",
    state,
    last_ok_at: null,
    last_error: null,
    last_report: null,
    conflicts: 0,
    ...extra,
  };
}

function report(extra: Partial<SyncReport> = {}): SyncReport {
  return { pulled: 0, pushed: 0, conflicts: 0, restored: [], password_changed: false, changed_ids: [], unreadable: [], ...extra };
}

const copy: ConflictCopy = { path: "nodes/a.conflict-5.json.enc", kind: "node", id: "a", name: "nas", copy_at: 5, current_at: 9 };

function fakeStorage(entries: Record<string, string> = {}) {
  const map = new Map(Object.entries(entries));
  return {
    map,
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
    removeItem: (k: string) => void map.delete(k),
  };
}

beforeEach(() => {
  sync.clear();
  handlers.clear();
  vi.clearAllMocks();
});

describe("ago", () => {
  it("says just now, then minutes, then hours", () => {
    expect(ago(1000, 1000)).toBe("just now");
    expect(ago(1000, 1059)).toBe("just now");
    expect(ago(1000, 1060)).toBe("1 min ago");
    expect(ago(1000, 1000 + 59 * 60 + 59)).toBe("59 min ago");
    expect(ago(1000, 1000 + 2 * 3600)).toBe("2 h ago");
    // A clock that went back is not "in the future".
    expect(ago(1000, 900)).toBe("just now");
  });
});

describe("statusText", () => {
  it("follows the table of the status bar", () => {
    const now = 10_000;
    expect(statusText(null, now)).toBeNull();
    expect(statusText(st("off"), now)).toBeNull();
    expect(statusText(st("idle"), now)).toBe("Not synced yet");
    expect(statusText(st("syncing"), now)).toBe("Syncing…");
    expect(statusText(st("ok", { last_ok_at: now - 5 }), now)).toBe("Synced just now");
    expect(statusText(st("ok", { last_ok_at: now - 180 }), now)).toBe("Synced 3 min ago");
    expect(statusText(st("offline"), now)).toBe("Sync: offline");
    expect(statusText(st("failed"), now)).toBe("Sync failed");
    expect(statusText(st("paused"), now)).toBe("Sync paused");
  });

  it("puts the error in the title and announces only trouble", () => {
    const error = { code: "sync_auth_failed", message: "The repository refused the token. Check it under Change token." };
    expect(statusTitle(st("failed", { last_error: error }))).toBe(error.message);
    expect(statusTitle(st("offline", { last_error: { code: "sync_offline", message: "Could not reach the repository." } }))).toBe(
      "Could not reach the repository.",
    );
    expect(statusTitle(st("ok"))).toBe("Vault sync");
    expect(statusTitle(null)).toBe("Vault sync");
    expect(statusAnnouncement(st("failed", { last_error: error }))).toBe(`Sync failed: ${error.message}`);
    expect(statusAnnouncement(st("offline"))).toBe("Sync: offline");
    for (const state of ["ok", "syncing", "paused", "idle", "off"] as const) {
      expect(statusAnnouncement(st(state)), state).toBe("");
    }
  });
});

describe("syncView", () => {
  const now = 10_000;
  const err = { code: "git_failed", message: "remote rejected" };

  it("offers Set up sync… while sync is off", () => {
    const off = { text: "Sync is off.", error: null, syncNow: null, settings: "Set up sync…", conflicts: null };
    expect(syncView(null, now)).toEqual(off);
    expect(syncView(st("off"), now)).toEqual(off);
    expect(syncView({ ...st("idle"), enabled: false }, now)).toEqual(off);
  });

  it("shows the status bar's text with Sync now and Sync settings… when idle or ok", () => {
    expect(syncView(st("idle"), now)).toEqual({ text: "Not synced yet", error: null, syncNow: "enabled", settings: "Sync settings…", conflicts: null });
    expect(syncView(st("ok", { last_ok_at: now - 240 }), now)).toMatchObject({ text: "Synced 4 min ago", syncNow: "enabled" });
  });

  it("turns Sync now off while paused or syncing", () => {
    expect(syncView(st("paused"), now)).toMatchObject({ text: "Sync paused", syncNow: "disabled", settings: "Sync settings…" });
    expect(syncView(st("syncing"), now)).toMatchObject({ text: "Syncing…", syncNow: "disabled" });
  });

  it("shows the error when failed or offline, with Sync now", () => {
    expect(syncView(st("failed", { last_error: err }), now)).toMatchObject({ text: "Sync failed", error: "remote rejected", syncNow: "enabled" });
    expect(syncView(st("offline", { last_error: err }), now)).toMatchObject({ text: "Sync: offline", error: "remote rejected" });
    expect(syncView(st("failed"), now).error).toBeNull();
  });

  it("counts the conflicts", () => {
    expect(syncView(st("ok", { conflicts: 1 }), now).conflicts).toBe("1 conflict");
    expect(syncView(st("failed", { conflicts: 3 }), now).conflicts).toBe("3 conflicts");
    expect(syncView(st("ok", { conflicts: 0 }), now).conflicts).toBeNull();
  });
});

describe("keptSyncError", () => {
  const failure = { message: "remote rejected", okAt: 100 };
  const failed = (message: string) => st("failed", { last_ok_at: 100, last_error: { code: "git_failed", message } });

  it("drops an error the status holds itself", () => {
    expect(keptSyncError(failure, failed("remote rejected"))).toBeNull();
  });

  it("keeps an error the backend did not record", () => {
    expect(keptSyncError(failure, st("ok", { last_ok_at: 100 }))).toBe(failure);
    expect(keptSyncError(failure, failed("older trouble"))).toBe(failure);
  });

  it("drops it once a sync succeeded or sync is off", () => {
    expect(keptSyncError(failure, st("ok", { last_ok_at: 160 }))).toBeNull();
    expect(keptSyncError({ ...failure, okAt: null }, st("off"))).toBeNull();
    expect(keptSyncError(failure, null)).toBeNull();
  });
});

describe("reports", () => {
  it("sums up what came in and went out", () => {
    expect(reportText(report())).toBe("Nothing to sync.");
    expect(reportText(report({ pulled: 1 }))).toBe("Received 1 change.");
    expect(reportText(report({ pulled: 2, pushed: 1 }))).toBe("Received 2 changes, sent 1 change.");
    expect(reportText(report({ pushed: 3, conflicts: 1 }))).toBe("Sent 3 changes. 1 conflict.");
    expect(reportText(report({ pulled: 1, conflicts: 2 }))).toBe("Received 1 change. 2 conflicts.");
  });

  it("names restored items where it can", () => {
    const nodes = [{ id: "n1", name: "nas" }] as Node[];
    const snippets = [{ id: "s1", name: "disk" }] as Snippet[];
    expect(
      restoredNames(
        [
          { kind: "node", id: "n1" },
          { kind: "snippet", id: "s1" },
          { kind: "secret", id: "x" },
          { kind: "node", id: "gone" },
        ],
        nodes,
        snippets,
      ),
    ).toEqual(["Host nas", "Snippet disk", "Secret", "Host"]);
    expect([kindLabel("node"), kindLabel("secret"), kindLabel("snippet")]).toEqual(["Host", "Secret", "Snippet"]);
  });

  it("gives an open editor a banner when its item changed or went away", () => {
    expect(editorBanner(false, true)).toBeNull();
    expect(editorBanner(true, true)).toEqual({ text: "Changed on another device.", reload: true });
    expect(editorBanner(true, false)).toEqual({ text: "Deleted on another device. Saving creates it again.", reload: false });
  });
});

describe("sync store", () => {
  it("loads the status and follows sync-status", async () => {
    syncStatus.mockResolvedValue(st("ok", { last_ok_at: 1 }));
    const off = await sync.follow(async () => {});
    expect(sync.enabled).toBe(true);
    expect(sync.running).toBe(false);
    handlers.get(STATUS_EVENT)!({ payload: st("syncing") });
    expect(sync.running).toBe(true);
    expect(sync.text).toBe("Syncing…");
    handlers.get(STATUS_EVENT)!({ payload: st("paused") });
    expect(sync.text).toBe("Sync paused");
    off();
    expect(handlers.size).toBe(0);
  });

  it("an event during the load wins over the older answer", async () => {
    let answer!: (s: SyncStatus) => void;
    syncStatus.mockReturnValue(new Promise((r) => (answer = r)));
    const loading = sync.load();
    sync.apply(st("syncing"));
    answer(st("idle"));
    await loading;
    expect(sync.status?.state).toBe("syncing");
  });

  it("reloads first, then tells the editors and raises the password banner", async () => {
    syncStatus.mockResolvedValue(st("ok"));
    const order: string[] = [];
    let seenAtReload = -1;
    await sync.follow(async () => {
      order.push("reload");
      seenAtReload = sync.changeOf("a");
    });
    expect(sync.changeOf("a")).toBe(0);
    await handlers.get(SYNCED_EVENT)!({ payload: report({ pulled: 1, changed_ids: ["a"] }) });
    expect(order).toEqual(["reload"]);
    expect(seenAtReload).toBe(0);
    const first = sync.changeOf("a");
    expect(first).toBeGreaterThan(0);
    expect(sync.changeOf("b")).toBe(0);
    expect(sync.passwordChanged).toBe(false);
    await handlers.get(SYNCED_EVENT)!({ payload: report({ changed_ids: ["a"], password_changed: true }) });
    expect(sync.changeOf("a")).toBeGreaterThan(first);
    expect(sync.passwordChanged).toBe(true);
    sync.dismissPassword();
    expect(sync.passwordChanged).toBe(false);
  });

  it("a sync that brought nothing in reloads nothing (no activity for the auto-lock)", async () => {
    syncStatus.mockResolvedValue(st("ok"));
    syncConflicts.mockResolvedValue([copy]);
    await sync.loadConflicts();
    syncConflicts.mockClear();
    let reloads = 0;
    await sync.follow(async () => {
      reloads++;
    });
    await handlers.get(SYNCED_EVENT)!({ payload: report({ pushed: 2 }) });
    expect(reloads).toBe(0);
    expect(syncConflicts).not.toHaveBeenCalled();
    for (const extra of [
      { pulled: 1 },
      { changed_ids: ["a"] },
      { restored: [{ kind: "node" as const, id: "a" }] },
      { conflicts: 1 },
      { password_changed: true },
    ]) {
      await handlers.get(SYNCED_EVENT)!({ payload: report(extra) });
    }
    expect(reloads).toBe(5);
  });

  it("a failed reload still tells the editors", async () => {
    syncStatus.mockResolvedValue(st("ok"));
    await sync.follow(async () => {
      throw new Error("tree failed");
    });
    await handlers.get(SYNCED_EVENT)!({ payload: report({ changed_ids: ["a"] }) });
    expect(sync.changeOf("a")).toBeGreaterThan(0);
  });

  it("refreshes the conflict list when a sync made conflicts", async () => {
    syncStatus.mockResolvedValue(st("ok"));
    await sync.follow(async () => {});
    syncConflicts.mockResolvedValue([copy]);
    await handlers.get(SYNCED_EVENT)!({ payload: report() });
    expect(syncConflicts).not.toHaveBeenCalled();
    await handlers.get(SYNCED_EVENT)!({ payload: report({ conflicts: 1 }) });
    expect(sync.conflicts).toEqual([copy]);
  });

  it("resolves a conflict both ways and reloads list and status", async () => {
    syncConflicts.mockResolvedValue([copy]);
    await sync.loadConflicts();
    expect(sync.conflicts).toHaveLength(1);
    syncConflicts.mockResolvedValue([]);
    syncStatus.mockResolvedValue(st("ok", { conflicts: 0 }));
    await sync.resolve(copy.path, "copy");
    expect(syncResolve).toHaveBeenCalledWith(copy.path, "copy");
    expect(sync.conflicts).toEqual([]);
    expect(syncStatus).toHaveBeenCalled();
    await sync.resolve(copy.path, "current");
    expect(syncResolve).toHaveBeenLastCalledWith(copy.path, "current");
  });

  it("Use this version reloads the tree and the snippets, Keep current does not", async () => {
    syncStatus.mockResolvedValue(st("ok"));
    let reloads = 0;
    const off = await sync.follow(async () => {
      reloads++;
    });
    await sync.resolve(copy.path, "current");
    expect(reloads).toBe(0);
    await sync.resolve(copy.path, "copy");
    expect(reloads).toBe(1);
    off();
    await sync.resolve(copy.path, "copy");
    expect(reloads).toBe(1);
  });

  it("a failed resolve leaves the list alone", async () => {
    syncConflicts.mockResolvedValue([copy]);
    await sync.loadConflicts();
    syncResolve.mockRejectedValueOnce({ code: "vault", message: "gone" });
    await expect(sync.resolve(copy.path, "copy")).rejects.toMatchObject({ message: "gone" });
    expect(sync.conflicts).toEqual([copy]);
  });

  it("reloads the status after Turn on sync, also when it failed", async () => {
    syncStatus.mockResolvedValue(st("off"));
    syncEnable.mockRejectedValueOnce({ code: "sync_auth_failed", message: "refused" });
    await expect(sync.enable("https://h/v.git", "t")).rejects.toMatchObject({ code: "sync_auth_failed" });
    expect(syncStatus).toHaveBeenCalledTimes(1);
    syncEnable.mockResolvedValueOnce(report({ pushed: 3 }));
    syncStatus.mockResolvedValue(st("ok"));
    expect(await sync.enable("https://h/v.git", "t")).toMatchObject({ pushed: 3 });
    expect(sync.enabled).toBe(true);
  });

  it("forgets editor changes and conflicts on lock, keeps the password banner", async () => {
    syncConflicts.mockResolvedValue([copy]);
    await sync.loadConflicts();
    sync.synced(report({ changed_ids: ["a"], password_changed: true }));
    sync.locked();
    expect(sync.changeOf("a")).toBe(0);
    expect(sync.conflicts).toEqual([]);
    expect(sync.passwordChanged).toBe(true);
  });

  it("shows the items a background sync could not read, also when nothing came in", async () => {
    syncStatus.mockResolvedValue(st("ok"));
    await sync.follow(async () => {});
    expect(sync.unreadable).toEqual([]);
    await handlers.get(SYNCED_EVENT)!({ payload: report({ unreadable: ["nodes/a.json.enc"] }) });
    expect(sync.unreadable).toEqual(["nodes/a.json.enc"]);
    // A report without unreadable items wipes the list, whether or not it brought anything in.
    await handlers.get(SYNCED_EVENT)!({ payload: report({ pushed: 1 }) });
    expect(sync.unreadable).toEqual([]);
    await handlers.get(SYNCED_EVENT)!({ payload: report({ pulled: 1, unreadable: ["x", "y"] }) });
    expect(sync.unreadable).toEqual(["x", "y"]);
    await handlers.get(SYNCED_EVENT)!({ payload: report({ pulled: 1 }) });
    expect(sync.unreadable).toEqual([]);
  });

  it("drops the unreadable list on dismiss, on lock and when sync is turned off", async () => {
    sync.synced(report({ unreadable: ["a"] }));
    expect(sync.unreadable).toEqual(["a"]);
    sync.dismissUnreadable();
    expect(sync.unreadable).toEqual([]);
    sync.synced(report({ unreadable: ["a"] }));
    sync.locked();
    expect(sync.unreadable).toEqual([]);
    sync.synced(report({ unreadable: ["a"] }));
    syncStatus.mockResolvedValue(st("off"));
    await sync.disable();
    expect(sync.unreadable).toEqual([]);
  });
});

describe("password banner across restarts", () => {
  const KEY = "helix-sync-pwchanged:v1";
  afterEach(() => vi.unstubAllGlobals());

  it("is kept per vault and comes back after a restart", () => {
    const store = fakeStorage();
    vi.stubGlobal("localStorage", store);
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(false);
    sync.synced(report({ password_changed: true }));
    expect(sync.passwordChanged).toBe(true);
    expect(store.map.get(KEY)).toBe("1");
    // A restart: the store starts empty, the vault is picked again.
    sync.clear();
    expect(sync.passwordChanged).toBe(false);
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
    // Another vault does not see it.
    sync.useVault("v2");
    expect(sync.passwordChanged).toBe(false);
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
  });

  it("a vault lock and clear() leave the stored flag alone", () => {
    const store = fakeStorage({ [KEY]: "1" });
    vi.stubGlobal("localStorage", store);
    sync.useVault("v1");
    sync.locked();
    expect(sync.passwordChanged).toBe(true);
    sync.clear();
    expect(store.map.get(KEY)).toBe("1");
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
  });

  it("dismissing removes the stored flag", () => {
    const store = fakeStorage({ [KEY]: "1" });
    vi.stubGlobal("localStorage", store);
    sync.useVault("v1");
    sync.dismissPassword();
    expect(sync.passwordChanged).toBe(false);
    expect(store.map.has(KEY)).toBe(false);
  });

  it("turning sync off removes the stored flag", async () => {
    const store = fakeStorage({ [KEY]: "1" });
    vi.stubGlobal("localStorage", store);
    syncStatus.mockResolvedValue(st("off"));
    sync.useVault("v1");
    await sync.disable();
    expect(sync.passwordChanged).toBe(false);
    expect(store.map.has(KEY)).toBe(false);
  });

  it("useVault with the same id keeps the in-memory flag when storage throws", () => {
    const boom = () => {
      throw new Error("no storage");
    };
    vi.stubGlobal("localStorage", { getItem: boom, setItem: boom, removeItem: boom });
    sync.useVault("v1");
    sync.synced(report({ password_changed: true }));
    expect(sync.passwordChanged).toBe(true);
    sync.locked();
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
  });

  it("an event before the first useVault is stored under that vault", () => {
    const store = fakeStorage();
    vi.stubGlobal("localStorage", store);
    sync.synced(report({ password_changed: true }));
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
    expect(store.map.get(KEY)).toBe("1");
  });

  it("switching to another vault loads that vault's stored value", () => {
    const store = fakeStorage({ [KEY]: "1" });
    vi.stubGlobal("localStorage", store);
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
    sync.useVault("v2");
    expect(sync.passwordChanged).toBe(false);
    sync.useVault("v1");
    expect(sync.passwordChanged).toBe(true);
  });

  it("without a vault or without storage it stays in memory", () => {
    sync.useVault("");
    sync.synced(report({ password_changed: true }));
    expect(sync.passwordChanged).toBe(true);
    sync.dismissPassword();
    expect(sync.passwordChanged).toBe(false);
  });
});
