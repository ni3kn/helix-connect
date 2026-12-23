import { describe, expect, it } from "vitest";
import {
  MIN_PANE,
  close,
  dividers,
  equalize,
  firstLeaf,
  fits,
  leaves,
  minSize,
  neighbor,
  nodeAt,
  ratioBounds,
  rects,
  replaceLeaf,
  resize,
  setRatio,
  sibling,
  split,
  type PaneNode,
  type Rect,
} from "./panes";

const L = (key: string): PaneNode => ({ leaf: key });
const row = (ratio: number, a: PaneNode, b: PaneNode): PaneNode => ({ dir: "row", ratio, a, b });
const col = (ratio: number, a: PaneNode, b: PaneNode): PaneNode => ({ dir: "col", ratio, a, b });

const AREA = { w: 1000, h: 600 };

/** Rects rounded to 6 decimals, so float noise does not fail a comparison. */
function rounded(layout: PaneNode): Record<string, Rect> {
  const out: Record<string, Rect> = {};
  for (const [k, r] of Object.entries(rects(layout))) {
    out[k] = { x: +r.x.toFixed(6), y: +r.y.toFixed(6), w: +r.w.toFixed(6), h: +r.h.toFixed(6) };
  }
  return out;
}

describe("MIN_PANE", () => {
  it("is 160 by 80 px", () => {
    expect(MIN_PANE).toEqual({ w: 160, h: 80 });
  });
});

describe("split", () => {
  it("puts a leaf and the new one side by side (row) or one under the other (col)", () => {
    expect(split(L("a"), "a", "row", "b")).toEqual(row(0.5, L("a"), L("b")));
    expect(split(L("a"), "a", "col", "b")).toEqual(col(0.5, L("a"), L("b")));
  });

  it("splits a nested leaf in place and leaves the rest as it was", () => {
    const layout = row(0.3, L("a"), L("b"));
    expect(split(layout, "b", "col", "c")).toEqual(row(0.3, L("a"), col(0.5, L("b"), L("c"))));
    expect(split(split(layout, "b", "col", "c"), "a", "col", "d")).toEqual(
      row(0.3, col(0.5, L("a"), L("d")), col(0.5, L("b"), L("c"))),
    );
  });

  it("does not change its input", () => {
    const layout = row(0.5, L("a"), L("b"));
    const copy = structuredClone(layout);
    split(layout, "a", "col", "c");
    expect(layout).toEqual(copy);
  });

  it("returns the layout as it was for an unknown target", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(split(layout, "x", "row", "c")).toEqual(layout);
  });
});

describe("close", () => {
  it("lets the sibling take the parent's place", () => {
    expect(close(row(0.5, L("a"), L("b")), "a")).toEqual(L("b"));
    expect(close(row(0.5, L("a"), L("b")), "b")).toEqual(L("a"));
    const layout = row(0.3, L("a"), col(0.6, L("b"), row(0.5, L("c"), L("d"))));
    expect(close(layout, "b")).toEqual(row(0.3, L("a"), row(0.5, L("c"), L("d"))));
    expect(close(layout, "a")).toEqual(col(0.6, L("b"), row(0.5, L("c"), L("d"))));
  });

  it("gives null once the last leaf is gone", () => {
    expect(close(L("a"), "a")).toBeNull();
  });

  it("returns the layout as it was for an unknown key", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(close(layout, "x")).toEqual(layout);
    expect(close(L("a"), "x")).toEqual(L("a"));
  });
});

describe("sibling and firstLeaf", () => {
  it("finds the subtree that takes a closed pane's place, and its first leaf", () => {
    const layout = row(0.5, L("a"), col(0.5, row(0.5, L("b"), L("c")), L("d")));
    expect(sibling(layout, "a")).toEqual(col(0.5, row(0.5, L("b"), L("c")), L("d")));
    expect(firstLeaf(sibling(layout, "a")!)).toBe("b");
    expect(sibling(layout, "d")).toEqual(row(0.5, L("b"), L("c")));
    expect(sibling(layout, "c")).toEqual(L("b"));
    expect(sibling(L("a"), "a")).toBeNull();
    expect(sibling(layout, "x")).toBeNull();
  });
});

describe("leaves", () => {
  it("lists the session keys left to right, top to bottom", () => {
    expect(leaves(L("a"))).toEqual(["a"]);
    expect(leaves(row(0.5, col(0.5, L("a"), L("b")), row(0.5, L("c"), L("d"))))).toEqual(["a", "b", "c", "d"]);
  });
});

