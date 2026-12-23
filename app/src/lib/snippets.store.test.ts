import { beforeEach, describe, expect, it, vi } from "vitest";

// A Channel the test can push messages through.
const channels: { onmessage: (m: unknown) => void }[] = [];
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: (m: unknown) => void = () => {};
    constructor() {
      channels.push(this);
    }
  },
}));
vi.mock("./api", () => ({
  api: {
    snippetList: vi.fn(),
    snippetSave: vi.fn(),
    snippetDelete: vi.fn(),
    runStart: vi.fn(),
    runCancel: vi.fn(async () => {}),
    runRetry: vi.fn(async () => {}),
    runClose: vi.fn(async () => {}),
  },
}));

import { api } from "./api";
import { lastValues, library, runs, snippetsLocked } from "./snippets.svelte";
import type { RunEventMessage, RunTarget, Snippet } from "./types";

const snippetList = vi.mocked(api.snippetList);
const snippetSave = vi.mocked(api.snippetSave);
const snippetDelete = vi.mocked(api.snippetDelete);
const runStart = vi.mocked(api.runStart);
const runCancel = vi.mocked(api.runCancel);
const runRetry = vi.mocked(api.runRetry);
const runClose = vi.mocked(api.runClose);

const disk: Snippet = { id: "s1", name: "disk", body: "df -h {{path:/}}", dialect: "sh" };
const uptime: Snippet = { id: "s2", name: "Uptime", body: "uptime", dialect: "sh" };
const a: RunTarget = { type: "node", id: "a" };
const b: RunTarget = { type: "node", id: "b" };
const c: RunTarget = { type: "node", id: "c" };

function send(m: RunEventMessage, channel = channels[channels.length - 1]) {
  channel.onmessage(m);
}

const b64 = (s: string) => btoa(s);

beforeEach(() => {
  library.clear();
  lastValues.clear();
  runs.clear();
  channels.length = 0;
  for (const m of [snippetList, snippetSave, snippetDelete, runStart, runCancel, runRetry, runClose]) m.mockClear();
  runStart.mockReset();
});

describe("library", () => {
  it("loads, saves in name order and deletes", async () => {
    snippetList.mockResolvedValue([disk]);
    await library.load();
    expect(library.loaded).toBe(true);
    snippetSave.mockImplementation(async (s) => ({ ...s, name: s.name.trim() }));
    await library.save({ ...uptime, name: " Uptime " });
    expect(library.list.map((s) => s.name)).toEqual(["disk", "Uptime"]);
    await library.save({ ...disk, name: "zz" });
    expect(library.list.map((s) => s.name)).toEqual(["Uptime", "zz"]);
    snippetDelete.mockResolvedValue();
    await library.remove("s2");
    expect(library.list.map((s) => s.id)).toEqual(["s1"]);
  });

  it("is emptied on lock, also when a load was still on its way", async () => {
    let resolve: (l: Snippet[]) => void = () => {};
    snippetList.mockReturnValue(new Promise((r) => (resolve = r)));
    const loading = library.load();
    snippetsLocked();
    resolve([disk]);
    await loading;
    expect(library.list).toEqual([]);
    expect(library.loaded).toBe(false);
  });
});

describe("last values", () => {
  it("are kept per snippet and wiped on lock", () => {
    lastValues.set("s1", { path: "/var" });
    expect(lastValues.get("s1")).toEqual({ path: "/var" });
    snippetsLocked();
    expect(lastValues.get("s1")).toBeUndefined();
  });
});

