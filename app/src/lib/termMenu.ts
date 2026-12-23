// The terminal's context menu (right click, Shift+F10, the Menu key): what it holds and where the
// keyboard opens it. Pure; Terminal.svelte shows it with ContextMenu.

import type { MenuItem } from "./ContextMenu.svelte";
import type { SplitDir } from "./panes";
import { shortcutFor } from "./shortcuts";

export interface TermMenuHandlers {
  /** Puts the selection on the clipboard. */
  copy(text: string): void;
  /** The clipboard's text into the terminal, as Ctrl+V does. */
  paste(): void;
  /** A new pane: to the same target, or (`pick`) to a host chosen in the palette. */
  split(dir: SplitDir, pick: boolean): void;
  closePane(): void;
}

function item(label: string, action: () => void, extra: Partial<MenuItem> = {}): MenuItem {
  return { label, action, shortcut: shortcutFor(label)?.keys, ...extra };
}

/** The menu for a terminal with `selection` selected ("" for none). */
export function terminalMenu(selection: string, h: TermMenuHandlers): (MenuItem | "separator")[] {
  return [
    item("Copy", () => h.copy(selection), selection ? { disabled: false } : { disabled: true, hint: "Select text in the terminal first." }),
    item("Paste", () => h.paste()),
    "separator",
    item("Split right", () => h.split("row", false)),
    item("Split down", () => h.split("col", false)),
    item("Split right with…", () => h.split("row", true)),
    item("Split down with…", () => h.split("col", true)),
    "separator",
    item("Close pane", () => h.closePane(), { shortcut: shortcutFor("Close pane or tab")?.keys }),
  ];
}

/** Shift+F10 or the Menu key: the menu opens at the cursor. Plain F10 and its other
 *  combinations go to the shell. */
export function isMenuKey(e: { type: string; key: string; ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean }): boolean {
  if (e.type !== "keydown") return false;
  if (e.key === "ContextMenu") return true;
  return e.key === "F10" && e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey;
}

/** Where a keyboard-opened menu goes: the bottom right corner of the cursor's cell, inside
 *  the screen. `cursorX`/`cursorY` count cells from the top left of the viewport. */
export function cursorPoint(
  screen: { left: number; top: number; width: number; height: number },
  cols: number,
  rows: number,
  cursorX: number,
  cursorY: number,
): { x: number; y: number } {
  const cellW = screen.width / cols;
  const cellH = screen.height / rows;
  return {
    x: screen.left + Math.min(cursorX + 1, cols) * cellW,
    y: screen.top + Math.min(cursorY + 1, rows) * cellH,
  };
}

/** Whether closing the menu gives the terminal the keyboard back: only for the shown, unlocked
 *  pane that is still the focused one, and only while the focus is in the menu or nowhere
 *  (Escape, an item, a click on nothing). Focus the app moved elsewhere (Alt+arrow to a
 *  neighbour, Ctrl+F6, a click) stays there: pulling it back made two panes bounce the focus. */
export function menuRefocus(pane: { shown: boolean; focused: boolean }, focus: "menu" | "none" | "elsewhere"): boolean {
  return pane.shown && pane.focused && focus !== "elsewhere";
}