describe("replaceLeaf", () => {
  it("gives a leaf a new key in the same place", () => {
    expect(replaceLeaf(row(0.4, L("a"), L("b")), "b", "z")).toEqual(row(0.4, L("a"), L("z")));
    expect(replaceLeaf(L("a"), "a", "z")).toEqual(L("z"));
    expect(replaceLeaf(L("a"), "x", "z")).toEqual(L("a"));
  });
});

describe("rects", () => {
  it("gives a single leaf the whole area", () => {
    expect(rects(L("a"))).toEqual({ a: { x: 0, y: 0, w: 100, h: 100 } });
  });

  it("divides a row by width and a col by height, by the ratio", () => {
    expect(rounded(row(0.3, L("a"), L("b")))).toEqual({
      a: { x: 0, y: 0, w: 30, h: 100 },
      b: { x: 30, y: 0, w: 70, h: 100 },
    });
    expect(rounded(col(0.25, L("a"), L("b")))).toEqual({
      a: { x: 0, y: 0, w: 100, h: 25 },
      b: { x: 0, y: 25, w: 100, h: 75 },
    });
  });

  it("nests", () => {
    expect(rounded(row(0.5, L("a"), col(0.5, L("b"), row(0.5, L("c"), L("d")))))).toEqual({
      a: { x: 0, y: 0, w: 50, h: 100 },
      b: { x: 50, y: 0, w: 50, h: 50 },
      c: { x: 50, y: 50, w: 25, h: 50 },
      d: { x: 75, y: 50, w: 25, h: 50 },
    });
  });

  it("covers exactly the whole area without overlap", () => {
    const layout = row(0.37, col(0.61, L("a"), L("b")), col(0.29, row(0.71, L("c"), L("d")), L("e")));
    const all = Object.values(rects(layout));
    const area = all.reduce((sum, r) => sum + r.w * r.h, 0);
    expect(area).toBeCloseTo(100 * 100, 6);
    for (let i = 0; i < all.length; i++) {
      for (let j = i + 1; j < all.length; j++) {
        const [p, q] = [all[i], all[j]];
        const ox = Math.min(p.x + p.w, q.x + q.w) - Math.max(p.x, q.x);
        const oy = Math.min(p.y + p.h, q.y + q.h) - Math.max(p.y, q.y);
        expect(ox <= 1e-9 || oy <= 1e-9, `${i} and ${j} overlap`).toBe(true);
      }
    }
    // The b side starts exactly where the a side ends.
    const r = rects(layout);
    expect(r.c.x).toBe(r.a.w);
    expect(r.d.x + r.d.w).toBeCloseTo(100, 9);
  });
});

describe("neighbor", () => {
  it("finds the pane on each side of a simple split", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(neighbor(layout, "a", "right")).toBe("b");
    expect(neighbor(layout, "b", "left")).toBe("a");
    const stacked = col(0.5, L("a"), L("b"));
    expect(neighbor(stacked, "a", "down")).toBe("b");
    expect(neighbor(stacked, "b", "up")).toBe("a");
  });

  it("gives null where there is no pane on that side", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(neighbor(layout, "a", "left")).toBeNull();
    expect(neighbor(layout, "a", "up")).toBeNull();
    expect(neighbor(layout, "a", "down")).toBeNull();
    expect(neighbor(layout, "b", "right")).toBeNull();
    expect(neighbor(L("a"), "a", "right")).toBeNull();
    expect(neighbor(layout, "x", "right")).toBeNull();
  });

  it("only takes panes whose edge touches the current one (asymmetric)", () => {
    // a | (b over (c | d))
    const layout = row(0.5, L("a"), col(0.5, L("b"), row(0.5, L("c"), L("d"))));
    expect(neighbor(layout, "d", "left")).toBe("c");
    expect(neighbor(layout, "c", "left")).toBe("a");
    expect(neighbor(layout, "b", "left")).toBe("a");
    expect(neighbor(layout, "d", "up")).toBe("b");
    expect(neighbor(layout, "c", "up")).toBe("b");
    expect(neighbor(layout, "c", "right")).toBe("d");
    expect(neighbor(layout, "d", "right")).toBeNull();
  });

  it("prefers the largest overlap on the other axis", () => {
    // a over b on the left (50/50); c (75%) over d on the right. From a, c overlaps 50, d nothing.
    const layout = row(0.5, col(0.5, L("a"), L("b")), col(0.75, L("c"), L("d")));
    expect(neighbor(layout, "a", "right")).toBe("c");
    // From d (75..100), only b (50..100) touches its left edge.
    expect(neighbor(layout, "d", "left")).toBe("b");
    // From c (0..75): a overlaps 50, b overlaps 25.
    expect(neighbor(layout, "c", "left")).toBe("a");
  });

  it("breaks a tie in overlap by the centre closest to the current pane's centre", () => {
    // From b (50..100, centre 75): c (0..75) and d (75..100) both overlap 25; d's centre (87.5) is closer than c's (37.5).
    const layout = row(0.5, col(0.5, L("a"), L("b")), col(0.75, L("c"), L("d")));
    expect(neighbor(layout, "b", "right")).toBe("d");
  });

  it("takes the first in order when overlap and distance are equal", () => {
    const layout = row(0.5, L("a"), col(0.5, L("b"), L("c")));
    expect(neighbor(layout, "a", "right")).toBe("b");
  });
});

