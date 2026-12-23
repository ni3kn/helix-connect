import { describe, expect, it } from "vitest";
import {
  CursorCache,
  WheelAccumulator,
  clampSize,
  cssScale,
  cursorHash,
  phaseAfterError,
  scaleFor,
  serverSize,
  statusText,
  toServer,
  type CursorBitmap,
} from "./rdp";

describe("sizes", () => {
  it("clamps, makes the width even and ignores a hidden tab", () => {
    expect(clampSize(1921, 1080)).toEqual({ width: 1920, height: 1080 });
    expect(clampSize(50, 50)).toEqual({ width: 200, height: 200 });
    expect(clampSize(9000, 9000)).toEqual({ width: 8192, height: 8192 });
    expect(clampSize(0, 0)).toBeNull();
    expect(clampSize(800, 0)).toBeNull();
  });

  it("snaps the scale to 100…200 with ties to the smaller", () => {
    expect(scaleFor(1)).toBe(100);
    expect(scaleFor(1.25)).toBe(125);
    expect(scaleFor(1.1)).toBe(100);
    expect(scaleFor(1.125)).toBe(100);
    expect(scaleFor(3)).toBe(200);
  });

  it("asks for the box in device pixels", () => {
    expect(serverSize(800, 600, 1.5)).toEqual({ size: { width: 1200, height: 900 }, scale: 150 });
    expect(serverSize(0, 0, 1)).toBeNull();
  });

  it("shows the desktop 1:1 on device pixels, or smaller to fit", () => {
    expect(cssScale({ width: 800, height: 600 }, { width: 1200, height: 900 }, 1.5)).toBeCloseTo(1 / 1.5);
    // The tab shrank: the old picture scales down (contain) until the new size arrives.
    expect(cssScale({ width: 600, height: 600 }, { width: 1200, height: 900 }, 1)).toBe(0.5);
    // A small fixed desktop is not blown up.
    expect(cssScale({ width: 2000, height: 2000 }, { width: 1024, height: 768 }, 1)).toBe(1);
  });
});

describe("toServer", () => {
  const rect = { left: 100, top: 50, width: 512, height: 384 };
  const desktop = { width: 1024, height: 768 };

  it("scales from the canvas to the desktop", () => {
    expect(toServer(100, 50, rect, desktop)).toEqual({ x: 0, y: 0 });
    expect(toServer(356, 242, rect, desktop)).toEqual({ x: 512, y: 384 });
  });

  it("keeps a captured pointer on the desktop", () => {
    expect(toServer(0, 0, rect, desktop)).toEqual({ x: 0, y: 0 });
    expect(toServer(5000, 5000, rect, desktop)).toEqual({ x: 1023, y: 767 });
  });
});

describe("WheelAccumulator", () => {
  it("turns a notch down into -120 and a notch right into +120", () => {
    const wheel = new WheelAccumulator();
    expect(wheel.push({ deltaX: 0, deltaY: 100, deltaMode: 0 })).toEqual([{ type: "wheel", vertical: true, delta: -120 }]);
    expect(wheel.push({ deltaX: 100, deltaY: 0, deltaMode: 0 })).toEqual([{ type: "wheel", vertical: false, delta: 120 }]);
    expect(wheel.push({ deltaX: 0, deltaY: -3, deltaMode: 1 })).toEqual([{ type: "wheel", vertical: true, delta: 120 }]);
  });

  it("adds up small touchpad deltas", () => {
    const wheel = new WheelAccumulator();
    expect(wheel.push({ deltaX: 0, deltaY: 40, deltaMode: 0 })).toEqual([]);
    expect(wheel.push({ deltaX: 0, deltaY: 40, deltaMode: 0 })).toEqual([]);
    expect(wheel.push({ deltaX: 0, deltaY: 40, deltaMode: 0 })).toEqual([{ type: "wheel", vertical: true, delta: -120 }]);
  });

  it("splits a big delta into notches", () => {
    const wheel = new WheelAccumulator();
    expect(wheel.push({ deltaX: 0, deltaY: 300, deltaMode: 0 })).toHaveLength(3);
  });
});

describe("CursorCache", () => {
  const cursor = (fill: number, size = 2): CursorBitmap => ({
    width: size,
    height: size,
    hotX: 1,
    hotY: 0,
    data: new Uint8ClampedArray(size * size * 4).fill(fill),
  });

  it("encodes a cursor once and gives the CSS with its hotspot", () => {
    let made = 0;
    const cache = new CursorCache(() => `data:${++made}`);
    expect(cache.css(cursor(1))).toBe("url(data:1) 1 0, default");
    expect(cache.css(cursor(1))).toBe("url(data:1) 1 0, default");
    expect(made).toBe(1);
  });

  it("keeps only the last cursors", () => {
    let made = 0;
    const cache = new CursorCache(() => `data:${++made}`, 2);
    cache.css(cursor(1));
    cache.css(cursor(2));
    cache.css(cursor(3));
    expect(cache.size).toBe(2);
    cache.css(cursor(1));
    expect(made).toBe(4);
  });

  it("falls back to the default cursor for a huge one", () => {
    const cache = new CursorCache(() => "data:x");
    expect(cache.css(cursor(1, 129))).toBe("default");
  });

  it("hashes the hotspot too", () => {
    expect(cursorHash(cursor(1))).not.toBe(cursorHash({ ...cursor(1), hotX: 0 }));
  });
});

describe("phaseAfterError", () => {
  const cert = {
    key: "win11:3389",
    sha256: "AB",
    sha1: "CD",
    subject: "win11",
    issuer: "win11",
    self_signed: true,
    not_before: 0,
    not_after: 1,
    stored_sha256: null,
  };

  it("asks for what is missing", () => {
    expect(phaseAfterError({ code: "rdp_cert_unknown", message: "m", details: cert })).toEqual({
      phase: "cert",
      kind: "unknown",
      details: cert,
    });
    expect(phaseAfterError({ code: "rdp_cert_changed", message: "m", details: cert })).toMatchObject({ kind: "changed" });
    expect(phaseAfterError({ code: "rdp_password_required", message: "m" })).toEqual({ phase: "password", error: null });
    expect(phaseAfterError({ code: "rdp_auth_failed", message: "The user name or password is incorrect" })).toEqual({
      phase: "password",
      error: "The user name or password is incorrect",
    });
    const key = { host: "bastion", port: 22, key: { algorithm: "ssh-ed25519", fingerprint: "SHA256:x", public_key: "k" } };
    expect(phaseAfterError({ code: "host_key_unknown", message: "m", details: key })).toMatchObject({ phase: "hostKey" });
  });

  it("ends with the message otherwise", () => {
    expect(phaseAfterError({ code: "rdp_unreachable", message: "Can't reach win11:3389 (timed out)" })).toEqual({
      phase: "ended",
      reason: "Can't reach win11:3389 (timed out)",
    });
    expect(phaseAfterError({ code: "cancelled", message: "Cancelled" })).toEqual({ phase: "ended", reason: "Not connected" });
    expect(phaseAfterError({ code: "rdp_cert_unknown", message: "m", details: null })).toMatchObject({ phase: "ended" });
  });
});

describe("statusText", () => {
  it("names the size and the security", () => {
    expect(statusText({ width: 1920, height: 1080 }, "nla")).toBe("rdp · 1920×1080 · NLA");
  });
});
