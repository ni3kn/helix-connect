import { describe, expect, it, vi } from "vitest";
import { availableCommands, buildCommands, type CommandContext, type CommandHandlers } from "./commands";
import type { LiveState } from "./live.svelte";
import { markParts, paletteGroups, paletteHosts, searchPalette, type PaletteHost } from "./palette";
import { k8sNsKey, k8sPodsKey } from "./tree";
import type { Node, NodeKind } from "./types";

const node = (id: string, parent: string | null, name: string, kind: NodeKind): Node => ({ id, parent, name, tags: [], kind });
const ssh: NodeKind = { type: "ssh", host: "h", port: 22, user: "u", auth: { method: "agent" } };

const NODES: Node[] = [
  node("prod", null, "Prod", { type: "group" }),
  node("webg", "prod", "Web", { type: "group" }),
  node("web01", "webg", "web01", ssh),
  node("web02", "webg", "web02", { type: "rdp", host: "h", port: 3389, user: "u", password: null, domain: null, width: null, height: null }),
  node("db", "prod", "db", { type: "wsl", distro: "Debian" }),
  node("jump", "prod", "jump", ssh),
  node("dock", "jump", "Docker", { type: "docker_host", sudo: false }),
  node("app", "dock", "app", { type: "docker_container", id: "c1" }),
  node("fwd", "jump", "tunnel", {
    type: "port_forward",
    direction: "local",
    bind_address: "127.0.0.1",
    bind_port: 8080,
    target_host: "x",
    target_port: 80,
  }),
  node("local", null, "Local", { type: "local_shell", dialect: "pwsh" }),
  node("kc", null, "cluster", { type: "k8s_context", context: "prod-ctx", namespace: null, sudo: false }),
];

const LIVE: Record<string, LiveState> = {
  local: { status: "ok", docker: true, wsl: true, k8s: false },
  "local:docker": {
    status: "ok",
    containers: [
      { name: "redis", image: "redis:7", state: "running", status: "Up" },
      { name: "old", image: "x", state: "stopped", status: "Exited" },
    ],
  },
  "local:wsl": { status: "ok", distros: [{ name: "Ubuntu", state: "Running", version: 2, default: true }] },
  dock: { status: "ok", containers: [{ name: "nginx", image: "nginx", state: "running", status: "Up" }] },
  [k8sNsKey("kc", "prod-ctx")]: { status: "ok", namespaces: { listed: ["default", "kube-system"], context_namespace: "default" } },
  [k8sPodsKey("kc", "prod-ctx", "default")]: {
    status: "ok",
    pods: [
      { name: "api-1", status: "Running", ready: [1, 1], containers: [{ name: "api", running: true }] },
      {
        name: "multi",
        status: "Running",
        ready: [1, 2],
        containers: [
          { name: "main", running: true },
          { name: "side", running: false },
        ],
      },
      { name: "dead", status: "Failed", ready: [0, 1], containers: [{ name: "x", running: false }] },
    ],
  },
};
const liveGet = (key: string): LiveState => LIVE[key] ?? { status: "idle" };

function handlers(): CommandHandlers {
  const f = () => vi.fn();
  return {
    openShell: f(),
    newShell: f(),
    newHost: f(),
    newGroup: f(),
    sshKeys: f(),
    vaultSync: f(),
    syncNow: f(),
    lock: f(),
    switchVault: f(),
    settings: f(),
    checkUpdates: f(),
    shortcuts: f(),
    toggleSidebar: f(),
    showHome: f(),
    showView: f(),
    pasteSnippet: f(),
    closeTab: f(),
    splitPane: f(),
    splitWith: f(),
    closePane: f(),
    zoomPane: f(),
    setTheme: f(),
    setMode: f(),
    zoomIn: f(),
    zoomOut: f(),
    zoomReset: f(),
  };
}
const COMMANDS = buildCommands(handlers());
const CTX: CommandContext = {
  locked: false,
  syncConfigured: false,
  hasActiveTab: true,
  hasActiveTerminal: true,
  panes: 1,
  theme: "mica-alt",
};
const HOSTS = paletteHosts(NODES, liveGet);
const search = (query: string, over: Partial<CommandContext> = {}, hosts: PaletteHost[] = HOSTS) =>
  searchPalette({ query, commands: COMMANDS, ctx: { ...CTX, ...over }, hosts });
