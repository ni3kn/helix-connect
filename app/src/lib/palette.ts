// The command palette's model: the rows (actions, and the hosts the tree can open),
// filtered and ranked for a query. Pure; App.svelte passes the nodes, the live lists
// and the commands in.

import { availableCommands, type Command, type CommandContext } from "./commands";
import { fuzzyMatch, matchHost, rank } from "./fuzzy";
import type { LiveState } from "./live.svelte";
import {
  buildTree,
  containerTitle,
  k8sContextRows,
  k8sEntryKey,
  k8sNamespaceRows,
  k8sPlace,
  k8sPodRows,
  parseK8sKey,
  type K8sRow,
  type K8sTabInfo,
  type TreeItem,
} from "./tree";
import type { Node, NodeKind, HostRef } from "./types";

/** What a host row opens, as a double-click in the tree does. */
export type HostTarget =
  | { type: "node"; node: Node }
  /** A running Docker container; `title` is the tab title. */
  | { type: "container"; host: HostRef; name: string; title: string }
  | { type: "distro"; distro: string }
  | { type: "k8s"; tab: K8sTabInfo };

/** An item the tree can open (it has a session on double-click). */
export interface PaletteHost {
  /** The tree row's id. */
  id: string;
  name: string;
  /** The names of the rows above it, "Prod / Web"; "" at the top. */
  path: string;
  /** SSH, RDP, WSL, Container, Pod, … */
  kind: string;
  target: HostTarget;
  /** The tree's menu has "Open files" for it. */
  files: boolean;
}

/**
 * Vault kinds with a row; the others (groups, Docker hosts, Docker container entries, which cannot be
 * opened yet, Kubernetes entries, port forwards) only show in paths. Live Docker containers do have rows.
 */
const NODE_KINDS: Partial<Record<NodeKind["type"], string>> = {
  ssh: "SSH",
  rdp: "RDP",
  local_shell: "Local shell",
  wsl: "WSL",
};

/**
 * The openable items in tree order: This computer's loaded lists first (containers,
 * distributions, pods), then the vault with the loaded lists under its Docker and
 * Kubernetes entries. Only lists that are loaded already count; nothing is discovered here.
 */
export function paletteHosts(nodes: Node[], live: (key: string) => LiveState): PaletteHost[] {
  const out: PaletteHost[] = [];
  const join = (path: string[]) => path.join(" / ");
  const loaded = (key: string) => {
    const st = live(key);
    return st.status === "ok" ? st : null;
  };

  const containers = (key: string, path: string[]) => {
    for (const c of loaded(key)?.containers ?? []) {
      if (c.state !== "running") continue;
      out.push({
        id: `live:${key}:${c.name}`,
        name: c.name,
        path: join(path),
        kind: "Container",
        files: true,
        target: {
          type: "container",
          host: key === "local:docker" ? { type: "local" } : { type: "node", id: key },
          name: c.name,
          title: containerTitle(nodes, key, c.name),
        },
      });
    }
  };

  // Pods with one running container, and the running containers of the others.
  const k8sRows = (rows: K8sRow[], path: string[]) => {
    for (const r of rows) {
      if (r.tab) {
        out.push({
          id: r.id,
          name: r.text,
          path: join(path),
          kind: r.kind === "k8s_pod" ? "Pod" : "Container",
          files: true,
          target: { type: "k8s", tab: r.tab },
        });
      }
      if (r.children) k8sRows(r.children, [...path, r.text]);
    }
  };

  // A Kubernetes list: namespaces (and the pods under each) or pods.
  const k8sList = (key: string, path: string[]) => {
    const k = parseK8sKey(key);
    const st = loaded(key);
    if (!k || !st) return;
    const place = k8sPlace(nodes, k.scopeKey, k.context);
    if (k.level === "pods") {
      k8sRows(k8sPodRows(place, k.namespace, st.pods ?? [], new Set()), path);
      return;
    }
    if (!st.namespaces) return;
    for (const ns of k8sNamespaceRows(place, st.namespaces)) {
      if (ns.kind === "k8s_namespace") k8sList(ns.key, [...path, ns.text]);
    }
  };

  const local = loaded("local");
  const here = "This computer";
  if (local?.docker) containers("local:docker", [here, "Docker"]);
  if (local?.wsl) {
    for (const d of loaded("local:wsl")?.distros ?? []) {
      out.push({
        id: `live:local:wsl:${d.name}`,
        name: d.name,
        path: join([here, "WSL"]),
        kind: "WSL",
        files: true,
        target: { type: "distro", distro: d.name },
      });
    }
  }
  if (local?.k8s) {
    for (const c of k8sContextRows(loaded("local:k8s")?.contexts ?? [])) k8sList(c.key, [here, "Kubernetes", c.text]);
  }

  const walk = (items: TreeItem[], path: string[]) => {
    for (const { node, children } of items) {
      const kind = NODE_KINDS[node.kind.type];
      if (kind) {
        out.push({
          id: node.id,
          name: node.name,
          path: join(path),
          kind,
          files: node.kind.type === "ssh" || node.kind.type === "wsl",
          target: { type: "node", node },
        });
      }
      const inner = [...path, node.name];
      walk(children, inner);
      if (node.kind.type === "docker_host") containers(node.id, inner);
      if (node.kind.type === "k8s_context") k8sList(k8sEntryKey(node.id, node.kind.context, node.kind.namespace), inner);
    }
  };
  walk(buildTree(nodes), []);
  return out;
}

