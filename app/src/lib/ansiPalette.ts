import { supportsMode, type EffectiveMode, type ThemeId } from "./theme.svelte";

export interface AnsiPalette {
  black: string;
  red: string;
  green: string;
  yellow: string;
  blue: string;
  magenta: string;
  cyan: string;
  white: string;
  brightBlack: string;
  brightRed: string;
  brightGreen: string;
  brightYellow: string;
  brightBlue: string;
  brightMagenta: string;
  brightCyan: string;
  brightWhite: string;
}

// Fixed 16-color palette, every entry at least 4.5:1 on the terminal background of every
// theme, including the worst Mica/Acrylic backdrop (see ansiPalette.test.ts). `black` is
// a mid grey on purpose: tools print it as text. All dark themes share the values.
const DARK: AnsiPalette = {
  black: "#9c9c9c",
  red: "#ff7b72",
  green: "#5fd068",
  yellow: "#e0b030",
  blue: "#6aa5ff",
  magenta: "#d49bff",
  cyan: "#3ccfcf",
  white: "#d8dce2",
  brightBlack: "#b4b4b4",
  brightRed: "#ff9a92",
  brightGreen: "#8be28f",
  brightYellow: "#f5d76a",
  brightBlue: "#9cc4ff",
  brightMagenta: "#e6bcff",
  brightCyan: "#7ee8e8",
  brightWhite: "#f4f6f8",
};

// The Mica family in light mode: every entry at least 4.5:1 on the light terminal background,
// also over the darkest backdrop the light material can show. `white` and `brightWhite` are
// mid greys on purpose, the counterpart of the dark palette's `black`.
const LIGHT: AnsiPalette = {
  black: "#24292f",
  red: "#b3202a",
  green: "#17692f",
  yellow: "#7a5200",
  blue: "#0550ae",
  magenta: "#7a3bb8",
  cyan: "#0b636e",
  white: "#545b63",
  brightBlack: "#454c54",
  brightRed: "#a3161f",
  brightGreen: "#0f5c26",
  brightYellow: "#6b4700",
  brightBlue: "#0b4a99",
  brightMagenta: "#8a2a83",
  brightCyan: "#0a5660",
  brightWhite: "#5f666e",
};

/** The 16 ANSI colours for a theme; light only for the Mica family in light mode. */
export function ansiPalette(theme: ThemeId, mode: EffectiveMode = "dark"): AnsiPalette {
  return mode === "light" && supportsMode(theme) ? { ...LIGHT } : { ...DARK };
}