const hostLabels = (query: string) => search(query).filter((i) => i.group === "hosts").map((i) => i.label);

describe("paletteHosts", () => {
  it("lists the openable items in tree order: This computer first, then the vault", () => {
    expect(HOSTS.map((h) => h.name)).toEqual(["redis", "Ubuntu", "web01", "web02", "db", "jump", "nginx", "api-1", "main", "Local"]);
  });

  it("gives no row to groups, Docker hosts, Kubernetes entries, namespaces, port forwards and closed items", () => {
    const names = HOSTS.map((h) => h.name);
    for (const name of ["Prod", "Web", "Docker", "tunnel", "cluster", "default", "kube-system", "multi", "side", "dead", "old", "This computer"]) {
      expect(names).not.toContain(name);
    }
  });

  it("counts the items without a row in the group path", () => {
    const path = (name: string) => HOSTS.find((h) => h.name === name)?.path;
    expect(path("web01")).toBe("Prod / Web");
    expect(path("nginx")).toBe("Prod / jump / Docker");
    expect(path("api-1")).toBe("cluster / default");
    expect(path("main")).toBe("cluster / default / multi");
    expect(path("redis")).toBe("This computer / Docker");
    expect(path("Ubuntu")).toBe("This computer / WSL");
    expect(path("Local")).toBe("");
  });

  it("gives no row to a vault docker_container, but counts it in the path below it", () => {
    expect(HOSTS.map((h) => h.name)).not.toContain("app");
    const below = paletteHosts([...NODES, node("deep", "app", "deep", ssh)], liveGet);
    expect(below.find((h) => h.name === "deep")?.path).toBe("Prod / jump / Docker / app");
    expect(below.map((h) => h.name)).not.toContain("app");
  });

  it("names the kind", () => {
    const kind = (name: string) => HOSTS.find((h) => h.name === name)?.kind;
    expect(kind("web01")).toBe("SSH");
    expect(kind("web02")).toBe("RDP");
    expect(kind("db")).toBe("WSL");
    expect(kind("Local")).toBe("Local shell");
    expect(kind("redis")).toBe("Container");
    expect(kind("Ubuntu")).toBe("WSL");
    expect(kind("api-1")).toBe("Pod");
    expect(kind("main")).toBe("Container");
  });

  it("has Open files exactly where the tree's menu has it: SSH, WSL, Docker containers and pods", () => {
    expect(HOSTS.filter((h) => h.files).map((h) => h.name)).toEqual(["redis", "Ubuntu", "web01", "db", "jump", "nginx", "api-1", "main"]);
  });

  it("carries what opens: the node, the container with its tab title, the distribution, the pod's tab", () => {
    const target = (name: string) => HOSTS.find((h) => h.name === name)?.target;
    expect(target("web01")).toEqual({ type: "node", node: NODES[2] });
    expect(target("redis")).toEqual({ type: "container", host: { type: "local" }, name: "redis", title: "redis" });
    expect(target("nginx")).toEqual({ type: "container", host: { type: "node", id: "dock" }, name: "nginx", title: "nginx @ jump" });
    expect(target("Ubuntu")).toEqual({ type: "distro", distro: "Ubuntu" });
    expect(target("api-1")).toMatchObject({ type: "k8s", tab: { title: "api-1", target: { pod: "api-1", container: "api", namespace: "default" } } });
    expect(target("main")).toMatchObject({ type: "k8s", tab: { title: "multi/main" } });
  });

  it("does not list what has not been loaded", () => {
    const hosts = paletteHosts(NODES, () => ({ status: "idle" }));
    expect(hosts.map((h) => h.name)).toEqual(["web01", "web02", "db", "jump", "Local"]);
  });

  it("leaves out the This computer lists that detection did not find", () => {
    const hosts = paletteHosts([], (key) => (key === "local" ? { status: "ok", docker: false, wsl: true, k8s: false } : liveGet(key)));
    expect(hosts.map((h) => h.name)).toEqual(["Ubuntu"]);
  });
});

