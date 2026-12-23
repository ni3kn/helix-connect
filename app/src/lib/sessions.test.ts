import { beforeEach, describe, expect, it } from "vitest";
import { leaves } from "./panes";
import { Workspace, sameTarget, type SessionInit } from "./sessions.svelte";
import { containerTab, k8sTab, wslTab } from "./tree";

const ssh: SessionInit = { title: "web", nodeId: "n1", connecting: "root@web", kind: "ssh", view: "terminal" };
const shell: SessionInit = { title: "Shell", nodeId: null, connecting: null, kind: "shell", view: "terminal" };
const files: SessionInit = { title: "web — Files", nodeId: "n1", connecting: "root@web", kind: "sftp", view: "files" };

let ws: Workspace;
beforeEach(() => {
  ws = new Workspace();
});

describe("open", () => {
  it("opens a tab with one pane, which becomes active", () => {
    const tab = ws.open(ssh, "s1");
    expect(ws.tabs).toHaveLength(1);
    expect(ws.sessions.map((s) => s.key)).toEqual(["s1"]);
    expect(tab.layout).toEqual({ leaf: "s1" });
    expect(tab.activePane).toBe("s1");
    expect(tab.zoomed).toBe(false);
    expect(tab.key).not.toBe("s1");
    expect(ws.activeKey).toBe(tab.key);
    expect(ws.activeTab?.key).toBe(tab.key);
    expect(ws.activeSession?.title).toBe("web");
  });

  it("gives every session its own key when none is given", () => {
    ws.open(ssh);
    ws.open(ssh);
    const [a, b] = ws.sessions;
    expect(a.key).not.toBe(b.key);
    expect(ws.tabOf(b.key)?.key).toBe(ws.activeKey);
  });
});

describe("activeTerminal", () => {
  it("is the active pane's session key in a terminal tab, else null", () => {
    expect(ws.activeTerminal).toBeNull();
    ws.open(ssh, "s1");
    expect(ws.activeTerminal).toBe("s1");
    ws.split(ws.activeKey!, "row", undefined, "s2");
    expect(ws.activeTerminal).toBe("s2");
    ws.focusPane("s1");
    expect(ws.activeTerminal).toBe("s1");
    ws.open(files, "f1");
    expect(ws.activeTerminal).toBeNull();
  });
});

describe("sameTarget", () => {
  it("opens the same target for every kind, without the per-session state", () => {
    const cases: SessionInit[] = [
      ssh,
      shell,
      { title: "Ubuntu", nodeId: "w1", connecting: null, kind: "wsl", view: "terminal" },
      { ...wslTab("Debian", "Debian") },
      { ...containerTab({ type: "node", id: "d1" }, "redis", "redis @ nas", []) },
      { ...containerTab({ type: "local" }, "pg", "pg", []) },
      {
        ...k8sTab({
          target: { scope: { type: "local", context: "dev" }, namespace: "default", pod: "api-1", container: "api" },
          title: "api-1",
          tooltip: "dev · default",
          liveId: "live:k8s:x",
        }),
      },
    ];
    for (const init of cases) {
      const tab = ws.open({ ...init, status: "x", busy: 2, editing: 1 });
      const key = ws.split(tab.key, "row")!;
      const copy = ws.session(key)!;
      expect(copy, init.title).toEqual({ ...init, key });
      expect(sameTarget(ws.session(leaves(tab.layout)[0])!)).toEqual(init);
    }
  });
});

describe("split", () => {
  it("splits the active pane; the new pane becomes active and the tab active", () => {
    const tab = ws.open(ssh, "s1");
    ws.open(shell, "other");
    const key = ws.split(tab.key, "row", undefined, "s2");
    expect(key).toBe("s2");
    expect(tab.layout).toEqual({ dir: "row", ratio: 0.5, a: { leaf: "s1" }, b: { leaf: "s2" } });
    expect(tab.activePane).toBe("s2");
    expect(ws.activeKey).toBe(tab.key);
    ws.split(tab.key, "col", undefined, "s3");
    expect(leaves(tab.layout)).toEqual(["s1", "s2", "s3"]);
    expect(tab.layout).toEqual({
      dir: "row",
      ratio: 0.5,
      a: { leaf: "s1" },
      b: { dir: "col", ratio: 0.5, a: { leaf: "s2" }, b: { leaf: "s3" } },
    });
  });

  it("opens the given host instead (Split with…)", () => {
    const tab = ws.open(ssh, "s1");
    const key = ws.split(tab.key, "col", shell, "s2")!;
    expect(ws.session(key)).toEqual({ ...shell, key: "s2" });
  });

  it("turns the zoom off first", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.toggleZoom(tab.key);
    expect(tab.zoomed).toBe(true);
    ws.split(tab.key, "row", undefined, "s3");
    expect(tab.zoomed).toBe(false);
  });

  it("does not split a files, desktop or runner tab", () => {
    for (const view of ["files", "desktop", "runner"] as const) {
      const tab = ws.open({ ...files, view });
      expect(ws.canSplit(tab)).toBe(false);
      expect(ws.split(tab.key, "row")).toBeNull();
      expect(leaves(tab.layout)).toHaveLength(1);
    }
    expect(ws.split("nope", "row")).toBeNull();
    expect(ws.canSplit(ws.open(ssh))).toBe(true);
  });
});

