// The Port Forwards view: the forwards of the vault per SSH host, their buttons, and the ones
// that run without an entry.
import { buildTree, executingNode, type TreeItem } from "./tree";
import type { ForwardConfig, ForwardInfo, Node, NodeId } from "./types";

export type ForwardNode = Node & { kind: { type: "port_forward" } & ForwardConfig };

export interface ForwardRow {
  node: ForwardNode;
  /** No info: stopped. */
  info: ForwardInfo | undefined;
}

export interface ForwardHost {
  /** The SSH host; null when the forward's parent leads to none. */
  id: NodeId | null;
  name: string;
  rows: ForwardRow[];
}

/** The vault's forwards in tree order, under their nearest SSH host (also through a group);
 *  `orphans`: forwards that run or failed while their entry is not in the vault. */
export function forwardGroups(nodes: Node[], infos: readonly ForwardInfo[]): { hosts: ForwardHost[]; orphans: ForwardInfo[] } {
  const byId = new Map(infos.map((i) => [i.nodeId, i]));
  const hosts = new Map<NodeId | null, ForwardHost>();
  const seen = new Set<NodeId>();
  const walk = (items: TreeItem[]) => {
    for (const { node, children } of items) {
      if (node.kind.type === "port_forward") {
        const host = executingNode(nodes, node.parent);
        const key = host?.id ?? null;
        let entry = hosts.get(key);
        if (!entry) hosts.set(key, (entry = { id: key, name: host?.name ?? "?", rows: [] }));
        entry.rows.push({ node: node as ForwardNode, info: byId.get(node.id) });
        seen.add(node.id);
      }
      walk(children);
    }
  };
  walk(buildTree(nodes));
  return { hosts: [...hosts.values()], orphans: infos.filter((i) => !seen.has(i.nodeId)) };
}

export interface ForwardButton {
  label: "Start" | "Starting…" | "Stop" | "Retry" | "Cancel" | "Dismiss";
  /** Null: shown but does nothing (aria-disabled). */
  action: "start" | "stop" | "dismiss" | null;
}

/** A row's buttons; `pending`: a start of it is on its way. */
export function forwardButtons(info: ForwardInfo | undefined, pending: boolean): ForwardButton[] {
  switch (info?.status) {
    case "starting":
      return [
        { label: "Starting…", action: null },
        { label: "Cancel", action: "stop" },
      ];
    case "active":
    case "reconnecting":
    case "waiting_for_unlock":
      return [{ label: "Stop", action: "stop" }];
  }
  if (pending) return [{ label: "Starting…", action: null }];
  if (info?.status === "failed") {
    return [
      { label: "Retry", action: "start" },
      { label: "Dismiss", action: "dismiss" },
    ];
  }
  return [{ label: "Start", action: "start" }];
}

/** The one button of a forward under "Not in the vault". */
export function orphanButton(info: ForwardInfo): ForwardButton {
  return info.status === "failed" ? { label: "Dismiss", action: "dismiss" } : { label: "Stop", action: "stop" };
}

/** Where the focus goes when row `id` leaves: the next row, else the previous one, else null. */
export function neighbourAfterRemoval(ids: readonly string[], id: string): string | null {
  const i = ids.indexOf(id);
  if (i === -1) return null;
  return ids[i + 1] ?? ids[i - 1] ?? null;
}
