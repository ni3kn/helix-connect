import { describe, expect, it, vi } from "vitest";
import { DragOut, dragOutText, type DragOutDeps } from "./dragOut";
import { DRAG_LIMIT, type TransferOptions, type TransferResult } from "./edits";

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

interface Job {
  sources: string[];
  dir: string;
  opts: TransferOptions;
  finish: (r: TransferResult) => void;
  cancel: ReturnType<typeof vi.fn>;
}

function setup(autoStart = true) {
  let dirs = 0;
  let clock = 0;
  const jobs: Job[] = [];
  const states: unknown[] = [];
  const deps: DragOutDeps = {
    now: () => clock,
    tempDirCreate: vi.fn(async () => `/C:/tmp/${++dirs}`),
    tempDirRemove: vi.fn(async () => {}),
    toNative: vi.fn(async (paths: string[]) => paths.map((p) => p.slice(1).replaceAll("/", "\\"))),
    download: vi.fn((sources: string[], dir: string, opts: TransferOptions) => {
      const d = deferred<TransferResult>();
      const cancel = vi.fn(() => d.resolve({ status: "cancelled", copied: 0 }));
      jobs.push({ sources, dir, opts, finish: d.resolve, cancel });
      return { done: d.promise, cancel };
    }),
    startDrag: vi.fn(async () => {}),
    handOff: vi.fn(),
    notice: vi.fn(),
    onState: vi.fn((s: unknown) => states.push(s)),
  };
  return { deps, jobs, states, out: new DragOut(deps, autoStart), advance: (ms: number) => (clock += ms) };
}

/** Drags `paths` until their copy is ready, then releases inside the window. */
async function ready(t: ReturnType<typeof setup>, paths: string[]) {
  const before = t.jobs.length;
  t.out.begin(7, paths);
  await vi.waitFor(() => expect(t.jobs).toHaveLength(before + 1));
  t.jobs.at(-1)!.finish(OK);
  await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
  t.out.end();
}

const OK: TransferResult = { status: "done", copied: 2 };
const tick = () => new Promise((r) => setTimeout(r, 0));

describe("DragOut", () => {
  it("downloads hidden into a temp folder and drags the copy out on leave", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a.txt", "/srv/b.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    expect(t.jobs[0]).toMatchObject({ sources: ["/srv/a.txt", "/srv/b.txt"], dir: "/C:/tmp/1", opts: { hidden: true } });
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    t.out.leave();
    expect(t.deps.handOff).toHaveBeenCalled();
    expect(t.deps.startDrag).toHaveBeenCalledWith(["C:\\tmp\\1\\a.txt", "C:\\tmp\\1\\b.txt"]);
  });

  it("reports progress and starts the drag once ready when the pointer already left", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].opts.onPlanned!(1000);
    t.jobs[0].opts.onProgress!(400, 1000);
    expect(t.states.at(-1)).toEqual({ kind: "preparing", percent: 40 });
    t.out.leave();
    expect(t.deps.startDrag).not.toHaveBeenCalled();
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.startDrag).toHaveBeenCalledTimes(1));
  });

  it("without auto start only a ready copy is dragged out", async () => {
    const t = setup(false);
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.out.leave();
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    expect(t.deps.startDrag).not.toHaveBeenCalled();
  });

  it("cancels a selection over the limit and remembers it", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/big"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].opts.onPlanned!(DRAG_LIMIT + 1);
    expect(t.jobs[0].cancel).toHaveBeenCalled();
    await vi.waitFor(() => expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1"));
    expect(t.states.at(-1)).toEqual({ kind: "too_large" });
    t.out.end();
    t.out.begin(7, ["/srv/big"]);
    expect(t.states.at(-1)).toEqual({ kind: "too_large" });
    await tick();
    expect(t.jobs).toHaveLength(1);
  });

  it("a release inside the window cancels the preparation", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.out.end();
    expect(t.jobs[0].cancel).toHaveBeenCalled();
    await vi.waitFor(() => expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1"));
    expect(t.deps.notice).not.toHaveBeenCalled();
  });

  it("a release outside keeps downloading, and the next drag uses the copy", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.out.leave();
    t.out.end();
    expect(t.deps.notice).toHaveBeenCalledWith("Drag again once the download is ready");
    expect(t.jobs[0].cancel).not.toHaveBeenCalled();
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.notice).toHaveBeenCalledWith("Ready: drag the selection out again"));
    expect(t.deps.startDrag).not.toHaveBeenCalled();
    t.out.begin(7, ["/srv/a.txt"]);
    expect(t.states.at(-1)).toEqual({ kind: "ready" });
    t.out.leave();
    expect(t.deps.startDrag).toHaveBeenCalledTimes(1);
    expect(t.jobs).toHaveLength(1);
  });

  it("a failed OS drag keeps the copy and says so", async () => {
    const t = setup();
    vi.mocked(t.deps.startDrag).mockRejectedValueOnce("no drag source");
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    t.out.leave();
    await vi.waitFor(() => expect(t.deps.notice).toHaveBeenCalledWith("Dragging out failed: no drag source"));
    t.out.begin(7, ["/srv/a.txt"]);
    expect(t.states.at(-1)).toEqual({ kind: "ready" });
  });

  it("dispose cancels and removes every copy", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    t.out.end();
    t.out.begin(7, ["/srv/b.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(2));
    t.out.dispose();
    expect(t.jobs[1].cancel).toHaveBeenCalled();
    await vi.waitFor(() => expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/2"));
    expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1");
  });
});

