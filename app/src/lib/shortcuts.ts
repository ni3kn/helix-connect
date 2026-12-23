// Every keyboard shortcut Helix has, in one list: the F1 dialog, the README table and the
// menu accelerators all come from here. `globalKey` decides which keys App.svelte handles.

import type { Direction, SplitDir } from "./panes";

export interface Shortcut {
  /** As shown, e.g. "Ctrl+Shift+W". */
  keys: string;
  action: string;
  where: "Everywhere" | "Terminal" | "File list" | "Host list" | "Snippet list" | "Sidebar edge" | "Menus" | "Remote desktop";
  /** The aria-keyshortcuts form, e.g. "Control+Shift+W"; several are separated by spaces. */
  aria?: string;
}

export const SHORTCUTS: Shortcut[] = [
  { keys: "Ctrl+Tab", action: "Next tab", where: "Everywhere", aria: "Control+Tab" },
  { keys: "Ctrl+Shift+Tab", action: "Previous tab", where: "Everywhere", aria: "Control+Shift+Tab" },
  {
    keys: "Ctrl+1 … Ctrl+9",
    action: "Go to tab 1 to 9",
    where: "Everywhere",
    aria: "Control+1 Control+2 Control+3 Control+4 Control+5 Control+6 Control+7 Control+8 Control+9",
  },
  { keys: "Ctrl+Shift+W", action: "Close pane or tab", where: "Everywhere", aria: "Control+Shift+W" },
  {
    keys: "Ctrl+F6",
    action: "Next area (activity bar, sidebar, tab bar, tab content, transfers)",
    where: "Everywhere",
    aria: "Control+F6",
  },
  { keys: "Ctrl+Shift+F6", action: "Previous area", where: "Everywhere", aria: "Control+Shift+F6" },
  { keys: "Ctrl+K", action: "Command palette", where: "Everywhere", aria: "Control+K" },
  { keys: "F1", action: "Keyboard shortcuts", where: "Everywhere", aria: "F1" },
  { keys: "Ctrl+,", action: "Settings", where: "Everywhere", aria: "Control+," },
  { keys: "Ctrl+Shift+B", action: "Toggle sidebar", where: "Everywhere", aria: "Control+Shift+B" },
  {
    keys: "Ctrl+= / Ctrl+- / Ctrl+0",
    action: "Zoom terminal in, out, reset",
    where: "Everywhere",
    aria: "Control+= Control+- Control+0",
  },
  { keys: "Ctrl+Shift+S", action: "Paste a snippet", where: "Terminal", aria: "Control+Shift+S" },
  { keys: "Alt+Shift+=", action: "Split right", where: "Terminal", aria: "Alt+Shift+= Alt+Shift++" },
  { keys: "Alt+Shift+-", action: "Split down", where: "Terminal", aria: "Alt+Shift+-" },
  {
    keys: "Alt+Left / Alt+Right / Alt+Up / Alt+Down",
    action: "Go to the pane on that side (with more than one pane)",
    where: "Terminal",
    aria: "Alt+ArrowLeft Alt+ArrowRight Alt+ArrowUp Alt+ArrowDown",
  },
  {
    keys: "Alt+Shift+Left / Alt+Shift+Right / Alt+Shift+Up / Alt+Shift+Down",
    action: "Resize the pane (with more than one pane)",
    where: "Terminal",
    aria: "Alt+Shift+ArrowLeft Alt+Shift+ArrowRight Alt+Shift+ArrowUp Alt+Shift+ArrowDown",
  },
  { keys: "Ctrl+Shift+Enter", action: "Zoom pane", where: "Terminal", aria: "Control+Shift+Enter" },
  { keys: "Enter / Space", action: "Open terminal", where: "Host list", aria: "Enter Space" },
  { keys: "Up / Down", action: "Previous or next host", where: "Host list", aria: "ArrowUp ArrowDown" },
  { keys: "Home / End", action: "First or last host", where: "Host list", aria: "Home End" },
  { keys: "Right", action: "Expand a group, or go to its first host", where: "Host list", aria: "ArrowRight" },
  { keys: "Left", action: "Collapse a group, or go to its parent", where: "Host list", aria: "ArrowLeft" },
  { keys: "A letter", action: "Next host that starts with it", where: "Host list" },
  { keys: "Enter", action: "Paste into the active terminal, or else Run…", where: "Snippet list", aria: "Enter" },
  { keys: "Up / Down", action: "Previous or next snippet", where: "Snippet list", aria: "ArrowUp ArrowDown" },
  { keys: "Left / Right", action: "Narrower or wider sidebar", where: "Sidebar edge", aria: "ArrowLeft ArrowRight" },
  { keys: "Home / End", action: "Narrowest or widest sidebar", where: "Sidebar edge", aria: "Home End" },
  { keys: "Enter", action: "Collapse the sidebar", where: "Sidebar edge", aria: "Enter" },
  {
    keys: "Ctrl+Left / Ctrl+Right",
    action: "Go to the other pane",
    where: "File list",
    aria: "Control+ArrowLeft Control+ArrowRight",
  },
  { keys: "Ctrl+L / F4", action: "Type a path", where: "File list", aria: "Control+L F4" },
  { keys: "Enter", action: "Open", where: "File list", aria: "Enter" },
  { keys: "Backspace", action: "Up one folder", where: "File list", aria: "Backspace" },
  { keys: "F5", action: "Copy to other side", where: "File list", aria: "F5" },
  { keys: "F6", action: "Move to other side", where: "File list", aria: "F6" },
  { keys: "F7", action: "New folder", where: "File list", aria: "F7" },
  { keys: "F2", action: "Rename", where: "File list", aria: "F2" },
  { keys: "Delete", action: "Delete", where: "File list", aria: "Delete" },
  { keys: "Ctrl+A", action: "Select all", where: "File list", aria: "Control+A" },
  { keys: "Shift+F10 / Menu", action: "Open the context menu", where: "Menus", aria: "Shift+F10 ContextMenu" },
  { keys: "Up / Down", action: "Previous or next item", where: "Menus", aria: "ArrowUp ArrowDown" },
  { keys: "Home / End", action: "First or last item", where: "Menus", aria: "Home End" },
  { keys: "A letter", action: "Next item that starts with it", where: "Menus" },
  { keys: "Escape", action: "Close the menu", where: "Menus", aria: "Escape" },
  { keys: "Ctrl+Alt+Home", action: "Give the keyboard back to Helix (focus the tab bar)", where: "Remote desktop", aria: "Control+Alt+Home" },
];

