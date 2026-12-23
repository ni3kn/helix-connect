import { describe, expect, it } from "vitest";
import { CTRL_ALT_DEL, WIN_KEY, keyEvents, scancodeFor } from "./rdpKeys";

describe("scancodeFor", () => {
  it("maps the main block", () => {
    expect(scancodeFor("KeyA")).toEqual({ code: 0x1e, extended: false });
    expect(scancodeFor("Digit0")).toEqual({ code: 0x0b, extended: false });
    expect(scancodeFor("Enter")).toEqual({ code: 0x1c, extended: false });
    expect(scancodeFor("F12")).toEqual({ code: 0x58, extended: false });
    expect(scancodeFor("IntlBackslash")).toEqual({ code: 0x56, extended: false });
  });

  it("marks the E0 keys as extended", () => {
    expect(scancodeFor("ControlRight")).toEqual({ code: 0x1d, extended: true });
    expect(scancodeFor("AltRight")).toEqual({ code: 0x38, extended: true });
    expect(scancodeFor("ArrowUp")).toEqual({ code: 0x48, extended: true });
    expect(scancodeFor("Delete")).toEqual({ code: 0x53, extended: true });
    expect(scancodeFor("NumpadEnter")).toEqual({ code: 0x1c, extended: true });
    expect(scancodeFor("NumpadDivide")).toEqual({ code: 0x35, extended: true });
    expect(scancodeFor("MetaLeft")).toEqual({ code: 0x5b, extended: true });
  });

  it("keeps the numpad apart from the navigation block", () => {
    expect(scancodeFor("Numpad7")).toEqual({ code: 0x47, extended: false });
    expect(scancodeFor("Home")).toEqual({ code: 0x47, extended: true });
  });

  it("has no scancode for Pause or unknown codes", () => {
    expect(scancodeFor("Pause")).toBeNull();
    expect(scancodeFor("")).toBeNull();
  });
});

describe("keyEvents", () => {
  it("sends the scancode of a known key", () => {
    expect(keyEvents({ code: "KeyQ", key: "a" }, true)).toEqual([{ type: "key", code: 0x10, extended: false, down: true }]);
  });

  it("presses and releases an unmapped key's character as Unicode at once", () => {
    expect(keyEvents({ code: "", key: "é" }, true)).toEqual([
      { type: "unicode", ch: "é", down: true },
      { type: "unicode", ch: "é", down: false },
    ]);
    expect(keyEvents({ code: "", key: "😀" }, true)).toEqual([
      { type: "unicode", ch: "😀", down: true },
      { type: "unicode", ch: "😀", down: false },
    ]);
  });

  it("sends nothing for the keyup of a key without a scancode", () => {
    expect(keyEvents({ code: "", key: "é" }, false)).toEqual([]);
    expect(keyEvents({ code: "", key: "Unidentified" }, false)).toEqual([]);
    expect(keyEvents({ code: "SomeUnknownCode", key: "x" }, false)).toEqual([]);
  });

  it("drops an unmapped key without a character", () => {
    expect(keyEvents({ code: "Pause", key: "Pause" }, true)).toEqual([]);
  });
});

describe("toolbar keys", () => {
  it("presses Ctrl, Alt, Del and releases them in reverse", () => {
    expect(CTRL_ALT_DEL.map((e) => (e.type === "key" ? [e.code, e.down] : null))).toEqual([
      [0x1d, true],
      [0x38, true],
      [0x53, true],
      [0x53, false],
      [0x38, false],
      [0x1d, false],
    ]);
  });

  it("taps the Windows key", () => {
    expect(WIN_KEY).toEqual([
      { type: "key", code: 0x5b, extended: true, down: true },
      { type: "key", code: 0x5b, extended: true, down: false },
    ]);
  });
});
