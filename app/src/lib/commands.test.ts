import { describe, expect, it, vi } from "vitest";
import { availableCommands, buildCommands, type CommandContext, type CommandHandlers } from "./commands";
import { SHORTCUTS } from "./shortcuts";
import { VIEWS, VIEW_NAMES } from "./sidebarLayout.svelte";
import { THEMES } from "./theme.svelte";

function handlers(): CommandHandlers {
  return {
    openShell: vi.fn(),
    newShell: vi.fn(),
    newHost: vi.fn(),
    newGroup: vi.fn(),
    sshKeys: vi.fn(),
    vaultSync: vi.fn(),
    syncNow: vi.fn(),
    lock: vi.fn(),
    switchVault: vi.fn(),
    settings: vi.fn(),
    checkUpdates: vi.fn(),
    shortcuts: vi.fn(),
    toggleSidebar: vi.fn(),
    showHome: vi.fn(),
    showView: vi.fn(),
    pasteSnippet: vi.fn(),
    closeTab: vi.fn(),
    splitPane: vi.fn(),
    splitWith: vi.fn(),
    closePane: vi.fn(),
    zoomPane: vi.fn(),
    setTheme: vi.fn(),
    setMode: vi.fn(),
    zoomIn: vi.fn(),
    zoomOut: vi.fn(),
    zoomReset: vi.fn(),
  };
}

const ctx = (over: Partial<CommandContext> = {}): CommandContext => ({
  locked: false,
  syncConfigured: true,
  hasActiveTab: true,
  hasActiveTerminal: true,
  panes: 2,
  theme: "mica-alt",
  ...over,
});

const labels = (c: CommandContext, h = handlers()) => availableCommands(buildCommands(h), c).map((x) => x.label);

