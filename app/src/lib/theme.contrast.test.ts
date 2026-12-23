import { describe, expect, it } from "vitest";
import { mix, ratio } from "./contrast";
import { THEMES, supportsMode, type ThemeId } from "./theme.svelte";

// Tests run in Node; the app has no Node types, so fs comes in untyped.
const fs = await import(/* @vite-ignore */ ["node", "fs"].join(":"));
const css: string = fs.readFileSync(new URL("../app.css", import.meta.url), "utf8");

type Rule = { selectors: string[]; decls: [string, string][] };

/**
 * Custom properties per selector, in source order. Only top-level rules count:
 * the whole body of an at-rule (`@media`, `@supports`) is skipped, since its
 * tokens only apply some of the time.
 */
function parseRules(source: string): Rule[] {
  const out: Rule[] = [];
  const stripped = source.replace(/\/\*[\s\S]*?\*\//g, "");
  let depth = 0;
  let start = 0;
  let prelude = "";
  let bodyStart = 0;
  for (let i = 0; i < stripped.length; i++) {
    const c = stripped[i];
    if (c === "{") {
      if (depth === 0) {
        // After any statement at-rule such as `@import ...;`.
        prelude = stripped.slice(start, i).split(";").pop()!.trim();
        bodyStart = i + 1;
      }
      depth++;
    } else if (c === "}" && depth > 0) {
      depth--;
      if (depth > 0) continue;
      start = i + 1;
      if (prelude.startsWith("@")) continue;
      const selectors = prelude.split(",").map((s) => s.trim());
      const body = stripped.slice(bodyStart, i);
      const decls = [...body.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)].map((d) => [d[1], d[2].trim()] as [string, string]);
      if (decls.length) out.push({ selectors, decls });
    }
  }
  return out;
}

function rules(): Rule[] {
  return parseRules(css);
}

describe("parseRules", () => {
  it("reads top-level rules and skips at-rule bodies", () => {
    const sample = `
      @import url("x.css");
      :root { --a: #fff; /* note */ --b: var(--a); }
      @media (prefers-color-scheme: light) { :root { --a: #000; } }
      @supports (color: red) { .x { --c: red; } }
      .y, .z { --d: 1px; color: red; }
    `;
    expect(parseRules(sample)).toEqual([
      { selectors: [":root"], decls: [["--a", "#fff"], ["--b", "var(--a)"]] },
      { selectors: [".y", ".z"], decls: [["--d", "1px"]] },
    ]);
  });
});

// Brightest wallpaper each window material can show (dark window theme, from the contrast audit).
// Light text is hardest to read on the brightest backdrop, so that is the worst case.
const WORST_BACKDROP: Partial<Record<ThemeId, string>> = { mica: "#333333", "mica-alt": "#242424", acrylic: "#6b6b6b" };

// Darkest wallpaper the light material can show (dark text is hardest to read there). Estimated
// from the dark audit (the same shift from the material's base colour), rounded darker.
const WORST_BACKDROP_LIGHT: Partial<Record<ThemeId, string>> = { mica: "#d4d4d4", "mica-alt": "#d4d4d4", acrylic: "#a8a8a8" };

/**
 * Selectors that apply for a theme, in cascade order on :root. The light rules come after the
 * dark ones in app.css, so at equal specificity they win (checked below).
 */
function selectorsFor(id: ThemeId, palette: string, material: boolean, mode: "dark" | "light" = "dark"): string[] {
  const base = `:root[data-theme="${palette}"]`;
  const light = `${base}[data-mode="light"]`;
  if (mode === "dark") {
    const s = [":root", base];
    if (material) s.push(`${base}.mica-on`, `${base}.mica-on.${id}`);
    return s;
  }
  if (!material) return [":root", base, light];
  return [":root", base, `${base}.mica-on`, light, `${base}.mica-on.${id}`, `${light}.mica-on`, `${light}.mica-on.${id}`];
}

function tokens(selectors: string[]): Record<string, string> {
  const all = rules();
  const map: Record<string, string> = {};
  for (const sel of selectors) for (const r of all) if (r.selectors.includes(sel)) for (const [k, v] of r.decls) map[k] = v;
  const resolve = (v: string, depth = 0): string => {
    const ref = /^var\((--[\w-]+)\)$/.exec(v);
    if (!ref) return v;
    expect(depth, `var() cycle at ${v}`).toBeLessThan(8);
    expect(map[ref[1]], `token ${ref[1]}`).toBeDefined();
    return resolve(map[ref[1]], depth + 1);
  };
  return Object.fromEntries(Object.entries(map).map(([k, v]) => [k, resolve(v)]));
}

