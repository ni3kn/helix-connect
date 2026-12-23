import { describe, expect, it } from "vitest";
import { mix, parseColor, ratio } from "./contrast";

describe("contrast", () => {
  it("parses hex, short hex, rgb and rgba", () => {
    expect(parseColor("#ff8000")).toEqual({ r: 255, g: 128, b: 0, a: 1 });
    expect(parseColor("#f80")).toEqual({ r: 255, g: 136, b: 0, a: 1 });
    expect(parseColor("rgb(1, 2, 3)")).toEqual({ r: 1, g: 2, b: 3, a: 1 });
    expect(parseColor("rgba(16, 18, 21, 0.72)")).toEqual({ r: 16, g: 18, b: 21, a: 0.72 });
    expect(() => parseColor("red")).toThrow();
  });
  it("matches known WCAG ratios", () => {
    expect(ratio("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(ratio("#ffffff", "#ffffff")).toBeCloseTo(1, 5);
    expect(ratio("#767676", "#ffffff")).toBeCloseTo(4.54, 2);
    expect(ratio("#ffffff", "#767676")).toBeCloseTo(4.54, 2);
  });
  it("rejects translucent input to ratio", () => {
    expect(() => ratio("rgba(0,0,0,0.5)", "#fff")).toThrow();
  });
  it("mixes over a backdrop", () => {
    expect(mix("#000000", 0.5, "#ffffff")).toBe("#808080");
    expect(mix("rgba(16, 18, 21, 0.72)", 1, "#333333")).toBe(mix("#101215", 0.72, "#333333"));
    expect(mix("#ff0000", 1, "#00ff00")).toBe("#ff0000");
    expect(mix("#ff0000", 0, "#00ff00")).toBe("#00ff00");
  });
});