describe("zoom", () => {
  it("toggles, and does nothing on a tab with one pane", () => {
    const tab = ws.open(ssh, "s1");
    ws.toggleZoom(tab.key);
    expect(tab.zoomed).toBe(false);
    ws.split(tab.key, "row", undefined, "s2");
    ws.toggleZoom(tab.key);
    expect(tab.zoomed).toBe(true);
    ws.toggleZoom(tab.key);
    expect(tab.zoomed).toBe(false);
  });
});

describe("closePane", () => {
  it("only turns the zoom off when the tab is zoomed", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.toggleZoom(tab.key);
    expect(ws.closePane(tab.key)).toEqual({ unzoomed: true, closed: [] });
    expect(tab.zoomed).toBe(false);
    expect(leaves(tab.layout)).toEqual(["s1", "s2"]);
  });

  it("closes the active pane; the first leaf of the subtree in its place becomes active", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.split(tab.key, "col", undefined, "s3");
    ws.focusPane("s1");
    // s1 | (s2 over s3): closing s1 lets the col take its place, with s2 first.
    const result = ws.closePane(tab.key);
    expect(result.closed.map((s) => s.key)).toEqual(["s1"]);
    expect(tab.layout).toEqual({ dir: "col", ratio: 0.5, a: { leaf: "s2" }, b: { leaf: "s3" } });
    expect(tab.activePane).toBe("s2");
    expect(ws.sessions.map((s) => s.key)).toEqual(["s2", "s3"]);
  });

  it("closes the tab with its last pane", () => {
    const first = ws.open(shell, "a");
    const tab = ws.open(ssh, "s1");
    const result = ws.closePane(tab.key);
    expect(result.closed.map((s) => s.key)).toEqual(["s1"]);
    expect(ws.tabs.map((t) => t.key)).toEqual([first.key]);
    expect(ws.activeKey).toBe(first.key);
  });
});

describe("closeSession (the shell ended, then Close)", () => {
  it("closes that pane even when it is not the active one", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.split(tab.key, "col", undefined, "s3");
    expect(tab.activePane).toBe("s3");
    ws.closeSession("s1");
    expect(leaves(tab.layout)).toEqual(["s2", "s3"]);
    expect(tab.activePane).toBe("s3");
  });

  it("turns the zoom off once one pane is left, also when a pane that is not active closes", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.toggleZoom(tab.key);
    ws.closeSession("s1");
    expect(leaves(tab.layout)).toEqual(["s2"]);
    expect(tab.zoomed).toBe(false);
  });

  it("keeps the zoom when a pane that is not active closes and more than one is left", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.split(tab.key, "row", undefined, "s3");
    ws.toggleZoom(tab.key);
    ws.closeSession("s1");
    expect(tab.zoomed).toBe(true);
    expect(tab.activePane).toBe("s3");
  });

  it("turns the zoom off when the zoomed pane itself closes", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.split(tab.key, "row", undefined, "s3");
    ws.toggleZoom(tab.key);
    ws.closeSession("s3");
    expect(tab.zoomed).toBe(false);
    expect(tab.activePane).toBe("s2");
  });

  it("closes the tab with its only pane, and ignores an unknown key", () => {
    ws.open(ssh, "s1");
    expect(ws.closeSession("x")).toEqual([]);
    expect(ws.closeSession("s1").map((s) => s.key)).toEqual(["s1"]);
    expect(ws.tabs).toEqual([]);
    expect(ws.activeKey).toBeNull();
  });
});

describe("closeTab", () => {
  it("closes every session of the tab", () => {
    const keep = ws.open(shell, "k");
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.split(tab.key, "col", undefined, "s3");
    const closed = ws.closeTab(tab.key);
    expect(closed.map((s) => s.key).sort()).toEqual(["s1", "s2", "s3"]);
    expect(ws.sessions.map((s) => s.key)).toEqual(["k"]);
    expect(ws.activeKey).toBe(keep.key);
  });

  it("activates the tab now at the same place, or else the last one", () => {
    const a = ws.open(shell);
    const b = ws.open(shell);
    const c = ws.open(shell);
    ws.activeKey = b.key;
    ws.closeTab(b.key);
    expect(ws.activeKey).toBe(c.key);
    ws.closeTab(c.key);
    expect(ws.activeKey).toBe(a.key);
    // Closing a tab that is not active leaves the active one.
    const d = ws.open(shell);
    ws.closeTab(a.key);
    expect(ws.activeKey).toBe(d.key);
    expect(ws.closeTab("nope")).toEqual([]);
  });
});

