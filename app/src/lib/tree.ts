import type { HostRef, K8sContextInfo, K8sNamespaces, K8sScope, K8sTarget, Node, NodeId, Pod, ShellDialect } from "./types";

export interface TreeItem {
  node: Node;
  children: TreeItem[];
}

function compare(a: TreeItem, b: TreeItem): number {
  const groupA = a.node.kind.type === "group" ? 0 : 1;
  const groupB = b.node.kind.type === "group" ? 0 : 1;
  return groupA - groupB || a.node.name.localeCompare(b.node.name);
}

export function buildTree(nodes: Node[]): TreeItem[] {
  const items = new Map(nodes.map((node) => [node.id, { node, children: [] as TreeItem[] }]));
  // Break parent cycles (incl. self-parent): the node where a walk first repeats becomes a root.
  const forcedRoots = new Set<string>();
  for (const start of items.values()) {
    const seen = new Set<string>();
    let cur: TreeItem | undefined = start;
    while (cur && !forcedRoots.has(cur.node.id)) {
      if (seen.has(cur.node.id)) {
        forcedRoots.add(cur.node.id);
        break;
      }
      seen.add(cur.node.id);
      cur = cur.node.parent ? items.get(cur.node.parent) : undefined;
    }
  }
  const roots: TreeItem[] = [];
  for (const item of items.values()) {
    const parent = item.node.parent && !forcedRoots.has(item.node.id) ? items.get(item.node.parent) : undefined;
    (parent ? parent.children : roots).push(item);
  }
  const sortAll = (list: TreeItem[]) => {
    list.sort(compare);
    list.forEach((i) => sortAll(i.children));
  };
  sortAll(roots);
  return roots;
}

const DIALECT_LABELS: Record<ShellDialect, string> = {
  pwsh: "pwsh",
  windows_powershell: "powershell",
  cmd: "cmd",
  bash: "bash",
  sh: "sh",
};

export function kindLabel(node: Node): string {
  const kind = node.kind;
  switch (kind.type) {
    case "group":
      return "";
    case "local_shell":
      return DIALECT_LABELS[kind.dialect];
    case "ssh":
      return "ssh";
    case "rdp":
      return "rdp";
    case "wsl":
      return "wsl";
    case "docker_host":
    case "docker_container":
      return "docker";
    case "k8s_context":
      return "k8s";
    case "port_forward":
      return "forward";
  }
}

/** A protocol badge's colour (`.kind-<tone>` in app.css); none for local shells, groups and forwards. */
export type KindTone = "ssh" | "rdp" | "wsl" | "docker" | "k8s";

export function kindTone(node: Node): KindTone | null {
  const type = node.kind.type;
  if (type === "docker_host" || type === "docker_container") return "docker";
  if (type === "k8s_context") return "k8s";
  return type === "ssh" || type === "rdp" || type === "wsl" ? type : null;
}

export function newId(): string {
  return crypto.randomUUID();
}

/** Whether Helix runs on Windows (WSL exists only there). */
export function isWindows(): boolean {
  return navigator.userAgent.includes("Windows");
}

export function defaultDialect(): ShellDialect {
  return isWindows() ? "windows_powershell" : "bash";
}

/** Shown while connecting: `user@host[:port]` for SSH and remote desktops, the distribution for WSL, the context for Kubernetes; null for other kinds. */
export function connectLabel(node: Node): string | null {
  const kind = node.kind;
  if (kind.type === "ssh") return `${kind.user}@${kind.host}${kind.port === 22 ? "" : `:${kind.port}`}`;
  if (kind.type === "rdp") return `${kind.user}@${kind.host}${kind.port === 3389 ? "" : `:${kind.port}`}`;
  if (kind.type === "wsl") return kind.distro;
  if (kind.type === "k8s_context") return kind.context ?? "current context";
  return null;
}

export interface ContainerTab {
  title: string;
  nodeId: string | null;
  connecting: string | null;
  kind: "container";
  view: "terminal" | "files";
  container: { host: HostRef; name: string };
}

/** The tab for a container terminal or file browser. A remote host's tab carries the Docker node's id and connects through its SSH parent. */
export function containerTab(
  host: HostRef,
  name: string,
  title: string,
  nodes: Node[],
  view: "terminal" | "files" = "terminal",
): ContainerTab {
  const dockerNode = host.type === "node" ? nodes.find((n) => n.id === host.id) : undefined;
  const parent = dockerNode?.parent ? nodes.find((n) => n.id === dockerNode.parent) : undefined;
  return {
    title,
    nodeId: host.type === "node" ? host.id : null,
    connecting: host.type === "node" && parent ? connectLabel(parent) : null,
    kind: "container",
    view,
    container: { host, name },
  };
}

