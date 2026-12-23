import { beforeEach, describe, expect, it, vi } from "vitest";

const handlers: ((e: { payload: unknown }) => void)[] = [];
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_event: string, handler: (e: { payload: unknown }) => void) => {
    handlers.push(handler);
    return () => handlers.splice(handlers.indexOf(handler), 1);
  }),
}));
vi.mock("./api", () => ({ api: { forwardList: vi.fn() } }));

import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import {
  FORWARD_EVENT,
  badge,
  bindWarning,
  defaultBind,
  directionName,
  endpoint,
  endpointsText,
  forwardLabel,
  forwards,
  isLoopbackBind,
  rowLabel,
  runningCount,
  shownName,
  startFailure,
  statusText,
  statusTone,
  summary,
  toggleAction,
} from "./forwards.svelte";
import type { ForwardConfig, ForwardInfo, ForwardStatus } from "./types";

const forwardList = vi.mocked(api.forwardList);

function cfg(
  direction: ForwardConfig["direction"],
  bind_address: string,
  bind_port: number,
  target: [string, number] | null = null,
): ForwardConfig {
  return { direction, bind_address, bind_port, target_host: target?.[0] ?? null, target_port: target?.[1] ?? null };
}

function info(nodeId: string, status: ForwardStatus, extra: Partial<ForwardInfo> = {}): ForwardInfo {
  return {
    nodeId,
    status,
    connections: 0,
    lastError: null,
    label: `L 8080 → db:5432 (${nodeId})`,
    endpoints: "127.0.0.1:8080 → db:5432 via nas",
    direction: "local",
    retryInMs: null,
    error: null,
    ...extra,
  };
}

beforeEach(() => {
  forwards.clear();
  forwardList.mockReset();
  handlers.length = 0;
});

describe("forwardLabel", () => {
  it("names the forward like helix_core::forward_label", () => {
    expect(forwardLabel(cfg("local", "127.0.0.1", 8080, ["db", 5432]))).toBe("L 8080 → db:5432");
    expect(forwardLabel(cfg("remote", "localhost", 9000, ["localhost", 3000]))).toBe("R 9000 ← localhost:3000");
    expect(forwardLabel(cfg("dynamic", "127.0.0.1", 1080))).toBe("D SOCKS 1080");
  });

  it("brackets IPv6 targets and shows a missing target as ?", () => {
    expect(forwardLabel(cfg("local", "127.0.0.1", 8080, ["fe80::1", 22]))).toBe("L 8080 → [fe80::1]:22");
    expect(forwardLabel(cfg("remote", "*", 9000, ["::1", 3000]))).toBe("R 9000 ← [::1]:3000");
    expect(forwardLabel(cfg("dynamic", "::1", 1080))).toBe("D SOCKS 1080");
    expect(forwardLabel(cfg("local", "127.0.0.1", 8080))).toBe("L 8080 → ?");
  });

  it("tidies what the editor holds the way the save does", () => {
    expect(forwardLabel(cfg("local", "127.0.0.1", 8080, [" [fe80::1] ", 22]))).toBe("L 8080 → [fe80::1]:22");
    expect(forwardLabel(cfg("local", "127.0.0.1", 8080, ["  ", 22]))).toBe("L 8080 → ?");
    expect(forwardLabel(cfg("local", "127.0.0.1", Number.NaN, ["db", 0]))).toBe("L ? → ?");
  });

  it("endpoint brackets only IPv6", () => {
    expect(endpoint("db", 5432)).toBe("db:5432");
    expect(endpoint("10.0.0.5", 22)).toBe("10.0.0.5:22");
    expect(endpoint("fe80::1", 22)).toBe("[fe80::1]:22");
  });
});

describe("endpointsText", () => {
  it("reads per direction like the overview", () => {
    expect(endpointsText(cfg("local", "127.0.0.1", 8080, ["db", 5432]), "nas")).toBe("127.0.0.1:8080 → db:5432 via nas");
    expect(endpointsText(cfg("remote", "localhost", 9000, ["localhost", 3000]), "nas")).toBe("nas:9000 ← localhost:3000");
    expect(endpointsText(cfg("dynamic", "127.0.0.1", 1080), "nas")).toBe("SOCKS 127.0.0.1:1080 via nas");
    expect(endpointsText(cfg("local", "::1", 2222, ["fe80::1", 22]), "jump")).toBe("[::1]:2222 → [fe80::1]:22 via jump");
  });
});

