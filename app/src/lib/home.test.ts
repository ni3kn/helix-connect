import { afterEach, describe, expect, it, vi } from "vitest";
import { canPin, currentTab, homeModel, hostSubtitle, nextFocus, readRecent, recordRecent, serialQueue } from "./home";
import type { Node, NodeKind } from "./types";

const node = (id: string, parent: string | null, name: string, kind: NodeKind, tags: string[] = []): Node => ({
  id,
  parent,
  name,
  tags,
  kind,
});
const ssh = (host = "h", port = 22, user = "u"): NodeKind => ({ type: "ssh", host, port, user, auth: { method: "agent" } });
const rdp = (host = "h", port = 3389, user = "u"): NodeKind => ({
  type: "rdp",
  host,
  port,
  user,
  password: null,
  domain: null,
  width: null,
  height: null,
});

describe("pin tag", () => {
  const web = node("web", null, "web", ssh(), ["prod"]);

  it("is for the four host kinds only", () => {
    expect(canPin(web)).toBe(true);
    expect(canPin(node("r", null, "r", rdp()))).toBe(true);
    expect(canPin(node("w", null, "w", { type: "wsl", distro: "Debian" }))).toBe(true);
    expect(canPin(node("l", null, "l", { type: "local_shell", dialect: "pwsh" }))).toBe(true);
    expect(canPin(node("g", null, "g", { type: "group" }))).toBe(false);
    expect(canPin(node("c", null, "c", { type: "docker_container", id: "x" }))).toBe(false);
  });
});

function fakeStorage(entries: Record<string, string> = {}) {
  const map = new Map(Object.entries(entries));
  return {
    map,
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
  };
}

describe("recent", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("puts the opened id first, without doubles", () => {
    const store = fakeStorage({ "helix-recent:v1": JSON.stringify(["a", "b", "c"]) });
    vi.stubGlobal("localStorage", store);
    expect(recordRecent("v1", "c")).toEqual(["c", "a", "b"]);
    expect(readRecent("v1")).toEqual(["c", "a", "b"]);
    expect(recordRecent("v1", "d")).toEqual(["d", "c", "a", "b"]);
  });

  it("keeps 50 when writing", () => {
    const ids = Array.from({ length: 50 }, (_, i) => `n${i}`);
    vi.stubGlobal("localStorage", fakeStorage({ "helix-recent:v1": JSON.stringify(ids) }));
    const next = recordRecent("v1", "new");
    expect(next).toHaveLength(50);
    expect(next[0]).toBe("new");
    expect(next).not.toContain("n49");
    expect(readRecent("v1")).toEqual(next);
  });

  it("reads a broken or unexpected value as empty", () => {
    for (const value of ["not json", "{}", '"a"', "[1, 2]", '["a", null]', "null"]) {
      vi.stubGlobal("localStorage", fakeStorage({ "helix-recent:v1": value }));
      expect(readRecent("v1")).toEqual([]);
    }
  });

  it("keeps a list per vault", () => {
    const store = fakeStorage();
    vi.stubGlobal("localStorage", store);
    recordRecent("v1", "a");
    recordRecent("v2", "b");
    expect(readRecent("v1")).toEqual(["a"]);
    expect(readRecent("v2")).toEqual(["b"]);
    expect([...store.map.keys()]).toEqual(["helix-recent:v1", "helix-recent:v2"]);
  });

  it("reads and writes nothing without an active vault", () => {
    const store = fakeStorage({ "helix-recent:": JSON.stringify(["a"]) });
    vi.stubGlobal("localStorage", store);
    expect(readRecent("")).toEqual([]);
    expect(recordRecent("", "b")).toEqual([]);
    expect(store.map.get("helix-recent:")).toBe(JSON.stringify(["a"]));
  });

  it("ignores a failed write", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => null,
      setItem: () => {
        throw new Error("full");
      },
    });
    expect(recordRecent("v1", "a")).toEqual(["a"]);
  });
});