describe("DragOut fix round 1", () => {
  it("tells a waiting drag that the download failed", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.out.leave();
    t.out.end();
    t.jobs[0].finish({ status: "failed", copied: 0 });
    await vi.waitFor(() => expect(t.deps.notice).toHaveBeenCalledWith("Could not prepare the files for dragging out"));
  });

  it("tells a waiting drag that the download is not started", async () => {
    const t = setup();
    vi.mocked(t.deps.download).mockReturnValueOnce(null);
    vi.mocked(t.deps.tempDirCreate).mockImplementationOnce(async () => {
      await tick();
      return "/C:/tmp/9";
    });
    t.out.begin(7, ["/srv/a.txt"]);
    t.out.leave();
    t.out.end();
    await vi.waitFor(() => expect(t.deps.notice).toHaveBeenCalledWith("Could not prepare the files for dragging out"));
  });

  it("tells a waiting drag that the selection is too large", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/big"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.out.leave();
    t.out.end();
    t.jobs[0].opts.onPlanned!(DRAG_LIMIT + 1);
    await vi.waitFor(() => expect(t.deps.notice).toHaveBeenCalledWith("Too large to drag out — use the local pane"));
  });

  it("does not start a second download while the first copy is being stored", async () => {
    const t = setup();
    const native = deferred<string[]>();
    vi.mocked(t.deps.toNative).mockReturnValueOnce(native.promise);
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.toNative).toHaveBeenCalled());
    t.out.begin(7, ["/srv/a.txt"]);
    native.resolve(["C:\\tmp\\1\\a.txt"]);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    expect(t.jobs).toHaveLength(1);
    expect(t.deps.tempDirRemove).not.toHaveBeenCalled();
  });

  it("does not ask to drag again after a too-large selection", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/big"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].opts.onPlanned!(DRAG_LIMIT + 1);
    t.out.leave();
    t.out.end();
    expect(t.deps.notice).not.toHaveBeenCalledWith("Drag again once the download is ready");
  });

  it("stays quiet when a cancelled preparation errors", async () => {
    const t = setup();
    let rejectNative!: (e: unknown) => void;
    const native = new Promise<string[]>((_, reject) => (rejectNative = reject));
    vi.mocked(t.deps.toNative).mockReturnValueOnce(native);
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.deps.toNative).toHaveBeenCalled());
    t.out.end();
    rejectNative("boom");
    await tick();
    await tick();
    expect(t.deps.notice).not.toHaveBeenCalled();
  });
});

describe("DragOut renamed names", () => {
  it("drags the copy under the name Windows gave it", async () => {
    const t = setup();
    t.out.begin(7, ["/srv/a:b.txt", "/srv/c.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].opts.onRenamed!("/srv/a:b.txt", "/C:/tmp/1/a_b.txt");
    t.jobs[0].opts.onRenamed!("/srv/dir/x:y", "/C:/tmp/1/dir/x_y");
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    t.out.leave();
    expect(t.deps.startDrag).toHaveBeenCalledWith(["C:\\tmp\\1\\a_b.txt", "C:\\tmp\\1\\c.txt"]);
  });
});

describe("DragOut stale copies", () => {
  it("invalidate drops the ready copies and what was too large, not a running download", async () => {
    const t = setup();
    await ready(t, ["/srv/a.txt"]);
    t.out.begin(7, ["/srv/big"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(2));
    t.jobs[1].opts.onPlanned!(DRAG_LIMIT + 1);
    t.out.end();
    t.out.begin(7, ["/srv/c.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(3));
    t.out.invalidate();
    expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1");
    expect(t.jobs[2].cancel).not.toHaveBeenCalled();
    t.jobs[2].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    t.out.end();
    t.out.begin(7, ["/srv/a.txt"]);
    expect(t.states.at(-1)).toEqual({ kind: "preparing", percent: 0 });
    await vi.waitFor(() => expect(t.jobs).toHaveLength(4));
    t.out.end();
    t.out.begin(7, ["/srv/big"]);
    expect(t.states.at(-1)).toEqual({ kind: "preparing", percent: 0 });
  });

  it("invalidate keeps a copy the OS is dragging until that drag ends", async () => {
    const t = setup();
    const drag = deferred<void>();
    vi.mocked(t.deps.startDrag).mockReturnValueOnce(drag.promise);
    t.out.begin(7, ["/srv/a.txt"]);
    await vi.waitFor(() => expect(t.jobs).toHaveLength(1));
    t.jobs[0].finish(OK);
    await vi.waitFor(() => expect(t.states.at(-1)).toEqual({ kind: "ready" }));
    t.out.leave();
    t.out.invalidate();
    await tick();
    expect(t.deps.tempDirRemove).not.toHaveBeenCalled();
    drag.resolve();
    await vi.waitFor(() => expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1"));
  });

  it("downloads again when the copy is older than a minute", async () => {
    const t = setup();
    await ready(t, ["/srv/a.txt"]);
    t.advance(59_000);
    t.out.begin(7, ["/srv/a.txt"]);
    expect(t.states.at(-1)).toEqual({ kind: "ready" });
    t.out.end();
    t.advance(2_000);
    t.out.begin(7, ["/srv/a.txt"]);
    expect(t.states.at(-1)).toEqual({ kind: "preparing", percent: 0 });
    expect(t.deps.tempDirRemove).toHaveBeenCalledWith("/C:/tmp/1");
    await vi.waitFor(() => expect(t.jobs).toHaveLength(2));
  });
});

describe("dragOutText", () => {
  it("describes each state", () => {
    expect(dragOutText({ kind: "preparing", percent: 40 })).toBe("Preparing… 40%");
    expect(dragOutText({ kind: "too_large" })).toBe("Too large to drag out — use the local pane");
    expect(dragOutText({ kind: "failed" })).toBe("Could not prepare the files for dragging out");
    expect(dragOutText({ kind: "ready" })).toBe("Release to copy here");
  });
});
