import { describe, expect, it } from "vitest";
import { ansiPalette } from "./ansiPalette";
import { mix, ratio } from "./contrast";
import { THEMES, supportsMode } from "./theme.svelte";

// Tests run in Node; the app has no Node types, so fs comes in untyped.
const fs = await import(/* @vite-ignore */ ["node", "fs"].join(":"));
const css: string = fs.readFileSync(new URL("../app.css", import.meta.url), "utf8");

/** Last value of `--name` declared in the rule whose selector is exactly `selector`. */
function tokenIn(selector: string, name: string): string {
  const start = css.indexOf(selector + " {");
  expect(start, `selector ${selector}`).toBeGreaterThanOrEqual(0);
  const body = css.slice(start, css.indexOf("}", start));
  const m = [...body.matchAll(new RegExp(`${name}:\\s*([^;]+);`, "g"))].pop();
  expect(m, `${name} in ${selector}`).toBeTruthy();
  return m![1].trim();
}

// Darkest-to-lightest wallpaper the dark material can show through (from the contrast audit),
// and the darkest one the light material can show (estimated; see theme.contrast.test.ts).
const WORST_BACKDROP: Record<string, string> = { mica: "#333333", "mica-alt": "#242424", acrylic: "#6b6b6b" };
const WORST_BACKDROP_LIGHT: Record<string, string> = { mica: "#d4d4d4", "mica-alt": "#d4d4d4", acrylic: "#a8a8a8" };

/** Terminal backgrounds a theme can show: the opaque token, plus the translucent one(s) over its worst backdrop. */
function backgrounds(id: string, palette: string, mode: "dark" | "light" = "dark"): { label: string; bg: string }[] {
  const base = mode === "light" ? `:root[data-theme="${palette}"][data-mode="light"]` : `:root[data-theme="${palette}"]`;
  const backdrop = (mode === "light" ? WORST_BACKDROP_LIGHT : WORST_BACKDROP)[id];
  const out = [{ label: "opaque", bg: tokenIn(base, "--term-bg") }];
  if (backdrop) {
    const translucent = tokenIn(`${base}.mica-on`, "--term-bg");
    out.push({ label: `over ${backdrop}`, bg: mix(translucent, 1, backdrop) });
    if (id === "acrylic" && mode === "light") {
      // Light Acrylic has its own, denser terminal tint.
      out.push({ label: `acrylic over ${backdrop}`, bg: mix(tokenIn(`${base}.mica-on.acrylic`, "--term-bg"), 1, backdrop) });
    }
  }
  return out;
}

describe("ansiPalette", () => {
  for (const t of THEMES) {
    it(`has 16 colors, each at least 4.5:1 on ${t.id}`, () => {
      const palette = ansiPalette(t.id);
      expect(Object.keys(palette)).toHaveLength(16);
      for (const { label, bg } of backgrounds(t.id, t.palette)) {
        for (const [name, color] of Object.entries(palette)) {
          expect(ratio(color, bg), `${name} ${color} on ${bg} (${label})`).toBeGreaterThanOrEqual(4.5);
        }
      }
    });
    if (supportsMode(t.id)) {
      it(`has a light palette for ${t.id}, each colour at least 4.5:1 on its light background`, () => {
        const palette = ansiPalette(t.id, "light");
        expect(Object.keys(palette)).toEqual(Object.keys(ansiPalette(t.id)));
        expect(palette).not.toEqual(ansiPalette(t.id, "dark"));
        for (const { label, bg } of backgrounds(t.id, t.palette, "light")) {
          for (const [name, color] of Object.entries(palette)) {
            expect(ratio(color, bg), `${name} ${color} on ${bg} (${label})`).toBeGreaterThanOrEqual(4.5);
          }
        }
      });
    } else {
      it(`keeps the dark palette for ${t.id} whatever the mode`, () => {
        expect(ansiPalette(t.id, "light")).toEqual(ansiPalette(t.id, "dark"));
      });
    }
  }
});
