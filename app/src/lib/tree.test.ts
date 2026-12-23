import { describe, expect, it } from "vitest";
import {
  buildTree,
  connectLabel,
  containerTab,
  containerTitle,
  contextField,
  k8sContextRows,
  k8sEntryKey,
  k8sNamespaceRows,
  k8sNewEntry,
  k8sNsKey,
  k8sParentAllowed,
  k8sPlace,
  k8sPodRows,
  k8sPodsKey,
  k8sScope,
  k8sSshHost,
  k8sTab,
  kindLabel,
  kindTone,
  openLiveIds,
  parseK8sKey,
  wslTab,
  type K8sPlace,
} from "./tree";
import type { Node, NodeKind, Pod } from "./types";

const n = (id: string, parent: string | null, name: string, type: "group" | "local_shell" = "local_shell"): Node => ({
  id,
  parent,
  name,
  tags: [],
  kind: type === "group" ? { type: "group" } : { type: "local_shell", dialect: "bash" },
});

describe("buildTree", () => {
  it("nests children under their parent", () => {
    const tree = buildTree([n("g", null, "Prod", "group"), n("a", "g", "web")]);
    expect(tree).toHaveLength(1);
    expect(tree[0].children.map((c) => c.node.name)).toEqual(["web"]);
  });

  it("puts nodes with a missing parent at the root", () => {
    const tree = buildTree([n("a", "ghost", "orphan")]);
    expect(tree.map((t) => t.node.name)).toEqual(["orphan"]);
  });

  it("sorts groups first, then by name", () => {
    const tree = buildTree([n("1", null, "zeta"), n("2", null, "beta", "group"), n("3", null, "alpha")]);
    expect(tree.map((t) => t.node.name)).toEqual(["beta", "alpha", "zeta"]);
  });

  it("sorts nested children groups-first, then by name", () => {
    const tree = buildTree([
      n("g", null, "Prod", "group"),
      n("1", "g", "zeta"),
      n("2", "g", "beta", "group"),
      n("3", "g", "alpha"),
    ]);
    expect(tree[0].children.map((c) => c.node.name)).toEqual(["beta", "alpha", "zeta"]);
  });

  it("keeps a self-parented node in the output", () => {
    const tree = buildTree([n("a", "a", "loop")]);
    expect(tree.map((t) => t.node.name)).toEqual(["loop"]);
  });

  it("keeps nodes of a two-node parent cycle in the output", () => {
    const tree = buildTree([n("a", "b", "one", "group"), n("b", "a", "two", "group")]);
    const names: string[] = [];
    const walk = (l: typeof tree) => l.forEach((i) => (names.push(i.node.name), walk(i.children)));
    walk(tree);
    expect(names.sort()).toEqual(["one", "two"]);
  });
});

describe("kindLabel", () => {
  it("labels local shells by dialect", () => {
    expect(kindLabel(n("a", null, "x"))).toBe("bash");
  });
});

describe("kindLabel docker_host", () => {
  it("is docker", () => {
    const node: Node = { id: "d", parent: null, name: "Docker", tags: [], kind: { type: "docker_host", sudo: false } };
    expect(kindLabel(node)).toBe("docker");
  });
});

describe("kindTone", () => {
  const of = (kind: NodeKind): Node => ({ id: "x", parent: null, name: "x", tags: [], kind });
  it("gives each protocol its badge colour, and none to shells, groups and forwards", () => {
    const ssh: NodeKind = { type: "ssh", host: "h", port: 22, user: "u", auth: { method: "agent" } };
    const rdp = { type: "rdp", host: "h", port: 3389, user: "u" } as NodeKind;
    const cases: [NodeKind, string | null][] = [
      [ssh, "ssh"],
      [rdp, "rdp"],
      [{ type: "wsl", distro: "Ubuntu" }, "wsl"],
      [{ type: "docker_host", sudo: false }, "docker"],
      [{ type: "docker_container", id: "c1" }, "docker"],
      [{ type: "k8s_context", context: null, namespace: null, sudo: false }, "k8s"],
      [{ type: "local_shell", dialect: "pwsh" }, null],
      [{ type: "group" }, null],
      [{ type: "port_forward" } as NodeKind, null],
    ];
    for (const [kind, tone] of cases) expect(kindTone(of(kind)), kind.type).toBe(tone);
  });
});