export type PaletteRun = { type: "command"; command: Command } | { type: "host"; target: HostTarget; files: boolean };

export interface PaletteItem {
  /** Unique within one result. */
  key: string;
  group: "actions" | "hosts";
  label: string;
  /** Hosts: the group path. */
  path: string;
  /** Hosts: SSH, RDP, … */
  kind: string;
  /** Actions: the shortcut, as in SHORTCUTS. */
  keys?: string;
  /** False for an "Open files" row. */
  primary: boolean;
  run: PaletteRun;
  score: number;
  /** Position before ranking. */
  index: number;
  /** Matched character indices, for <mark>. */
  labelMarks: number[];
  pathMarks: number[];
}

export const PALETTE_LIMIT = 50;

/** "all": actions and hosts. "split" (Split with…): only the hosts a pane can open. "hosts"
 *  (Quick Connect): the hosts of "all", without actions. */
export type PaletteMode = "all" | "split" | "hosts";

/** A host with a terminal: everything but a remote desktop. */
export function hasTerminal(h: PaletteHost): boolean {
  return h.target.type !== "node" || h.target.node.kind.type !== "rdp";
}
export const FILES_SUFFIX = " — Open files";

type Row = Omit<PaletteItem, "score" | "index" | "labelMarks" | "pathMarks">;

/**
 * The palette's rows for a query. Empty: every action, then the hosts in tree order.
 * A leading ">" searches the actions only. Otherwise the matches, ranked (see `rank`).
 * At most `limit` rows. In "split" mode only the hosts with a terminal, without Open files
 * rows, and ">" means nothing. In "hosts" mode every host row, and ">" means nothing either.
 */
export function searchPalette(opts: {
  query: string;
  commands: readonly Command[];
  ctx: CommandContext;
  hosts: readonly PaletteHost[];
  limit?: number;
  mode?: PaletteMode;
}): PaletteItem[] {
  const limit = opts.limit ?? PALETTE_LIMIT;
  const split = opts.mode === "split";
  const hostsOnly = split || opts.mode === "hosts";
  let query = opts.query.trim();
  const actionsOnly = !hostsOnly && query.startsWith(">");
  if (actionsOnly) query = query.slice(1);
  const commands = hostsOnly ? [] : availableCommands(opts.commands, opts.ctx);
  const rows: Row[] = commands.map((c) => ({
    key: `cmd:${c.id}`,
    group: "actions",
    label: c.label,
    path: "",
    kind: "",
    keys: c.keys,
    primary: true,
    run: { type: "command", command: c },
  }));
  if (!actionsOnly) {
    for (const h of opts.hosts) {
      if (split && !hasTerminal(h)) continue;
      const base = { group: "hosts", path: h.path, kind: h.kind } as const;
      rows.push({ ...base, key: `host:${h.id}`, label: h.name, primary: true, run: { type: "host", target: h.target, files: false } });
      if (h.files && !split) {
        rows.push({
          ...base,
          key: `files:${h.id}`,
          label: h.name + FILES_SUFFIX,
          primary: false,
          run: { type: "host", target: h.target, files: true },
        });
      }
    }
  }
  if (!query.replace(/\s/g, "")) {
    return rows.slice(0, limit).map((r, index) => ({ ...r, index, score: 0, labelMarks: [], pathMarks: [] }));
  }
  const matched: PaletteItem[] = [];
  rows.forEach((r, index) => {
    if (r.group === "actions") {
      const m = fuzzyMatch(query, r.label);
      if (m) matched.push({ ...r, index, score: m.score, labelMarks: m.positions, pathMarks: [] });
    } else {
      const m = matchHost(query, r.label, r.path);
      if (m) matched.push({ ...r, index, score: m.score, labelMarks: m.name, pathMarks: m.path });
    }
  });
  return rank(matched).slice(0, limit);
}

export interface PaletteGroup {
  group: "actions" | "hosts";
  label: "Actions" | "Hosts";
  items: PaletteItem[];
}

/** Actions and Hosts, each in result order; the group with the best row comes first. */
export function paletteGroups(items: readonly PaletteItem[]): PaletteGroup[] {
  const order: PaletteGroup["group"][] = [];
  for (const i of items) if (!order.includes(i.group)) order.push(i.group);
  return order.map((group) => ({
    group,
    label: group === "actions" ? "Actions" : "Hosts",
    items: items.filter((i) => i.group === group),
  }));
}

/** A text cut into runs of matched (`mark`) and plain characters, for <mark>. */
export function markParts(text: string, marks: readonly number[]): { text: string; mark: boolean }[] {
  const set = new Set(marks);
  const parts: { text: string; mark: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const mark = set.has(i);
    const last = parts.at(-1);
    if (last && last.mark === mark) last.text += text[i];
    else parts.push({ text: text[i], mark });
  }
  return parts;
}
