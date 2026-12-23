import { describe, expect, it } from "vitest";
import {
  breadcrumbs,
  clickSelect,
  displayPath,
  formatDate,
  formatEta,
  formatOctal,
  formatSize,
  initialMode,
  isDir,
  isOpenKey,
  joinPath,
  modeString,
  normalizeTyped,
  parentPath,
  parseOctal,
  pruneSelection,
  rowLabel,
  sortEntries,
  typeAhead,
} from "./files";
import type { FsEntry } from "./types";

function entry(name: string, kind: FsEntry["kind"], extra: Partial<FsEntry> = {}): FsEntry {
  return {
    name,
    kind,
    link_target: null,
    resolved: null,
    size: kind === "file" ? 0 : null,
    modified: 0,
    mode: null,
    owner: null,
    group: null,
    hidden: false,
    ...extra,
  };
}

describe("sortEntries", () => {
  const list = [
    entry("b.txt", "file", { size: 5, modified: 3 }),
    entry("file10", "file", { size: 1, modified: 1 }),
    entry("zdir", "dir"),
    entry("file2", "file", { size: 9, modified: 2 }),
    entry("link", "symlink", { resolved: "dir" }),
  ];

  it("puts folders (and links to folders) first, then names in natural order", () => {
    expect(sortEntries(list, "name", false).map((e) => e.name)).toEqual(["link", "zdir", "b.txt", "file2", "file10"]);
  });

  it("sorts by size and date, descending keeps folders first", () => {
    expect(sortEntries(list, "size", true).map((e) => e.name)).toEqual(["zdir", "link", "file2", "b.txt", "file10"]);
    expect(sortEntries(list, "modified", false).slice(2).map((e) => e.name)).toEqual(["file10", "file2", "b.txt"]);
  });

  it("knows a link to a folder is a folder", () => {
    expect(isDir(entry("l", "symlink", { resolved: "dir" }))).toBe(true);
    expect(isDir(entry("l", "symlink", { resolved: null }))).toBe(false);
  });
});

describe("paths", () => {
  it("joins and finds parents", () => {
    expect(joinPath("/", "a")).toBe("/a");
    expect(joinPath("/a", "b")).toBe("/a/b");
    expect(parentPath("/a/b")).toBe("/a");
    expect(parentPath("/a")).toBe("/");
    expect(parentPath("/")).toBeNull();
  });

  it("builds breadcrumbs", () => {
    expect(breadcrumbs("/C:/Users", "This PC")).toEqual([
      { label: "This PC", path: "/" },
      { label: "C:", path: "/C:" },
      { label: "Users", path: "/C:/Users" },
    ]);
    expect(breadcrumbs("/", "/")).toEqual([{ label: "/", path: "/" }]);
  });

  it("shows Windows disk paths the Windows way", () => {
    expect(displayPath("/c:/users/alice/a.txt", true)).toBe("C:\\users\\alice\\a.txt");
    expect(displayPath("/D:", true)).toBe("D:\\");
    expect(displayPath("/D:/", true)).toBe("D:\\");
    expect(displayPath("/", true)).toBe("/");
    expect(displayPath("/home/tester/c:/x", true)).toBe("/home/tester/c:/x");
    expect(displayPath("/c:/users", false)).toBe("/c:/users");
    expect(displayPath("/cc:/users", true)).toBe("/cc:/users");
  });

  it("names drives in capitals in breadcrumbs", () => {
    expect(breadcrumbs("/c:/x", "This PC")[1]).toEqual({ label: "C:", path: "/c:" });
  });

  it("normalizes typed paths, including Windows ones", () => {
    expect(normalizeTyped(" /home//alice/./x/.. ")).toBe("/home/alice");
    expect(normalizeTyped("C:\\Users\\alice")).toBe("/C:/Users/alice");
    expect(normalizeTyped("relative/path")).toBeNull();
  });
});

describe("permissions", () => {
  it("formats and parses modes", () => {
    expect(modeString(0o755)).toBe("rwxr-xr-x");
    expect(modeString(0o640)).toBe("rw-r-----");
    expect(parseOctal("644")).toBe(0o644);
    expect(parseOctal("0755")).toBe(0o755);
    expect(parseOctal("8")).toBeNull();
    expect(formatOctal(0o7)).toBe("007");
  });
});

describe("formatting", () => {
  it("formats sizes, dates and times", () => {
    expect(formatSize(null)).toBe("");
    expect(formatSize(512)).toBe("512 B");
    expect(formatSize(4096)).toBe("4.0 KB");
    expect(formatSize(1258291)).toBe("1.2 MB");
    expect(formatSize(50 * 1024 * 1024)).toBe("50 MB");
    expect(formatDate(null)).toBe("");
    expect(formatDate(0)).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/);
    expect(formatEta(9)).toBe("9s");
    expect(formatEta(185)).toBe("3m 05s");
    expect(formatEta(3720)).toBe("1h 02m");
  });
});