describe("buildCommands", () => {
  it("has every action of the palette", () => {
    const all = labels(ctx());
    for (const label of [
      "New local shell",
      "New host",
      "New group",
      "SSH keys",
      "Lock vault",
      "Switch vault…",
      "Sync now",
      "Settings",
      "Check for updates",
      "Keyboard shortcuts",
      "Toggle sidebar",
      "Show Home",
      "Show Connections",
      "Show Port Forwards",
      "Show Snippets",
      "Show Sync",
      "Paste snippet",
      "Close tab",
      "Split right",
      "Split down",
      "Split right with…",
      "Split down with…",
      "Close pane",
      "Zoom pane",
      "Mode: Dark",
      "Mode: Light",
      "Mode: System",
      "Zoom in",
      "Zoom out",
      "Reset zoom",
    ]) {
      expect(all).toContain(label);
    }
    for (const t of THEMES) expect(all).toContain(`Theme: ${t.label}`);
  });

  it("has unique ids", () => {
    const ids = buildCommands(handlers()).map((c) => c.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("shows the same keys as SHORTCUTS", () => {
    const withKeys = buildCommands(handlers()).filter((c) => c.keys);
    expect(withKeys.map((c) => c.label)).toEqual(
      expect.arrayContaining([
        "Settings",
        "Keyboard shortcuts",
        "Toggle sidebar",
        "Paste snippet",
        "Close pane",
        "Split right",
        "Split down",
        "Zoom pane",
        "Zoom in",
        "Zoom out",
        "Reset zoom",
      ]),
    );
    for (const c of withKeys) {
      const row = SHORTCUTS.find((s) => s.keys === c.keys || s.keys.split(" / ").includes(c.keys!));
      expect(row, `${c.label}: ${c.keys}`).toBeDefined();
    }
    const keysOf = (label: string) => buildCommands(handlers()).find((c) => c.label === label)?.keys;
    expect(keysOf("Settings")).toBe("Ctrl+,");
    expect(keysOf("Toggle sidebar")).toBe("Ctrl+Shift+B");
    expect(keysOf("Keyboard shortcuts")).toBe("F1");
    // Ctrl+Shift+W closes the pane (the last one closes the tab); Close tab has no key of its own.
    expect(keysOf("Close pane")).toBe("Ctrl+Shift+W");
    expect(keysOf("Close tab")).toBeUndefined();
    expect(keysOf("Split right")).toBe("Alt+Shift+=");
    expect(keysOf("Split down")).toBe("Alt+Shift+-");
    expect(keysOf("Zoom pane")).toBe("Ctrl+Shift+Enter");
    expect(keysOf("Split right with…")).toBeUndefined();
    expect(keysOf("Paste snippet")).toBe("Ctrl+Shift+S");
    expect(keysOf("Zoom in")).toBe("Ctrl+=");
    expect(keysOf("Zoom out")).toBe("Ctrl+-");
    expect(keysOf("Reset zoom")).toBe("Ctrl+0");
    expect(keysOf("Lock vault")).toBeUndefined();
    // The views have no keys of their own.
    expect(keysOf("Show Connections")).toBeUndefined();
  });

  it("shows each view of the activity bar, in its order", () => {
    const h = handlers();
    const shows = buildCommands(h).filter((c) => c.id.startsWith("view:"));
    expect(shows.map((c) => c.label)).toEqual(VIEWS.map((v) => `Show ${VIEW_NAMES[v]}`));
    for (const c of shows) void c.run(ctx());
    expect(vi.mocked(h.showView).mock.calls).toEqual(VIEWS.map((v) => [v]));
  });

  it("runs the handlers", () => {
    const h = handlers();
    const byLabel = (label: string) => buildCommands(h).find((c) => c.label === label)!;
    void byLabel("Settings").run(ctx());
    void byLabel("Theme: Graphite").run(ctx());
    void byLabel("Mode: Light").run(ctx());
    void byLabel("Zoom out").run(ctx());
    void byLabel("New host").run(ctx());
    void byLabel("Show Home").run(ctx());
    expect(h.settings).toHaveBeenCalledOnce();
    expect(h.setTheme).toHaveBeenCalledWith("graphite");
    expect(h.setMode).toHaveBeenCalledWith("light");
    expect(h.zoomOut).toHaveBeenCalledOnce();
    expect(h.newHost).toHaveBeenCalledOnce();
    expect(h.showHome).toHaveBeenCalledOnce();
  });

  it("runs the pane handlers with their direction", () => {
    const h = handlers();
    const byLabel = (label: string) => buildCommands(h).find((c) => c.label === label)!;
    void byLabel("Split right").run(ctx());
    void byLabel("Split down").run(ctx());
    void byLabel("Split right with…").run(ctx());
    void byLabel("Split down with…").run(ctx());
    void byLabel("Close pane").run(ctx());
    void byLabel("Zoom pane").run(ctx());
    expect(vi.mocked(h.splitPane).mock.calls).toEqual([["row"], ["col"]]);
    expect(vi.mocked(h.splitWith).mock.calls).toEqual([["row"], ["col"]]);
    expect(h.closePane).toHaveBeenCalledOnce();
    expect(h.zoomPane).toHaveBeenCalledOnce();
  });
});

describe("availableCommands", () => {
  it("offers Sync now only when sync is configured", () => {
    expect(labels(ctx({ syncConfigured: false }))).not.toContain("Sync now");
    expect(labels(ctx({ syncConfigured: true }))).toContain("Sync now");
  });

  it("offers Paste snippet only with an active terminal", () => {
    expect(labels(ctx({ hasActiveTerminal: false }))).not.toContain("Paste snippet");
  });

  it("offers Close tab only with an active tab", () => {
    expect(labels(ctx({ hasActiveTab: false, hasActiveTerminal: false }))).not.toContain("Close tab");
  });

  it("offers the split commands only with an active terminal tab", () => {
    const split = ["Split right", "Split down", "Split right with…", "Split down with…"];
    for (const l of split) expect(labels(ctx({ panes: 1 }))).toContain(l);
    const files = labels(ctx({ hasActiveTerminal: false, panes: 1 }));
    for (const l of split) expect(files).not.toContain(l);
  });

  it("offers Close pane and Zoom pane only with more than one pane", () => {
    expect(labels(ctx({ panes: 2 }))).toEqual(expect.arrayContaining(["Close pane", "Zoom pane"]));
    const one = labels(ctx({ panes: 1 }));
    expect(one).not.toContain("Close pane");
    expect(one).not.toContain("Zoom pane");
    expect(labels(ctx({ hasActiveTab: false, hasActiveTerminal: false, panes: 0 }))).not.toContain("Close pane");
  });

  it("offers Mode only for the Mica family", () => {
    for (const theme of ["mica", "mica-alt", "acrylic"] as const) {
      expect(labels(ctx({ theme }))).toContain("Mode: Light");
    }
    for (const theme of ["graphite", "phosphor", "obsidian"] as const) {
      expect(labels(ctx({ theme })).filter((l) => l.startsWith("Mode:"))).toEqual([]);
    }
  });

  it("offers nothing while the vault is locked", () => {
    expect(labels(ctx({ locked: true }))).toEqual([]);
  });
});
