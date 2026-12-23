import { afterEach, describe, expect, it, vi } from "vitest";
import {
  SIDEBAR,
  VIEWS,
  clampSidebarWidth,
  gripKey,
  parseCollapsed,
  parseSidebarWidth,
  parseView,
  railClick,
  railKey,
  sidebarMax,
} from "./sidebarLayout.svelte";

describe("clampSidebarWidth", () => {
  it("keeps a width between 200 and the maximum", () => {
    expect(clampSidebarWidth(260, 1400)).toBe(260);
    expect(clampSidebarWidth(SIDEBAR.default, 1400)).toBe(260);
    expect(clampSidebarWidth(150, 1400)).toBe(200);
    expect(clampSidebarWidth(200, 1400)).toBe(200);
  });

  it("caps at 560, or at half of the window beside the 48 px rail when that is less", () => {
    expect(clampSidebarWidth(900, 1400)).toBe(560);
    expect(clampSidebarWidth(900, 1048)).toBe(500);
    expect(clampSidebarWidth(900, 1049)).toBe(500);
    expect(sidebarMax(1400)).toBe(560);
    expect(sidebarMax(1168)).toBe(560);
    expect(sidebarMax(849)).toBe(400);
  });

  it("never lets the maximum drop below the minimum in a narrow window", () => {
    expect(sidebarMax(447)).toBe(200);
    expect(sidebarMax(399)).toBe(200);
    expect(sidebarMax(300)).toBe(200);
    expect(clampSidebarWidth(260, 300)).toBe(200);
    expect(clampSidebarWidth(100, 300)).toBe(200);
  });

  it("rounds, and gives the default for a width that is not a number", () => {
    expect(clampSidebarWidth(250.6, 1400)).toBe(251);
    expect(clampSidebarWidth(Number.NaN, 1400)).toBe(260);
    expect(clampSidebarWidth(Number.POSITIVE_INFINITY, 1400)).toBe(260);
  });
});

describe("stored sidebar state", () => {
  it("parses a stored width, falling back to 260", () => {
    expect(parseSidebarWidth("320")).toBe(320);
    expect(parseSidebarWidth("200")).toBe(200);
    for (const bad of [null, "", "abc", "-5", "12.5", "1e3", "0", " 300", "99999"]) expect(parseSidebarWidth(bad), String(bad)).toBe(260);
  });

  it("parses the shown view; an unknown one is Connections", () => {
    for (const v of VIEWS) expect(parseView(v)).toBe(v);
    for (const bad of [null, "", "hosts", "Snippets", "toString", "__proto__"]) expect(parseView(bad), String(bad)).toBe("connections");
  });

  it("parses the collapsed flag: only \"1\" is collapsed", () => {
    expect(parseCollapsed("1")).toBe(true);
    for (const v of ["0", null, "", "true", "yes"]) expect(parseCollapsed(v)).toBe(false);
  });
});

describe("gripKey", () => {
  it("resizes by 16 px with Left and Right, within the limits", () => {
    expect(gripKey("ArrowLeft", 260, 1400)).toEqual({ width: 244 });
    expect(gripKey("ArrowRight", 260, 1400)).toEqual({ width: 276 });
    expect(gripKey("ArrowLeft", 210, 1400)).toEqual({ width: 200 });
    expect(gripKey("ArrowRight", 550, 1400)).toEqual({ width: 560 });
  });

  it("goes to the minimum or the maximum with Home and End", () => {
    expect(gripKey("Home", 300, 1400)).toEqual({ width: 200 });
    expect(gripKey("End", 300, 1400)).toEqual({ width: 560 });
    expect(gripKey("End", 300, 748)).toEqual({ width: 350 });
  });

  it("collapses with Enter and ignores other keys", () => {
    expect(gripKey("Enter", 300, 1400)).toEqual({ collapse: true });
    expect(gripKey("ArrowUp", 300, 1400)).toBeNull();
    expect(gripKey("a", 300, 1400)).toBeNull();
  });
});

describe("railClick", () => {
  it("collapses and expands on the active view's icon", () => {
    expect(railClick("snippets", "snippets", false)).toEqual({ view: "snippets", collapsed: true });
    expect(railClick("snippets", "snippets", true)).toEqual({ view: "snippets", collapsed: false });
  });

  it("shows another view and expands", () => {
    expect(railClick("snippets", "connections", false)).toEqual({ view: "snippets", collapsed: false });
    expect(railClick("connections", "snippets", true)).toEqual({ view: "connections", collapsed: false });
  });
});

describe("railKey", () => {
  it("moves the focus with Up and Down, round the ends", () => {
    expect(railKey("ArrowDown", 0, 4)).toBe(1);
    expect(railKey("ArrowDown", 3, 4)).toBe(0);
    expect(railKey("ArrowUp", 1, 4)).toBe(0);
    expect(railKey("ArrowUp", 0, 4)).toBe(3);
  });

  it("goes to the first or last view with Home and End", () => {
    expect(railKey("Home", 2, 4)).toBe(0);
    expect(railKey("End", 1, 4)).toBe(3);
  });

  it("leaves Left, Right, Enter and Space alone (Enter and Space click the tab)", () => {
    for (const k of ["ArrowLeft", "ArrowRight", "Enter", " ", "Tab", "a"]) expect(railKey(k, 1, 4), k).toBeNull();
  });
});

describe("sidebar module init", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it("restores width and collapsed state, and persists changes", async () => {
    const store = new Map<string, string>([
      ["helix-sidebar-width", "340"],
      ["helix-sidebar-collapsed", "1"],
      ["helix-sidebar-view", "snippets"],
    ]);
    vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) });
    vi.resetModules();
    const s = await import("./sidebarLayout.svelte");
    expect(s.sidebar.width).toBe(340);
    expect(s.sidebar.collapsed).toBe(true);
    expect(s.sidebar.view).toBe("snippets");
    s.setSidebarView("connections");
    expect(store.get("helix-sidebar-view")).toBe("connections");
    s.toggleSidebar();
    expect(s.sidebar.collapsed).toBe(false);
    expect(store.get("helix-sidebar-collapsed")).toBe("0");
    s.setSidebarWidth(900, 1400);
    expect(s.sidebar.width).toBe(560);
    expect(store.get("helix-sidebar-width")).toBe("560");
  });

  it("falls back to 260 and expanded when storage is unavailable", async () => {
    vi.stubGlobal("localStorage", undefined);
    vi.resetModules();
    const s = await import("./sidebarLayout.svelte");
    expect(s.sidebar.width).toBe(260);
    expect(s.sidebar.collapsed).toBe(false);
    expect(s.sidebar.view).toBe("connections");
  });
});