describe("clickSelect", () => {
  const names = ["a", "b", "c", "d"];
  const none = { selected: new Set<string>(), anchor: null };

  it("selects one on a plain click", () => {
    const s = clickSelect(names, none, "b", { ctrl: false, shift: false });
    expect([...s.selected]).toEqual(["b"]);
    expect(s.anchor).toBe("b");
  });

  it("toggles with Ctrl and selects a range with Shift", () => {
    let s = clickSelect(names, none, "a", { ctrl: false, shift: false });
    s = clickSelect(names, s, "c", { ctrl: true, shift: false });
    expect([...s.selected].sort()).toEqual(["a", "c"]);
    s = clickSelect(names, s, "c", { ctrl: true, shift: false });
    expect([...s.selected]).toEqual(["a"]);
    s = clickSelect(names, { selected: new Set(["b"]), anchor: "b" }, "d", { ctrl: false, shift: true });
    expect([...s.selected]).toEqual(["b", "c", "d"]);
    expect(s.anchor).toBe("b");
  });
});

describe("typeAhead", () => {
  it("finds the next name with the prefix and wraps around", () => {
    const names = ["apple", "banana", "avocado", "cherry"];
    expect(typeAhead(names, "a", 1)).toBe(2);
    expect(typeAhead(names, "a", 3)).toBe(0);
    expect(typeAhead(names, "AV", 0)).toBe(2);
    expect(typeAhead(names, "x", 0)).toBe(-1);
  });
});

describe("pruneSelection", () => {
  it("drops names that are gone and resets a vanished anchor", () => {
    const sel = { selected: new Set(["a", "b"]), anchor: "b" };
    const out = pruneSelection(sel, ["a", "c"]);
    expect([...out.selected]).toEqual(["a"]);
    expect(out.anchor).toBeNull();
  });
  it("returns the same object when nothing vanished", () => {
    const sel = { selected: new Set(["a"]), anchor: "a" };
    expect(pruneSelection(sel, ["a", "b"])).toBe(sel);
  });
});

describe("initialMode", () => {
  it("defaults by kind when there is no mode", () => {
    expect(initialMode([{ mode: null, dir: true }])).toBe(0o755);
    expect(initialMode([{ mode: null, dir: false }])).toBe(0o644);
  });
  it("keeps special bits for one item only", () => {
    expect(initialMode([{ mode: 0o4755, dir: false }])).toBe(0o4755);
    expect(initialMode([{ mode: 0o4755, dir: false }, { mode: 0o644, dir: false }])).toBe(0o755);
  });
});

describe("rowLabel", () => {
  const when = new Date(2026, 10, 12, 10, 30).getTime() / 1000;

  it("names a file with its kind, size and date", () => {
    expect(rowLabel(entry("notes.txt", "file", { size: 4096, modified: when }))).toBe(
      "notes.txt, file, 4.0 KB, modified 2026-11-12 10:30",
    );
  });

  it("gives a folder no size", () => {
    expect(rowLabel(entry("src", "dir", { size: 4096, modified: when }))).toBe("src, folder, modified 2026-11-12 10:30");
  });

  it("says where a symlink points", () => {
    expect(rowLabel(entry("link", "symlink", { resolved: "file", size: 10, modified: when }))).toBe(
      "link, link to file, 10 B, modified 2026-11-12 10:30",
    );
    expect(rowLabel(entry("up", "symlink", { resolved: "dir", modified: when }))).toBe(
      "up, link to folder, modified 2026-11-12 10:30",
    );
    expect(rowLabel(entry("gone", "symlink", { modified: null }))).toBe("gone, broken link");
  });

  it("says a file is hidden", () => {
    expect(rowLabel(entry(".bashrc", "file", { size: 220, modified: when, hidden: true }))).toBe(
      ".bashrc, file, hidden, 220 B, modified 2026-11-12 10:30",
    );
    expect(rowLabel(entry(".git", "dir", { modified: null, hidden: true }))).toBe(".git, folder, hidden");
  });

  it("leaves out what is unknown", () => {
    expect(rowLabel(entry("dev", "other", { size: null, modified: null }))).toBe("dev, special file");
  });
});

describe("isOpenKey", () => {
  const key = (k: string, mods: Partial<{ ctrl: boolean; shift: boolean; alt: boolean; meta: boolean }> = {}) => ({
    key: k,
    ctrlKey: mods.ctrl ?? false,
    shiftKey: mods.shift ?? false,
    altKey: mods.alt ?? false,
    metaKey: mods.meta ?? false,
  });

  it("is a plain Enter", () => {
    expect(isOpenKey(key("Enter"))).toBe(true);
  });

  it("is not Enter with a modifier: Ctrl+Shift+Enter zooms a terminal pane, not opens a file", () => {
    expect(isOpenKey(key("Enter", { ctrl: true, shift: true }))).toBe(false);
    expect(isOpenKey(key("Enter", { ctrl: true }))).toBe(false);
    expect(isOpenKey(key("Enter", { shift: true }))).toBe(false);
    expect(isOpenKey(key("Enter", { alt: true }))).toBe(false);
    expect(isOpenKey(key("Enter", { meta: true }))).toBe(false);
  });

  it("is not another key", () => {
    expect(isOpenKey(key("a"))).toBe(false);
  });
});
