// The layout of the panes in a terminal tab: a binary tree, as in Windows Terminal. Pure
// functions only; App.svelte places every session absolutely on its rect from `rects`, so a
// split, a close or a zoom never moves a terminal's DOM node.

/** A session key, or two subtrees: `row` side by side, `col` one under the other. `ratio` is `a`'s share, between 0 and 1. */
export type PaneNode = { leaf: string } | { dir: SplitDir; ratio: number; a: PaneNode; b: PaneNode };
export type SplitDir = "row" | "col";
export type Direction = "left" | "right" | "up" | "down";
/** The way from the root to a node: `a` or `b` at each inner node. */
export type PanePath = ("a" | "b")[];
/** Position and size in percent of the content area. */
export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}
/** A size in px. */
export interface Size {
  w: number;
  h: number;
}

/** The smallest a pane may get, in px; a split or resize below it is refused or clamped. */
export const MIN_PANE: Readonly<Size> = { w: 160, h: 80 };

const EPS = 1e-6;

function isLeaf(node: PaneNode): node is { leaf: string } {
  return "leaf" in node;
}

/** The session keys in order: `a` before `b`, so left to right and top to bottom. */
export function leaves(layout: PaneNode): string[] {
  return isLeaf(layout) ? [layout.leaf] : [...leaves(layout.a), ...leaves(layout.b)];
}

export function firstLeaf(layout: PaneNode): string {
  return isLeaf(layout) ? layout.leaf : firstLeaf(layout.a);
}

/** The leaf `target` becomes `{ dir, ratio: 0.5, a: target, b: newKey }`; an unknown target changes nothing. */
export function split(layout: PaneNode, target: string, dir: SplitDir, newKey: string): PaneNode {
  if (isLeaf(layout)) return layout.leaf === target ? { dir, ratio: 0.5, a: layout, b: { leaf: newKey } } : layout;
  return { ...layout, a: split(layout.a, target, dir, newKey), b: split(layout.b, target, dir, newKey) };
}

/** Without the leaf `key`: its sibling takes the parent's place. Null once the last leaf is gone. */
export function close(layout: PaneNode, key: string): PaneNode | null {
  if (isLeaf(layout)) return layout.leaf === key ? null : layout;
  const a = close(layout.a, key);
  const b = close(layout.b, key);
  if (!a) return b;
  if (!b) return a;
  return { ...layout, a, b };
}

/** The subtree that takes the place of the leaf `key` when it closes; null for the root or an unknown key. */
export function sibling(layout: PaneNode, key: string): PaneNode | null {
  if (isLeaf(layout)) return null;
  if (isLeaf(layout.a) && layout.a.leaf === key) return layout.b;
  if (isLeaf(layout.b) && layout.b.leaf === key) return layout.a;
  return sibling(layout.a, key) ?? sibling(layout.b, key);
}

/** The leaf `key` under a new key, in the same place (a restarted session). */
export function replaceLeaf(layout: PaneNode, key: string, newKey: string): PaneNode {
  if (isLeaf(layout)) return layout.leaf === key ? { leaf: newKey } : layout;
  return { ...layout, a: replaceLeaf(layout.a, key, newKey), b: replaceLeaf(layout.b, key, newKey) };
}

/** The two halves of `rect` at a node. The b side starts exactly where the a side ends. */
function halves(rect: Rect, dir: SplitDir, ratio: number): [Rect, Rect] {
  if (dir === "row") {
    const w = rect.w * ratio;
    return [
      { ...rect, w },
      { ...rect, x: rect.x + w, w: rect.w - w },
    ];
  }
  const h = rect.h * ratio;
  return [
    { ...rect, h },
    { ...rect, y: rect.y + h, h: rect.h - h },
  ];
}

const WHOLE: Rect = { x: 0, y: 0, w: 100, h: 100 };