describe("statusText", () => {
  it("follows the table of the tree", () => {
    expect(statusText(undefined)).toBe("Stopped");
    expect(statusText(info("a", "stopped"))).toBe("Stopped");
    expect(statusText(info("a", "starting"))).toBe("Starting…");
    expect(statusText(info("a", "active"))).toBe("Active");
    expect(statusText(info("a", "reconnecting", { retryInMs: 4000 }))).toBe("Reconnecting in 4 s");
    expect(statusText(info("a", "reconnecting", { retryInMs: 200 }))).toBe("Reconnecting in 1 s");
    expect(statusText(info("a", "waiting_for_unlock"))).toBe("Waiting for unlock");
    expect(
      statusText(info("a", "failed", { error: { code: "forward_bind_failed", message: "Can't listen on 127.0.0.1:8080: address in use" } })),
    ).toBe("Failed: Can't listen on 127.0.0.1:8080: address in use");
  });

  it("gives each status a dot colour", () => {
    expect(statusTone(undefined)).toBe("idle");
    expect(statusTone("starting")).toBe("starting");
    expect(statusTone("active")).toBe("ok");
    expect(statusTone("reconnecting")).toBe("warn");
    expect(statusTone("waiting_for_unlock")).toBe("warn");
    expect(statusTone("failed")).toBe("error");
  });
});

describe("rows", () => {
  it("badges and names the direction", () => {
    expect([badge("local"), badge("remote"), badge("dynamic")]).toEqual(["L", "R", "D"]);
    expect([directionName("local"), directionName("remote"), directionName("dynamic")]).toEqual([
      "Local forward",
      "Remote forward",
      "SOCKS proxy",
    ]);
    expect(shownName("L 8080 → db:5432", "local")).toBe("8080 → db:5432");
    expect(shownName("D SOCKS 1080", "dynamic")).toBe("SOCKS 1080");
    expect(shownName("postgres", "local")).toBe("postgres");
    expect(shownName("L 8080 → db:5432", "remote")).toBe("L 8080 → db:5432");
  });

  it("reads status and connections in the aria-label", () => {
    expect(rowLabel("L 8080 → db:5432", "local", info("a", "active", { connections: 2 }))).toBe(
      "Local forward 8080 → db:5432, active, 2 connections",
    );
    expect(rowLabel("L 8080 → db:5432", "local", info("a", "active", { connections: 1 }))).toBe(
      "Local forward 8080 → db:5432, active, 1 connection",
    );
    expect(rowLabel("socks", "dynamic", undefined)).toBe("SOCKS proxy socks, stopped");
    expect(rowLabel("R 9000 ← localhost:3000", "remote", info("a", "reconnecting", { retryInMs: 4000 }))).toBe(
      "Remote forward 9000 ← localhost:3000, reconnecting in 4 s",
    );
  });
});

describe("summary and runningCount", () => {
  it("counts forwards and failures for the status bar", () => {
    expect(summary([])).toBeNull();
    expect(summary([info("a", "active")])).toBe("⇄ 1 forward");
    expect(summary([info("a", "active"), info("b", "starting")])).toBe("⇄ 2 forwards");
    expect(summary([info("a", "active"), info("b", "failed")])).toBe("⇄ 2 forwards (1 failed)");
  });

  it("counts what stops when Helix quits", () => {
    const all: ForwardStatus[] = ["starting", "active", "reconnecting", "waiting_for_unlock", "failed"];
    expect(runningCount(all.map((s, i) => info(String(i), s)))).toBe(4);
    expect(runningCount([])).toBe(0);
  });
});

