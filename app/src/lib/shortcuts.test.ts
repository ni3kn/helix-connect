import { describe, expect, it } from "vitest";
import { SHORTCUTS, ariaFor, globalKey, shortcutFor } from "./shortcuts";

// Tests run in Node; the app has no Node types, so fs comes in untyped.
const fs = await import(/* @vite-ignore */ ["node", "fs"].join(":"));
const readme: string = fs.readFileSync(new URL("../../../README.md", import.meta.url), "utf8");

const key = (k: string, mods: Partial<{ ctrl: boolean; shift: boolean; alt: boolean; meta: boolean; code: string }> = {}) => ({
  key: k,
  code: mods.code,
  ctrlKey: mods.ctrl ?? false,
  shiftKey: mods.shift ?? false,
  altKey: mods.alt ?? false,
  metaKey: mods.meta ?? false,
});

describe("globalKey", () => {
  it("switches tabs with Ctrl+Tab and Ctrl+Shift+Tab", () => {
    expect(globalKey(key("Tab", { ctrl: true }))).toEqual({ kind: "nextTab" });
    expect(globalKey(key("Tab", { ctrl: true, shift: true }))).toEqual({ kind: "prevTab" });
  });

  it("leaves plain Tab, Shift+Tab and Alt+Tab alone", () => {
    expect(globalKey(key("Tab"))).toBeNull();
    expect(globalKey(key("Tab", { shift: true }))).toBeNull();
    expect(globalKey(key("Tab", { ctrl: true, alt: true }))).toBeNull();
  });

  it("goes to tab N with Ctrl+1..Ctrl+9 (index from 0)", () => {
    expect(globalKey(key("1", { ctrl: true }))).toEqual({ kind: "tab", index: 0 });
    expect(globalKey(key("9", { ctrl: true }))).toEqual({ kind: "tab", index: 8 });
    // Ctrl+0 is not a tab: it resets the terminal zoom.
    expect(globalKey(key("0", { ctrl: true }))).toEqual({ kind: "zoomReset" });
    expect(globalKey(key("1"))).toBeNull();
    expect(globalKey(key("1", { ctrl: true, shift: true }))).toBeNull();
    expect(globalKey(key("1", { ctrl: true, alt: true }))).toBeNull();
  });

  it("opens the snippet picker with Ctrl+Shift+S but leaves Ctrl+S alone", () => {
    expect(globalKey(key("S", { ctrl: true, shift: true }))).toEqual({ kind: "snippets" });
    expect(globalKey(key("s", { ctrl: true, shift: true }))).toEqual({ kind: "snippets" });
    expect(globalKey(key("s", { ctrl: true }))).toBeNull();
    expect(globalKey(key("S", { ctrl: true, shift: true, alt: true }))).toBeNull();
  });

  it("closes the pane or tab with Ctrl+Shift+W but leaves Ctrl+W alone", () => {
    expect(globalKey(key("W", { ctrl: true, shift: true }))).toEqual({ kind: "closePane" });
    expect(globalKey(key("w", { ctrl: true, shift: true }))).toEqual({ kind: "closePane" });
    expect(globalKey(key("w", { ctrl: true }))).toBeNull();
    expect(globalKey(key("W", { ctrl: true }))).toBeNull();
  });

  it("moves between areas with Ctrl+F6 and Ctrl+Shift+F6", () => {
    expect(globalKey(key("F6", { ctrl: true }))).toEqual({ kind: "nextArea" });
    expect(globalKey(key("F6", { ctrl: true, shift: true }))).toEqual({ kind: "prevArea" });
    // F6 alone is "move" in the file list.
    expect(globalKey(key("F6"))).toBeNull();
    expect(globalKey(key("F6", { shift: true }))).toBeNull();
  });

  it("opens the command palette with Ctrl+K and Cmd+K", () => {
    expect(globalKey(key("k", { ctrl: true }))).toEqual({ kind: "palette" });
    expect(globalKey(key("K", { ctrl: true }))).toEqual({ kind: "palette" });
    expect(globalKey(key("k", { meta: true }))).toEqual({ kind: "palette" });
    expect(globalKey(key("k", { ctrl: true, shift: true }))).toBeNull();
    expect(globalKey(key("k"))).toBeNull();
  });

  it("opens the settings with Ctrl+,", () => {
    expect(globalKey(key(",", { ctrl: true, code: "Comma" }))).toEqual({ kind: "settings" });
    expect(globalKey(key(",", { meta: true }))).toEqual({ kind: "settings" });
    expect(globalKey(key(",", { ctrl: true, alt: true }))).toBeNull();
    expect(globalKey(key("<", { ctrl: true, shift: true }))).toBeNull();
    expect(globalKey(key(","))).toBeNull();
  });

  it("toggles the sidebar with Ctrl+Shift+B, but Ctrl+B goes to the terminal", () => {
    expect(globalKey(key("B", { ctrl: true, shift: true }))).toEqual({ kind: "toggleSidebar" });
    expect(globalKey(key("b", { ctrl: true, shift: true }))).toEqual({ kind: "toggleSidebar" });
    expect(globalKey(key("B", { meta: true, shift: true }))).toEqual({ kind: "toggleSidebar" });
    // Ctrl+B is the tmux prefix and backward-char in shells.
    expect(globalKey(key("b", { ctrl: true }))).toBeNull();
    expect(globalKey(key("B", { ctrl: true, shift: true, alt: true }))).toBeNull();
    expect(globalKey(key("B", { shift: true }))).toBeNull();
  });

  it("opens help with F1 without modifiers only", () => {
    expect(globalKey(key("F1"))).toEqual({ kind: "help" });
    expect(globalKey(key("F1", { ctrl: true }))).toBeNull();
    expect(globalKey(key("F1", { shift: true }))).toBeNull();
    expect(globalKey(key("F1", { alt: true }))).toBeNull();
  });

  it("zooms the terminal with Ctrl+= / Ctrl++ / Ctrl+- / Ctrl+0", () => {
    expect(globalKey(key("=", { ctrl: true, code: "Equal" }))).toEqual({ kind: "zoomIn" });
    // US layout: + is Shift+=.
    expect(globalKey(key("+", { ctrl: true, shift: true, code: "Equal" }))).toEqual({ kind: "zoomIn" });
    // Layouts with a + key of its own (German: BracketRight).
    expect(globalKey(key("+", { ctrl: true, code: "BracketRight" }))).toEqual({ kind: "zoomIn" });
    expect(globalKey(key("-", { ctrl: true, code: "Minus" }))).toEqual({ kind: "zoomOut" });
    expect(globalKey(key("0", { ctrl: true, code: "Digit0" }))).toEqual({ kind: "zoomReset" });
    expect(globalKey(key("=", { meta: true }))).toEqual({ kind: "zoomIn" });
  });

  it("zooms with the numpad keys too", () => {
    expect(globalKey(key("+", { ctrl: true, code: "NumpadAdd" }))).toEqual({ kind: "zoomIn" });
    expect(globalKey(key("-", { ctrl: true, code: "NumpadSubtract" }))).toEqual({ kind: "zoomOut" });
    expect(globalKey(key("0", { ctrl: true, code: "Numpad0" }))).toEqual({ kind: "zoomReset" });
    // Num Lock off: Numpad 0 is Insert, but the code still says which key it is.
    expect(globalKey(key("Insert", { ctrl: true, code: "Numpad0" }))).toEqual({ kind: "zoomReset" });
  });

  it("leaves zoom keys without Ctrl, with Alt, or shifted minus and zero alone", () => {
    expect(globalKey(key("=", { code: "Equal" }))).toBeNull();
    expect(globalKey(key("+", { code: "NumpadAdd" }))).toBeNull();
    expect(globalKey(key("-", { ctrl: true, alt: true, code: "Minus" }))).toBeNull();
    expect(globalKey(key("_", { ctrl: true, shift: true, code: "Minus" }))).toBeNull();
    expect(globalKey(key(")", { ctrl: true, shift: true, code: "Digit0" }))).toBeNull();
  });

  it("ignores everything else", () => {
    for (const k of ["a", "Enter", "Escape", "F5", "F2", "ArrowLeft"]) {
      expect(globalKey(key(k))).toBeNull();
      expect(globalKey(key(k, { ctrl: true }))).toBeNull();
    }
  });
});