/** Every leaf's rect, in percent of the content area; together exactly the whole area. */
export function rects(layout: PaneNode): Record<string, Rect> {
  const out: Record<string, Rect> = {};
  const walk = (node: PaneNode, rect: Rect) => {
    if (isLeaf(node)) {
      out[node.leaf] = rect;
      return;
    }
    const [a, b] = halves(rect, node.dir, node.ratio);
    walk(node.a, a);
    walk(node.b, b);
  };
  walk(layout, WHOLE);
  return out;
}

/** The node at `path`, or null when the path runs past a leaf. */
export function nodeAt(layout: PaneNode, path: PanePath): PaneNode | null {
  let node: PaneNode = layout;
  for (const step of path) {
    if (isLeaf(node)) return null;
    node = node[step];
  }
  return node;
}

/** The node at `path` and its rect; null when the path runs past a leaf. */
function locate(layout: PaneNode, path: PanePath): { node: PaneNode; rect: Rect } | null {
  let node: PaneNode = layout;
  let rect = WHOLE;
  for (const step of path) {
    if (isLeaf(node)) return null;
    const [a, b] = halves(rect, node.dir, node.ratio);
    rect = step === "a" ? a : b;
    node = node[step];
  }
  return { node, rect };
}

/** `layout` with the node at `path` replaced by `f(node)`. */
function update(layout: PaneNode, path: PanePath, f: (node: PaneNode) => PaneNode): PaneNode {
  if (path.length === 0) return f(layout);
  if (isLeaf(layout)) return layout;
  const [step, ...rest] = path;
  return { ...layout, [step]: update(layout[step], rest, f) };
}

/** The path to the leaf `key`, or null. */
function pathTo(layout: PaneNode, key: string): PanePath | null {
  if (isLeaf(layout)) return layout.leaf === key ? [] : null;
  const a = pathTo(layout.a, key);
  if (a) return ["a", ...a];
  const b = pathTo(layout.b, key);
  return b ? ["b", ...b] : null;
}

export interface Divider {
  /** The inner node it belongs to. */
  path: PanePath;
  dir: SplitDir;
  ratio: number;
  /** The inner node's rect; the line sits at `ratio` of it. */
  rect: Rect;
}

/** One divider per inner node, parents before children. */
export function dividers(layout: PaneNode): Divider[] {
  const out: Divider[] = [];
  const walk = (node: PaneNode, rect: Rect, path: PanePath) => {
    if (isLeaf(node)) return;
    out.push({ path, dir: node.dir, ratio: node.ratio, rect });
    const [a, b] = halves(rect, node.dir, node.ratio);
    walk(node.a, a, [...path, "a"]);
    walk(node.b, b, [...path, "b"]);
  };
  walk(layout, WHOLE, []);
  return out;
}

/** The smallest size in px at which every pane in `node` keeps `min`, with its ratios as they are. */
export function minSize(node: PaneNode, min: Size): Size {
  if (isLeaf(node)) return { w: min.w, h: min.h };
  const a = minSize(node.a, min);
  const b = minSize(node.b, min);
  if (node.dir === "row") return { w: Math.max(a.w / node.ratio, b.w / (1 - node.ratio)), h: Math.max(a.h, b.h) };
  return { w: Math.max(a.w, b.w), h: Math.max(a.h / node.ratio, b.h / (1 - node.ratio)) };
}

/** The ratios the node at `path` may take so every pane keeps `min`; null when `path` is not an
 *  inner node. `min` > `max` when the area is already too small. */
export function ratioBounds(layout: PaneNode, path: PanePath, area: Size, min: Size = MIN_PANE): { min: number; max: number } | null {
  const at = locate(layout, path);
  if (!at || isLeaf(at.node)) return null;
  const { node, rect } = at;
  const row = node.dir === "row";
  const size = row ? (area.w * rect.w) / 100 : (area.h * rect.h) / 100;
  const a = minSize(node.a, min);
  const b = minSize(node.b, min);
  return { min: (row ? a.w : a.h) / size, max: (size - (row ? b.w : b.h)) / size };
}

