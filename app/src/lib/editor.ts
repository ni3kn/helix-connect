import {
  baseName,
  changedOnServer,
  SaveGate,
  stampOf,
  type Stamp,
  type TransferHandle,
  type TransferOptions,
} from "./edits";
import { errorMessage, isApiError } from "./errors";
import { joinPath, parentPath } from "./files";
import type { FsEntry } from "./types";

export interface EditorApi {
  /** Stat on the current remote session; rejects when not connected. */
  stat(remotePath: string): Promise<FsEntry>;
  /** The server's absolute path with all symlinks resolved; rejects e.g. for a dangling link. */
  realpath(remotePath: string): Promise<string>;
  tempDirCreate(): Promise<string>;
  tempDirRemove(dir: string): Promise<void>;
  openPath(path: string, choose: boolean): Promise<void>;
  watch(path: string, onChange: () => void): Promise<number>;
  unwatch(id: number): Promise<void>;
}

export interface EditorDeps {
  api: EditorApi;
  locked(): boolean;
  /** Copies `remotePath` into the local folder `localDir`; null if it could not start. */
  download(remotePath: string, localDir: string, opts: TransferOptions): TransferHandle | null;
  /** Copies the local file into the remote folder `remoteDir`; null if it could not start. */
  upload(localPath: string, remoteDir: string, opts: TransferOptions): TransferHandle | null;
  /** The server's copy changed since it was opened: true uploads anyway. */
  confirmUpload(name: string): Promise<boolean>;
  notice(message: string): void;
  /** How many files are open in an editor, after each change. */
  onCount(count: number): void;
  /** Remote paths of the files with a save that did not reach the server, after each change. */
  onUnsent(names: string[]): void;
}

interface Edited {
  /** The path the user opened. */
  remote: string;
  /** The file that is downloaded and replaced: `remote`, or where its symlink points. */
  target: string;
  dir: string;
  local: string;
  known: Stamp;
  watch: number | null;
  gate: SaveGate;
  /** Saves reported so far, and how many of those the last successful upload covered. */
  saves: number;
  sent: number;
  /** The last upload failed, or was cancelled but not by the user: try again at the next unlock. */
  retry: boolean;
}

/**
 * Remote files opened in another program: downloaded into a temp folder, watched, and
 * uploaded again on each save.
 */
export class Editor {
  private files = new Map<string, Edited>();
  private opening = new Set<string>();
  private closed = false;

  constructor(private deps: EditorDeps) {}

  /** Opens remote files with their programs (`choose`: the "Open with" dialog). */
  async open(paths: string[], choose: boolean): Promise<void> {
    await Promise.all(paths.map((p) => this.openOne(p, choose)));
  }

  /** The vault unlocked: upload what was saved meanwhile, or lost to the lock. */
  unlocked(): void {
    for (const file of this.files.values()) {
      // `retry` too: a lock cancels a running upload, at times before `locked()` says so.
      if (file.gate.unlocked() || (file.retry && file.gate.saved(false))) void this.upload(file);
    }
  }

  /** The tab closes: stop watching and remove the local copies. */
  close(): void {
    this.closed = true;
    for (const file of this.files.values()) {
      if (file.watch !== null) this.deps.api.unwatch(file.watch).catch(() => {});
      this.deps.api.tempDirRemove(file.dir).catch(() => {});
    }
    this.files.clear();
    this.deps.onCount(0);
    this.deps.onUnsent([]);
  }