describe("homeModel", () => {
  const NODES: Node[] = [
    node("prod", null, "Prod", { type: "group" }),
    node("web", "prod", "Web", ssh(), ["pinned"]),
    node("Alpha", "prod", "alpha", rdp(), ["pinned", "x"]),
    node("deb", null, "debian", { type: "wsl", distro: "Debian" }),
    node("sh", null, "shell", { type: "local_shell", dialect: "pwsh" }),
    node("db", "prod", "db", ssh()),
    node("dock", "db", "Docker", { type: "docker_host", sudo: false }, ["pinned"]),
    node("app", "dock", "app", { type: "docker_container", id: "c1" }),
    node("grp", null, "zeta", { type: "group" }, ["pinned"]),
  ];

  it("sorts the pinned hosts by name, case-insensitive, and only the four kinds", () => {
    const { pinned } = homeModel(NODES, []);
    expect(pinned.map((h) => h.id)).toEqual(["Alpha", "web"]);
    expect(pinned[0]).toMatchObject({ name: "alpha", kind: "RDP", path: "Prod" });
  });

  it("keeps the recent order and drops unknown ids, other kinds and pinned hosts", () => {
    const { recent } = homeModel(NODES, ["gone", "sh", "web", "app", "db", "dock", "deb", "prod"]);
    expect(recent.map((h) => h.id)).toEqual(["sh", "db", "deb"]);
    expect(recent.map((h) => h.kind)).toEqual(["Local shell", "SSH", "WSL"]);
    expect(recent[1].path).toBe("Prod");
  });

  it("shows at most 8 recent hosts, counted after filtering", () => {
    const many = Array.from({ length: 12 }, (_, i) => node(`h${i}`, null, `h${i}`, ssh()));
    const { recent } = homeModel([...NODES, ...many], ["web", ...many.map((n) => n.id)]);
    expect(recent.map((h) => h.id)).toEqual(many.slice(0, 8).map((n) => n.id));
  });

  it("is empty without hosts", () => {
    expect(homeModel([], ["a"])).toEqual({ pinned: [], recent: [] });
  });
});

describe("hostSubtitle", () => {
  it("shows user@host, with the port only when it is not the default", () => {
    expect(hostSubtitle(node("a", null, "a", ssh("web.lan", 22, "root")))).toBe("root@web.lan");
    expect(hostSubtitle(node("a", null, "a", ssh("web.lan", 2222, "root")))).toBe("root@web.lan:2222");
    expect(hostSubtitle(node("a", null, "a", rdp("pc", 3389, "me")))).toBe("me@pc");
    expect(hostSubtitle(node("a", null, "a", rdp("pc", 3390, "me")))).toBe("me@pc:3390");
    expect(hostSubtitle(node("a", null, "a", rdp("pc", 22, "me")))).toBe("me@pc:22");
  });

  it("leaves the user out when it is empty", () => {
    expect(hostSubtitle(node("a", null, "a", ssh("web.lan", 22, "")))).toBe("web.lan");
    expect(hostSubtitle(node("a", null, "a", rdp("pc", 3390, "")))).toBe("pc:3390");
  });

  it("shows a distribution's name, and nothing for a local shell", () => {
    expect(hostSubtitle(node("a", null, "a", { type: "wsl", distro: "Ubuntu-24.04" }))).toBe("Ubuntu-24.04");
    expect(hostSubtitle(node("a", null, "a", { type: "local_shell", dialect: "pwsh" }))).toBe("");
  });
});

describe("nextFocus", () => {
  it("is the next card, else the previous one, else none", () => {
    expect(nextFocus(["a", "b", "c"], "b")).toBe("c");
    expect(nextFocus(["a", "b", "c"], "c")).toBe("b");
    expect(nextFocus(["a"], "a")).toBeNull();
    expect(nextFocus(["a", "b"], "x")).toBeNull();
  });
});

describe("currentTab", () => {
  it("is the active tab, but none while Home lies over the tabs", () => {
    expect(currentTab("t1", false)).toBe("t1");
    expect(currentTab("t1", true)).toBeNull();
    expect(currentTab(null, false)).toBeNull();
    expect(currentTab(null, true)).toBeNull();
  });
});

describe("serialQueue", () => {
  it("runs tasks one after another, in order", async () => {
    const run = serialQueue();
    const log: string[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const first = run(async () => {
      log.push("a start");
      await gate;
      log.push("a end");
      return 1;
    });
    const second = run(async () => {
      log.push("b");
      return 2;
    });
    await Promise.resolve();
    expect(log).toEqual(["a start"]); // b waits for a
    release();
    expect(await first).toBe(1);
    expect(await second).toBe(2);
    expect(log).toEqual(["a start", "a end", "b"]);
  });

  it("keeps going after a failed task", async () => {
    const run = serialQueue();
    const failed = run(async () => {
      throw new Error("boom");
    });
    const next = run(async () => "ok");
    await expect(failed).rejects.toThrow("boom");
    expect(await next).toBe("ok");
  });
});