/** The node at `path` with `ratio`, clamped so every pane keeps `min`. When no ratio fits the
 *  area, the ratio stays as it was. */
export function setRatio(layout: PaneNode, path: PanePath, ratio: number, area: Size, min: Size = MIN_PANE): PaneNode {
  const bounds = ratioBounds(layout, path, area, min);
  if (!bounds || bounds.min > bounds.max) return layout;
  const clamped = Math.min(bounds.max, Math.max(bounds.min, ratio));
  return update(layout, path, (node) => ({ ...node, ratio: clamped }));
}

/** The node at `path` back to 50/50. */
export function equalize(layout: PaneNode, path: PanePath): PaneNode {
  const node = nodeAt(layout, path);
  if (!node || isLeaf(node)) return layout;
  return update(layout, path, (n) => ({ ...n, ratio: 0.5 }));
}

/** Moves the line of the nearest parent of `key` that splits in the arrow's direction (a row for
 *  left/right, a col for up/down) by `deltaPct` percent of that parent, toward the arrow; clamped. */
export function resize(layout: PaneNode, key: string, dir: Direction, deltaPct: number, area: Size, min: Size = MIN_PANE): PaneNode {
  const path = pathTo(layout, key);
  if (!path) return layout;
  const want: SplitDir = dir === "left" || dir === "right" ? "row" : "col";
  for (let depth = path.length - 1; depth >= 0; depth--) {
    const parentPath = path.slice(0, depth);
    const parent = nodeAt(layout, parentPath);
    if (!parent || isLeaf(parent) || parent.dir !== want) continue;
    const delta = (dir === "left" || dir === "up" ? -deltaPct : deltaPct) / 100;
    return setRatio(layout, parentPath, parent.ratio + delta, area, min);
  }
  return layout;
}

/** Whether splitting `target` in `dir` keeps both halves at least `min`. */
export function fits(layout: PaneNode, target: string, dir: SplitDir, area: Size, min: Size = MIN_PANE): boolean {
  const rect = rects(layout)[target];
  if (!rect) return false;
  const w = (area.w * rect.w) / 100;
  const h = (area.h * rect.h) / 100;
  return dir === "row" ? w / 2 >= min.w && h >= min.h : w >= min.w && h / 2 >= min.h;
}

/** The pane next to `key` in `dir`: of the panes whose edge touches that side, the one with the
 *  largest overlap on the other axis; on a tie the one whose centre is closest to the current
 *  pane's, then the first in order. Null when there is none. */
export function neighbor(layout: PaneNode, key: string, dir: Direction): string | null {
  const all = rects(layout);
  const cur = all[key];
  if (!cur) return null;
  const horizontal = dir === "left" || dir === "right";
  let best: { key: string; overlap: number; distance: number } | null = null;
  for (const k of leaves(layout)) {
    if (k === key) continue;
    const r = all[k];
    const touches =
      dir === "right"
        ? Math.abs(r.x - (cur.x + cur.w)) < EPS
        : dir === "left"
          ? Math.abs(r.x + r.w - cur.x) < EPS
          : dir === "down"
            ? Math.abs(r.y - (cur.y + cur.h)) < EPS
            : Math.abs(r.y + r.h - cur.y) < EPS;
    if (!touches) continue;
    const overlap = horizontal
      ? Math.min(cur.y + cur.h, r.y + r.h) - Math.max(cur.y, r.y)
      : Math.min(cur.x + cur.w, r.x + r.w) - Math.max(cur.x, r.x);
    if (overlap <= EPS) continue;
    const distance = horizontal ? Math.abs(r.y + r.h / 2 - (cur.y + cur.h / 2)) : Math.abs(r.x + r.w / 2 - (cur.x + cur.w / 2));
    if (
      !best ||
      overlap > best.overlap + EPS ||
      (Math.abs(overlap - best.overlap) <= EPS && distance < best.distance - EPS)
    ) {
      best = { key: k, overlap, distance };
    }
  }
  return best?.key ?? null;
}
