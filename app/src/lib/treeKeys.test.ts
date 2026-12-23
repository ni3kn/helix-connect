import { describe, expect, it } from "vitest";
import { isTreeKey, treeKey, type TreeKeyItem } from "./treeKeys";

// prod (open group)
//   alpha
//   beta
//   db (closed group)
// lab (open group, empty)
// local
const items: TreeKeyItem[] = [
  { id: "prod", depth: 0, expandable: true, expanded: true, activatable: false, label: "prod" },
  { id: "alpha", depth: 1, expandable: false, expanded: false, activatable: true, label: "Alpha" },
  { id: "beta", depth: 1, expandable: false, expanded: false, activatable: true, label: "beta" },
  { id: "db", depth: 1, expandable: true, expanded: false, activatable: false, label: "db" },
  { id: "lab", depth: 0, expandable: true, expanded: true, activatable: false, label: "lab" },
  { id: "local", depth: 0, expandable: false, expanded: false, activatable: true, label: "local" },
];
const press = (focus: string | null, key: string) => treeKey({ items, focus }, key);

describe("treeKey", () => {
  it("moves down and up through the visible items and stops at the ends", () => {
    expect(press("prod", "ArrowDown")).toEqual({ focus: "alpha" });
    expect(press("db", "ArrowDown")).toEqual({ focus: "lab" });
    expect(press("local", "ArrowDown")).toEqual({ focus: "local" });
    expect(press("lab", "ArrowUp")).toEqual({ focus: "db" });
    expect(press("prod", "ArrowUp")).toEqual({ focus: "prod" });
  });

  it("goes to the first and last item with Home and End", () => {
    expect(press("beta", "Home")).toEqual({ focus: "prod" });
    expect(press("beta", "End")).toEqual({ focus: "local" });
  });

  it("expands a closed group with Right, then goes to its first child", () => {
    expect(press("db", "ArrowRight")).toEqual({ focus: "db", toggle: "db" });
    expect(press("prod", "ArrowRight")).toEqual({ focus: "alpha" });
  });

  it("stays on an open empty group and on a host with Right", () => {
    expect(press("lab", "ArrowRight")).toEqual({ focus: "lab" });
    expect(press("alpha", "ArrowRight")).toEqual({ focus: "alpha" });
  });

  it("collapses an open group with Left, otherwise goes to the parent", () => {
    expect(press("prod", "ArrowLeft")).toEqual({ focus: "prod", toggle: "prod" });
    expect(press("beta", "ArrowLeft")).toEqual({ focus: "prod" });
    expect(press("db", "ArrowLeft")).toEqual({ focus: "prod" });
  });

  it("stays on a top-level item without a parent with Left", () => {
    expect(press("local", "ArrowLeft")).toEqual({ focus: "local" });
  });

  it("opens a host and toggles a group with Enter and Space", () => {
    expect(press("alpha", "Enter")).toEqual({ focus: "alpha", activate: "alpha" });
    expect(press("local", " ")).toEqual({ focus: "local", activate: "local" });
    expect(press("db", "Enter")).toEqual({ focus: "db", toggle: "db" });
    expect(press("prod", " ")).toEqual({ focus: "prod", toggle: "prod" });
  });

  it("jumps to the next item that starts with a letter, ignoring case and wrapping", () => {
    expect(press("prod", "a")).toEqual({ focus: "alpha" });
    expect(press("prod", "B")).toEqual({ focus: "beta" });
    expect(press("lab", "l")).toEqual({ focus: "local" });
    expect(press("local", "l")).toEqual({ focus: "lab" });
    expect(press("local", "p")).toEqual({ focus: "prod" });
  });

  it("stays put when no item starts with the letter", () => {
    expect(press("beta", "z")).toEqual({ focus: "beta" });
  });

  it("leaves other keys alone", () => {
    expect(press("beta", "F2")).toEqual({ focus: "beta" });
    expect(press("beta", ".")).toEqual({ focus: "beta" });
  });

  it("jumps by digit too", () => {
    const named = [
      { id: "a", depth: 0, expandable: false, expanded: false, activatable: true, label: "alpha" },
      { id: "n", depth: 0, expandable: false, expanded: false, activatable: true, label: "10.0.0.5" },
    ];
    expect(treeKey({ items: named, focus: "a" }, "1")).toEqual({ focus: "n" });
  });

  // site (open)
  //   rack (open)
  //     web
  //   spare (open, empty)
  //   db
  const deep: TreeKeyItem[] = [
    { id: "site", depth: 0, expandable: true, expanded: true, activatable: false, label: "site" },
    { id: "rack", depth: 1, expandable: true, expanded: true, activatable: false, label: "rack" },
    { id: "web", depth: 2, expandable: false, expanded: false, activatable: true, label: "web" },
    { id: "spare", depth: 1, expandable: true, expanded: true, activatable: false, label: "spare" },
    { id: "db", depth: 1, expandable: false, expanded: false, activatable: true, label: "db" },
  ];

  it("goes from depth 2 to its direct parent with Left, not the root", () => {
    expect(treeKey({ items: deep, focus: "web" }, "ArrowLeft")).toEqual({ focus: "rack" });
  });

  it("goes into an open group with Right only when it has a child", () => {
    expect(treeKey({ items: deep, focus: "rack" }, "ArrowRight")).toEqual({ focus: "web" });
    // The next item is a sibling: nothing happens.
    expect(treeKey({ items: deep, focus: "spare" }, "ArrowRight")).toEqual({ focus: "spare" });
  });

  it("starts at an end when nothing is focused", () => {
    expect(press(null, "ArrowDown")).toEqual({ focus: "prod" });
    expect(press(null, "Home")).toEqual({ focus: "prod" });
    expect(press(null, "End")).toEqual({ focus: "local" });
    expect(press(null, "ArrowUp")).toEqual({ focus: "local" });
    expect(press("gone", "ArrowDown")).toEqual({ focus: "prod" });
    expect(press(null, "b")).toEqual({ focus: "beta" });
    expect(press(null, "z")).toEqual({ focus: null });
    expect(press(null, "F2")).toEqual({ focus: null });
  });

  it("does nothing in an empty tree", () => {
    for (const key of ["ArrowDown", "ArrowUp", "Home", "End", "ArrowRight", "ArrowLeft", "Enter", " ", "a"]) {
      expect(treeKey({ items: [], focus: null }, key)).toEqual({ focus: null });
      expect(treeKey({ items: [], focus: "prod" }, key)).toEqual({ focus: null });
    }
  });

  it("works with a single item", () => {
    const one = [{ id: "x", depth: 0, expandable: false, expanded: false, activatable: true, label: "x" }];
    expect(treeKey({ items: one, focus: "x" }, "ArrowDown")).toEqual({ focus: "x" });
    expect(treeKey({ items: one, focus: "x" }, "ArrowUp")).toEqual({ focus: "x" });
    expect(treeKey({ items: one, focus: "x" }, "x")).toEqual({ focus: "x" });
  });
});