describe("containerTab", () => {
  const ssh: Node = {
    id: "s",
    parent: null,
    name: "nas",
    tags: [],
    kind: { type: "ssh", host: "nas.local", port: 2222, user: "root", auth: { method: "agent" } },
  };
  const dock: Node = { id: "d", parent: "s", name: "Docker", tags: [], kind: { type: "docker_host", sudo: true } };

  it("local host has no node and no connecting label", () => {
    expect(containerTab({ type: "local" }, "web", "web", [ssh, dock])).toEqual({
      title: "web",
      nodeId: null,
      connecting: null,
      kind: "container",
      view: "terminal",
      container: { host: { type: "local" }, name: "web" },
    });
  });

  it("SSH docker host uses the docker node id and the parent's connect label", () => {
    const tab = containerTab({ type: "node", id: "d" }, "db", "db @ nas", [ssh, dock]);
    expect(tab.nodeId).toBe("d");
    expect(tab.connecting).toBe("root@nas.local:2222");
    expect(tab.container).toEqual({ host: { type: "node", id: "d" }, name: "db" });
  });

  it("builds a files tab for a container", () => {
    const tab = containerTab({ type: "local" }, "web", "web — Files", [], "files");
    expect(tab.view).toBe("files");
    expect(tab.container).toEqual({ host: { type: "local" }, name: "web" });
    expect(tab.title).toBe("web — Files");
    expect(tab.nodeId).toBeNull();
  });

  it("keeps terminal as the default view", () => {
    expect(containerTab({ type: "local" }, "web", "web", []).view).toBe("terminal");
  });

  it("has no connecting label when the parent is missing", () => {
    expect(containerTab({ type: "node", id: "d" }, "db", "db", [dock]).connecting).toBeNull();
  });
});

describe("wslTab", () => {
  it("builds a terminal or files tab for a live distribution", () => {
    expect(wslTab("Ubuntu", "Ubuntu")).toEqual({
      title: "Ubuntu",
      nodeId: null,
      connecting: "Ubuntu",
      kind: "wsl",
      view: "terminal",
      wsl: { distro: "Ubuntu" },
    });
    expect(wslTab("Ubuntu", "Ubuntu — Files", "files").view).toBe("files");
  });
});

describe("openLiveIds", () => {
  it("marks containers and distributions with an open tab", () => {
    const ids = openLiveIds([
      { container: { host: { type: "local" }, name: "web" } },
      { container: { host: { type: "node", id: "d1" }, name: "db" } },
      { wsl: { distro: "Ubuntu" } },
      {},
    ]);
    expect([...ids].sort()).toEqual(["live:d1:db", "live:local:docker:web", "live:local:wsl:Ubuntu"]);
  });
});

describe("connectLabel", () => {
  it("shows the distribution for a WSL entry", () => {
    const node: Node = {
      id: "w",
      parent: null,
      name: "Dev box",
      tags: [],
      kind: { type: "wsl", distro: "Ubuntu", user: "dev", start_dir: null },
    };
    expect(connectLabel(node)).toBe("Ubuntu");
  });

  it("shows user@host for a remote desktop, with the port only when it isn't 3389", () => {
    const desktop = (port: number): Node => ({
      id: "r",
      parent: null,
      name: "Win 11",
      tags: [],
      kind: { type: "rdp", host: "win11", port, user: "jan", password: null, domain: null, width: null, height: null },
    });
    expect(connectLabel(desktop(3389))).toBe("jan@win11");
    expect(connectLabel(desktop(3390))).toBe("jan@win11:3390");
  });
});

const EKS = "arn:aws:eks:eu-west-1:123456789012:cluster/prod";

