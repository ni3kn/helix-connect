import { describe, expect, it } from "vitest";
import { forwardButtons, forwardGroups, neighbourAfterRemoval, orphanButton } from "./forwardsView";
import type { ForwardInfo, ForwardStatus, Node, NodeKind } from "./types";

const node = (id: string, parent: string | null, name: string, kind: NodeKind): Node => ({ id, parent, name, tags: [], kind });
const ssh = (id: string, parent: string | null, name: string) =>
  node(id, parent, name, { type: "ssh", host: `${name}.lan`, port: 22, user: "root", auth: { method: "agent" } });
const group = (id: string, parent: string | null, name: string) => node(id, parent, name, { type: "group" });
const fwd = (id: string, parent: string, name: string) =>
  node(id, parent, name, {
    type: "port_forward",
    direction: "local",
    bind_address: "127.0.0.1",
    bind_port: 8080,
    target_host: "db",
    target_port: 5432,
  });

function info(nodeId: string, status: ForwardStatus): ForwardInfo {
  return {
    nodeId,
    status,
    connections: 0,
    lastError: null,
    label: nodeId,
    endpoints: "",
    direction: "local",
    retryInMs: null,
    error: null,
  };
}

describe("forwardGroups", () => {
  // Tree order: groups first, then by name.
  const nodes = [
    ssh("nas", null, "nas"),
    fwd("f-web", "nas", "web"),
    fwd("f-db", "nas", "db"),
    group("prod", null, "Prod"),
    ssh("bastion", "prod", "bastion"),
    group("tunnels", "bastion", "Tunnels"),
    fwd("f-pg", "tunnels", "pg"),
    ssh("idle", null, "idle"),
  ];

  it("lists every forward in tree order under its nearest SSH host, through groups", () => {
    const { hosts, orphans } = forwardGroups(nodes, []);
    expect(hosts.map((h) => [h.id, h.name, h.rows.map((r) => r.node.id)])).toEqual([
      ["bastion", "bastion", ["f-pg"]],
      ["nas", "nas", ["f-db", "f-web"]],
    ]);
    expect(orphans).toEqual([]);
  });

  it("pairs each forward with its status, and puts forwards without an entry under the orphans", () => {
    const running = info("f-db", "active");
    const gone = info("gone", "failed");
    const { hosts, orphans } = forwardGroups(nodes, [running, gone]);
    expect(hosts[1].rows.map((r) => r.info)).toEqual([running, undefined]);
    expect(orphans).toEqual([gone]);
  });

  it("names a host it cannot find ?", () => {
    const { hosts } = forwardGroups([fwd("f", "missing", "x")], []);
    expect(hosts).toEqual([{ id: null, name: "?", rows: [expect.objectContaining({ node: expect.objectContaining({ id: "f" }) })] }]);
  });

  it("is empty without forwards", () => {
    expect(forwardGroups([ssh("nas", null, "nas")], [])).toEqual({ hosts: [], orphans: [] });
  });
});

describe("forwardButtons", () => {
  const labels = (i: ForwardInfo | undefined, pending = false) => forwardButtons(i, pending).map((b) => [b.label, b.action]);

  it("offers Start on a stopped forward", () => {
    expect(labels(undefined)).toEqual([["Start", "start"]]);
  });

  it("shows Starting… (no action) while the start has no status yet", () => {
    expect(labels(undefined, true)).toEqual([["Starting…", null]]);
    // A Retry on its way.
    expect(labels(info("a", "failed"), true)).toEqual([["Starting…", null]]);
  });

  it("offers Cancel next to Starting… once it is starting", () => {
    expect(labels(info("a", "starting"))).toEqual([
      ["Starting…", null],
      ["Cancel", "stop"],
    ]);
    expect(labels(info("a", "starting"), true)).toEqual([
      ["Starting…", null],
      ["Cancel", "stop"],
    ]);
  });

  it("offers Stop on a running, reconnecting or waiting forward", () => {
    for (const s of ["active", "reconnecting", "waiting_for_unlock"] as const) {
      expect(labels(info("a", s)), s).toEqual([["Stop", "stop"]]);
      expect(labels(info("a", s), true), s).toEqual([["Stop", "stop"]]);
    }
  });

  it("offers Retry and Dismiss on a failed forward", () => {
    expect(labels(info("a", "failed"))).toEqual([
      ["Retry", "start"],
      ["Dismiss", "dismiss"],
    ]);
  });
});

describe("orphanButton", () => {
  it("stops what runs and dismisses what failed", () => {
    expect(orphanButton(info("a", "failed"))).toEqual({ label: "Dismiss", action: "dismiss" });
    for (const s of ["starting", "active", "reconnecting", "waiting_for_unlock"] as const) {
      expect(orphanButton(info("a", s)), s).toEqual({ label: "Stop", action: "stop" });
    }
  });
});

describe("neighbourAfterRemoval", () => {
  it("is the next row, else the previous, else none", () => {
    expect(neighbourAfterRemoval(["a", "b", "c"], "b")).toBe("c");
    expect(neighbourAfterRemoval(["a", "b", "c"], "c")).toBe("b");
    expect(neighbourAfterRemoval(["a"], "a")).toBeNull();
    expect(neighbourAfterRemoval(["a"], "x")).toBeNull();
  });
});