/** Paints `color` (possibly translucent or `transparent`) over the opaque `under`. */
function over(color: string, under: string): string {
  return color === "transparent" ? under : mix(color, 1, under);
}

interface Pair {
  what: string;
  fg: string;
  bg: string;
  min: number;
}

/** Every text and non-text pair the UI draws, composited down to opaque colors. */
function pairs(t: Record<string, string>, backdrop: string, palette: string): Pair[] {
  const T = (name: string) => {
    expect(t[name], `token ${name}`).toBeDefined();
    return t[name];
  };
  const bg = over(T("--bg"), backdrop);
  const chrome = over(T("--bg-chrome"), bg);
  const side = over(T("--bg-side"), bg);
  const term = over(T("--term-bg"), bg);
  const tabActive = over(T("--term-bg"), chrome);
  const underlays: Record<string, string> = { chrome, side, term };
  const raised = Object.entries(underlays).map(([k, u]) => [`raised over ${k}`, over(T("--bg-raised"), u)] as [string, string]);
  const card = Object.entries(underlays).map(([k, u]) => [`card over ${k}`, over(T("--bg-card"), over(T("--scrim"), u))] as [string, string]);
  const surfaces: [string, string][] = [["chrome", chrome], ["side", side], ["term", term], ["active tab", tabActive], ...raised, ...card];
  const hovered: [string, string][] = [["chrome", chrome], ["side", side], ["term", term], ...raised].map(([k, s]) => [`hover on ${k}`, over(T("--bg-hover"), s)]);
  const fields: [string, string, string][] = [["side", side], ...raised, ...card].map(([k, s]) => [`field on ${k}`, over(T("--bg-field"), s), s]);
  const selected: [string, string][] = [["sidebar active row", over(T("--sel"), side)], ["file pane selected row", over(T("--sel"), term)]];

  const out: Pair[] = [];
  // A translucent foreground (a border, say) is composited over what it sits on.
  const add = (what: string, fg: string, bgc: string, min: number) => out.push({ what, fg: over(fg, bgc), bg: bgc, min });

  for (const [k, s] of surfaces) {
    for (const tok of ["--text", "--text-dim", "--accent", "--danger"]) add(`${tok} on ${k}`, T(tok), s, 4.5);
    // Focus outline and icons.
    add(`--accent (focus ring, icons) vs ${k}`, T("--accent"), s, 3);
  }
  for (const [k, s] of hovered) for (const tok of ["--text", "--text-dim"]) add(`${tok} on ${k}`, T(tok), s, 4.5);
  // Sidebar category blocks: rows, hovered rows and the count pill (--bg-hover) on --bg-raised over the sidebar.
  const block = over(T("--bg-raised"), side);
  for (const [k, s] of [["sidebar block", block], ["hover on sidebar block", over(T("--bg-hover"), block)], ["active row on sidebar block", over(T("--sel"), block)]] as const) {
    for (const tok of k.startsWith("active") ? ["--sel-fg", "--sel-fg-dim"] : ["--text", "--text-dim"]) add(`${tok} on ${k}`, T(tok), s, 4.5);
  }
  for (const [k, f, s] of fields) {
    add(`--text on ${k}`, T("--text"), f, 4.5);
    add(`placeholder --text-dim on ${k}`, T("--text-dim"), f, 4.5);
    add(`--danger (danger button) on ${k}`, T("--danger"), f, 4.5);
    add(`--border-input vs ${k}`, T("--border-input"), f, 3);
    add(`--border-input vs surface around ${k}`, T("--border-input"), s, 3);
    add(`--accent focus border vs ${k}`, T("--accent"), f, 3);
    add(`--accent focus border vs surface around ${k}`, T("--accent"), s, 3);
  }
  for (const [k, s] of selected) {
    add(`--sel-fg on ${k}`, T("--sel-fg"), s, 4.5);
    add(`--sel-fg-dim on ${k}`, T("--sel-fg-dim"), s, 4.5);
    add(`--sel-mark (cursor bar, active icon) vs ${k}`, T("--sel-mark"), s, 3);
  }
  // Protocol badges (.kind-badge): in the tree on the sidebar, hovered and on the active row, and
  // on Home's cards (--bg-raised over the terminal background). On Phosphor's bright active row
  // every badge takes --sel-fg-dim. A local shell's badge is --text-dim, covered above.
  for (const tok of ["--kind-ssh", "--kind-rdp", "--kind-docker", "--kind-k8s", "--kind-wsl"]) {
    add(`${tok} badge on side`, T(tok), side, 4.5);
    add(`${tok} badge on hover on side`, T(tok), over(T("--bg-hover"), side), 4.5);
    add(`${tok} badge on sidebar active row`, palette === "phosphor" ? T("--sel-fg-dim") : T(tok), selected[0][1], 4.5);
    add(`${tok} badge on Home card`, T(tok), over(T("--bg-raised"), term), 4.5);
  }
  add("hidden file (--text at .6) on term", mix(T("--text"), 0.6, term), term, 4.5);
  const selTerm = selected[1][1];
  // The activity bar on --bg-chrome: --text-dim icons (--text on hover, covered above), the
  // active view in --sel-fg on --sel with a --sel-mark bar.
  const railActive = over(T("--sel"), chrome);
  for (const [k, s] of [["chrome", chrome], ["hover on chrome", over(T("--bg-hover"), chrome)]] as const) {
    add(`activity bar icon --text-dim vs ${k}`, T("--text-dim"), s, 3);
  }
  add("activity bar active icon --sel-fg vs --sel on chrome", T("--sel-fg"), railActive, 3);
  add("activity bar active mark --sel-mark vs --sel on chrome", T("--sel-mark"), railActive, 3);
  // The attention dot: --danger, on the active view in Phosphor --sel-mark (ActivityBar.svelte).
  for (const [k, s] of [["chrome", chrome], ["hover on chrome", over(T("--bg-hover"), chrome)]] as const) {
    add(`activity bar dot --danger vs ${k}`, T("--danger"), s, 3);
  }
  add("activity bar dot on the active view", palette === "phosphor" ? T("--sel-mark") : T("--danger"), railActive, 3);
  add("hidden file (--sel-fg at .6) on selected row", mix(T("--sel-fg"), 0.6, selTerm), selTerm, 4.5);
  add("cursor bar --accent vs hover on term", T("--accent"), over(T("--bg-hover"), term), 3);
  add("--on-accent on --accent", T("--on-accent"), T("--accent"), 4.5);
  if (T("--tab-mark") !== "transparent") add("--tab-mark vs chrome", T("--tab-mark"), chrome, 3);
  add("--term-fg on --term-bg", T("--term-fg"), term, 4.5);
  add("--term-fg on --term-sel", T("--term-fg"), over(T("--term-sel"), term), 4.5);
  add("--term-cursor vs --term-bg", T("--term-cursor"), term, 3);
  return out;
}