export function shortcutFor(action: string): Shortcut | undefined {
  return SHORTCUTS.find((s) => s.action === action);
}

/** The aria-keyshortcuts form of keys as shown. */
export function ariaFor(keys: string): string {
  const known = SHORTCUTS.find((s) => s.keys === keys)?.aria;
  if (known) return known;
  return keys
    .split(" / ")
    .map((k) => k.replace(/\bCtrl\b/g, "Control").replace(/\bLeft\b/g, "ArrowLeft").replace(/\bRight\b/g, "ArrowRight"))
    .join(" ");
}

export type GlobalAction =
  | { kind: "nextTab" }
  | { kind: "prevTab" }
  | { kind: "tab"; index: number }
  /** Close pane: a zoomed tab unzooms; the last pane closes the tab. */
  | { kind: "closePane" }
  | { kind: "splitPane"; dir: SplitDir }
  | { kind: "focusPane"; dir: Direction }
  | { kind: "resizePane"; dir: Direction }
  | { kind: "zoomPane" }
  | { kind: "nextArea" }
  | { kind: "prevArea" }
  | { kind: "palette" }
  | { kind: "snippets" }
  | { kind: "help" }
  | { kind: "settings" }
  | { kind: "toggleSidebar" }
  | { kind: "zoomIn" }
  | { kind: "zoomOut" }
  | { kind: "zoomReset" };