/** A container tab's title: the container's name, plus the SSH host for a remote one.
 *  `key` is the live key of its list: "local:docker" or the Docker entry's id. */
export function containerTitle(nodes: Node[], key: string, name: string): string {
  const host = key === "local" || key === "local:docker" ? null : nodes.find((n) => n.id === key);
  const parent = host?.parent ? nodes.find((n) => n.id === host.parent) : undefined;
  return host ? `${name} @ ${(parent ?? host).name}` : name;
}

export interface WslTab {
  title: string;
  nodeId: null;
  connecting: string;
  kind: "wsl";
  view: "terminal" | "files";
  wsl: { distro: string };
}

/** The tab for a live WSL distribution's terminal or file browser. */
export function wslTab(distro: string, title: string, view: "terminal" | "files" = "terminal"): WslTab {
  return { title, nodeId: null, connecting: distro, kind: "wsl", view, wsl: { distro } };
}

/** Sidebar live-row ids of the containers, distributions and pods that have a tab open. */
export function openLiveIds(
  tabs: { container?: { host: HostRef; name: string }; wsl?: { distro: string }; k8s?: { liveId: string } }[],
): Set<string> {
  const ids = new Set<string>();
  for (const t of tabs) {
    if (t.wsl) ids.add(`live:local:wsl:${t.wsl.distro}`);
    if (t.k8s) ids.add(t.k8s.liveId);
    if (!t.container) continue;
    const key = t.container.host.type === "node" ? t.container.host.id : "local:docker";
    ids.add(`live:${key}:${t.container.name}`);
  }
  return ids;
}

// ---- Kubernetes ----
// Live keys put the level in a prefix and the rest in a JSON array, so context names full
// of colons (EKS: "arn:aws:eks:…") never clash. They are read back with JSON.parse only.

/** Live key of the namespaces of `context` (null: the current one); `scopeKey` is "local" or an entry's id. */
export function k8sNsKey(scopeKey: string, context: string | null): string {
  return `k8s:ns:${JSON.stringify([scopeKey, context])}`;
}

/** Live key of the pods in `namespace`. */
export function k8sPodsKey(scopeKey: string, context: string | null, namespace: string): string {
  return `k8s:pods:${JSON.stringify([scopeKey, context, namespace])}`;
}

export type K8sKey =
  | { level: "ns"; scopeKey: string; context: string | null }
  | { level: "pods"; scopeKey: string; context: string | null; namespace: string };

/** A key of `k8sNsKey` or `k8sPodsKey` read back; null for any other key. */
export function parseK8sKey(key: string): K8sKey | null {
  const read = (prefix: string): unknown[] | null => {
    if (!key.startsWith(prefix)) return null;
    try {
      const value: unknown = JSON.parse(key.slice(prefix.length));
      return Array.isArray(value) ? value : null;
    } catch {
      return null;
    }
  };
  const isContext = (v: unknown): v is string | null => v === null || typeof v === "string";
  const ns = read("k8s:ns:");
  if (ns?.length === 2 && typeof ns[0] === "string" && isContext(ns[1])) {
    return { level: "ns", scopeKey: ns[0], context: ns[1] };
  }
  const pods = read("k8s:pods:");
  if (pods?.length === 3 && typeof pods[0] === "string" && isContext(pods[1]) && typeof pods[2] === "string") {
    return { level: "pods", scopeKey: pods[0], context: pods[1], namespace: pods[2] };
  }
  return null;
}

/** What the backend resolves kubectl with: a live context runs here; an entry goes by its id. */
export function k8sScope(scopeKey: string, context: string | null): K8sScope {
  return scopeKey === "local" ? { type: "local", context } : { type: "node", id: scopeKey };
}

/** The live key under a saved entry: its pods when the namespace is fixed, else its namespaces.
 *  The context is part of the key, so an edited entry loads anew. */
export function k8sEntryKey(id: NodeId, context: string | null, namespace: string | null): string {
  return namespace ? k8sPodsKey(id, context, namespace) : k8sNsKey(id, context);
}

/** The node an entry with this parent runs through: the nearest non-group ancestor; undefined: this computer. */
export function executingNode(nodes: Node[], parent: NodeId | null): Node | undefined {
  const seen = new Set<NodeId>();
  for (let id = parent; id && !seen.has(id); ) {
    seen.add(id);
    const n = nodes.find((x) => x.id === id);
    if (!n) return undefined;
    if (n.kind.type !== "group") return n;
    id = n.parent;
  }
  return undefined;
}

