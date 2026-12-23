import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("./api", () => ({ api: { forwardStart: vi.fn(), forwardStop: vi.fn(), forwardList: vi.fn() } }));

import { api } from "./api";
import { forwardStart } from "./forwardStart.svelte";
import { forwards } from "./forwards.svelte";
import type { ForwardInfo, ForwardStatus } from "./types";

const start = vi.mocked(api.forwardStart);
const stop = vi.mocked(api.forwardStop);

function info(nodeId: string, status: ForwardStatus): ForwardInfo {
  return {
    nodeId,
    status,
    connections: 0,
    lastError: null,
    label: "L 8080 → db:5432",
    endpoints: "127.0.0.1:8080 → db:5432 via nas",
    direction: "local",
    retryInMs: null,
    error: null,
  };
}

const details = { host: "nas", port: 22, key: { algorithm: "ssh-ed25519", fingerprint: "SHA256:x", public_key: "AAAA" } };

/** A start that stays open until `finish` is called. */
function hangingStart() {
  let finish!: (e?: unknown) => void;
  start.mockImplementationOnce(
    () => new Promise((resolve, reject) => (finish = (e?: unknown) => (e ? reject(e) : resolve(info("f1", "active"))))),
  );
  return (e?: unknown) => finish(e);
}

beforeEach(() => {
  forwardStart.clear();
  forwards.clear();
  start.mockReset();
  stop.mockReset();
});

describe("forwardStart", () => {
  it("starts once while a start of the same forward runs", async () => {
    const finish = hangingStart();
    const notice = vi.fn();
    const first = forwardStart.start("f1", notice);
    expect(forwardStart.isPending("f1")).toBe(true);
    await forwardStart.start("f1", notice);
    expect(start).toHaveBeenCalledTimes(1);
    finish();
    await first;
    expect(forwardStart.isPending("f1")).toBe(false);
    expect(notice).toHaveBeenCalledWith(null);
  });

  it("stops a forward that is still starting", async () => {
    const finish = hangingStart();
    const first = forwardStart.toggle("f1", vi.fn());
    forwards.apply(info("f1", "starting"));
    await forwardStart.toggle("f1", vi.fn());
    expect(stop).toHaveBeenCalledWith("f1");
    finish({ code: "cancelled", message: "Cancelled" });
    await first;
  });

  it("does not start a second time before the first status arrives", async () => {
    const finish = hangingStart();
    const first = forwardStart.toggle("f1", vi.fn());
    await forwardStart.toggle("f1", vi.fn());
    expect(start).toHaveBeenCalledTimes(1);
    expect(stop).not.toHaveBeenCalled();
    finish();
    await first;
  });

  it("starts a stopped or failed forward and stops a running one", async () => {
    start.mockResolvedValue(info("f1", "active"));
    await forwardStart.toggle("f1", vi.fn());
    forwards.apply(info("f2", "failed"));
    await forwardStart.toggle("f2", vi.fn());
    expect(start.mock.calls).toEqual([["f1"], ["f2"]]);
    forwards.apply(info("f3", "active"));
    await forwardStart.toggle("f3", vi.fn());
    expect(stop).toHaveBeenCalledWith("f3");
  });

  it("shows a failed stop in the message line", async () => {
    stop.mockRejectedValue({ code: "io", message: "boom" });
    const notice = vi.fn();
    await forwardStart.stop("f1", notice);
    expect(notice).toHaveBeenCalledWith("boom");
  });

  it("shows nothing for a cancelled start or a locked vault, and the message for the rest", async () => {
    const notice = vi.fn();
    start.mockRejectedValueOnce({ code: "cancelled", message: "Cancelled" });
    await forwardStart.start("f1", notice);
    start.mockRejectedValueOnce({ code: "vault_locked", message: "The vault is locked" });
    await forwardStart.start("f1", notice);
    expect(notice.mock.calls).toEqual([[null], [null]]);
    start.mockRejectedValueOnce({ code: "forward_bind_failed", message: "address in use" });
    await forwardStart.start("f1", notice);
    expect(notice).toHaveBeenLastCalledWith("address in use");
    expect(forwardStart.ask).toBeNull();
  });

  it("asks about an unknown host key, and starts again after Trust", async () => {
    const notice = vi.fn();
    start.mockRejectedValueOnce({ code: "host_key_unknown", message: "Unknown host key", details });
    await forwardStart.start("f1", notice);
    expect(forwardStart.ask).toMatchObject({ id: "f1", kind: "unknown", details });
    const trust = vi.fn(async () => {});
    start.mockResolvedValueOnce(info("f1", "active"));
    await forwardStart.resolve(trust);
    expect(trust).toHaveBeenCalledWith("nas", 22, "AAAA");
    expect(forwardStart.ask).toBeNull();
    await vi.waitFor(() => expect(start).toHaveBeenCalledTimes(2));
  });

  it("keeps the question open with the error when Trust fails, and Cancel closes it", async () => {
    start.mockRejectedValueOnce({ code: "host_key_changed", message: "Changed", details });
    await forwardStart.start("f1", vi.fn());
    await forwardStart.resolve(async () => {
      throw { code: "io", message: "disk full" };
    });
    expect(forwardStart.ask?.kind).toBe("changed");
    expect(forwardStart.error).toBe("disk full");
    expect(forwardStart.busy).toBe(false);
    forwardStart.cancel();
    expect(forwardStart.ask).toBeNull();
    expect(forwardStart.error).toBeNull();
    expect(start).toHaveBeenCalledTimes(1);
  });

  it("puts a host key error without details in the message line", async () => {
    const notice = vi.fn();
    start.mockRejectedValueOnce({ code: "host_key_unknown", message: "Unknown host key" });
    await forwardStart.start("f1", notice);
    expect(forwardStart.ask).toBeNull();
    expect(notice).toHaveBeenLastCalledWith("Unknown host key");
  });
});
