import type { FsEntry } from "./types";

/** Open works on at most this many files at once. */
export const OPEN_LIMIT = 10;
/** Dragging out downloads at most this much first. */
export const DRAG_LIMIT = 50 * 1024 * 1024;

/** How a job from `FileBrowser.startTransfer` ended. */
export interface TransferResult {
  status: "done" | "failed" | "cancelled";
  copied: number;
  /** Cancelled by the user's choice (or a kind clash): not to be retried by itself. */
  byUser?: boolean;
}

export interface TransferOptions {
  /** Shown in the transfer panel instead of "x to folder". */
  label?: string;
  /** Not shown in the panel and not counted as running (a drag-out download). */
  hidden?: boolean;
  /** Answer "already exists" with Replace (an upload of an edited file). */
  autoReplace?: boolean;
  onPlanned?: (bytes: number) => void;
  onProgress?: (done: number, total: number) => void;
  /**
   * The copy of `from` got another name, valid on the target (`a:b.txt` became
   * `a_b.txt` on Windows); `to` is its full path there.
   */
  onRenamed?: (from: string, to: string) => void;
}

export interface TransferHandle {
  done: Promise<TransferResult>;
  cancel: () => void;
}

/** What Helix knows of the server's copy of an edited file. */
export interface Stamp {
  size: number | null;
  modified: number | null;
}

export function stampOf(e: FsEntry): Stamp {
  return { size: e.size, modified: e.modified };
}

/** The server's copy is not the one Helix downloaded or last uploaded. */
export function changedOnServer(known: Stamp, now: FsEntry): boolean {
  return known.size !== now.size || known.modified !== now.modified;
}

/**
 * Decides when an edited file is uploaded: one upload at a time, exactly one more for
 * any saves made during it, and saves made while the vault is locked wait for unlock.
 */
export class SaveGate {
  private busy = false;
  private again = false;
  private held = false;

  /** The file was saved. True: upload now. */
  saved(locked: boolean): boolean {
    if (locked) {
      this.held = true;
      return false;
    }
    if (this.busy) {
      this.again = true;
      return false;
    }
    this.busy = true;
    return true;
  }

  /** The upload ended. True: upload once more, for saves made meanwhile. */
  finished(locked: boolean): boolean {
    this.busy = false;
    if (!this.again) return false;
    this.again = false;
    return this.saved(locked);
  }

  /** The vault unlocked. True: upload what was saved while it was locked. */
  unlocked(): boolean {
    if (!this.held) return false;
    this.held = false;
    return this.saved(false);
  }
}

/** Identifies a drag selection: the same files of the same session reuse one download. */
export function dragKey(sessionId: number, paths: string[]): string {
  return `${sessionId}\n${[...paths].sort().join("\n")}`;
}

/** The warning about saves that did not reach the server, naming at most three files. */
function unsentText(paths: string[]): string {
  const names = paths.map(baseName);
  // The full path where the name alone does not say which file.
  const shared = (name: string) => names.indexOf(name) !== names.lastIndexOf(name);
  const shown = paths.slice(0, 3).map((path, i) => (shared(names[i]) ? path : names[i]));
  const more = names.length - shown.length;
  const last = more ? `${more} more` : shown.pop();
  const list = shown.length ? `${shown.join(", ")} and ${last}` : last;
  return `Changes to ${list} are not uploaded yet and will be lost.`;
}

/** The question before closing a file tab; null when there is nothing to lose. `unsent`:
 *  remote paths of edited files with a save that did not reach the server. */
export function closeTabText(
  busy: number,
  editing: number,
  unsent: string[] = [],
): { message: string; confirm: string } | null {
  if (!busy && !editing && !unsent.length) return null;
  const parts: string[] = [];
  if (busy) {
    parts.push(
      busy === 1
        ? "1 transfer is still running. Closing the tab cancels it."
        : `${busy} transfers are still running. Closing the tab cancels them.`,
    );
  }
  if (editing) {
    parts.push(
      `${editing === 1 ? "1 file is" : `${editing} files are`} open in an editor. Changes you save after closing are not uploaded.`,
    );
  }
  if (unsent.length) parts.push(unsentText(unsent));
  return { message: parts.join(" "), confirm: busy ? "Cancel transfers" : "Close tab" };
}

/** The question before quitting the app; null when there is nothing to lose. `forwards`:
 *  port forwards that are starting, active, reconnecting or waiting for unlock. `runs`:
 *  script runs with a target that is queued or running. `syncing`: a vault sync runs. */
export function quitText(
  busy: number,
  editing: number,
  forwards = 0,
  runs = 0,
  syncing = false,
  unsent: string[] = [],
): { message: string; confirm: string } | null {
  if (!busy && !editing && !forwards && !runs && !syncing && !unsent.length) return null;
  const parts: string[] = [];
  if (busy) {
    parts.push(busy === 1 ? "1 transfer is running. Quitting cancels it." : `${busy} transfers are running. Quitting cancels them.`);
  }
  if (editing) {
    parts.push(
      `${editing === 1 ? "1 file is" : `${editing} files are`} open in an editor; changes you save after quitting are not uploaded.`,
    );
  }
  if (unsent.length) parts.push(unsentText(unsent));
  if (forwards) {
    parts.push(
      forwards === 1 ? "1 port forward is running and will stop." : `${forwards} port forwards are running and will stop.`,
    );
  }
  if (runs) {
    parts.push(
      runs === 1
        ? "1 script run is still running and will be cancelled."
        : `${runs} script runs are still running and will be cancelled.`,
    );
  }
  if (syncing) parts.push("Vault sync in progress. Quitting stops it; it runs again after the next unlock.");
  return { message: parts.join(" "), confirm: "Quit" };
}

/** The question before another vault takes over; null when there is nothing to lose. */
export function switchText(
  tabs: number,
  busy: number,
  editing: number,
  forwards: number,
  runs: number,
  syncing: boolean,
  unsent: string[] = [],
): { message: string; confirm: string } | null {
  const parts: string[] = [];
  if (tabs) parts.push(tabs === 1 ? "1 open tab will close." : `${tabs} open tabs will close.`);
  if (busy) {
    parts.push(
      busy === 1 ? "1 transfer is running and will be cancelled." : `${busy} transfers are running and will be cancelled.`,
    );
  }
  if (editing) {
    parts.push(
      `${editing === 1 ? "1 file is" : `${editing} files are`} open in an editor; changes you save after switching are not uploaded.`,
    );
  }
  if (unsent.length) parts.push(unsentText(unsent));
  if (forwards) {
    parts.push(
      forwards === 1 ? "1 port forward is running and will stop." : `${forwards} port forwards are running and will stop.`,
    );
  }
  if (runs) {
    parts.push(
      runs === 1
        ? "1 script run is still running and will be cancelled."
        : `${runs} script runs are still running and will be cancelled.`,
    );
  }
  if (syncing) parts.push("Vault sync in progress. Switching stops it; it runs again the next time you unlock this vault.");
  return parts.length ? { message: parts.join(" "), confirm: "Switch vault" } : null;
}

export function baseName(path: string): string {
  return path.split("/").pop() ?? path;
}

/** The title of the "upload anyway?" question: the file and where it lives. */
export function uploadAskTitle(name: string, where: string): string {
  return where ? `${name} on ${where} changed on the server` : `${name} changed on the server`;
}