describe("minSize", () => {
  it("is MIN_PANE for a leaf and adds up along a split, at the current ratios", () => {
    expect(minSize(L("a"), MIN_PANE)).toEqual({ w: 160, h: 80 });
    expect(minSize(row(0.5, L("a"), L("b")), MIN_PANE)).toEqual({ w: 320, h: 80 });
    expect(minSize(col(0.5, L("a"), L("b")), MIN_PANE)).toEqual({ w: 160, h: 160 });
    // At 0.25 the a side needs 4 × 160 for its 160.
    expect(minSize(row(0.25, L("a"), L("b")), MIN_PANE)).toEqual({ w: 640, h: 80 });
  });
});

describe("ratioBounds", () => {
  it("keeps both sides at least the minimum size", () => {
    // 1000 px wide: a needs 160, b needs 160.
    expect(ratioBounds(row(0.5, L("a"), L("b")), [], AREA, MIN_PANE)).toEqual({ min: 0.16, max: 0.84 });
    // 600 px high: 80 / 600.
    const b = ratioBounds(col(0.5, L("a"), L("b")), [], AREA, MIN_PANE)!;
    expect(b.min).toBeCloseTo(80 / 600, 9);
    expect(b.max).toBeCloseTo(1 - 80 / 600, 9);
  });

  it("counts the panes nested on each side", () => {
    // b side is two panes side by side: it needs 320 px.
    const b = ratioBounds(row(0.5, L("a"), row(0.5, L("b"), L("c"))), [], AREA, MIN_PANE)!;
    expect(b).toEqual({ min: 0.16, max: 0.68 });
    // The inner row is 500 px of the 1000.
    expect(ratioBounds(row(0.5, L("a"), row(0.5, L("b"), L("c"))), ["b"], AREA, MIN_PANE)).toEqual({ min: 0.32, max: 0.68 });
  });

  it("is null for a path to a leaf or past the tree", () => {
    expect(ratioBounds(L("a"), [], AREA, MIN_PANE)).toBeNull();
    expect(ratioBounds(row(0.5, L("a"), L("b")), ["a"], AREA, MIN_PANE)).toBeNull();
    expect(ratioBounds(row(0.5, L("a"), L("b")), ["b", "a"], AREA, MIN_PANE)).toBeNull();
  });
});

describe("setRatio", () => {
  it("sets the ratio of the node at the path", () => {
    const layout = row(0.5, L("a"), col(0.5, L("b"), L("c")));
    expect(setRatio(layout, [], 0.3, AREA)).toEqual(row(0.3, L("a"), col(0.5, L("b"), L("c"))));
    expect(setRatio(layout, ["b"], 0.4, AREA)).toEqual(row(0.5, L("a"), col(0.4, L("b"), L("c"))));
  });

  it("clamps so every pane keeps MIN_PANE", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(setRatio(layout, [], 0.05, AREA)).toEqual(row(0.16, L("a"), L("b")));
    expect(setRatio(layout, [], 0.99, AREA)).toEqual(row(0.84, L("a"), L("b")));
    expect(setRatio(layout, [], 0.1, AREA, { w: 100, h: 80 })).toEqual(row(0.1, L("a"), L("b")));
  });

  it("keeps the ratio when the area is too small for any", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(setRatio(layout, [], 0.3, { w: 300, h: 600 })).toEqual(layout);
  });

  it("returns the layout as it was for a path that is not an inner node", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(setRatio(layout, ["a"], 0.3, AREA)).toEqual(layout);
  });
});

