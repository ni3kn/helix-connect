import { afterEach, describe, expect, it, vi } from "vitest";
import { FONT_CANDIDATES, clampTermSize, fontFamilyFor, fontInstalled, parseTermFont, parseTermSize } from "./termFont.svelte";

describe("fontFamilyFor", () => {
  it("quotes a font name and falls back to monospace", () => {
    expect(fontFamilyFor("Fira Code")).toBe('"Fira Code", monospace');
  });

  it("trims the name", () => {
    expect(fontFamilyFor("  JetBrains Mono \t")).toBe('"JetBrains Mono", monospace');
  });

  it("strips the characters that could break out of the CSS value", () => {
    expect(fontFamilyFor(`Evil"; } body { color: red'<>\\`)).toBe('"Evil  body  color: red", monospace');
  });

  it("keeps at most 100 characters", () => {
    const long = "A".repeat(150);
    expect(fontFamilyFor(long)).toBe(`"${"A".repeat(100)}", monospace`);
  });

  it("gives null (the theme default) when nothing is left", () => {
    expect(fontFamilyFor("")).toBeNull();
    expect(fontFamilyFor("   ")).toBeNull();
    expect(fontFamilyFor(`"';{}<>\\`)).toBeNull();
  });
});

describe("terminal font size", () => {
  it("clamps to 8..32 and rounds", () => {
    expect(clampTermSize(14)).toBe(14);
    expect(clampTermSize(7)).toBe(8);
    expect(clampTermSize(33)).toBe(32);
    expect(clampTermSize(12.6)).toBe(13);
    expect(clampTermSize(Number.NaN)).toBe(14);
  });

  it("parses a stored size, falling back to 14", () => {
    expect(parseTermSize("8")).toBe(8);
    expect(parseTermSize("32")).toBe(32);
    expect(parseTermSize("20")).toBe(20);
    for (const bad of [null, "", "7", "33", "14.5", "abc", "1e1", " 14"]) expect(parseTermSize(bad)).toBe(14);
  });

  it("parses a stored font name, falling back to the theme default (empty)", () => {
    expect(parseTermFont("Consolas")).toBe("Consolas");
    expect(parseTermFont(null)).toBe("");
    expect(parseTermFont(`"};`)).toBe("");
  });
});

describe("font detection", () => {
  it("has the fixed candidate list", () => {
    expect(FONT_CANDIDATES).toEqual([
      "Cascadia Mono",
      "Cascadia Code",
      "Consolas",
      "JetBrains Mono",
      "Fira Code",
      "IBM Plex Mono",
      "Source Code Pro",
      "Hack",
      "DejaVu Sans Mono",
      "Ubuntu Mono",
    ]);
  });

  it("finds a font whose width differs from the monospace or the serif fallback", () => {
    // A fake measure: installed fonts are 7 px wide per char; the fallbacks 6 (monospace) and 5 (serif).
    const installed = new Set(["Consolas"]);
    const measure = (font: string) => {
      const name = /"([^"]+)"/.exec(font)?.[1];
      if (name && installed.has(name)) return 70;
      return font.endsWith("serif") ? 50 : 60;
    };
    expect(fontInstalled("Consolas", measure)).toBe(true);
    expect(fontInstalled("Hack", measure)).toBe(false);
  });
});

describe("termFont module init", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it("zooms within 8..32 and resets to 14, persisting the size", async () => {
    const store = new Map<string, string>([["helix-term-size", "31"]]);
    vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) });
    vi.resetModules();
    const t = await import("./termFont.svelte");
    expect(t.termSettings.size).toBe(31);
    t.zoomIn();
    t.zoomIn();
    expect(t.termSettings.size).toBe(32);
    expect(store.get("helix-term-size")).toBe("32");
    t.zoomReset();
    expect(t.termSettings.size).toBe(14);
    for (let i = 0; i < 10; i++) t.zoomOut();
    expect(t.termSettings.size).toBe(8);
    expect(store.get("helix-term-size")).toBe("8");
  });
});
