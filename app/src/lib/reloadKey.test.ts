import { describe, expect, it } from "vitest";
import { isReloadKey } from "./reloadKey";

const k = (key: string, m: Partial<{ ctrlKey: boolean; metaKey: boolean; altKey: boolean }> = {}) =>
  ({ key, ctrlKey: false, metaKey: false, altKey: false, ...m });

describe("isReloadKey", () => {
  it("catches F5, also with Ctrl or Shift", () => {
    expect(isReloadKey(k("F5"))).toBe(true);
    expect(isReloadKey(k("F5", { ctrlKey: true }))).toBe(true);
  });
  it("catches Ctrl+R and Ctrl+Shift+R", () => {
    expect(isReloadKey(k("r", { ctrlKey: true }))).toBe(true);
    expect(isReloadKey(k("R", { ctrlKey: true }))).toBe(true);
  });
  it("leaves plain r and other keys alone", () => {
    expect(isReloadKey(k("r"))).toBe(false);
    expect(isReloadKey(k("F6"))).toBe(false);
    expect(isReloadKey(k("r", { ctrlKey: true, altKey: true }))).toBe(false);
  });
});
