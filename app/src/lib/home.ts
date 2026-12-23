// Home's model: the pinned hosts (a tag in the vault) and the recently opened ones (per vault
// on this device, in localStorage). Pure apart from that storage; HomeView.svelte shows it.

import { paletteHosts, type PaletteHost } from "./palette";
import { readSetting, writeSetting } from "./theme.svelte";
import type { Node } from "./types";

/** The tag that puts a host on Home. */
export const PIN_TAG = "pinned";
const RECENT_MAX = 50;
const RECENT_SHOWN = 8;

/** SSH, RDP, WSL and Local shell entries: the hosts Home shows and the tree can pin. */
export function canPin(node: Node): boolean {
  const type = node.kind.type;
  return type === "ssh" || type === "rdp" || type === "wsl" || type === "local_shell";
}

export function isPinned(node: Node): boolean {
  return node.tags.includes(PIN_TAG);
}

/** The tab that is the current page: none while Home lies over the tabs, so Home is the only current thing. */
export function currentTab(activeKey: string | null, homeShown: boolean): string | null {
  return homeShown ? null : activeKey;
}

/** Runs the tasks it is given strictly one after another. A failed task rejects its own promise and does not block the next. */
export function serialQueue(): <T>(task: () => Promise<T>) => Promise<T> {
  let tail: Promise<unknown> = Promise.resolve();
  return (task) => {
    const run = tail.then(task);
    tail = run.catch(() => {});
    return run;
  };
}

/** `active` is the registry id of the open vault (VaultStatus.active), not the vault's own id:
 *  two clones of one repository keep their own lists. */
const recentKey = (active: string) => `helix-recent:${active}`;

/** The recently opened node ids, newest first; a broken value reads as none. */
export function readRecent(active: string): string[] {
  if (!active) return [];
  try {
    const value: unknown = JSON.parse(readSetting(recentKey(active)) ?? "[]");
    return Array.isArray(value) && value.every((v) => typeof v === "string") ? value : [];
  } catch {
    return [];
  }
}

/** Puts `id` first (once) and stores at most 50; the new list. A failed write is ignored. */
export function recordRecent(active: string, id: string): string[] {
  if (!active) return [];
  const next = [id, ...readRecent(active).filter((r) => r !== id)].slice(0, RECENT_MAX);
  writeSetting(recentKey(active), JSON.stringify(next));
  return next;
}

/**
 * Home's cards. Pinned: the pinned hosts by name, case-insensitive. Recent: the ids that are still
 * hosts and not pinned, in order, at most 8. Kind and group path as in the palette.
 */
export function homeModel(nodes: Node[], recent: readonly string[]): { pinned: PaletteHost[]; recent: PaletteHost[] } {
  const hosts = paletteHosts(nodes, () => ({ status: "idle" })).filter((h) => h.target.type === "node");
  const byId = new Map(hosts.map((h) => [h.id, h]));
  const pinnedHost = (h: PaletteHost) => h.target.type === "node" && isPinned(h.target.node);
  return {
    pinned: hosts.filter(pinnedHost).sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" })),
    recent: recent
      .flatMap((id) => byId.get(id) ?? [])
      .filter((h) => !pinnedHost(h))
      .slice(0, RECENT_SHOWN),
  };
}

/** A card's second line: user@host (the port when not the default), the distribution, or "". */
export function hostSubtitle(node: Node): string {
  const k = node.kind;
  if (k.type === "wsl") return k.distro;
  if (k.type !== "ssh" && k.type !== "rdp") return "";
  const port = k.port === (k.type === "ssh" ? 22 : 3389) ? "" : `:${k.port}`;
  return `${k.user ? `${k.user}@` : ""}${k.host}${port}`;
}

/** Where the focus goes when the card `id` leaves its section: the next card, else the previous one. */
export function nextFocus(ids: readonly string[], id: string): string | null {
  const i = ids.indexOf(id);
  if (i === -1) return null;
  return ids[i + 1] ?? ids[i - 1] ?? null;
}