  private async openOne(remote: string, choose: boolean) {
    const existing = this.files.get(remote);
    if (existing) {
      await this.launch(existing.local, choose);
      return;
    }
    if (this.closed || this.opening.has(remote)) return;
    this.opening.add(remote);
    const name = baseName(remote);
    let dir: string | null = null;
    try {
      // A symlink is edited where it points, so uploading never replaces the link itself.
      // The server resolves the link, also when it runs through a folder that is a link.
      let target = remote;
      let entry = await this.deps.api.stat(target);
      if (entry.kind === "symlink") {
        target = await this.deps.api.realpath(target);
        entry = await this.deps.api.stat(target);
      }
      if (this.closed) return;
      dir = await this.deps.api.tempDirCreate();
      if (this.closed) return;
      // A name Windows cannot store (`a:b.txt`) is saved under another one (`a_b.txt`).
      let renamed: string | null = null;
      const handle = this.deps.download(target, dir, {
        label: `Open ${name}`,
        onRenamed: (from, to) => {
          if (from === target) renamed = to;
        },
      });
      if (!handle) return;
      const result = await handle.done;
      if (result.status !== "done" || result.copied === 0 || this.closed) return;
      // Stamped before the download: a change on the server during or after it is
      // noticed at the next save instead of passing for the downloaded state.
      const known = stampOf(entry);
      const local = renamed ?? joinPath(dir, baseName(target));
      const gate = new SaveGate();
      const file: Edited = { remote, target, dir, local, known, watch: null, gate, saves: 0, sent: 0, retry: false };
      dir = null;
      this.files.set(remote, file);
      if (renamed !== null) {
        // An upload would create a file of that other name next to the original.
        this.deps.notice(
          `${baseName(target)} is named ${baseName(local)} on this computer, so changes to it will not be uploaded`,
        );
      } else {
        try {
          file.watch = await this.deps.api.watch(file.local, () => this.saved(file));
          if (this.closed) this.deps.api.unwatch(file.watch).catch(() => {});
          else this.deps.onCount([...this.files.values()].filter((f) => f.watch !== null).length);
        } catch (e) {
          this.deps.notice(`Changes to ${name} will not be uploaded: ${errorMessage(e)}`);
        }
      }
      if (this.closed) return;
      await this.launch(file.local, choose);
    } catch (e) {
      this.deps.notice(errorMessage(e));
    } finally {
      this.opening.delete(remote);
      if (dir) this.deps.api.tempDirRemove(dir).catch(() => {});
    }
  }

  private async launch(local: string, choose: boolean) {
    try {
      await this.deps.api.openPath(local, choose);
    } catch (e) {
      this.deps.notice(errorMessage(e));
    }
  }

  private saved(file: Edited) {
    if (this.closed || this.files.get(file.remote) !== file) return;
    file.saves++;
    this.reportUnsent();
    if (file.gate.saved(this.deps.locked())) void this.upload(file);
  }

  private reportUnsent() {
    const unsent = [...this.files.values()].filter((f) => f.saves > f.sent);
    this.deps.onUnsent(unsent.map((f) => f.remote));
  }

  private async upload(file: Edited) {
    do await this.uploadOnce(file);
    while (!this.closed && file.gate.finished(this.deps.locked()));
  }

  private async uploadOnce(file: Edited) {
    const name = baseName(file.remote);
    const saves = file.saves;
    file.retry = false;
    try {
      let current: FsEntry | null = null;
      try {
        current = await this.deps.api.stat(file.target);
      } catch (e) {
        // Deleted on the server: uploading puts it back, nothing to overwrite.
        if (!isApiError(e, "not_found")) throw e;
      }
      if (current && changedOnServer(file.known, current) && !(await this.deps.confirmUpload(name))) return;
      const handle = this.deps.upload(file.local, parentPath(file.target) ?? "/", {
        label: `Upload ${name} (edited)`,
        autoReplace: true,
      });
      const result = handle && (await handle.done);
      if (result?.status !== "done" || result.copied === 0) {
        file.retry = !result?.byUser;
        return;
      }
      file.sent = saves;
      this.reportUnsent();
      // Our own upload is not a change on the server.
      try {
        file.known = stampOf(await this.deps.api.stat(file.target));
      } catch {
        // The upload worked; keep the old stamp.
      }
    } catch (e) {
      file.retry = true;
      // A lock is retried at unlock; a notice would outlive that upload.
      if (!isApiError(e, "vault_locked")) this.deps.notice(`${name} was not uploaded: ${errorMessage(e)}`);
    }
  }
}
