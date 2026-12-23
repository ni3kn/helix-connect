// Keyboard handling for the host tree, after the ARIA tree pattern. Pure: the sidebar
// flattens what is visible, asks where a key goes, and does the toggle or open itself.

export interface TreeKeyItem {
  id: string;
  depth: number;
  /** Has (or can load) children. */
  expandable: boolean;
  /** Only meaningful when expandable. */
  expanded: boolean;
  /** Enter/Space open it (hosts, running containers) instead of toggling. */
  activatable: boolean;
  label: string;
}

export interface TreeKeyState {
  /** The visible items, top to bottom. */
  items: TreeKeyItem[];
  focus: string | null;
}

export interface TreeKeyResult {
  focus: string | null;
  /** A row to expand or collapse. */
  toggle?: string;
  /** A row to open (host, container) or act on (retry). */
  activate?: string;
}

const NAV_KEYS = new Set(["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Home", "End", "Enter", " "]);

/** Whether treeKey does something with this key (so the caller can preventDefault). */
export function isTreeKey(key: string): boolean {
  return NAV_KEYS.has(key) || isLetter(key);
}

/** A letter or digit, the keys that jump to a host by its name. */
function isLetter(key: string): boolean {
  return /^[\p{L}\p{N}]$/u.test(key);
}

export function treeKey(state: TreeKeyState, key: string): TreeKeyResult {
  const { items } = state;
  if (!items.length) return { focus: null };
  const i = items.findIndex((it) => it.id === state.focus);
  const at = (n: number) => ({ focus: items[n].id });

  if (i === -1) {
    // Nothing focused yet: the arrows and Home start at an end, a letter searches from the top.
    if (key === "End" || key === "ArrowUp") return at(items.length - 1);
    if (isLetter(key)) return { focus: findLetter(items, -1, key) ?? null };
    return NAV_KEYS.has(key) ? at(0) : { focus: null };
  }

  const cur = items[i];
  switch (key) {
    case "ArrowDown":
      return at(Math.min(i + 1, items.length - 1));
    case "ArrowUp":
      return at(Math.max(i - 1, 0));
    case "Home":
      return at(0);
    case "End":
      return at(items.length - 1);
    case "ArrowRight":
      if (!cur.expandable) return at(i);
      if (!cur.expanded) return { focus: cur.id, toggle: cur.id };
      return items[i + 1] && items[i + 1].depth > cur.depth ? at(i + 1) : at(i);
    case "ArrowLeft": {
      if (cur.expandable && cur.expanded) return { focus: cur.id, toggle: cur.id };
      for (let p = i - 1; p >= 0; p--) if (items[p].depth < cur.depth) return at(p);
      return at(i);
    }
    case "Enter":
    case " ":
      if (cur.activatable) return { focus: cur.id, activate: cur.id };
      return cur.expandable ? { focus: cur.id, toggle: cur.id } : at(i);
  }
  if (isLetter(key)) return { focus: findLetter(items, i, key) ?? cur.id };
  return at(i);
}

/** The next item after index `from` whose label starts with the letter, wrapping around. */
function findLetter(items: TreeKeyItem[], from: number, key: string): string | undefined {
  const letter = key.toLowerCase();
  const n = items.length;
  for (let step = 1; step <= n; step++) {
    const it = items[(from + step) % n];
    if (it.label.toLowerCase().startsWith(letter)) return it.id;
  }
  return undefined;
}
