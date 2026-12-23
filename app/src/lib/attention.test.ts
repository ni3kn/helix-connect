import { describe, expect, it } from "vitest";
import { forwardsAttention, railLabel, syncAttention } from "./attention";
import type { ForwardInfo, ForwardStatus, SyncState, SyncStatus } from "./types";

function info(nodeId: string, status: ForwardStatus): ForwardInfo {
  return { nodeId, status, connections: 0, lastError: null, label: nodeId, endpoints: "", direction: "local", retryInMs: null, error: null };
}

function st(state: SyncState, conflicts = 0, enabled = state !== "off"): SyncStatus {
  return { enabled, url: null, state, last_ok_at: null, last_error: null, last_report: null, conflicts };
}

describe("forwardsAttention", () => {
  it("counts the failed forwards; none failed is no dot", () => {
    expect(forwardsAttention([])).toBeNull();
    expect(forwardsAttention([info("a", "active"), info("b", "reconnecting"), info("c", "starting")])).toBeNull();
    expect(forwardsAttention([info("a", "failed"), info("b", "active")])).toBe("1 failed");
    expect(forwardsAttention([info("a", "failed"), info("b", "failed")])).toBe("2 failed");
  });
});

describe("syncAttention", () => {
  it("marks a failed sync and conflicts, not offline", () => {
    expect(syncAttention(null)).toBeNull();
    for (const s of ["off", "idle", "ok", "syncing", "paused", "offline"] as const) expect(syncAttention(st(s)), s).toBeNull();
    expect(syncAttention(st("failed"))).toBe("failed");
    expect(syncAttention(st("offline", 1))).toBe("1 conflict");
    expect(syncAttention(st("failed", 2))).toBe("failed, 2 conflicts");
  });

  it("gives no dot while sync is off", () => {
    expect(syncAttention(st("failed", 2, false))).toBeNull();
  });
});

describe("railLabel", () => {
  it("adds the reason to the name, so the colour is not the only sign", () => {
    expect(railLabel("Port Forwards", "1 failed")).toBe("Port Forwards, 1 failed");
    expect(railLabel("Sync", null)).toBe("Sync");
  });
});
