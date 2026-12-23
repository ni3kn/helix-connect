import { describe, expect, it, vi } from "vitest";
import { throttle } from "./activity";

describe("throttle", () => {
  it("calls at once, then at most once per interval", () => {
    let now = 0;
    const fn = vi.fn();
    const t = throttle(fn, 10_000, () => now);
    t();
    expect(fn).toHaveBeenCalledTimes(1);
    now = 9_999;
    t();
    expect(fn).toHaveBeenCalledTimes(1);
    now = 10_000;
    t();
    t();
    expect(fn).toHaveBeenCalledTimes(2);
  });
});
