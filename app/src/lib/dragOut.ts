import { baseName, DRAG_LIMIT, dragKey, type TransferHandle, type TransferOptions } from "./edits";
import { errorMessage } from "./errors";
import { joinPath } from "./files";

/**
 * Whether a drag that leaves the window before its download is ready starts the OS drag
 * once it is ready (plan 3b, Task 1 spike). False: only a ready copy can be dragged out.
 */
export const AUTO_START = true;

/** A ready copy older than this is downloaded again: the server's file may have changed. */
export const COPY_MAX_AGE = 60_000;

export type DragOutState =
  | { kind: "preparing"; percent: number }
  | { kind: "ready" }
  | { kind: "too_large" }
  | { kind: "failed" };

export function dragOutText(state: DragOutState): string {
  switch (state.kind) {
    case "preparing":
      return `Preparing… ${state.percent}%`;
    case "too_large":
      return "Too large to drag out — use the local pane";
    case "failed":
      return "Could not prepare the files for dragging out";
    case "ready":
      return "Release to copy here";
  }
}

export interface DragOutDeps {
  tempDirCreate(): Promise<string>;
  tempDirRemove(dir: string): Promise<void>;
  toNative(paths: string[]): Promise<string[]>;
  /** A hidden download of `sources` into `localDir`; null if it could not start. */
  download(sources: string[], localDir: string, opts: TransferOptions): TransferHandle | null;
  /** The OS drag of these native paths; resolves when it ends. */
  startDrag(native: string[]): Promise<void>;
  /** The OS takes over: end the in-app drag. */
  handOff(): void;
  notice(message: string): void;
  onState(state: DragOutState | null): void;
  /** Milliseconds now; `Date.now` by default. */
  now?: () => number;
}

interface Prep {
  key: string;
  dir: string | null;
  handle: TransferHandle | null;
  bytes: number;
  done: number;
  tooLarge: boolean;
}

/**
 * Drags remote files out to the OS: a drag in the remote pane starts downloading the
 * selection into a temp folder, and once the pointer leaves the window with a ready
 * copy the OS drag starts. Ready copies are reused for a minute, until something is
 * uploaded or the remote pane is refreshed (`invalidate`), or until the tab closes.
 */
export class DragOut {
  private copies = new Map<string, { dir: string; native: string[]; createdAt: number }>();
  private tooLarge = new Set<string>();
  private prep: Prep | null = null;
  /** The selection of the drag in progress; null when there is none. */
  private key: string | null = null;
  private outside = false;
  private state: DragOutState | null = null;
  /** A selection still downloading after a release outside the window. */
  private waiting: string | null = null;
  private disposed = false;
  /** Folders of copies the OS is dragging now, and those of them to remove afterwards. */
  private dragging = new Set<string>();
  private stale = new Set<string>();

  constructor(
    private deps: DragOutDeps,
    private autoStart = AUTO_START,
  ) {}

  /** A drag of `paths` began in the remote pane. */
  begin(sessionId: number, paths: string[]): void {
    const key = dragKey(sessionId, paths);
    this.key = key;
    this.outside = false;
    const copy = this.copies.get(key);
    if (copy && this.now() - copy.createdAt > COPY_MAX_AGE) {
      this.copies.delete(key);
      this.deps.tempDirRemove(copy.dir).catch(() => {});
    } else if (copy) {
      return this.set({ kind: "ready" });
    }
    if (this.tooLarge.has(key)) return this.set({ kind: "too_large" });
    if (this.prep?.key === key) {
      this.waiting = null;
      return this.set(this.progress(this.prep));
    }
    this.cancelPrep();
    const prep: Prep = { key, dir: null, handle: null, bytes: 0, done: 0, tooLarge: false };
    this.prep = prep;
    this.set({ kind: "preparing", percent: 0 });
    void this.prepare(prep, paths);
  }

  /** The pointer left the window with the button down. */
  leave(): void {
    if (this.key === null) return;
    this.outside = true;
    if (this.state?.kind === "ready") this.launch();
  }

  /** The pointer came back into the window. */
  enter(): void {
    this.outside = false;
  }

  /** The in-app drag ended (released, Escape) without an OS drag. */
  end(): void {
    const key = this.key;
    if (key === null) return;
    this.key = null;
    this.set(null);
    if (this.prep?.key !== key) return;
    if (this.outside) {
      if (this.prep.tooLarge) return;
      this.waiting = key;
      this.deps.notice("Drag again once the download is ready");
    } else {
      this.cancelPrep();
    }
  }

  /**
   * The server's files may have changed (an upload, a refresh): forget the ready copies
   * and what was too large. A download in progress goes on.
   */
  invalidate(): void {
    for (const copy of this.copies.values()) {
      // A copy being dragged out right now goes once that drag ends.
      if (this.dragging.has(copy.dir)) this.stale.add(copy.dir);
      else this.deps.tempDirRemove(copy.dir).catch(() => {});
    }
    this.copies.clear();
    this.tooLarge.clear();
  }