describe("globalKey with panes", () => {
  // A terminal tab with three panes in view; one pane; zoomed (three panes, one in view).
  const many = { terminal: true, panes: 3, visible: 3 };
  const one = { terminal: true, panes: 1, visible: 1 };
  const zoomed = { terminal: true, panes: 3, visible: 1 };
  const files = { terminal: false, panes: 1, visible: 1 };
  const arrows = ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"] as const;
  const dirOf = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" } as const;

  it("moves the focus with Alt+arrows only with more than one pane in view", () => {
    for (const a of arrows) {
      expect(globalKey(key(a, { alt: true }), many)).toEqual({ kind: "focusPane", dir: dirOf[a] });
      // One pane, or zoomed: the shell gets the key.
      expect(globalKey(key(a, { alt: true }), one)).toBeNull();
      expect(globalKey(key(a, { alt: true }), zoomed)).toBeNull();
      expect(globalKey(key(a, { alt: true }), files)).toBeNull();
      // AltGr (Ctrl+Alt) is not Alt.
      expect(globalKey(key(a, { alt: true, ctrl: true }), many)).toBeNull();
    }
  });

  it("resizes with Alt+Shift+arrows only with more than one pane in view", () => {
    for (const a of arrows) {
      expect(globalKey(key(a, { alt: true, shift: true }), many)).toEqual({ kind: "resizePane", dir: dirOf[a] });
      expect(globalKey(key(a, { alt: true, shift: true }), one)).toBeNull();
      expect(globalKey(key(a, { alt: true, shift: true }), zoomed)).toBeNull();
    }
  });

  it("splits with Alt+Shift+= / Alt+Shift++ / Alt+Shift+- and the numpad, only in a terminal tab", () => {
    for (const ctx of [one, many, zoomed]) {
      expect(globalKey(key("=", { alt: true, shift: true, code: "Equal" }), ctx)).toEqual({ kind: "splitPane", dir: "row" });
      // US layout: Shift+= gives "+".
      expect(globalKey(key("+", { alt: true, shift: true, code: "Equal" }), ctx)).toEqual({ kind: "splitPane", dir: "row" });
      expect(globalKey(key("+", { alt: true, shift: true, code: "NumpadAdd" }), ctx)).toEqual({ kind: "splitPane", dir: "row" });
      expect(globalKey(key("-", { alt: true, shift: true, code: "Minus" }), ctx)).toEqual({ kind: "splitPane", dir: "col" });
      // US layout: Shift+- gives "_".
      expect(globalKey(key("_", { alt: true, shift: true, code: "Minus" }), ctx)).toEqual({ kind: "splitPane", dir: "col" });
      expect(globalKey(key("-", { alt: true, shift: true, code: "NumpadSubtract" }), ctx)).toEqual({ kind: "splitPane", dir: "col" });
    }
    expect(globalKey(key("+", { alt: true, shift: true, code: "Equal" }), files)).toBeNull();
    expect(globalKey(key("_", { alt: true, shift: true, code: "Minus" }), files)).toBeNull();
    // Without Shift, or with Ctrl too, it is no split.
    expect(globalKey(key("=", { alt: true, code: "Equal" }), many)).toBeNull();
    expect(globalKey(key("-", { alt: true, code: "Minus" }), many)).toBeNull();
    expect(globalKey(key("+", { alt: true, shift: true, ctrl: true, code: "Equal" }), many)).toBeNull();
  });

  it("zooms the pane with Ctrl+Shift+Enter in a terminal tab with more than one pane", () => {
    expect(globalKey(key("Enter", { ctrl: true, shift: true }), many)).toEqual({ kind: "zoomPane" });
    // Zoomed: the same key ends the zoom.
    expect(globalKey(key("Enter", { ctrl: true, shift: true }), zoomed)).toEqual({ kind: "zoomPane" });
    expect(globalKey(key("Enter", { ctrl: true, shift: true }), one)).toBeNull();
    expect(globalKey(key("Enter", { ctrl: true, shift: true }), files)).toBeNull();
    expect(globalKey(key("Enter", { ctrl: true }), many)).toBeNull();
  });

  it("closes the pane with Ctrl+Shift+W whatever the panes", () => {
    for (const ctx of [many, one, zoomed, files]) {
      expect(globalKey(key("W", { ctrl: true, shift: true }), ctx)).toEqual({ kind: "closePane" });
    }
  });

  it("catches no pane key without a context", () => {
    expect(globalKey(key("ArrowLeft", { alt: true }))).toBeNull();
    expect(globalKey(key("ArrowLeft", { alt: true, shift: true }))).toBeNull();
    expect(globalKey(key("+", { alt: true, shift: true, code: "Equal" }))).toBeNull();
    expect(globalKey(key("_", { alt: true, shift: true, code: "Minus" }))).toBeNull();
    expect(globalKey(key("Enter", { ctrl: true, shift: true }))).toBeNull();
  });

  it("leaves other Alt keys to the shell", () => {
    for (const k of ["b", "f", ".", "Enter", "Backspace"]) {
      expect(globalKey(key(k, { alt: true }), many)).toBeNull();
      expect(globalKey(key(k, { alt: true, shift: true }), many)).toBeNull();
    }
  });
});

