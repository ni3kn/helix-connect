// The sidebar's width, whether it is collapsed and the view it shows; per device in localStorage.
import { readSetting, writeSetting } from "./theme.svelte";

const WIDTH_KEY = "helix-sidebar-width";
const COLLAPSED_KEY = "helix-sidebar-collapsed";
const VIEW_KEY = "helix-sidebar-view";

/** The views of the activity bar, top to bottom. */
export const VIEWS = ["connections", "forwards", "snippets", "sync"] as const;
export type SidebarView = (typeof VIEWS)[number];

/** A view's name: its heading, the activity bar's label, "Show …" in the palette. */
export const VIEW_NAMES: Record<SidebarView, string> = {
  connections: "Connections",
  forwards: "Port Forwards",
  snippets: "Snippets",
  sync: "Sync",
};

export const SIDEBAR = {
  default: 260,
  min: 200,
  /** The maximum is at most this, and at most half the window. */
  maxCap: 560,
  /** Dragging the edge below this collapses the sidebar. */
  collapseBelow: 140,
  /** Left/Right on the edge. */
  step: 16,
  /** Width of the activity bar, which stays when the sidebar collapses. */
  rail: 48,
} as const;

/** The widest the sidebar may be: `max(200, min(560, floor((windowWidth - 48) / 2)))`, so never below the minimum. */
export function sidebarMax(windowWidth: number): number {
  return Math.max(SIDEBAR.min, Math.min(SIDEBAR.maxCap, Math.floor((windowWidth - SIDEBAR.rail) / 2)));
}

/** A width within 200..sidebarMax(windowWidth), rounded; one that is not a number gives the default. */
export function clampSidebarWidth(width: number, windowWidth: number): number {
  const w = Number.isFinite(width) ? Math.round(width) : SIDEBAR.default;
  return Math.min(sidebarMax(windowWidth), Math.max(SIDEBAR.min, w));
}

/** A stored width: a whole number of px within 200..560, else the default. */
export function parseSidebarWidth(value: unknown): number {
  if (typeof value !== "string" || !/^\d{1,4}$/.test(value)) return SIDEBAR.default;
  const n = Number(value);
  return n >= SIDEBAR.min && n <= SIDEBAR.maxCap ? n : SIDEBAR.default;
}

/** A stored collapsed flag: `"1"` is collapsed, anything else is not. */
export function parseCollapsed(value: unknown): boolean {
  return value === "1";
}

/** A stored view; an unknown one is Connections. */
export function parseView(value: unknown): SidebarView {
  return VIEWS.find((v) => v === value) ?? "connections";
}

/** A click (or Enter, Space) on a view's icon: the active one collapses or expands the
 *  sidebar, another one shows that view, expanded. */
export function railClick(clicked: SidebarView, active: SidebarView, collapsed: boolean): { view: SidebarView; collapsed: boolean } {
  return { view: clicked, collapsed: clicked === active ? !collapsed : false };
}

/** Up, Down, Home and End on the activity bar: the index the focus moves to (manual
 *  activation: the view does not change). Null for other keys. */
export function railKey(key: string, index: number, count: number): number | null {
  switch (key) {
    case "ArrowDown":
      return (index + 1) % count;
    case "ArrowUp":
      return (index - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}

/** What a key on the sidebar edge does: a new width, or collapse (Enter); null for other keys. */
export function gripKey(key: string, width: number, windowWidth: number): { width: number } | { collapse: true } | null {
  switch (key) {
    case "ArrowLeft":
      return { width: clampSidebarWidth(width - SIDEBAR.step, windowWidth) };
    case "ArrowRight":
      return { width: clampSidebarWidth(width + SIDEBAR.step, windowWidth) };
    case "Home":
      return { width: SIDEBAR.min };
    case "End":
      return { width: sidebarMax(windowWidth) };
    case "Enter":
      return { collapse: true };
    default:
      return null;
  }
}

/** `width` is the chosen width; the layout clamps it again to the current window (see App.svelte). */
export const sidebar = $state<{ width: number; collapsed: boolean; view: SidebarView }>({
  width: parseSidebarWidth(readSetting(WIDTH_KEY)),
  collapsed: parseCollapsed(readSetting(COLLAPSED_KEY)),
  view: parseView(readSetting(VIEW_KEY)),
});

/** Sets the width for this window and keeps it (without persisting while a drag is still going). */
export function setSidebarWidth(width: number, windowWidth: number, persist = true): void {
  sidebar.width = clampSidebarWidth(width, windowWidth);
  if (persist) writeSetting(WIDTH_KEY, String(sidebar.width));
}

/** Collapsing keeps the width, so expanding restores it. */
export function setSidebarCollapsed(collapsed: boolean): void {
  sidebar.collapsed = collapsed;
  writeSetting(COLLAPSED_KEY, collapsed ? "1" : "0");
}

export function setSidebarView(view: SidebarView): void {
  sidebar.view = view;
  writeSetting(VIEW_KEY, view);
}

export function toggleSidebar(): void {
  setSidebarCollapsed(!sidebar.collapsed);
}