  /** The tab closes. */
  dispose(): void {
    this.disposed = true;
    this.key = null;
    this.cancelPrep();
    this.removeCopies();
  }

  private removeCopies() {
    for (const copy of this.copies.values()) this.deps.tempDirRemove(copy.dir).catch(() => {});
    this.copies.clear();
  }

  private now(): number {
    return (this.deps.now ?? Date.now)();
  }

  private async prepare(prep: Prep, paths: string[]) {
    try {
      prep.dir = await this.deps.tempDirCreate();
      if (this.prep !== prep) return this.discard(prep);
      // Copies that got a name Windows can store (`a:b.txt` as `a_b.txt`).
      const renamed = new Map<string, string>();
      prep.handle = this.deps.download(paths, prep.dir, {
        hidden: true,
        onRenamed: (from, to) => renamed.set(from, to),
        onPlanned: (bytes) => {
          prep.bytes = bytes;
          if (bytes > DRAG_LIMIT) {
            prep.tooLarge = true;
            this.tooLarge.add(prep.key);
            if (this.key === prep.key) this.set({ kind: "too_large" });
            prep.handle?.cancel();
          } else {
            this.update(prep);
          }
        },
        onProgress: (done) => {
          prep.done = done;
          this.update(prep);
        },
      });
      if (!prep.handle) {
        // Not connected; FileBrowser already said so.
        this.prep = null;
        this.discard(prep);
        this.fail(prep, "failed");
        return;
      }
      const result = await prep.handle.done;
      if (this.prep !== prep) return this.discard(prep);
      if (prep.tooLarge || result.status !== "done" || result.copied === 0) {
        this.prep = null;
        this.discard(prep);
        this.fail(prep, prep.tooLarge ? "too_large" : "failed");
        return;
      }
      const dir = prep.dir;
      const native = await this.deps.toNative(paths.map((p) => renamed.get(p) ?? joinPath(dir, baseName(p))));
      // `prep` stays current until the copy is stored, so a begin() of the same selection waits for it.
      if (this.prep !== prep || this.disposed || this.copies.has(prep.key)) return this.discard(prep);
      this.prep = null;
      this.copies.set(prep.key, { dir, native, createdAt: this.now() });
      if (this.key === prep.key) {
        this.set({ kind: "ready" });
        if (this.outside && this.autoStart) this.launch();
      } else if (this.waiting === prep.key) {
        this.waiting = null;
        this.deps.notice("Ready: drag the selection out again");
      }
    } catch (e) {
      if (this.prep === prep) this.prep = null;
      this.discard(prep);
      if (this.key === prep.key) this.set({ kind: "failed" });
      if (!this.disposed && (this.key === prep.key || this.waiting === prep.key)) {
        this.waiting = null;
        this.deps.notice(`Dragging out failed: ${errorMessage(e)}`);
      }
    }
  }

  /** The preparation ended without a copy: show it, or tell a drag that was waiting for it. */
  private fail(prep: Prep, kind: "failed" | "too_large") {
    if (this.key === prep.key) this.set({ kind });
    if (this.waiting === prep.key) {
      this.waiting = null;
      this.deps.notice(dragOutText({ kind }));
    }
  }

  private launch() {
    const copy = this.key === null ? undefined : this.copies.get(this.key);
    if (!copy) return;
    this.key = null;
    this.set(null);
    this.deps.handOff();
    this.dragging.add(copy.dir);
    this.deps
      .startDrag(copy.native)
      .catch((e) => this.deps.notice(`Dragging out failed: ${errorMessage(e)}`))
      .finally(() => {
        this.dragging.delete(copy.dir);
        if (this.stale.delete(copy.dir)) this.deps.tempDirRemove(copy.dir).catch(() => {});
      });
  }

  private cancelPrep() {
    const prep = this.prep;
    this.prep = null;
    this.waiting = null;
    // `prepare` notices it is no longer current and removes the folder.
    prep?.handle?.cancel();
  }

  private discard(prep: Prep) {
    if (prep.dir) this.deps.tempDirRemove(prep.dir).catch(() => {});
  }

  private update(prep: Prep) {
    if (this.prep === prep && this.key === prep.key && !prep.tooLarge) this.set(this.progress(prep));
  }

  private progress(prep: Prep): DragOutState {
    const percent = prep.bytes > 0 ? Math.min(100, Math.round((prep.done / prep.bytes) * 100)) : 0;
    return { kind: "preparing", percent };
  }

  private set(state: DragOutState | null) {
    this.state = state;
    this.deps.onState(state);
  }
}