const node = (id: string, parent: string | null, name: string, kind: NodeKind): Node => ({ id, parent, name, tags: [], kind });
const sshKind: NodeKind = { type: "ssh", host: "nas", port: 22, user: "root", auth: { method: "agent" } };
const k8sKind = (context: string | null, namespace: string | null = null, sudo = false): NodeKind => ({
  type: "k8s_context",
  context,
  namespace,
  sudo,
});

const local = (context: string): K8sPlace => ({ scopeKey: "local", context, host: null, parent: null, sudo: false, name: context });

describe("Kubernetes live keys", () => {
  it("round-trips EKS names full of colons", () => {
    expect(parseK8sKey(k8sNsKey("local", EKS))).toEqual({ level: "ns", scopeKey: "local", context: EKS });
    expect(parseK8sKey(k8sPodsKey("local", EKS, "shop"))).toEqual({ level: "pods", scopeKey: "local", context: EKS, namespace: "shop" });
    expect(parseK8sKey(k8sNsKey("entry-1", null))).toEqual({ level: "ns", scopeKey: "entry-1", context: null });
  });

  it("keeps namespaces and pods of different contexts apart", () => {
    expect(k8sNsKey("local", "a:b")).not.toBe(k8sNsKey("local:a", "b"));
    expect(k8sPodsKey("local", "a", "b:c")).not.toBe(k8sPodsKey("local", "a:b", "c"));
  });

  it("reads no other keys", () => {
    for (const key of ["local", "local:docker", "local:k8s", "node-1", "k8s:ns:nope", 'k8s:ns:["a"]', 'k8s:pods:["a",null]', 'k8s:ns:[1,null]']) {
      expect(parseK8sKey(key)).toBeNull();
    }
  });

  it("scopes a live context here and an entry by its id", () => {
    expect(k8sScope("local", EKS)).toEqual({ type: "local", context: EKS });
    expect(k8sScope("entry-1", "ignored")).toEqual({ type: "node", id: "entry-1" });
  });

  it("puts an entry with a namespace straight on its pods", () => {
    expect(k8sEntryKey("e", "kind", null)).toBe(k8sNsKey("e", "kind"));
    expect(k8sEntryKey("e", null, "web")).toBe(k8sPodsKey("e", null, "web"));
  });
});

