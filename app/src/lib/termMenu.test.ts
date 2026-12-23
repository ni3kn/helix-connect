import { describe, expect, it, vi } from "vitest";
import { cursorPoint, isMenuKey, menuRefocus, terminalMenu, type TermMenuHandlers } from "./termMenu";

function handlers(): TermMenuHandlers {
  return { copy: vi.fn(), paste: vi.fn(), split: vi.fn(), closePane: vi.fn() };
}

const labels = (items: ReturnType<typeof terminalMenu>) => items.map((i) => (i === "separator" ? "—" : i.label));
const item = (items: ReturnType<typeof terminalMenu>, label: string) => {
  const found = items.find((i) => i !== "separator" && i.label === label);
  if (!found || found === "separator") throw new Error(`no ${label}`);
  return found;
};

describe("terminalMenu", () => {
  it("has Copy, Paste, the splits and Close pane, in groups", () => {
    expect(labels(terminalMenu("", handlers()))).toEqual([
      "Copy",
      "Paste",
      "—",
      "Split right",
      "Split down",
      "Split right with…",
      "Split down with…",
      "—",
      "Close pane",
    ]);
  });

  it("enables Copy only with a selection, and copies that selection", () => {
    const h = handlers();
    const none = item(terminalMenu("", h), "Copy");
    expect(none.disabled).toBe(true);
    expect(none.hint).toBe("Select text in the terminal first.");
    const some = item(terminalMenu("ls -la", h), "Copy");
    expect(some.disabled).toBe(false);
    some.action();
    expect(h.copy).toHaveBeenCalledWith("ls -la");
  });

  it("pastes, splits and closes through the handlers", () => {
    const h = handlers();
    const items = terminalMenu("", h);
    item(items, "Paste").action();
    item(items, "Split right").action();
    item(items, "Split down").action();
    item(items, "Split right with…").action();
    item(items, "Split down with…").action();
    item(items, "Close pane").action();
    expect(h.paste).toHaveBeenCalledOnce();
    expect(vi.mocked(h.split).mock.calls).toEqual([
      ["row", false],
      ["col", false],
      ["row", true],
      ["col", true],
    ]);
    expect(h.closePane).toHaveBeenCalledOnce();
  });

  it("shows the keys of the pane actions", () => {
    const items = terminalMenu("", handlers());
    expect(item(items, "Split right").shortcut).toBe("Alt+Shift+=");
    expect(item(items, "Split down").shortcut).toBe("Alt+Shift+-");
    expect(item(items, "Close pane").shortcut).toBe("Ctrl+Shift+W");
    expect(item(items, "Paste").shortcut).toBeUndefined();
  });
});

describe("isMenuKey", () => {
  const key = (k: string, mods: Partial<{ type: string; ctrl: boolean; shift: boolean; alt: boolean; meta: boolean }> = {}) => ({
    type: mods.type ?? "keydown",
    key: k,
    ctrlKey: mods.ctrl ?? false,
    shiftKey: mods.shift ?? false,
    altKey: mods.alt ?? false,
    metaKey: mods.meta ?? false,
  });

  it("is Shift+F10 or the Menu key, on keydown", () => {
    expect(isMenuKey(key("F10", { shift: true }))).toBe(true);
    expect(isMenuKey(key("ContextMenu"))).toBe(true);
    expect(isMenuKey(key("F10", { shift: true, type: "keyup" }))).toBe(false);
    expect(isMenuKey(key("ContextMenu", { type: "keypress" }))).toBe(false);
  });

  it("leaves F10 and other F10 combinations to the shell", () => {
    expect(isMenuKey(key("F10"))).toBe(false);
    expect(isMenuKey(key("F10", { shift: true, ctrl: true }))).toBe(false);
    expect(isMenuKey(key("F10", { shift: true, alt: true }))).toBe(false);
    expect(isMenuKey(key("F10", { shift: true, meta: true }))).toBe(false);
  });
});

describe("cursorPoint", () => {
  it("is the bottom right corner of the cursor's cell", () => {
    // 80×24 cells of 10×20 px, the screen at (100, 50).
    const screen = { left: 100, top: 50, width: 800, height: 480 };
    expect(cursorPoint(screen, 80, 24, 0, 0)).toEqual({ x: 110, y: 70 });
    expect(cursorPoint(screen, 80, 24, 4, 2)).toEqual({ x: 150, y: 110 });
  });

  it("keeps a point inside the screen when the cursor is past the last cell", () => {
    const screen = { left: 0, top: 0, width: 800, height: 480 };
    expect(cursorPoint(screen, 80, 24, 80, 30)).toEqual({ x: 800, y: 480 });
  });
});

describe("menuRefocus", () => {
  const pane = (shown: boolean, focused: boolean) => ({ shown, focused });

  it("gives the terminal the keyboard back while the focus is still in the menu or nowhere", () => {
    expect(menuRefocus(pane(true, true), "menu")).toBe(true);
    expect(menuRefocus(pane(true, true), "none")).toBe(true);
  });

  it("leaves focus that went elsewhere there (Alt+arrow, Ctrl+F6, a click)", () => {
    expect(menuRefocus(pane(true, true), "elsewhere")).toBe(false);
  });

  it("never for a pane that is no longer the focused one", () => {
    expect(menuRefocus(pane(true, false), "menu")).toBe(false);
    expect(menuRefocus(pane(true, false), "none")).toBe(false);
  });

  it("never while hidden or locked", () => {
    expect(menuRefocus(pane(false, true), "menu")).toBe(false);
    expect(menuRefocus(pane(false, true), "none")).toBe(false);
  });
});
