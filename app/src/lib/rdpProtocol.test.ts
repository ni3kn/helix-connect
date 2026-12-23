import { describe, expect, it } from "vitest";
import { decodeMessage } from "./rdpProtocol";

const bytes = (...b: number[]) => new Uint8Array(b).buffer;

describe("decodeMessage", () => {
  it("reads a frame with its rectangles", () => {
    // Two rectangles: 1×1 at (2,3), then 2×1 at (0,0).
    const msg = decodeMessage(
      bytes(1, 2, 0, 2, 0, 3, 0, 1, 0, 1, 0, 9, 8, 7, 255, 0, 0, 0, 0, 2, 0, 1, 0, 1, 2, 3, 4, 5, 6, 7, 8),
    );
    expect(msg.type).toBe("frame");
    if (msg.type !== "frame") return;
    expect(msg.rects.map(({ x, y, w, h }) => [x, y, w, h])).toEqual([
      [2, 3, 1, 1],
      [0, 0, 2, 1],
    ]);
    expect([...msg.rects[0].data]).toEqual([9, 8, 7, 255]);
    expect([...msg.rects[1].data]).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
  });

  it("reads a desktop size", () => {
    expect(decodeMessage(bytes(2, 0x80, 0x07, 0x38, 0x04))).toEqual({ type: "desktopSize", width: 1920, height: 1080 });
  });

  it("reads a cursor with its hotspot", () => {
    const msg = decodeMessage(bytes(3, 1, 0, 1, 0, 0, 0, 0, 0, 9, 8, 7, 6));
    expect(msg).toMatchObject({ type: "cursor", width: 1, height: 1, hotX: 0, hotY: 0 });
    if (msg.type === "cursor") expect([...msg.data]).toEqual([9, 8, 7, 6]);
  });

  it("reads the one-byte messages", () => {
    expect(decodeMessage(bytes(4))).toEqual({ type: "cursorHidden" });
    expect(decodeMessage(bytes(5))).toEqual({ type: "cursorDefault" });
    expect(decodeMessage(bytes(6))).toEqual({ type: "clipboardUnavailable" });
    expect(decodeMessage(bytes(42))).toEqual({ type: "unknown", tag: 42 });
  });
});
