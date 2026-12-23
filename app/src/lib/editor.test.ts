import { describe, expect, it, vi } from "vitest";
import type { TransferHandle, TransferOptions, TransferResult } from "./edits";
import { Editor, type EditorDeps } from "./editor";
import type { FsEntry } from "./types";

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

function entry(size: number, modified: number): FsEntry {
  return {
    name: "x",
    kind: "file",
    link_target: null,
    resolved: null,
    size,
    modified,
    mode: null,
    owner: null,
    group: null,
    hidden: false,
  };
}

interface Job {
  from: string;
  to: string;
  opts: TransferOptions;
  finish: (r: TransferResult) => void;
}

function link(target: string): FsEntry {
  return { ...entry(5, 100), kind: "symlink", link_target: target, resolved: "file" };
}

/** What the server's realpath answers for a link; a missing key is a dangling link. */
const DANGLING = { code: "not_found", message: "No such file" };

function setup() {
  let dirs = 0;
  let server = entry(5, 100);
  const links = new Map<string, FsEntry>();
  const real = new Map<string, string>();
  const saves = new Map<string, () => void>();
  const downloads: Job[] = [];
  const uploads: Job[] = [];
  let locked = false;
  let count = 0;
  let unsent: string[] = [];
  const track = (list: Job[], from: string, to: string, opts: TransferOptions): TransferHandle => {
    const d = deferred<TransferResult>();
    list.push({ from, to, opts, finish: d.resolve });
    return { done: d.promise, cancel: vi.fn() };
  };
  const deps: EditorDeps = {
    api: {
      stat: vi.fn(async (path: string) => links.get(path) ?? server),
      realpath: vi.fn(async (path: string) => {
        const r = real.get(path);
        if (r === undefined) throw DANGLING;
        return r;
      }),
      tempDirCreate: vi.fn(async () => `/C:/tmp/${++dirs}`),
      tempDirRemove: vi.fn(async () => {}),
      openPath: vi.fn(async () => {}),
      watch: vi.fn(async (path: string, onChange: () => void) => {
        saves.set(path, onChange);
        return saves.size;
      }),
      unwatch: vi.fn(async () => {}),
    },
    locked: () => locked,
    download: vi.fn((from: string, to: string, opts: TransferOptions) => track(downloads, from, to, opts)),
    upload: vi.fn((from: string, to: string, opts: TransferOptions) => track(uploads, from, to, opts)),
    confirmUpload: vi.fn(async () => true),
    notice: vi.fn(),
    onCount: (n: number) => (count = n),
    onUnsent: (names: string[]) => (unsent = names),
  };
  const editor = new Editor(deps);
  return {
    deps,
    editor,
    downloads,
    uploads,
    save: (path: string) => saves.get(path)!(),
    setServer: (e: FsEntry) => (server = e),
    /** `path` is a symlink; the server's realpath of it is `resolved` (none: dangling). */
    setLink: (path: string, resolved?: string) => {
      links.set(path, link("whatever"));
      if (resolved !== undefined) real.set(path, resolved);
    },
    setLocked: (v: boolean) => (locked = v),
    count: () => count,
    unsent: () => unsent,
  };
}

const OK: TransferResult = { status: "done", copied: 1 };

async function opened(t: ReturnType<typeof setup>, path = "/etc/nginx.conf", choose = false) {
  const before = t.downloads.length;
  const p = t.editor.open([path], choose);
  await vi.waitFor(() => expect(t.downloads).toHaveLength(before + 1));
  t.downloads.at(-1)!.finish(OK);
  await p;
}