describe("Kubernetes rows", () => {
  it("lists contexts with a current badge", () => {
    const rows = k8sContextRows([
      { name: "kind-helix", namespace: null, current: true },
      { name: EKS, namespace: "shop", current: false },
    ]);
    expect(rows.map((r) => [r.id, r.key, r.label])).toEqual([
      ["live:local:k8s:kind-helix", k8sNsKey("local", "kind-helix"), "kind-helix, Kubernetes context, current context"],
      [`live:local:k8s:${EKS}`, k8sNsKey("local", EKS), `${EKS}, Kubernetes context`],
    ]);
    expect(rows[0].badge).toEqual({ text: "current", label: "current context" });
    expect(rows[1].badge).toBeNull();
    expect(rows[0].add).toEqual({ parent: null, name: "kind-helix", context: "kind-helix", namespace: null, sudo: false });
  });

  it("badges the context namespace", () => {
    const rows = k8sNamespaceRows(local("kind"), { listed: ["default", "kube-system"], context_namespace: "default" });
    const nsKey = k8sNsKey("local", "kind");
    expect(rows.map((r) => [r.id, r.kind, r.key])).toEqual([
      [`live:${nsKey}:default`, "k8s_namespace", k8sPodsKey("local", "kind", "default")],
      [`live:${nsKey}:kube-system`, "k8s_namespace", k8sPodsKey("local", "kind", "kube-system")],
    ]);
    expect(rows[0].badge).toEqual({ text: "context namespace", label: "context namespace" });
    expect(rows[0].label).toBe("default, namespace, context namespace");
    expect(rows[1].badge).toBeNull();
    expect(rows[1].add).toEqual({ parent: null, name: "kind / kube-system", context: "kind", namespace: "kube-system", sudo: false });
  });

  it("shows only the context namespace and a hint without permission", () => {
    const rows = k8sNamespaceRows(local("restricted"), { listed: null, context_namespace: "helix-probe" });
    const nsKey = k8sNsKey("local", "restricted");
    expect(rows.map((r) => [r.id, r.kind, r.text])).toEqual([
      [`live:${nsKey}:helix-probe`, "k8s_namespace", "helix-probe"],
      [`live:${nsKey}:#hidden`, "k8s_hint", "Namespaces hidden (no permission)"],
    ]);
  });

  const pods: Pod[] = [
    { name: "web-7d9f", status: "Running", ready: [1, 1], containers: [{ name: "nginx", running: true }] },
    {
      name: "api-55c",
      status: "Running",
      ready: [1, 2],
      containers: [
        { name: "api", running: true },
        { name: "sidecar", running: false },
      ],
    },
    { name: "job-x", status: "Completed", ready: [0, 1], containers: [{ name: "main", running: false }] },
  ];

  it("makes a pod with one running container a leaf that opens", () => {
    const rows = k8sPodRows(local("kind"), "shop", pods, new Set());
    const podsKey = k8sPodsKey("local", "kind", "shop");
    const web = rows[0];
    expect(web.id).toBe(`live:${podsKey}:web-7d9f`);
    expect(web.meta).toBe("Running 1/1");
    expect(web.dim).toBe(false);
    expect(web.children).toBeNull();
    expect(web.tab).toEqual({
      target: { scope: { type: "local", context: "kind" }, namespace: "shop", pod: "web-7d9f", container: "nginx" },
      title: "web-7d9f",
      tooltip: "kind · shop",
      liveId: `live:${podsKey}:web-7d9f`,
    });
  });

  it("gives a pod with more containers its containers as children", () => {
    const podsKey = k8sPodsKey("local", "kind", "shop");
    const open = new Set([`live:${podsKey}:api-55c/api`]);
    const api = k8sPodRows(local("kind"), "shop", pods, open)[1];
    expect(api.tab).toBeNull();
    expect(api.dim).toBe(false);
    expect(api.children?.map((c) => [c.id, c.label, c.meta, c.dim, c.tab?.title ?? null])).toEqual([
      [`live:${podsKey}:api-55c/api`, "api, container, open", null, false, "api-55c/api"],
      [`live:${podsKey}:api-55c/sidecar`, "sidecar, container, not running", "not running", true, null],
    ]);
  });

  it("greys a pod that does not run and gives it no actions", () => {
    const job = k8sPodRows(local("kind"), "shop", pods, new Set())[2];
    expect(job.dim).toBe(true);
    expect(job.tab).toBeNull();
    expect(job.meta).toBe("Completed 0/1");
    expect(job.label).toBe("job-x, pod, Completed, 0/1 ready");
  });

  it("names the SSH host and the current context in the tooltip", () => {
    const place: K8sPlace = { scopeKey: "e", context: null, host: "nas", parent: "h", sudo: true, name: "k3s" };
    const web = k8sPodRows(place, "web", pods, new Set())[0];
    expect(web.tab?.tooltip).toBe("current context · web · nas");
    expect(web.tab?.target.scope).toEqual({ type: "node", id: "e" });
  });
});