describe("treeKey with live rows", () => {
  // ssh host with children (closed), docker node (open) with a running and a stopped container
  const mixed: TreeKeyItem[] = [
    { id: "ssh", depth: 0, expandable: true, expanded: false, activatable: true, label: "ssh" },
    { id: "docker", depth: 0, expandable: true, expanded: true, activatable: false, label: "Docker" },
    { id: "web", depth: 1, expandable: false, expanded: false, activatable: true, label: "web" },
    { id: "db", depth: 1, expandable: false, expanded: false, activatable: false, label: "db" },
  ];
  const key = (focus: string, k: string) => treeKey({ items: mixed, focus }, k);

  it("opens an expandable host with Enter, and toggles it with Right", () => {
    expect(key("ssh", "Enter")).toEqual({ focus: "ssh", activate: "ssh" });
    expect(key("ssh", " ")).toEqual({ focus: "ssh", activate: "ssh" });
    expect(key("ssh", "ArrowRight")).toEqual({ focus: "ssh", toggle: "ssh" });
  });

  it("toggles a docker node with Enter", () => {
    expect(key("docker", "Enter")).toEqual({ focus: "docker", toggle: "docker" });
  });

  it("only keeps the focus on a stopped container with Enter", () => {
    expect(key("db", "Enter")).toEqual({ focus: "db" });
    expect(key("db", " ")).toEqual({ focus: "db" });
  });

  it("opens a running container with Enter", () => {
    expect(key("web", "Enter")).toEqual({ focus: "web", activate: "web" });
  });

  it("goes from a container to the docker node with Left", () => {
    expect(key("web", "ArrowLeft")).toEqual({ focus: "docker" });
  });
});

describe("isTreeKey", () => {
  it("knows the keys treeKey handles", () => {
    for (const key of ["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Home", "End", "Enter", " ", "a", "Z", "1", "é"]) {
      expect(isTreeKey(key)).toBe(true);
    }
    for (const key of ["Tab", "Escape", "F10", "F2", "Shift", "ContextMenu", ".", "-", "/", "*"]) {
      expect(isTreeKey(key)).toBe(false);
    }
  });
});