describe("searchPalette", () => {
  it("shows all actions and then the hosts in tree order for an empty query", () => {
    const items = searchPalette({ query: "", commands: COMMANDS, ctx: CTX, hosts: HOSTS, limit: 100 });
    const actions = availableCommands(COMMANDS, CTX).map((c) => c.label);
    expect(items.slice(0, actions.length).map((i) => i.label)).toEqual(actions);
    expect(items.slice(actions.length).map((i) => i.label)).toEqual([
      "redis",
      "redis — Open files",
      "Ubuntu",
      "Ubuntu — Open files",
      "web01",
      "web01 — Open files",
      "web02",
      "db",
      "db — Open files",
      "jump",
      "jump — Open files",
      "nginx",
      "nginx — Open files",
      "api-1",
      "api-1 — Open files",
      "main",
      "main — Open files",
      "Local",
    ]);
  });

  it("searches only the actions after >", () => {
    expect(search(">zoom").map((i) => i.label)).toEqual(["Zoom in", "Zoom out", "Reset zoom"]);
    expect(search("> zoom").map((i) => i.label)).toEqual(["Zoom in", "Zoom out", "Reset zoom"]);
    const all = search(">");
    expect(all.every((i) => i.group === "actions")).toBe(true);
    expect(all.length).toBe(availableCommands(COMMANDS, CTX).length);
  });

  it("returns at most 50 results", () => {
    const many = paletteHosts(
      Array.from({ length: 80 }, (_, i) => node(`h${i}`, null, `host${i}`, { type: "local_shell", dialect: "bash" })),
      () => ({ status: "idle" }),
    );
    expect(search("", {}, many)).toHaveLength(50);
    expect(search("host", {}, many)).toHaveLength(50);
  });

  it("only offers actions whose when holds", () => {
    expect(search("").map((i) => i.label)).not.toContain("Sync now");
    expect(search("", { syncConfigured: true }).map((i) => i.label)).toContain("Sync now");
    expect(search("close", { hasActiveTab: false, hasActiveTerminal: false }).map((i) => i.label)).not.toContain("Close tab");
    expect(search("mode", { theme: "graphite" }).filter((i) => i.label.startsWith("Mode"))).toEqual([]);
  });

  it("finds the hosts under a group by the group's name", () => {
    const found = hostLabels("prod");
    // The hosts under Prod first (a word start in the path); scattered matches like
    // "This computer / Docker / redis" come after them.
    expect(found.slice(0, 5).sort()).toEqual(["db", "jump", "nginx", "web01", "web02"]);
    expect(found).not.toContain("Local");
    const score = (label: string) => search("prod").find((i) => i.label === label)!.score;
    expect(score("db")).toBeGreaterThan(score("redis"));
  });

  it("finds hosts by a parent that has no row of its own", () => {
    expect(hostLabels("docker")).toEqual(expect.arrayContaining(["nginx", "redis"]));
    expect(hostLabels("kube")).toEqual([]);
    expect(hostLabels("multi").slice(0, 2)).toEqual(["main", "main — Open files"]);
  });

  it("finds live items", () => {
    expect(hostLabels("redis")).toEqual(["redis", "redis — Open files"]);
    expect(hostLabels("ubuntu")[0]).toBe("Ubuntu");
  });

  it("puts the primary row right above its Open files row", () => {
    const labels = hostLabels("web01");
    expect(labels.slice(0, 2)).toEqual(["web01", "web01 — Open files"]);
  });

  it("marks the matched characters in the label and the path", () => {
    const web = search("web").find((i) => i.label === "web01")!;
    expect(web.labelMarks).toEqual([0, 1, 2]);
    const db = search("prod").find((i) => i.label === "db")!;
    expect(db.pathMarks).toEqual([0, 1, 2, 3]);
    expect(db.labelMarks).toEqual([]);
  });

  it("runs the command or opens the host", () => {
    const zoom = search(">zoom in")[0];
    expect(zoom.run).toMatchObject({ type: "command", command: { id: "zoom-in" } });
    const [open, files] = search("web01");
    expect(open.run).toEqual({ type: "host", target: { type: "node", node: NODES[2] }, files: false });
    expect(files.run).toEqual({ type: "host", target: { type: "node", node: NODES[2] }, files: true });
  });

  it("shows an action's keys", () => {
    expect(search(">settings")[0]).toMatchObject({ label: "Settings", keys: "Ctrl+," });
  });

  it("finds nothing for a query without matches", () => {
    expect(search("qqqqzzz")).toEqual([]);
  });
});