/** The SSH host a Kubernetes entry with this parent runs kubectl on; null: this computer (or no SSH host). */
export function k8sSshHost(nodes: Node[], parent: NodeId | null): Node | null {
  const exec = executingNode(nodes, parent);
  return exec?.kind.type === "ssh" ? exec : null;
}

/** Whether a Kubernetes entry may go under `parent`: this computer, groups, or (through groups) an SSH host. */
export function k8sParentAllowed(nodes: Node[], parent: NodeId | null): boolean {
  const exec = executingNode(nodes, parent);
  return !exec || exec.kind.type === "ssh";
}

/** Where a tree of Kubernetes rows runs, and what "Add to hosts" there makes. */
export interface K8sPlace {
  /** "local" or the id of the saved entry. */
  scopeKey: string;
  /** null: the current context. */
  context: string | null;
  /** The SSH host's name, for tooltips; null: this computer. */
  host: string | null;
  /** Parent of a new entry: next to the entry the rows belong to. */
  parent: NodeId | null;
  sudo: boolean;
  /** Start of a new entry's name: the context, or the entry's name. */
  name: string;
}

export function k8sPlace(nodes: Node[], scopeKey: string, context: string | null): K8sPlace {
  if (scopeKey === "local") return { scopeKey, context, host: null, parent: null, sudo: false, name: context ?? "Kubernetes" };
  const entry = nodes.find((n) => n.id === scopeKey);
  const kind = entry?.kind.type === "k8s_context" ? entry.kind : null;
  return {
    scopeKey,
    context,
    host: entry ? (k8sSshHost(nodes, entry.parent)?.name ?? null) : null,
    parent: entry?.parent ?? null,
    sudo: kind?.sudo ?? false,
    name: context ?? entry?.name ?? "Kubernetes",
  };
}

/** What a running container (or a pod's only container) opens. */
export interface K8sTabInfo {
  target: K8sTarget;
  /** `<pod>` or `<pod>/<container>`. */
  title: string;
  tooltip: string;
  /** The sidebar row, which shows as open. */
  liveId: string;
}

/** A new entry from "Add to hosts". */
export interface K8sAdd {
  parent: NodeId | null;
  name: string;
  context: string | null;
  namespace: string | null;
  sudo: boolean;
}

export interface K8sRow {
  id: string;
  kind: "k8s_context" | "k8s_namespace" | "k8s_pod" | "k8s_container" | "k8s_hint";
  /** Contexts and namespaces: the live key of their children. Pods and containers: the key of their pod list. Hint: the namespace list. */
  key: string;
  text: string;
  /** Accessible name. */
  label: string;
  badge: { text: string; label: string } | null;
  meta: string | null;
  /** Grey, without actions. */
  dim: boolean;
  tab: K8sTabInfo | null;
  add: K8sAdd | null;
  /** A pod's containers, when it has more than one. */
  children: K8sRow[] | null;
}

function k8sRow(row: Pick<K8sRow, "id" | "kind" | "key" | "text" | "label"> & Partial<K8sRow>): K8sRow {
  return { badge: null, meta: null, dim: false, tab: null, add: null, children: null, ...row };
}

/** `<base>` or `<base> / <namespace>`. */
export function k8sDefaultName(base: string, namespace: string | null): string {
  return namespace ? `${base} / ${namespace}` : base;
}

/** `<context> · <namespace>`, plus ` · <host>` under SSH. */
export function k8sTooltip(place: K8sPlace, namespace: string): string {
  return [place.context ?? "current context", namespace, ...(place.host ? [place.host] : [])].join(" · ");
}

/** The contexts on this computer, under the "Kubernetes" row. */
export function k8sContextRows(contexts: K8sContextInfo[]): K8sRow[] {
  return contexts.map((c) =>
    k8sRow({
      id: `live:local:k8s:${c.name}`,
      kind: "k8s_context",
      key: k8sNsKey("local", c.name),
      text: c.name,
      label: [c.name, "Kubernetes context", ...(c.current ? ["current context"] : [])].join(", "),
      badge: c.current ? { text: "current", label: "current context" } : null,
      add: { parent: null, name: c.name, context: c.name, namespace: null, sudo: false },
    }),
  );
}

