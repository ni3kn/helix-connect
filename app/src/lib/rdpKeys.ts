// KeyboardEvent.code to RDP scancodes (set 1). The server maps scancodes with its own
// keyboard layout (Helix announces this computer's), so the physical key is what counts.
import type { RdpInput } from "./types";

export interface Scancode {
  code: number;
  /** An E0 key (right Ctrl and Alt, the arrows, the navigation block, …). */
  extended: boolean;
}

const BASIC: Record<string, number> = {
  Escape: 0x01,
  Digit1: 0x02,
  Digit2: 0x03,
  Digit3: 0x04,
  Digit4: 0x05,
  Digit5: 0x06,
  Digit6: 0x07,
  Digit7: 0x08,
  Digit8: 0x09,
  Digit9: 0x0a,
  Digit0: 0x0b,
  Minus: 0x0c,
  Equal: 0x0d,
  Backspace: 0x0e,
  Tab: 0x0f,
  KeyQ: 0x10,
  KeyW: 0x11,
  KeyE: 0x12,
  KeyR: 0x13,
  KeyT: 0x14,
  KeyY: 0x15,
  KeyU: 0x16,
  KeyI: 0x17,
  KeyO: 0x18,
  KeyP: 0x19,
  BracketLeft: 0x1a,
  BracketRight: 0x1b,
  Enter: 0x1c,
  ControlLeft: 0x1d,
  KeyA: 0x1e,
  KeyS: 0x1f,
  KeyD: 0x20,
  KeyF: 0x21,
  KeyG: 0x22,
  KeyH: 0x23,
  KeyJ: 0x24,
  KeyK: 0x25,
  KeyL: 0x26,
  Semicolon: 0x27,
  Quote: 0x28,
  Backquote: 0x29,
  ShiftLeft: 0x2a,
  Backslash: 0x2b,
  KeyZ: 0x2c,
  KeyX: 0x2d,
  KeyC: 0x2e,
  KeyV: 0x2f,
  KeyB: 0x30,
  KeyN: 0x31,
  KeyM: 0x32,
  Comma: 0x33,
  Period: 0x34,
  Slash: 0x35,
  ShiftRight: 0x36,
  NumpadMultiply: 0x37,
  AltLeft: 0x38,
  Space: 0x39,
  CapsLock: 0x3a,
  F1: 0x3b,
  F2: 0x3c,
  F3: 0x3d,
  F4: 0x3e,
  F5: 0x3f,
  F6: 0x40,
  F7: 0x41,
  F8: 0x42,
  F9: 0x43,
  F10: 0x44,
  NumLock: 0x45,
  ScrollLock: 0x46,
  Numpad7: 0x47,
  Numpad8: 0x48,
  Numpad9: 0x49,
  NumpadSubtract: 0x4a,
  Numpad4: 0x4b,
  Numpad5: 0x4c,
  Numpad6: 0x4d,
  NumpadAdd: 0x4e,
  Numpad1: 0x4f,
  Numpad2: 0x50,
  Numpad3: 0x51,
  Numpad0: 0x52,
  NumpadDecimal: 0x53,
  IntlBackslash: 0x56,
  F11: 0x57,
  F12: 0x58,
  NumpadEqual: 0x59,
  F13: 0x64,
  F14: 0x65,
  F15: 0x66,
  F16: 0x67,
  F17: 0x68,
  F18: 0x69,
  F19: 0x6a,
  F20: 0x6b,
  F21: 0x6c,
  F22: 0x6d,
  F23: 0x6e,
  KanaMode: 0x70,
  IntlRo: 0x73,
  F24: 0x76,
  Convert: 0x79,
  NonConvert: 0x7b,
  IntlYen: 0x7d,
  NumpadComma: 0x7e,
};

const EXTENDED: Record<string, number> = {
  MediaTrackPrevious: 0x10,
  MediaTrackNext: 0x19,
  NumpadEnter: 0x1c,
  ControlRight: 0x1d,
  AudioVolumeMute: 0x20,
  MediaPlayPause: 0x22,
  MediaStop: 0x24,
  AudioVolumeDown: 0x2e,
  AudioVolumeUp: 0x30,
  NumpadDivide: 0x35,
  PrintScreen: 0x37,
  AltRight: 0x38,
  Home: 0x47,
  ArrowUp: 0x48,
  PageUp: 0x49,
  ArrowLeft: 0x4b,
  ArrowRight: 0x4d,
  End: 0x4f,
  ArrowDown: 0x50,
  PageDown: 0x51,
  Insert: 0x52,
  Delete: 0x53,
  MetaLeft: 0x5b,
  MetaRight: 0x5c,
  ContextMenu: 0x5d,
};

/** The scancode of a physical key, or null for a key without one (Pause, unknown codes). */
export function scancodeFor(code: string): Scancode | null {
  if (code in BASIC) return { code: BASIC[code], extended: false };
  if (code in EXTENDED) return { code: EXTENDED[code], extended: true };
  return null;
}

/**
 * The events for a key press or release: its scancode, else the character it typed as Unicode.
 * A Unicode character is pressed and released at once on the keydown: injected input (on-screen
 * keyboard, auto-type) has no code on the keydown and "Unidentified" on the keyup, so a release
 * could not be matched and the key would stay down. A keyup without a scancode sends nothing.
 */
export function keyEvents(e: { code: string; key: string }, down: boolean): RdpInput[] {
  const sc = scancodeFor(e.code);
  if (sc) return [{ type: "key", code: sc.code, extended: sc.extended, down }];
  if (down && [...e.key].length === 1) {
    return [
      { type: "unicode", ch: e.key, down: true },
      { type: "unicode", ch: e.key, down: false },
    ];
  }
  return [];
}

const key = (code: number, extended: boolean, down: boolean): RdpInput => ({ type: "key", code, extended, down });

/** Ctrl+Alt+Del: three presses, then the releases in reverse order. */
export const CTRL_ALT_DEL: RdpInput[] = [
  key(0x1d, false, true),
  key(0x38, false, true),
  key(0x53, true, true),
  key(0x53, true, false),
  key(0x38, false, false),
  key(0x1d, false, false),
];

/** A press and release of the left Windows key (Start menu). */
export const WIN_KEY: RdpInput[] = [key(0x5b, true, true), key(0x5b, true, false)];