describe("searchPalette for Split with…", () => {
  const split = (query: string, over: Partial<CommandContext> = {}) =>
    searchPalette({ query, commands: COMMANDS, ctx: { ...CTX, ...over }, hosts: HOSTS, mode: "split" });

  it("lists only the hosts with a terminal, without actions and without Open files rows", () => {
    const items = split("");
    expect(items.every((i) => i.group === "hosts" && i.primary)).toBe(true);
    // web02 is a remote desktop.
    expect(items.map((i) => i.label)).toEqual(["redis", "Ubuntu", "web01", "db", "jump", "nginx", "api-1", "main", "Local"]);
    expect(items.every((i) => i.run.type === "host" && !i.run.files)).toBe(true);
  });

  it("finds hosts but never actions", () => {
    expect(split("web").map((i) => i.label)).toEqual(["web01"]);
    expect(split("zoom")).toEqual([]);
    expect(split("settings")).toEqual([]);
    // > is no actions prefix here.
    expect(split(">")).toEqual([]);
  });

  it("does not depend on the actions' context", () => {
    expect(split("", { locked: false, hasActiveTerminal: false }).map((i) => i.label)).toContain("web01");
  });
});

describe("searchPalette for Quick Connect", () => {
  const hosts = (query: string) => searchPalette({ query, commands: COMMANDS, ctx: CTX, hosts: HOSTS, mode: "hosts" });

  it("lists the same host rows as the full palette, Open files and live rows included, without actions", () => {
    const all = searchPalette({ query: "", commands: COMMANDS, ctx: CTX, hosts: HOSTS, limit: 100 });
    expect(hosts("")).toEqual(all.filter((i) => i.group === "hosts").map((i, index) => ({ ...i, index })));
    expect(hosts("").map((i) => i.label)).toContain("web02");
    expect(hosts("").map((i) => i.label)).toContain("redis — Open files");
  });

  it("finds hosts but never actions, and > is no prefix", () => {
    expect(hosts("web01").map((i) => i.label)).toEqual(["web01", "web01 — Open files"]);
    expect(hosts("settings")).toEqual([]);
    expect(hosts(">")).toEqual([]);
    expect(hosts(">set")).toEqual([]);
  });
});

describe("Show Home in the palette", () => {
  it("is an action of the full palette", () => {
    expect(search(">home").map((i) => i.label)).toContain("Show Home");
    const quick = searchPalette({ query: "show home", commands: COMMANDS, ctx: CTX, hosts: HOSTS, mode: "hosts" });
    expect(quick.every((i) => i.group === "hosts")).toBe(true);
  });
});

describe("pane commands in the palette", () => {
  it("offers Split right, Split down and the with… ones only in a terminal tab", () => {
    const labels = search(">split").map((i) => i.label);
    expect(labels).toEqual(expect.arrayContaining(["Split right", "Split down", "Split right with…", "Split down with…"]));
    expect(search(">split", { hasActiveTerminal: false })).toEqual([]);
  });

  it("offers Close pane and Zoom pane only with more than one pane", () => {
    const one = search(">pane").map((i) => i.label);
    expect(one).not.toContain("Close pane");
    expect(one).not.toContain("Zoom pane");
    expect(search(">pane", { panes: 3 }).map((i) => i.label)).toEqual(expect.arrayContaining(["Close pane", "Zoom pane"]));
    expect(search(">zoom pane", { panes: 3 })[0]).toMatchObject({ label: "Zoom pane", keys: "Ctrl+Shift+Enter" });
  });
});

describe("paletteGroups", () => {
  it("groups Actions and Hosts, the group with the best result first", () => {
    expect(paletteGroups(search("")).map((g) => g.label)).toEqual(["Actions", "Hosts"]);
    expect(paletteGroups(search("web01")).map((g) => g.label)[0]).toBe("Hosts");
    expect(paletteGroups(search(">zoom")).map((g) => g.label)).toEqual(["Actions"]);
    expect(paletteGroups([])).toEqual([]);
  });

  it("keeps each group's items in result order", () => {
    const items = search("e");
    const flat = paletteGroups(items).flatMap((g) => g.items);
    expect(flat.filter((i) => i.group === "hosts")).toEqual(items.filter((i) => i.group === "hosts"));
  });
});

describe("markParts", () => {
  it("splits a text into marked and plain runs", () => {
    expect(markParts("web01", [0, 1, 4])).toEqual([
      { text: "we", mark: true },
      { text: "b0", mark: false },
      { text: "1", mark: true },
    ]);
    expect(markParts("web", [])).toEqual([{ text: "web", mark: false }]);
    expect(markParts("", [])).toEqual([]);
  });
});
