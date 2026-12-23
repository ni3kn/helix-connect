import { describe, expect, it } from "vitest";
import { ansiPalette } from "./ansiPalette";
import { parseColor, ratio } from "./contrast";
import { SCHEMES, TERM_THEMES, parseTermTheme, terminalPalette } from "./terminalThemes";
import { THEMES, supportsMode } from "./theme.svelte";

const ANSI = [
  "black",
  "red",
  "green",
  "yellow",
  "blue",
  "magenta",
  "cyan",
  "white",
  "brightBlack",
  "brightRed",
  "brightGreen",
  "brightYellow",
  "brightBlue",
  "brightMagenta",
  "brightCyan",
  "brightWhite",
];

/** A token reader that answers with the token's name, so the test sees which token went where. */
const fakeTokens = (name: string) => `token(${name})`;

describe("terminal schemes", () => {
  it("lists follow first, then the six fixed schemes", () => {
    expect(TERM_THEMES.map((t) => t.id)).toEqual([
      "follow",
      "solarized-dark",
      "solarized-light",
      "dracula",
      "nord",
      "gruvbox-dark",
      "one-half-light",
    ]);
    expect(Object.keys(SCHEMES).sort()).toEqual(TERM_THEMES.slice(1).map((t) => t.id).sort());
  });

  for (const [id, scheme] of Object.entries(SCHEMES)) {
    it(`${id} is complete: 16 ANSI colours, foreground, background, cursor and selection`, () => {
      expect(Object.keys(scheme.ansi).sort()).toEqual([...ANSI].sort());
      for (const c of [scheme.foreground, scheme.background, scheme.cursor, scheme.selection, ...Object.values(scheme.ansi)]) {
        expect(c).toMatch(/^#[0-9A-Fa-f]{6}$/);
      }
    });

    it(`${id} has its foreground at least 4.5:1 on its background`, () => {
      expect(ratio(scheme.foreground, scheme.background)).toBeGreaterThanOrEqual(4.5);
    });

    it(`${id} gives every app theme and mode the same, opaque palette`, () => {
      for (const t of THEMES) {
        for (const mode of ["dark", "light"] as const) {
          const p = terminalPalette(id as never, t.id, mode, fakeTokens);
          expect(parseColor(p.background!).a).toBe(1);
          expect(p.background).toBe(scheme.background);
          expect(p.foreground).toBe(scheme.foreground);
          expect(p.cursor).toBe(scheme.cursor);
          expect(p.cursorAccent).toBe(scheme.background);
          expect(p.selectionBackground).toBe(scheme.selection);
          for (const name of ANSI) expect(p[name as keyof typeof p]).toBe(scheme.ansi[name as keyof typeof scheme.ansi]);
        }
      }
    });
  }
});

describe("terminalPalette follow", () => {
  for (const t of THEMES) {
    for (const mode of ["dark", "light"] as const) {
      it(`${t.id} ${mode}: the theme's ANSI palette with the terminal tokens`, () => {
        const p = terminalPalette("follow", t.id, mode, fakeTokens);
        expect(p).toEqual({
          ...ansiPalette(t.id, mode),
          background: "token(--term-bg)",
          foreground: "token(--term-fg)",
          cursor: "token(--term-cursor)",
          cursorAccent: "token(--term-bg)",
          selectionBackground: "token(--term-sel)",
        });
      });
    }
  }

  it("uses the light ANSI palette only for the Mica family in light mode", () => {
    for (const t of THEMES) {
      const light = terminalPalette("follow", t.id, "light", fakeTokens);
      const dark = terminalPalette("follow", t.id, "dark", fakeTokens);
      expect(light.red === dark.red).toBe(!supportsMode(t.id));
    }
  });
});

describe("parseTermTheme", () => {
  it("accepts every listed id and falls back to follow", () => {
    for (const t of TERM_THEMES) expect(parseTermTheme(t.id)).toBe(t.id);
    for (const bad of [null, "", "Dracula", "solarized", "follow "]) expect(parseTermTheme(bad)).toBe("follow");
  });
});