describe("SHORTCUTS", () => {
  it("has the keys from the plan", () => {
    const keys = SHORTCUTS.map((s) => s.keys);
    for (const k of [
      "Ctrl+Tab",
      "Ctrl+Shift+Tab",
      "Ctrl+1 … Ctrl+9",
      "Ctrl+Shift+W",
      "Ctrl+F6",
      "Ctrl+Shift+F6",
      "Ctrl+K",
      "F1",
      "Ctrl+Left / Ctrl+Right",
      "Ctrl+L / F4",
      "F5",
      "F6",
      "F7",
      "F2",
      "Delete",
      "Enter",
      "Backspace",
      "Ctrl+A",
      "Shift+F10 / Menu",
      "Ctrl+= / Ctrl+- / Ctrl+0",
      "Ctrl+,",
      "Ctrl+Shift+B",
      "Alt+Shift+=",
      "Alt+Shift+-",
      "Alt+Left / Alt+Right / Alt+Up / Alt+Down",
      "Alt+Shift+Left / Alt+Shift+Right / Alt+Shift+Up / Alt+Shift+Down",
      "Ctrl+Shift+Enter",
    ]) {
      expect(keys).toContain(k);
    }
    expect(keys.some((k) => k === "Ctrl+W")).toBe(false);
    expect(keys.some((k) => k === "Ctrl+B")).toBe(false);
    expect(shortcutFor("Command palette")?.keys).toBe("Ctrl+K");
    expect(shortcutFor("Search hosts")).toBeUndefined();
    expect(shortcutFor("Close pane or tab")?.keys).toBe("Ctrl+Shift+W");
    expect(shortcutFor("Close tab")).toBeUndefined();
    expect(shortcutFor("Split right")?.keys).toBe("Alt+Shift+=");
    expect(shortcutFor("Split down")?.keys).toBe("Alt+Shift+-");
    expect(shortcutFor("Zoom pane")?.keys).toBe("Ctrl+Shift+Enter");
    expect(SHORTCUTS.filter((s) => s.where === "Sidebar edge").map((s) => s.keys)).toEqual(["Left / Right", "Home / End", "Enter"]);
  });

  it("is listed in the README, row for row", () => {
    const section = readme.replace(/\r\n/g, "\n").split("\n## Keyboard shortcuts\n")[1];
    expect(section).toBeDefined();
    const lines = section.split("\n## ")[0].split("\n").filter((l) => l.startsWith("|"));
    const [header, rule, ...rows] = lines;
    const cells = (l: string) => l.slice(1, -1).split("|").map((c) => c.trim());
    expect(cells(header)).toEqual(["Keys", "Action", "Where"]);
    expect(cells(rule).every((c) => /^:?-+:?$/.test(c))).toBe(true);
    expect(rows.map(cells)).toEqual(SHORTCUTS.map((s) => [s.keys, s.action, s.where]));
  });

  it("has no pipe characters that would break the table", () => {
    for (const s of SHORTCUTS) expect(`${s.keys}${s.action}`).not.toContain("|");
  });
});

describe("shortcutFor", () => {
  it("finds a shortcut by its action", () => {
    expect(shortcutFor("Rename")?.keys).toBe("F2");
    expect(shortcutFor("Copy to other side")?.keys).toBe("F5");
    expect(shortcutFor("Move to other side")?.keys).toBe("F6");
    expect(shortcutFor("New folder")?.keys).toBe("F7");
    expect(shortcutFor("Delete")?.keys).toBe("Delete");
  });

  it("returns undefined for an action without a shortcut", () => {
    expect(shortcutFor("Copy path")).toBeUndefined();
  });
});

describe("ariaFor", () => {
  it("gives the aria-keyshortcuts form of shown keys", () => {
    expect(ariaFor("Ctrl+Shift+W")).toBe("Control+Shift+W");
    expect(ariaFor("F2")).toBe("F2");
    expect(ariaFor("Ctrl+L / F4")).toBe("Control+L F4");
  });
});
