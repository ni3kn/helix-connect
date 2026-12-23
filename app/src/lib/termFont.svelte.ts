// The terminal's look, apart from the app theme: its colour scheme, font and size. Per
// device in localStorage; terminals and runners follow `termSettings` live.
import { parseTermTheme, type TermThemeId } from "./terminalThemes";
import { readSetting, writeSetting } from "./theme.svelte";

const THEME_KEY = "helix-term-theme";
const FONT_KEY = "helix-term-font";
const SIZE_KEY = "helix-term-size";

export const TERM_SIZE = { min: 8, max: 32, default: 14 } as const;
const FONT_MAX = 100;

/** Monospace fonts offered when installed (see `fontInstalled`). */
export const FONT_CANDIDATES = [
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
];

/** A font name as stored: without `; { } < > " ' \`, trimmed, at most 100 characters. */
export function cleanFontName(raw: string): string {
  return raw.replace(/[;{}<>"'\\]/g, "").trim().slice(0, FONT_MAX).trim();
}

/** The CSS font-family for a chosen font name, or null for the theme default (`--font-term`). */
export function fontFamilyFor(custom: string): string | null {
  const name = cleanFontName(custom);
  return name ? `"${name}", monospace` : null;
}

/** A size within 8..32, rounded; anything that is not a number gives the default. */
export function clampTermSize(size: number): number {
  if (!Number.isFinite(size)) return TERM_SIZE.default;
  return Math.min(TERM_SIZE.max, Math.max(TERM_SIZE.min, Math.round(size)));
}

/** A stored size: a whole number 8..32, else the default. */
export function parseTermSize(value: unknown): number {
  if (typeof value !== "string" || !/^\d{1,2}$/.test(value)) return TERM_SIZE.default;
  const n = Number(value);
  return n >= TERM_SIZE.min && n <= TERM_SIZE.max ? n : TERM_SIZE.default;
}

/** A stored font name; empty (the theme default) when missing or nothing usable is left. */
export function parseTermFont(value: unknown): string {
  return typeof value === "string" ? cleanFontName(value) : "";
}

export const termSettings = $state<{ theme: TermThemeId; font: string; size: number }>({
  theme: parseTermTheme(readSetting(THEME_KEY)),
  font: parseTermFont(readSetting(FONT_KEY)),
  size: parseTermSize(readSetting(SIZE_KEY)),
});

export function setTermTheme(id: TermThemeId): void {
  termSettings.theme = id;
  writeSetting(THEME_KEY, id);
}

/** Empty: the theme's own terminal font. */
export function setTermFont(name: string): void {
  termSettings.font = cleanFontName(name);
  writeSetting(FONT_KEY, termSettings.font);
}

export function setTermSize(size: number): void {
  termSettings.size = clampTermSize(size);
  writeSetting(SIZE_KEY, String(termSettings.size));
}

export const zoomIn = () => setTermSize(termSettings.size + 1);
export const zoomOut = () => setTermSize(termSettings.size - 1);
export const zoomReset = () => setTermSize(TERM_SIZE.default);

/**
 * Whether a font is installed: a test string measured in `"<name>", monospace` differs in
 * width from plain `monospace`, or likewise with `serif`. (`document.fonts.check` says true
 * for any local font name, so it cannot tell.)
 */
export function fontInstalled(name: string, measure: (font: string) => number): boolean {
  return (["monospace", "serif"] as const).some((fallback) => measure(`72px "${name}", ${fallback}`) !== measure(`72px ${fallback}`));
}

/** The candidates that are installed, measured on a canvas. */
export function detectFonts(candidates: string[] = FONT_CANDIDATES): string[] {
  const ctx = document.createElement("canvas").getContext("2d");
  if (!ctx) return [];
  const sample = "mmmmmmmmmmlliWW@#0O_~";
  const measure = (font: string) => {
    ctx.font = font;
    return ctx.measureText(sample).width;
  };
  return candidates.filter((name) => fontInstalled(name, measure));
}
