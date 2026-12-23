import { describe, expect, it, vi } from "vitest";
import { createInputGate } from "./inputGate";

describe("createInputGate", () => {
  it("queues input until opened, then flushes concatenated in order", () => {
    const send = vi.fn();
    const gate = createInputGate(send);
    gate.push("a");
    gate.push("\x1b[1;1R");
    expect(send).not.toHaveBeenCalled();
    gate.open(7);
    expect(send).toHaveBeenCalledOnce();
    expect(send).toHaveBeenCalledWith(7, "a\x1b[1;1R");
  });

  it("does not send on open when nothing is queued", () => {
    const send = vi.fn();
    createInputGate(send).open(1);
    expect(send).not.toHaveBeenCalled();
  });

  it("sends directly while open", () => {
    const send = vi.fn();
    const gate = createInputGate(send);
    gate.open(3);
    gate.push("x");
    expect(send).toHaveBeenCalledWith(3, "x");
  });

  it("discards queue and ignores input after close", () => {
    const send = vi.fn();
    const gate = createInputGate(send);
    gate.push("a");
    gate.close();
    gate.push("b");
    gate.open(1);
    expect(send).not.toHaveBeenCalled();
  });

  it("stops sending after close following open", () => {
    const send = vi.fn();
    const gate = createInputGate(send);
    gate.open(2);
    gate.close();
    gate.push("x");
    expect(send).not.toHaveBeenCalled();
  });
});