describe("Kubernetes places and entries", () => {
  const host = node("h", null, "nas", sshKind);
  const group = node("g", "h", "cluster", { type: "group" });
  const docker = node("d", "h", "Docker", { type: "docker_host", sudo: false });
  const entry = node("e", "g", "k3s", k8sKind(null, null, true));
  const nodes = [host, group, docker, entry];

  it("finds the SSH host through groups", () => {
    expect(k8sSshHost(nodes, "g")?.id).toBe("h");
    expect(k8sSshHost(nodes, null)).toBeNull();
    expect(k8sSshHost(nodes, "d")).toBeNull();
  });

  it("allows this computer, groups and SSH hosts as parent", () => {
    expect(k8sParentAllowed(nodes, null)).toBe(true);
    expect(k8sParentAllowed(nodes, "h")).toBe(true);
    expect(k8sParentAllowed(nodes, "g")).toBe(true);
    expect(k8sParentAllowed(nodes, "d")).toBe(false);
    expect(k8sParentAllowed(nodes, "e")).toBe(false);
  });

  it("places an entry's rows on its host, with its sudo and name", () => {
    expect(k8sPlace(nodes, "e", null)).toEqual({ scopeKey: "e", context: null, host: "nas", parent: "g", sudo: true, name: "k3s" });
    expect(k8sPlace(nodes, "local", "kind")).toEqual(local("kind"));
  });

  it("adds an entry next to the one it came from", () => {
    const [ns] = k8sNamespaceRows(k8sPlace(nodes, "e", null), { listed: ["web"], context_namespace: "default" });
    expect(ns.add).toEqual({ parent: "g", name: "k3s / web", context: null, namespace: "web", sudo: true });
    const made = k8sNewEntry(ns.add!);
    expect(made).toMatchObject({ parent: "g", name: "k3s / web", tags: [], kind: k8sKind(null, "web", true) });
    expect(made.id).toMatch(/^[0-9a-f-]{36}$/);
  });

  it("labels a Kubernetes entry while connecting", () => {
    expect(connectLabel(node("a", null, "a", k8sKind("kind")))).toBe("kind");
    expect(connectLabel(node("a", null, "a", k8sKind(null)))).toBe("current context");
    expect(kindLabel(node("a", null, "a", k8sKind(null)))).toBe("k8s");
  });
});

describe("Kubernetes tabs", () => {
  const info = {
    target: { scope: { type: "local", context: "kind" } as const, namespace: "shop", pod: "api", container: "app" },
    title: "api/app",
    tooltip: "kind · shop",
    liveId: "live:x:api/app",
  };

  it("builds a terminal or a files tab", () => {
    expect(k8sTab(info)).toEqual({
      title: "api/app",
      nodeId: null,
      connecting: "api/app",
      kind: "k8s",
      view: "terminal",
      tooltip: "kind · shop",
      k8s: { target: info.target, liveId: "live:x:api/app" },
    });
    expect(k8sTab(info, "files").title).toBe("api/app — Files");
  });

  it("marks the row of an open tab", () => {
    expect(openLiveIds([k8sTab(info)]).has("live:x:api/app")).toBe(true);
  });
});

describe("contextField", () => {
  it("lists loaded contexts and falls back to a plain field on an error", () => {
    expect(contextField(null)).toEqual({ options: [], error: null, loading: true });
    expect(contextField({ status: "loading" })).toEqual({ options: [], error: null, loading: true });
    expect(
      contextField({
        status: "ok",
        contexts: [
          { name: "kind-helix", namespace: null, current: true },
          { name: EKS, namespace: null, current: false },
        ],
      }),
    ).toEqual({ options: ["kind-helix", EKS], error: null, loading: false });
    expect(contextField({ status: "error", message: "kubectl isn't installed on nas" })).toEqual({
      options: [],
      error: "kubectl isn't installed on nas",
      loading: false,
    });
  });
});

describe("containerTitle", () => {
  it("is the name for a local container, and adds the SSH host for a remote one", () => {
    const nodes: Node[] = [
      { id: "s", parent: null, name: "web1", tags: [], kind: { type: "ssh", host: "h", port: 22, user: "u", auth: { method: "agent" } } },
      { id: "d", parent: "s", name: "Docker", tags: [], kind: { type: "docker_host", sudo: false } },
      { id: "d2", parent: null, name: "Lone", tags: [], kind: { type: "docker_host", sudo: false } },
    ];
    expect(containerTitle(nodes, "local:docker", "redis")).toBe("redis");
    expect(containerTitle(nodes, "d", "nginx")).toBe("nginx @ web1");
    expect(containerTitle(nodes, "d2", "nginx")).toBe("nginx @ Lone");
  });
});
