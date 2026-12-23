import { describe, expect, it } from "vitest";
import { formatBytes, progressPercent } from "./updater.svelte";

describe("updater helpers", () => {
  it("formats byte sizes", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
  });

  it("computes clamped progress percentages", () => {
    expect(progressPercent(null)).toBeNull();
    expect(progressPercent({ downloaded: 100, total: null, finished: false })).toBeNull();
    expect(progressPercent({ downloaded: 50, total: 200, finished: false })).toBe(25);
    expect(progressPercent({ downloaded: 250, total: 200, finished: false })).toBe(100);
    expect(progressPercent({ downloaded: 10, total: null, finished: true })).toBe(100);
  });
});