describe("Editor", () => {
  it("downloads into a new temp folder, watches and opens", async () => {
    const t = setup();
    await opened(t, "/etc/nginx.conf", true);
    expect(t.downloads[0]).toMatchObject({ from: "/etc/nginx.conf", to: "/C:/tmp/1", opts: { label: "Open nginx.conf" } });
    expect(t.deps.api.watch).toHaveBeenCalledWith("/C:/tmp/1/nginx.conf", expect.any(Function));
    expect(t.deps.api.openPath).toHaveBeenCalledWith("/C:/tmp/1/nginx.conf", true);
    expect(t.count()).toBe(1);
  });

  it("opens the existing copy again without downloading", async () => {
    const t = setup();
    await opened(t);
    await t.editor.open(["/etc/nginx.conf"], false);
    expect(t.downloads).toHaveLength(1);
    expect(t.deps.api.openPath).toHaveBeenCalledTimes(2);
  });

  it("opens nothing and removes the folder when the download fails", async () => {
    const t = setup();
    const p = t.editor.open(["/etc/nginx.conf"], false);
    await vi.waitFor(() => expect(t.downloads).toHaveLength(1));
    t.downloads[0].finish({ status: "failed", copied: 0 });
    await p;
    expect(t.deps.api.openPath).not.toHaveBeenCalled();
    expect(t.deps.api.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1");
    expect(t.count()).toBe(0);
  });

  it("uploads a save with Replace and remembers the new server state", async () => {
    const t = setup();
    await opened(t);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
    expect(t.uploads[0]).toMatchObject({
      from: "/C:/tmp/1/nginx.conf",
      to: "/etc",
      opts: { label: "Upload nginx.conf (edited)", autoReplace: true },
    });
    t.setServer(entry(9, 200));
    t.uploads[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.api.stat).toHaveBeenCalledTimes(3));
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(2));
    expect(t.deps.confirmUpload).not.toHaveBeenCalled();
  });

  it("asks before uploading over a server copy that changed", async () => {
    const t = setup();
    await opened(t);
    t.setServer(entry(7, 150));
    vi.mocked(t.deps.confirmUpload).mockResolvedValueOnce(false);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.deps.confirmUpload).toHaveBeenCalledWith("nginx.conf"));
    await new Promise((r) => setTimeout(r, 0));
    expect(t.uploads).toHaveLength(0);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
    expect(t.deps.confirmUpload).toHaveBeenCalledTimes(2);
  });

  it("asks when the server's copy changed while it was downloading", async () => {
    const t = setup();
    const p = t.editor.open(["/etc/nginx.conf"], false);
    await vi.waitFor(() => expect(t.downloads).toHaveLength(1));
    t.setServer(entry(7, 150));
    t.downloads[0].finish(OK);
    await p;
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.deps.confirmUpload).toHaveBeenCalledWith("nginx.conf"));
  });

  it("downloads nothing when the file cannot be looked up", async () => {
    const t = setup();
    vi.mocked(t.deps.api.stat).mockRejectedValueOnce({ code: "not_found", message: "No such file" });
    await t.editor.open(["/etc/gone.conf"], false);
    expect(t.downloads).toHaveLength(0);
    expect(t.deps.api.tempDirCreate).not.toHaveBeenCalled();
    expect(t.deps.notice).toHaveBeenCalledWith("No such file");
  });

  it("uploads exactly once more after saves during an upload", async () => {
    const t = setup();
    await opened(t);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
    t.save("/C:/tmp/1/nginx.conf");
    t.save("/C:/tmp/1/nginx.conf");
    t.uploads[0].finish(OK);
    await vi.waitFor(() => expect(t.uploads).toHaveLength(2));
    t.uploads[1].finish(OK);
    await new Promise((r) => setTimeout(r, 0));
    expect(t.uploads).toHaveLength(2);
  });

  it("retries on the next save after a failed upload", async () => {
    const t = setup();
    await opened(t);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
    t.uploads[0].finish({ status: "failed", copied: 0 });
    await new Promise((r) => setTimeout(r, 0));
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(2));
  });

  it("keeps a save made while locked until unlock", async () => {
    const t = setup();
    await opened(t);
    t.setLocked(true);
    t.save("/C:/tmp/1/nginx.conf");
    await new Promise((r) => setTimeout(r, 0));
    expect(t.uploads).toHaveLength(0);
    t.setLocked(false);
    t.editor.unlocked();
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
  });

  const CANCELLED: TransferResult = { status: "cancelled", copied: 0 };
  const settled = () => new Promise((r) => setTimeout(r, 0));

  /** A save whose upload is running. */
  async function uploading(t: ReturnType<typeof setup>) {
    await opened(t);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
  }

  it("uploads again after unlock when a lock cancelled the upload", async () => {
    const t = setup();
    await uploading(t);
    t.setLocked(true);
    t.uploads[0].finish(CANCELLED);
    await settled();
    expect(t.unsent()).toEqual(["/etc/nginx.conf"]);
    t.setLocked(false);
    t.editor.unlocked();
    await vi.waitFor(() => expect(t.uploads).toHaveLength(2));
    t.uploads[1].finish(OK);
    await vi.waitFor(() => expect(t.unsent()).toEqual([]));
  });

  it("uploads again after unlock when the upload was cancelled before the lock was known", async () => {
    const t = setup();
    await uploading(t);
    t.uploads[0].finish(CANCELLED);
    await settled();
    t.editor.unlocked();
    await vi.waitFor(() => expect(t.uploads).toHaveLength(2));
  });

  it("uploads again after unlock when the upload threw", async () => {
    const t = setup();
    await opened(t);
    vi.mocked(t.deps.api.stat).mockRejectedValueOnce({ code: "disconnected", message: "Not connected" });
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.deps.notice).toHaveBeenCalled());
    await settled();
    t.editor.unlocked();
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
  });

  it("reports a save as unsent until its upload succeeded", async () => {
    const t = setup();
    await uploading(t);
    expect(t.unsent()).toEqual(["/etc/nginx.conf"]);
    // Unlocking meanwhile does not start a second upload of the file.
    t.editor.unlocked();
    await settled();
    expect(t.uploads).toHaveLength(1);
    t.uploads[0].finish(OK);
    await vi.waitFor(() => expect(t.unsent()).toEqual([]));
    t.editor.unlocked();
    await settled();
    expect(t.uploads).toHaveLength(1);
  });

  it("stays unsent when a save arrived during the upload", async () => {
    const t = setup();
    await uploading(t);
    t.setLocked(true);
    t.save("/C:/tmp/1/nginx.conf");
    t.uploads[0].finish(OK);
    await settled();
    expect(t.unsent()).toEqual(["/etc/nginx.conf"]);
  });

  it("does not ask again at unlock after the upload was declined", async () => {
    const t = setup();
    await opened(t);
    t.setServer(entry(7, 150));
    vi.mocked(t.deps.confirmUpload).mockResolvedValueOnce(false);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.deps.confirmUpload).toHaveBeenCalled());
    await settled();
    t.editor.unlocked();
    await settled();
    expect(t.deps.confirmUpload).toHaveBeenCalledTimes(1);
    expect(t.uploads).toHaveLength(0);
    expect(t.unsent()).toEqual(["/etc/nginx.conf"]);
  });

  it("forgets the unsent files on close", async () => {
    const t = setup();
    await uploading(t);
    t.editor.close();
    expect(t.unsent()).toEqual([]);
  });

  it("does not upload again at unlock after the user cancelled the upload", async () => {
    const t = setup();
    await uploading(t);
    t.uploads[0].finish({ ...CANCELLED, byUser: true });
    await settled();
    t.editor.unlocked();
    await settled();
    expect(t.uploads).toHaveLength(1);
    expect(t.unsent()).toEqual(["/etc/nginx.conf"]);
  });

  it("says nothing about an upload the lock refused, and uploads it after unlock", async () => {
    const t = setup();
    await opened(t);
    vi.mocked(t.deps.api.stat).mockRejectedValueOnce({ code: "vault_locked", message: "The vault is locked" });
    t.save("/C:/tmp/1/nginx.conf");
    await settled();
    expect(t.deps.notice).not.toHaveBeenCalled();
    t.editor.unlocked();
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
  });

  it("still opens the file when watching fails, and says so", async () => {
    const t = setup();
    vi.mocked(t.deps.api.watch).mockRejectedValueOnce({ code: "io", message: "no watcher" });
    await opened(t);
    expect(t.deps.notice).toHaveBeenCalledWith("Changes to nginx.conf will not be uploaded: no watcher");
    expect(t.deps.api.openPath).toHaveBeenCalled();
  });

  it("does not report a failed upload when only the stat afterwards fails", async () => {
    const t = setup();
    await opened(t);
    t.save("/C:/tmp/1/nginx.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
    vi.mocked(t.deps.api.stat).mockRejectedValueOnce({ code: "io", message: "gone" });
    t.uploads[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.api.stat).toHaveBeenCalledTimes(3));
    await new Promise((r) => setTimeout(r, 0));
    expect(t.deps.notice).not.toHaveBeenCalled();
  });

  it("does not launch when the editor closes while the watch is starting", async () => {
    const t = setup();
    const w = deferred<number>();
    vi.mocked(t.deps.api.watch).mockImplementationOnce(() => w.promise);
    const p = t.editor.open(["/etc/nginx.conf"], false);
    await vi.waitFor(() => expect(t.downloads).toHaveLength(1));
    t.downloads[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.api.watch).toHaveBeenCalled());
    t.editor.close();
    w.resolve(1);
    await p;
    expect(t.deps.api.openPath).not.toHaveBeenCalled();
  });

  it("does not open anything after close", async () => {
    const t = setup();
    t.editor.close();
    await t.editor.open(["/etc/nginx.conf"], false);
    expect(t.downloads).toHaveLength(0);
  });

  it("edits the target of a symlink, so the link stays a link", async () => {
    const t = setup();
    t.setLink("/etc/nginx/site.conf", "/srv/conf/site-real.conf");
    await opened(t, "/etc/nginx/site.conf");
    expect(t.downloads[0]).toMatchObject({ from: "/srv/conf/site-real.conf", to: "/C:/tmp/1" });
    expect(t.deps.api.openPath).toHaveBeenCalledWith("/C:/tmp/1/site-real.conf", false);
    t.save("/C:/tmp/1/site-real.conf");
    await vi.waitFor(() => expect(t.uploads).toHaveLength(1));
    expect(t.uploads[0]).toMatchObject({ from: "/C:/tmp/1/site-real.conf", to: "/srv/conf" });
    expect(t.deps.api.stat).toHaveBeenLastCalledWith("/srv/conf/site-real.conf");
    // Still known by the path the user opened.
    await t.editor.open(["/etc/nginx/site.conf"], false);
    expect(t.downloads).toHaveLength(1);
  });

  it("opens the path the server's realpath gives, also through a linked folder", async () => {
    const t = setup();
    t.setLink("/etc/via/a.conf", "/etc/real/b.conf");
    await opened(t, "/etc/via/a.conf");
    expect(t.deps.api.realpath).toHaveBeenCalledWith("/etc/via/a.conf");
    expect(t.downloads[0].from).toBe("/etc/real/b.conf");
  });

  it("reports a link whose realpath fails and downloads nothing", async () => {
    const t = setup();
    t.setLink("/etc/dead.conf");
    await t.editor.open(["/etc/dead.conf"], false);
    expect(t.downloads).toHaveLength(0);
    expect(t.deps.notice).toHaveBeenCalledWith("No such file");
    expect(t.deps.api.tempDirCreate).not.toHaveBeenCalled();
  });

  it("opens a copy Windows had to rename, but does not upload it under the wrong name", async () => {
    const t = setup();
    const p = t.editor.open(["/srv/a:b.txt"], false);
    await vi.waitFor(() => expect(t.downloads).toHaveLength(1));
    t.downloads[0].opts.onRenamed!("/srv/a:b.txt", "/C:/tmp/1/a_b.txt");
    t.downloads[0].finish(OK);
    await p;
    expect(t.deps.api.openPath).toHaveBeenCalledWith("/C:/tmp/1/a_b.txt", false);
    expect(t.deps.api.watch).not.toHaveBeenCalled();
    expect(t.deps.notice).toHaveBeenCalledWith(
      "a:b.txt is named a_b.txt on this computer, so changes to it will not be uploaded",
    );
    // Opening it again shows the same copy.
    await t.editor.open(["/srv/a:b.txt"], false);
    expect(t.downloads).toHaveLength(1);
    expect(t.deps.api.openPath).toHaveBeenLastCalledWith("/C:/tmp/1/a_b.txt", false);
  });

  it("does not count a renamed copy as being edited, and still removes its folder on close", async () => {
    const t = setup();
    const p = t.editor.open(["/srv/a:b.txt"], false);
    await vi.waitFor(() => expect(t.downloads).toHaveLength(1));
    t.downloads[0].opts.onRenamed!("/srv/a:b.txt", "/C:/tmp/1/a_b.txt");
    t.downloads[0].finish(OK);
    await p;
    expect(t.count()).toBe(0);
    t.editor.close();
    expect(t.deps.api.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1");
  });

  it("counts only the watched copy next to a renamed one", async () => {
    const t = setup();
    await opened(t, "/etc/a.conf");
    const p = t.editor.open(["/srv/a:b.txt"], false);
    await vi.waitFor(() => expect(t.downloads).toHaveLength(2));
    t.downloads[1].opts.onRenamed!("/srv/a:b.txt", "/C:/tmp/2/a_b.txt");
    t.downloads[1].finish(OK);
    await p;
    expect(t.count()).toBe(1);
  });

  it("close stops the watches and removes the copies", async () => {
    const t = setup();
    await opened(t, "/etc/a.conf");
    await opened(t, "/etc/b.conf");
    t.editor.close();
    expect(t.deps.api.unwatch).toHaveBeenCalledTimes(2);
    expect(t.deps.api.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1");
    expect(t.deps.api.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/2");
    expect(t.count()).toBe(0);
  });
});