describe("forwards store", () => {
  it("loads the registry and follows forward-status, stopped removes", async () => {
    forwardList.mockResolvedValue([info("a", "active"), info("b", "failed")]);
    const off = await forwards.follow();
    expect(listen).toHaveBeenCalledWith(FORWARD_EVENT, expect.any(Function));
    expect(forwards.list().map((f) => f.nodeId)).toEqual(["a", "b"]);
    handlers[0]({ payload: info("c", "starting") });
    expect(forwards.get("c")?.status).toBe("starting");
    handlers[0]({ payload: info("a", "active", { connections: 3 }) });
    expect(forwards.get("a")?.connections).toBe(3);
    handlers[0]({ payload: info("b", "stopped") });
    expect(forwards.get("b")).toBeUndefined();
    off();
    expect(handlers).toHaveLength(0);
  });

  it("a reload replaces what it had with the list", async () => {
    forwardList.mockResolvedValue([info("a", "active")]);
    await forwards.load();
    forwardList.mockResolvedValue([info("b", "reconnecting", { retryInMs: 2000 })]);
    await forwards.load();
    expect(forwards.list().map((f) => [f.nodeId, f.status])).toEqual([["b", "reconnecting"]]);
  });

  it("an event during the load wins over the older list", async () => {
    let answer!: (list: ForwardInfo[]) => void;
    forwardList.mockReturnValue(new Promise((r) => (answer = r)));
    const loading = forwards.load();
    forwards.apply(info("a", "stopped"));
    forwards.apply(info("b", "active", { connections: 1 }));
    answer([info("a", "active"), info("b", "starting")]);
    await loading;
    expect(forwards.get("a")).toBeUndefined();
    expect(forwards.get("b")).toMatchObject({ status: "active", connections: 1 });
  });

  it("lists by name", async () => {
    forwardList.mockResolvedValue([info("x", "active", { label: "web" }), info("y", "active", { label: "db" })]);
    await forwards.load();
    expect(forwards.list().map((f) => f.label)).toEqual(["db", "web"]);
  });
});

describe("editor helpers", () => {
  it("defaults the bind address per direction", () => {
    expect(defaultBind("local")).toBe("127.0.0.1");
    expect(defaultBind("dynamic")).toBe("127.0.0.1");
    expect(defaultBind("remote")).toBe("localhost");
  });

  it("warns when other computers can reach the forward", () => {
    for (const loopback of ["", " ", "127.0.0.1", "127.0.0.2", "localhost", "LocalHost", "::1", "[::1]"]) {
      expect(isLoopbackBind(loopback), loopback).toBe(true);
      expect(bindWarning("local", loopback), loopback).toBeNull();
    }
    expect(bindWarning("local", "0.0.0.0")).toBe("Other computers on the network can use this forward.");
    expect(bindWarning("dynamic", "192.168.1.5")).toBe("Other computers on the network can use this forward.");
    expect(bindWarning("remote", "*")).toBe(
      "Other computers on the network can use this forward. The server needs GatewayPorts for this.",
    );
    expect(bindWarning("remote", "::")).not.toBeNull();
  });
});

describe("start and stop from the tree", () => {
  it("stops what runs and starts the rest", () => {
    expect(toggleAction(undefined)).toBe("start");
    expect(toggleAction(info("a", "failed"))).toBe("start");
    for (const s of ["starting", "active", "reconnecting", "waiting_for_unlock"] as const) {
      expect(toggleAction(info("a", s)), s).toBe("stop");
    }
  });

  it("sorts a failed start: silent, host key prompt or message line", () => {
    expect(startFailure({ code: "cancelled", message: "Cancelled" })).toEqual({ show: "nothing" });
    expect(startFailure({ code: "vault_locked", message: "The vault is locked" })).toEqual({ show: "nothing" });
    const unknown = { code: "host_key_unknown", message: "Unknown host key", details: {} };
    expect(startFailure(unknown)).toEqual({ show: "host_key", error: unknown });
    expect(startFailure({ code: "forward_bind_failed", message: "Can't listen on 127.0.0.1:8080: address in use" })).toEqual({
      show: "notice",
      text: "Can't listen on 127.0.0.1:8080: address in use",
    });
    expect(startFailure(new Error("boom"))).toEqual({ show: "notice", text: "boom" });
  });
});