describe("runs", () => {
  it("follows the events of each target", async () => {
    runStart.mockResolvedValue(7);
    await runs.start("tab", disk, { path: "/" }, [
      { label: "A", target: a },
      { label: "B", target: b },
    ]);
    expect(runStart).toHaveBeenCalledWith("s1", { path: "/" }, [a, b], channels[0]);
    const run = runs.get("tab")!;
    expect(run.runId).toBe(7);
    expect(run.name).toBe("disk");
    send({ target: 0, event: { type: "running" } });
    send({ target: 0, event: { type: "output", data: b64("hi\n") } });
    send({ target: 1, event: { type: "failed", error: { code: "auth_failed", message: "no" }, durationMs: 5 } });
    expect(run.rows[0].status.state).toBe("running");
    expect(run.rows[1].status).toEqual({ state: "failed", error: { code: "auth_failed", message: "no" }, durationMs: 5 });
    expect(new TextDecoder().decode(runs.output("tab", 0)!.chunks[0])).toBe("hi\n");
    expect(runs.activeCount()).toBe(1);
    send({ target: 0, event: { type: "exited", code: 0, durationMs: 10 } });
    expect(runs.activeCount()).toBe(0);
  });

  it("takes events that come before run_start answers", async () => {
    runStart.mockImplementation(async () => {
      send({ target: 0, event: { type: "running" } });
      return 1;
    });
    await runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    expect(runs.get("tab")!.rows[0].status.state).toBe("running");
  });

  it("keeps nothing when run_start fails", async () => {
    runStart.mockRejectedValue({ code: "snippet_not_found", message: "The snippet no longer exists" });
    await expect(runs.start("tab", disk, {}, [{ label: "A", target: a }])).rejects.toMatchObject({ code: "snippet_not_found" });
    expect(runs.get("tab")).toBeUndefined();
    expect(runs.list).toEqual([]);
  });

  it("tells listeners about output, and clears a row that runs again", async () => {
    runStart.mockResolvedValue(1);
    await runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    const seen: (string | null)[] = [];
    const off = runs.listen("tab", (_row, bytes) => seen.push(bytes && new TextDecoder().decode(bytes)));
    send({ target: 0, event: { type: "output", data: b64("one") } });
    send({ target: 0, event: { type: "queued" } });
    expect(runs.output("tab", 0)!.size).toBe(0);
    off();
    send({ target: 0, event: { type: "output", data: b64("two") } });
    expect(seen).toEqual(["one", null]);
  });

  it("cancels and retries by row, through the current run", async () => {
    runStart.mockResolvedValue(4);
    await runs.start("tab", disk, {}, [
      { label: "A", target: a },
      { label: "B", target: b },
    ]);
    runs.cancel("tab", 1);
    runs.cancel("tab");
    runs.retry("tab", 0);
    expect(runCancel.mock.calls).toEqual([
      [4, 1],
      [4, null],
    ]);
    expect(runRetry).toHaveBeenCalledWith(4, 0);
  });

  it("runs the failed rows again in a new run and maps its events back", async () => {
    runStart.mockResolvedValueOnce(1);
    await runs.start("tab", disk, { path: "/" }, [
      { label: "A", target: a },
      { label: "B", target: b },
      { label: "C", target: c },
    ]);
    const first = channels[0];
    send({ target: 0, event: { type: "exited", code: 0, durationMs: 1 } }, first);
    send({ target: 1, event: { type: "exited", code: 3, durationMs: 1 } }, first);
    send({ target: 2, event: { type: "cancelled", durationMs: null } }, first);
    runStart.mockResolvedValueOnce(2);
    await runs.again("tab", "failed", { path: "/tmp" });
    expect(runStart).toHaveBeenLastCalledWith("s1", { path: "/tmp" }, [b, c], channels[1]);
    expect(runClose).toHaveBeenCalledWith(1);
    const run = runs.get("tab")!;
    expect(run.runId).toBe(2);
    expect(run.values).toEqual({ path: "/tmp" });
    send({ target: 1, event: { type: "running" } }, channels[1]);
    expect(run.rows[2].status.state).toBe("running");
    // The old run's events no longer count.
    send({ target: 0, event: { type: "running" } }, first);
    expect(run.rows[0].status.state).toBe("exited");
    runs.cancel("tab", 2);
    expect(runCancel).toHaveBeenLastCalledWith(2, 1);
    runs.cancel("tab", 0);
    expect(runCancel).toHaveBeenCalledTimes(1);
  });

  it("shows why Run again could not start, and keeps the run", async () => {
    runStart.mockResolvedValueOnce(1);
    await runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    send({ target: 0, event: { type: "exited", code: 1, durationMs: 1 } });
    runStart.mockRejectedValueOnce({ code: "vault_locked", message: "The vault is locked" });
    await runs.again("tab", "all", {});
    const run = runs.get("tab")!;
    expect(run.error?.message).toBe("The vault is locked");
    expect(run.runId).toBe(1);
  });

  it("keeps following the old run after a rejected Run again (Trust host key… retries it)", async () => {
    runStart.mockResolvedValueOnce(1);
    await runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    const first = channels[0];
    const unknown = { code: "host_key_unknown", message: "Unknown host key" };
    send({ target: 0, event: { type: "failed", error: unknown, durationMs: 1 } }, first);
    runStart.mockRejectedValueOnce({ code: "snippet_not_found", message: "The snippet no longer exists" });
    await runs.again("tab", "all", {});
    const run = runs.get("tab")!;
    expect(run.runId).toBe(1);
    runs.retry("tab", 0);
    expect(runRetry).toHaveBeenCalledWith(1, 0);
    send({ target: 0, event: { type: "queued" } }, first);
    send({ target: 0, event: { type: "running" } }, first);
    expect(run.rows[0].status.state).toBe("running");
    send({ target: 0, event: { type: "exited", code: 0, durationMs: 5 } }, first);
    expect(run.rows[0].status).toEqual({ state: "exited", code: 0, durationMs: 5 });
  });

  it("shows why a retry was refused (a lock took its script)", async () => {
    runStart.mockResolvedValueOnce(1);
    await runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    const refused = {
      code: "invalid_input",
      message: "The values were cleared when the vault locked. Use Run again.",
    };
    runRetry.mockRejectedValueOnce(refused);
    await runs.retry("tab", 0);
    expect(runs.get("tab")!.error).toEqual(refused);
    // Run again starts over and clears it.
    runStart.mockResolvedValueOnce(2);
    await runs.again("tab", "all", {});
    expect(runs.get("tab")!.error).toBeNull();
  });

  it("forgets the Run again values of every run on lock, and keeps the output", async () => {
    runStart.mockResolvedValue(1);
    await runs.start("one", disk, { path: "/secret" }, [{ label: "A", target: a }]);
    await runs.start("two", uptime, {}, [{ label: "B", target: b }]);
    send({ target: 0, event: { type: "output", data: b64("x") } }, channels[0]);
    snippetsLocked();
    expect(runs.get("one")!.values).toBeNull();
    expect(runs.get("two")!.values).toBeNull();
    expect(runs.output("one", 0)!.size).toBe(1);
  });

  it("closes the backend run with the tab and ignores later events", async () => {
    runStart.mockResolvedValue(9);
    await runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    const ch = channels[0];
    runs.close("tab");
    expect(runClose).toHaveBeenCalledWith(9);
    expect(runs.get("tab")).toBeUndefined();
    ch.onmessage({ target: 0, event: { type: "running" } });
    expect(runs.activeCount()).toBe(0);
  });

  it("closes a run whose tab closed while it was starting", async () => {
    let resolve: (id: number) => void = () => {};
    runStart.mockReturnValue(new Promise((r) => (resolve = r)));
    const starting = runs.start("tab", disk, {}, [{ label: "A", target: a }]);
    runs.close("tab");
    resolve(3);
    await starting;
    expect(runClose).toHaveBeenCalledWith(3);
  });
});