function failures(id: ThemeId, palette: string, material: boolean, mode: "dark" | "light" = "dark"): string[] {
  const t = tokens(selectorsFor(id, palette, material, mode));
  const backdrop = material ? (mode === "light" ? WORST_BACKDROP_LIGHT : WORST_BACKDROP)[id]! : t["--bg"];
  return pairs(t, backdrop, palette)
    .map((p) => ({ ...p, r: ratio(p.fg, p.bg) }))
    .filter((p) => p.r < p.min)
    .map((p) => `${p.what}: ${p.fg} on ${p.bg} = ${p.r.toFixed(2)} (needs ${p.min})`);
}

describe("theme contrast (WCAG AA)", () => {
  for (const t of THEMES) {
    if (t.effect) {
      it(`${t.id} over its brightest backdrop ${WORST_BACKDROP[t.id]}`, () => {
        expect(failures(t.id, t.palette, true)).toEqual([]);
      });
    }
    it(`${t.id} opaque${t.effect ? " fallback (no material)" : ""}`, () => {
      expect(failures(t.id, t.palette, false)).toEqual([]);
    });
    if (supportsMode(t.id)) {
      it(`${t.id} light over its darkest backdrop ${WORST_BACKDROP_LIGHT[t.id]}`, () => {
        expect(failures(t.id, t.palette, true, "light")).toEqual([]);
      });
      it(`${t.id} light opaque fallback (no material)`, () => {
        expect(failures(t.id, t.palette, false, "light")).toEqual([]);
      });
    }
  }

  it("declares the light rules after the dark ones, so they win at equal specificity", () => {
    const order = rules().flatMap((r) => r.selectors);
    const lastDark = order.lastIndexOf(':root[data-theme="mica"].mica-on.acrylic');
    const firstLight = order.findIndex((sel) => sel.includes('[data-mode="light"]'));
    expect(lastDark).toBeGreaterThanOrEqual(0);
    expect(firstLight).toBeGreaterThan(lastDark);
  });

  it("gives the light tokens a light colour scheme", () => {
    expect(css).toMatch(/\[data-mode="light"\] \{[^}]*color-scheme: light;/);
  });

  it("parses the token blocks it relies on", () => {
    const t = tokens(selectorsFor("acrylic", "mica", true));
    expect(t["--text"]).toMatch(/^#/);
    expect(t["--bg"]).toBe("transparent");
  });
});