/** The namespaces of a context; without permission only the context namespace, plus a hint. */
export function k8sNamespaceRows(place: K8sPlace, data: K8sNamespaces): K8sRow[] {
  const nsKey = k8sNsKey(place.scopeKey, place.context);
  const names = data.listed ?? [data.context_namespace];
  const rows = names.map((ns) => {
    const mine = ns === data.context_namespace;
    return k8sRow({
      id: `live:${nsKey}:${ns}`,
      kind: "k8s_namespace",
      key: k8sPodsKey(place.scopeKey, place.context, ns),
      text: ns,
      label: [ns, "namespace", ...(mine ? ["context namespace"] : [])].join(", "),
      badge: mine ? { text: "context namespace", label: "context namespace" } : null,
      add: { parent: place.parent, name: k8sDefaultName(place.name, ns), context: place.context, namespace: ns, sudo: place.sudo },
    });
  });
  if (data.listed === null) {
    const text = "Namespaces hidden (no permission)";
    rows.push(k8sRow({ id: `live:${nsKey}:#hidden`, kind: "k8s_hint", key: nsKey, text, label: text }));
  }
  return rows;
}

/** The pods of a namespace. A pod with one container is a leaf; one with more has its containers as children. */
export function k8sPodRows(place: K8sPlace, namespace: string, pods: Pod[], open: Set<string>): K8sRow[] {
  const podsKey = k8sPodsKey(place.scopeKey, place.context, namespace);
  const tooltip = k8sTooltip(place, namespace);
  const scope = k8sScope(place.scopeKey, place.context);
  return pods.map((p) => {
    const id = `live:${podsKey}:${p.name}`;
    const tabFor = (container: string, title: string, liveId: string): K8sTabInfo => ({
      target: { scope, namespace, pod: p.name, container },
      title,
      tooltip,
      liveId,
    });
    const meta = `${p.status} ${p.ready[0]}/${p.ready[1]}`;
    const podLabel = (dim: boolean) =>
      [p.name, "pod", p.status, `${p.ready[0]}/${p.ready[1]} ready`, ...(!dim && open.has(id) ? ["open"] : [])].join(", ");
    if (p.containers.length <= 1) {
      const c = p.containers[0];
      const tab = c?.running ? tabFor(c.name, p.name, id) : null;
      return k8sRow({ id, kind: "k8s_pod", key: podsKey, text: p.name, label: podLabel(!tab), meta, dim: !tab, tab });
    }
    const children = p.containers.map((c) => {
      const cid = `${id}/${c.name}`;
      const label = [c.name, "container", ...(c.running ? [] : ["not running"]), ...(open.has(cid) ? ["open"] : [])].join(", ");
      return k8sRow({
        id: cid,
        kind: "k8s_container",
        key: podsKey,
        text: c.name,
        label,
        meta: c.running ? null : "not running",
        dim: !c.running,
        tab: c.running ? tabFor(c.name, `${p.name}/${c.name}`, cid) : null,
      });
    });
    const dim = !p.containers.some((c) => c.running);
    return k8sRow({ id, kind: "k8s_pod", key: podsKey, text: p.name, label: podLabel(true), meta, dim, children });
  });
}

/** The new entry "Add to hosts" opens the editor with. */
export function k8sNewEntry(add: K8sAdd): Node {
  return {
    id: newId(),
    parent: add.parent,
    name: add.name,
    tags: [],
    kind: { type: "k8s_context", context: add.context, namespace: add.namespace, sudo: add.sudo },
  };
}

export interface K8sTab {
  title: string;
  nodeId: null;
  connecting: string;
  kind: "k8s";
  view: "terminal" | "files";
  tooltip: string;
  k8s: { target: K8sTarget; liveId: string };
}

/** The tab for a container in a pod: a terminal, or its files. */
export function k8sTab(info: K8sTabInfo, view: "terminal" | "files" = "terminal"): K8sTab {
  return {
    title: view === "files" ? `${info.title} — Files` : info.title,
    nodeId: null,
    connecting: info.title,
    kind: "k8s",
    view,
    tooltip: info.tooltip,
    k8s: { target: info.target, liveId: info.liveId },
  };
}

/** The editor's contexts: loading, loaded, or failed (a plain field then, with the error under it). */
export type ContextLoad = { status: "loading" } | { status: "ok"; contexts: K8sContextInfo[] } | { status: "error"; message: string };

export function contextField(load: ContextLoad | null): { options: string[]; error: string | null; loading: boolean } {
  if (!load || load.status === "loading") return { options: [], error: null, loading: true };
  if (load.status === "error") return { options: [], error: load.message, loading: false };
  return { options: load.contexts.map((c) => c.name), error: null, loading: false };
}