describe("focusPane", () => {
  it("makes the pane active and shows its tab", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.open(shell, "x");
    ws.focusPane("s1");
    expect(ws.activeKey).toBe(tab.key);
    expect(tab.activePane).toBe("s1");
    ws.focusPane("nope");
    expect(ws.activeKey).toBe(tab.key);
  });
});

describe("restart", () => {
  it("gives the session a new key in the same place", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    const key = ws.restart("s2", "s9");
    expect(key).toBe("s9");
    expect(ws.sessions.map((s) => s.key)).toEqual(["s1", "s9"]);
    expect(tab.layout).toEqual({ dir: "row", ratio: 0.5, a: { leaf: "s1" }, b: { leaf: "s9" } });
    expect(tab.activePane).toBe("s9");
    expect(ws.restart("nope")).toBeNull();
  });
});

describe("titles", () => {
  it("is the active pane's title, with (+N) for the other panes and ⤢ while zoomed", () => {
    const tab = ws.open(ssh, "s1");
    expect(ws.title(tab)).toBe("web");
    ws.split(tab.key, "row", shell, "s2");
    expect(ws.title(tab)).toBe("Shell (+1)");
    ws.split(tab.key, "col", undefined, "s3");
    ws.focusPane("s1");
    expect(ws.title(tab)).toBe("web (+2)");
    ws.toggleZoom(tab.key);
    expect(ws.title(tab)).toBe("⤢ web (+2)");
    expect(ws.title(tab, false)).toBe("web (+2)");
  });

  it("never shows ⤢ on a tab with one pane", () => {
    const tab = ws.open(ssh, "s1");
    tab.zoomed = true;
    expect(ws.title(tab)).toBe("web");
    expect(ws.isZoomed(tab)).toBe(false);
  });

  it("names every pane in the tooltip; one pane keeps its own tooltip", () => {
    const tab = ws.open({ ...ssh, tooltip: "dev · default" }, "s1");
    expect(ws.tooltip(tab)).toBe("dev · default");
    expect(ws.tooltip(ws.open(shell))).toBeUndefined();
    ws.split(tab.key, "row", shell, "s2");
    expect(ws.tooltip(tab)).toBe("web (dev · default)\nShell");
  });

  it("says which pane is zoomed, for the status bar", () => {
    const tab = ws.open(ssh, "s1");
    expect(ws.zoomStatus(tab)).toBeNull();
    ws.split(tab.key, "row", undefined, "s2");
    ws.split(tab.key, "row", undefined, "s3");
    ws.focusPane("s2");
    expect(ws.zoomStatus(tab)).toBeNull();
    ws.toggleZoom(tab.key);
    expect(ws.zoomStatus(tab)).toBe("pane zoomed · 2 of 3");
  });
});

describe("place", () => {
  const whole = { x: 0, y: 0, w: 100, h: 100 };

  it("hides the sessions of other tabs", () => {
    ws.open(ssh, "s1");
    ws.open(shell, "x");
    expect(ws.place("s1")).toEqual({ shown: false, seen: false, focused: false, marked: false, rect: whole });
    expect(ws.place("nope")).toEqual({ shown: false, seen: false, focused: false, marked: false, rect: whole });
  });

  it("gives a lone pane the whole area, without the accent border", () => {
    ws.open(ssh, "s1");
    expect(ws.place("s1")).toEqual({ shown: true, seen: true, focused: true, marked: false, rect: whole });
  });

  it("puts every pane on its rect; only the active one is focused and marked", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    expect(ws.place("s1")).toEqual({ shown: true, seen: true, focused: false, marked: false, rect: { x: 0, y: 0, w: 50, h: 100 } });
    expect(ws.place("s2")).toEqual({ shown: true, seen: true, focused: true, marked: true, rect: { x: 50, y: 0, w: 50, h: 100 } });
  });

  it("while zoomed: the active pane fills the tab, the others keep their rect but are not seen", () => {
    const tab = ws.open(ssh, "s1");
    ws.split(tab.key, "row", undefined, "s2");
    ws.toggleZoom(tab.key);
    expect(ws.place("s2")).toEqual({ shown: true, seen: true, focused: true, marked: false, rect: whole });
    expect(ws.place("s1")).toEqual({ shown: true, seen: false, focused: false, marked: false, rect: { x: 0, y: 0, w: 50, h: 100 } });
  });
});