describe("equalize", () => {
  it("sets the ratio at the path to 0.5", () => {
    const layout = row(0.2, L("a"), col(0.8, L("b"), L("c")));
    expect(equalize(layout, [])).toEqual(row(0.5, L("a"), col(0.8, L("b"), L("c"))));
    expect(equalize(layout, ["b"])).toEqual(row(0.2, L("a"), col(0.5, L("b"), L("c"))));
    expect(equalize(layout, ["a"])).toEqual(layout);
  });
});

describe("resize", () => {
  it("moves the nearest parent with the matching direction by deltaPct, in the arrow's direction", () => {
    const layout = row(0.5, L("a"), col(0.5, L("b"), L("c")));
    // Left/Right on b: the row; up/down on b: the col.
    expect(resize(layout, "b", "left", 5, AREA)).toEqual(row(0.45, L("a"), col(0.5, L("b"), L("c"))));
    expect(resize(layout, "b", "right", 5, AREA)).toEqual(row(0.55, L("a"), col(0.5, L("b"), L("c"))));
    expect(resize(layout, "a", "right", 5, AREA)).toEqual(row(0.55, L("a"), col(0.5, L("b"), L("c"))));
    expect(resize(layout, "c", "up", 5, AREA)).toEqual(row(0.5, L("a"), col(0.45, L("b"), L("c"))));
    expect(resize(layout, "b", "down", 5, AREA)).toEqual(row(0.5, L("a"), col(0.55, L("b"), L("c"))));
  });

  it("takes the nearest matching parent, not the root", () => {
    const layout = row(0.5, L("a"), row(0.5, L("b"), L("c")));
    expect(resize(layout, "c", "left", 5, AREA)).toEqual(row(0.5, L("a"), row(0.45, L("b"), L("c"))));
  });

  it("does nothing without a parent in that direction", () => {
    const layout = row(0.5, L("a"), L("b"));
    expect(resize(layout, "a", "up", 5, AREA)).toEqual(layout);
    expect(resize(L("a"), "a", "left", 5, AREA)).toEqual(L("a"));
    expect(resize(layout, "x", "left", 5, AREA)).toEqual(layout);
  });

  it("clamps at MIN_PANE", () => {
    const layout = row(0.2, L("a"), L("b"));
    expect(resize(layout, "a", "left", 5, AREA)).toEqual(row(0.16, L("a"), L("b")));
    expect(resize(row(0.16, L("a"), L("b")), "a", "left", 5, AREA)).toEqual(row(0.16, L("a"), L("b")));
  });
});

describe("fits", () => {
  it("allows a split while both halves keep MIN_PANE", () => {
    expect(fits(L("a"), "a", "row", { w: 320, h: 80 })).toBe(true);
    expect(fits(L("a"), "a", "row", { w: 319, h: 80 })).toBe(false);
    expect(fits(L("a"), "a", "col", { w: 160, h: 160 })).toBe(true);
    expect(fits(L("a"), "a", "col", { w: 160, h: 159 })).toBe(false);
    expect(fits(L("a"), "a", "row", { w: 400, h: 79 })).toBe(false);
  });

  it("uses the target pane's own size", () => {
    const layout = row(0.5, L("a"), L("b"));
    // Each is 500 px wide: one more split fits, a pane of 250 px.
    expect(fits(layout, "a", "row", AREA)).toBe(true);
    expect(fits(row(0.25, L("a"), L("b")), "a", "row", AREA)).toBe(false);
    expect(fits(layout, "x", "row", AREA)).toBe(false);
  });
});

describe("nodeAt and dividers", () => {
  it("finds the node at a path", () => {
    const layout = row(0.5, L("a"), col(0.5, L("b"), L("c")));
    expect(nodeAt(layout, [])).toBe(layout);
    expect(nodeAt(layout, ["b", "a"])).toEqual(L("b"));
    expect(nodeAt(layout, ["a", "a"])).toBeNull();
  });

  it("lists one divider per inner node, with its path, direction, ratio and rect", () => {
    expect(dividers(L("a"))).toEqual([]);
    const layout = row(0.5, L("a"), col(0.25, L("b"), L("c")));
    expect(dividers(layout)).toEqual([
      { path: [], dir: "row", ratio: 0.5, rect: { x: 0, y: 0, w: 100, h: 100 } },
      { path: ["b"], dir: "col", ratio: 0.25, rect: { x: 50, y: 0, w: 50, h: 100 } },
    ]);
  });
});