/** Ctrl plus this key zooms the terminal; `code` catches the numpad whatever Num Lock says. */
function zoomKey(e: { key: string; code?: string; shiftKey: boolean }): GlobalAction | null {
  if (e.code === "NumpadAdd" || e.key === "+" || (e.key === "=" && !e.shiftKey)) return { kind: "zoomIn" };
  if (e.code === "NumpadSubtract" || (e.key === "-" && !e.shiftKey)) return { kind: "zoomOut" };
  if (e.code === "Numpad0" || (e.key === "0" && !e.shiftKey)) return { kind: "zoomReset" };
  return null;
}

/** The zoom actions: App.svelte always cancels their default, so WebView2 never scales the UI. */
export function isZoom(action: GlobalAction): boolean {
  return action.kind === "zoomIn" || action.kind === "zoomOut" || action.kind === "zoomReset";
}

/** What the pane keys depend on: the shown tab. */
export interface PaneContext {
  /** The shown tab is a terminal tab (it can split). */
  terminal: boolean;
  /** Its panes. */
  panes: number;
  /** Its panes in view: 1 while zoomed. */
  visible: number;
}

const NO_PANES: PaneContext = { terminal: false, panes: 0, visible: 0 };

const ARROWS: Record<string, Direction> = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" };

/** Alt (no Ctrl: Ctrl+Alt is AltGr) with these keys works on panes; anything else goes to the shell. */
function paneKey(e: { key: string; code?: string; shiftKey: boolean }, ctx: PaneContext): GlobalAction | null {
  const dir = ARROWS[e.key];
  // Alt+arrows only move between panes in view; with one they reach the shell.
  if (dir) return ctx.visible > 1 ? { kind: e.shiftKey ? "resizePane" : "focusPane", dir } : null;
  if (!e.shiftKey || !ctx.terminal) return null;
  // Shift+= is "+" on a US layout, Shift+- is "_".
  if (e.code === "NumpadAdd" || e.key === "=" || e.key === "+") return { kind: "splitPane", dir: "row" };
  if (e.code === "NumpadSubtract" || e.key === "-" || e.key === "_") return { kind: "splitPane", dir: "col" };
  return null;
}

/**
 * The app-wide shortcut a key press means, or null. Ctrl+W and Ctrl+B are deliberately not
 * one: they close a tab by accident, and Ctrl+B is the tmux prefix and backward-char. The pane
 * keys need `panes`; without it they are not caught.
 */
export function globalKey(
  e: {
    key: string;
    /** KeyboardEvent.code; tells the numpad keys apart. */
    code?: string;
    ctrlKey: boolean;
    shiftKey: boolean;
    altKey: boolean;
    metaKey: boolean;
  },
  panes: PaneContext = NO_PANES,
): GlobalAction | null {
  if (e.altKey) return e.ctrlKey || e.metaKey ? null : paneKey(e, panes);
  const ctrl = e.ctrlKey || e.metaKey;
  if (!ctrl) {
    return e.key === "F1" && !e.shiftKey ? { kind: "help" } : null;
  }
  if (e.key === "Tab") return { kind: e.shiftKey ? "prevTab" : "nextTab" };
  if (e.key === "F6") return { kind: e.shiftKey ? "prevArea" : "nextArea" };
  const zoom = zoomKey(e);
  if (zoom) return zoom;
  const k = e.key.toLowerCase();
  if (e.shiftKey) {
    if (k === "w") return { kind: "closePane" };
    if (e.key === "Enter") return panes.terminal && panes.panes > 1 ? { kind: "zoomPane" } : null;
    if (k === "s") return { kind: "snippets" };
    if (k === "b") return { kind: "toggleSidebar" };
    return null;
  }
  if (/^[1-9]$/.test(e.key)) return { kind: "tab", index: Number(e.key) - 1 };
  if (k === "k") return { kind: "palette" };
  if (e.key === ",") return { kind: "settings" };
  return null;
}
