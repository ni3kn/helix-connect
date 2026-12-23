import type { FsEntry } from "./types";

export type SortKey = "name" | "size" | "modified";

/** A folder, or a symlink to one. */
export function isDir(e: FsEntry): boolean {
  return e.kind === "dir" || (e.kind === "symlink" && e.resolved === "dir");
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

/** Folders first (in every order), then by `key`; ties by name. */
export function sortEntries(entries: FsEntry[], key: SortKey, desc: boolean): FsEntry[] {
  const sign = desc ? -1 : 1;
  return [...entries].sort((a, b) => {
    const da = isDir(a);
    const db = isDir(b);
    if (da !== db) return da ? -1 : 1;
    let c = 0;
    if (key === "size") c = (a.size ?? -1) - (b.size ?? -1);
    else if (key === "modified") c = (a.modified ?? 0) - (b.modified ?? 0);
    if (c === 0) c = collator.compare(a.name, b.name);
    return c * sign;
  });
}

/** Enter opens the entry under the cursor only without modifiers: Ctrl+Shift+Enter (zoom a
 *  terminal pane) and other combinations must not open a file. */
export function isOpenKey(e: { key: string; ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean }): boolean {
  return e.key === "Enter" && !e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey;
}

export function joinPath(dir: string, name: string): string {
  return dir === "/" ? `/${name}` : `${dir}/${name}`;
}

export function parentPath(path: string): string | null {
  if (path === "/") return null;
  const i = path.lastIndexOf("/");
  return i <= 0 ? "/" : path.slice(0, i);
}

export interface Crumb {
  label: string;
  path: string;
}

export function breadcrumbs(path: string, rootLabel: string): Crumb[] {
  const crumbs: Crumb[] = [{ label: rootLabel, path: "/" }];
  let acc = "";
  for (const segment of path.split("/").filter(Boolean)) {
    const drive = acc === "" && /^[A-Za-z]:$/.test(segment);
    acc += `/${segment}`;
    crumbs.push({ label: drive ? segment.toUpperCase() : segment, path: acc });
  }
  return crumbs;
}

/**
 * `path` as the user knows it: on the Windows disk the internal `/c:/a/b` is `C:\a\b`.
 * `windowsDisk` says the path may be one; other paths come back unchanged.
 */
export function displayPath(path: string, windowsDisk: boolean): string {
  const m = windowsDisk ? /^\/([A-Za-z]):(\/.*)?$/.exec(path) : null;
  if (!m) return path;
  return `${m[1].toUpperCase()}:${(m[2] ?? "/").replace(/\//g, "\\")}`;
}

/** A typed path as an absolute '/' path; `C:\x` works for the local pane. Null if relative. */
export function normalizeTyped(input: string): string | null {
  let s = input.trim().replace(/\\/g, "/");
  if (/^[A-Za-z]:/.test(s)) s = `/${s}`;
  if (!s.startsWith("/")) return null;
  const parts: string[] = [];
  for (const segment of s.split("/")) {
    if (!segment || segment === ".") continue;
    if (segment === "..") parts.pop();
    else parts.push(segment);
  }
  return `/${parts.join("/")}`;
}

export function modeString(mode: number): string {
  const letters = "rwxrwxrwx";
  let out = "";
  for (let i = 0; i < 9; i++) out += mode & (1 << (8 - i)) ? letters[i] : "-";
  return out;
}

export function parseOctal(text: string): number | null {
  const t = text.trim();
  return /^[0-7]{3,4}$/.test(t) ? parseInt(t, 8) : null;
}

export function formatOctal(mode: number): string {
  return (mode & 0o7777).toString(8).padStart(3, "0");
}

export function formatSize(bytes: number | null): string {
  if (bytes === null) return "";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  if (unit === 0) return `${value} B`;
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

export function formatDate(secs: number | null): string {
  if (secs === null) return "";
  const d = new Date(secs * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

const KIND_NAMES: Record<FsEntry["kind"], string> = { file: "file", dir: "folder", symlink: "link", other: "special file" };

/** What a screen reader says for a row: "notes.txt, file, 4.0 KB, modified 2026-11-12 10:30". */
export function rowLabel(entry: FsEntry): string {
  let kind = KIND_NAMES[entry.kind];
  if (entry.kind === "symlink") kind = entry.resolved ? `link to ${KIND_NAMES[entry.resolved]}` : "broken link";
  const parts = [entry.name, kind];
  if (entry.hidden) parts.push("hidden");
  if (!isDir(entry) && entry.size !== null) parts.push(formatSize(entry.size));
  if (entry.modified !== null) parts.push(`modified ${formatDate(entry.modified)}`);
  return parts.join(", ");
}

export function formatRate(bytesPerSec: number): string {
  return `${formatSize(Math.round(bytesPerSec))}/s`;
}

export function formatEta(secs: number): string {
  const s = Math.max(0, Math.round(secs));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

export interface Selection {
  selected: Set<string>;
  /** Where a Shift-click range starts. */
  anchor: string | null;
}

/** Selection after clicking `name` in the visible order `names`. */
export function clickSelect(
  names: string[],
  sel: Selection,
  name: string,
  mods: { ctrl: boolean; shift: boolean },
): Selection {
  if (mods.shift && sel.anchor !== null && names.includes(sel.anchor)) {
    const a = names.indexOf(sel.anchor);
    const b = names.indexOf(name);
    const [from, to] = a < b ? [a, b] : [b, a];
    const range = new Set(names.slice(from, to + 1));
    if (mods.ctrl) for (const n of sel.selected) range.add(n);
    return { selected: range, anchor: sel.anchor };
  }
  if (mods.ctrl) {
    const next = new Set(sel.selected);
    if (next.has(name)) next.delete(name);
    else next.add(name);
    return { selected: next, anchor: name };
  }
  return { selected: new Set([name]), anchor: name };
}

/** Index of the first name at or after `start` (wrapping) that starts with `prefix`; -1 if none. */
export function typeAhead(names: string[], prefix: string, start: number): number {
  const p = prefix.toLowerCase();
  for (let k = 0; k < names.length; k++) {
    const i = (start + k) % names.length;
    if (names[i].toLowerCase().startsWith(p)) return i;
  }
  return -1;
}

/** The selection restricted to names that are still in `names`; the same object when nothing vanished. */
export function pruneSelection(sel: Selection, names: string[]): Selection {
  const present = new Set(names);
  const kept = [...sel.selected].filter((n) => present.has(n));
  const anchor = sel.anchor !== null && present.has(sel.anchor) ? sel.anchor : null;
  if (kept.length === sel.selected.size && anchor === sel.anchor) return sel;
  return { selected: new Set(kept), anchor };
}

/**
 * Mode the permissions dialog starts from. With several items only the rwx bits are taken, so
 * special bits (setuid, setgid, sticky) the user cannot see are never applied to all of them.
 */
export function initialMode(items: { mode: number | null; dir: boolean }[]): number {
  const first = items[0];
  if (!first) return 0o644;
  const mode = first.mode ?? (first.dir ? 0o755 : 0o644);
  return items.length > 1 ? mode & 0o777 : mode;
}
