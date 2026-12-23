import type { ITheme } from "@xterm/xterm";
import { ansiPalette, type AnsiPalette } from "./ansiPalette";
import { token, type EffectiveMode, type ThemeId } from "./theme.svelte";

/** The terminal's colours: the app theme's (`follow`) or a fixed scheme. */
export type TermThemeId = "follow" | "solarized-dark" | "solarized-light" | "dracula" | "nord" | "gruvbox-dark" | "one-half-light";

export const TERM_THEMES: { id: TermThemeId; label: string }[] = [
  { id: "follow", label: "Follow app theme" },
  { id: "solarized-dark", label: "Solarized Dark" },
  { id: "solarized-light", label: "Solarized Light" },
  { id: "dracula", label: "Dracula" },
  { id: "nord", label: "Nord" },
  { id: "gruvbox-dark", label: "Gruvbox Dark" },
  { id: "one-half-light", label: "One Half Light" },
];

export interface TermScheme {
  foreground: string;
  background: string;
  cursor: string;
  /** xterm draws an opaque selection colour at 30% opacity. */
  selection: string;
  ansi: AnsiPalette;
}

// Upstream "purple" is xterm's magenta. The ANSI colours are exactly upstream's; only where
// upstream has no cursor or selection colour, or its foreground misses 4.5:1, a note says so.
export const SCHEMES: Record<Exclude<TermThemeId, "follow">, TermScheme> = {
  // Solarized Dark as in Windows Terminal's defaults.json (microsoft/terminal, MIT License,
  // Copyright (c) Microsoft Corporation); palette by Ethan Schoonover (altercation/solarized,
  // MIT License, Copyright (c) 2011 Ethan Schoonover). Windows Terminal gives no selection
  // colour and uses white by default.
  "solarized-dark": {
    foreground: "#839496",
    background: "#002B36",
    cursor: "#FFFFFF",
    selection: "#FFFFFF",
    ansi: {
      black: "#002B36",
      red: "#DC322F",
      green: "#859900",
      yellow: "#B58900",
      blue: "#268BD2",
      magenta: "#D33682",
      cyan: "#2AA198",
      white: "#EEE8D5",
      brightBlack: "#073642",
      brightRed: "#CB4B16",
      brightGreen: "#586E75",
      brightYellow: "#657B83",
      brightBlue: "#839496",
      brightMagenta: "#6C71C4",
      brightCyan: "#93A1A1",
      brightWhite: "#FDF6E3",
    },
  },
  // Solarized Light as in Windows Terminal's defaults.json (microsoft/terminal, MIT License,
  // Copyright (c) Microsoft Corporation); palette by Ethan Schoonover (altercation/solarized,
  // MIT License, Copyright (c) 2011 Ethan Schoonover). The foreground is base01 (#586E75,
  // Solarized's emphasised text) instead of base00 (#657B83), which reaches only 4.1:1 on base3.
  "solarized-light": {
    foreground: "#586E75",
    background: "#FDF6E3",
    cursor: "#002B36",
    selection: "#2C4D57",
    ansi: {
      black: "#002B36",
      red: "#DC322F",
      green: "#859900",
      yellow: "#B58900",
      blue: "#268BD2",
      magenta: "#D33682",
      cyan: "#2AA198",
      white: "#EEE8D5",
      brightBlack: "#073642",
      brightRed: "#CB4B16",
      brightGreen: "#586E75",
      brightYellow: "#657B83",
      brightBlue: "#839496",
      brightMagenta: "#6C71C4",
      brightCyan: "#93A1A1",
      brightWhite: "#FDF6E3",
    },
  },
  // Dracula for Windows Terminal (dracula/windows-terminal, dracula.json; MIT License,
  // Copyright (c) 2019 thismat).
  dracula: {
    foreground: "#F8F8F2",
    background: "#282A36",
    cursor: "#F8F8F2",
    selection: "#44475A",
    ansi: {
      black: "#21222C",
      red: "#FF5555",
      green: "#50FA7B",
      yellow: "#F1FA8C",
      blue: "#BD93F9",
      magenta: "#FF79C6",
      cyan: "#8BE9FD",
      white: "#F8F8F2",
      brightBlack: "#6272A4",
      brightRed: "#FF6E6E",
      brightGreen: "#69FF94",
      brightYellow: "#FFFFA5",
      brightBlue: "#D6ACFF",
      brightMagenta: "#FF92DF",
      brightCyan: "#A4FFFF",
      brightWhite: "#FFFFFF",
    },
  },
  // Nord Xresources (nordtheme/xresources, src/nord; MIT License, Copyright (c) 2016-present
  // Sven Greb). It has no selection colour: nord2 (#434C5E), Nord's colour for selections.
  nord: {
    foreground: "#D8DEE9",
    background: "#2E3440",
    cursor: "#D8DEE9",
    selection: "#434C5E",
    ansi: {
      black: "#3B4252",
      red: "#BF616A",
      green: "#A3BE8C",
      yellow: "#EBCB8B",
      blue: "#81A1C1",
      magenta: "#B48EAD",
      cyan: "#88C0D0",
      white: "#E5E9F0",
      brightBlack: "#4C566A",
      brightRed: "#BF616A",
      brightGreen: "#A3BE8C",
      brightYellow: "#EBCB8B",
      brightBlue: "#81A1C1",
      brightMagenta: "#B48EAD",
      brightCyan: "#8FBCBB",
      brightWhite: "#ECEFF4",
    },
  },
  // Gruvbox Dark, medium contrast: the terminal mapping of morhetz/gruvbox-contrib
  // (xresources/gruvbox-dark.xresources) over the palette of morhetz/gruvbox (MIT/X11 License,
  // by morhetz). It has no cursor or selection colour: the foreground (fg1)
  // and bg3 (#665C54), gruvbox's visual selection.
  "gruvbox-dark": {
    foreground: "#EBDBB2",
    background: "#282828",
    cursor: "#EBDBB2",
    selection: "#665C54",
    ansi: {
      black: "#282828",
      red: "#CC241D",
      green: "#98971A",
      yellow: "#D79921",
      blue: "#458588",
      magenta: "#B16286",
      cyan: "#689D6A",
      white: "#A89984",
      brightBlack: "#928374",
      brightRed: "#FB4934",
      brightGreen: "#B8BB26",
      brightYellow: "#FABD2F",
      brightBlue: "#83A598",
      brightMagenta: "#D3869B",
      brightCyan: "#8EC07C",
      brightWhite: "#EBDBB2",
    },
  },
  // One Half Light as in Windows Terminal's defaults.json (microsoft/terminal, MIT License,
  // Copyright (c) Microsoft Corporation); scheme by Son A. Pham (sonph/onehalf, MIT License,
  // Copyright (c) 2019 Son A. Pham).
  "one-half-light": {
    foreground: "#383A42",
    background: "#FAFAFA",
    cursor: "#4F525D",
    selection: "#383A42",
    ansi: {
      black: "#383A42",
      red: "#E45649",
      green: "#50A14F",
      yellow: "#C18301",
      blue: "#0184BC",
      magenta: "#A626A4",
      cyan: "#0997B3",
      white: "#FAFAFA",
      brightBlack: "#4F525D",
      brightRed: "#DF6C75",
      brightGreen: "#98C379",
      brightYellow: "#E4C07A",
      brightBlue: "#61AFEF",
      brightMagenta: "#C577DD",
      brightCyan: "#56B5C1",
      brightWhite: "#FFFFFF",
    },
  },
};

/** A stored terminal theme, or `follow` when it is missing or invalid. */
export function parseTermTheme(value: unknown): TermThemeId {
  return TERM_THEMES.some((t) => t.id === value) ? (value as TermThemeId) : "follow";
}

/**
 * The xterm theme for a terminal or runner. `follow` is the app theme's ANSI palette (light for
 * the Mica family in light mode) with the terminal tokens, read through `read` (the live CSS by
 * default); a fixed scheme gives its own opaque colours, whatever the app theme.
 */
export function terminalPalette(
  termTheme: TermThemeId,
  appTheme: ThemeId,
  mode: EffectiveMode,
  read: (name: string) => string = token,
): ITheme {
  if (termTheme === "follow") {
    return {
      ...ansiPalette(appTheme, mode),
      background: read("--term-bg"),
      foreground: read("--term-fg"),
      cursor: read("--term-cursor"),
      cursorAccent: read("--term-bg"),
      selectionBackground: read("--term-sel"),
    };
  }
  const s = SCHEMES[termTheme];
  return {
    ...s.ansi,
    background: s.background,
    foreground: s.foreground,
    cursor: s.cursor,
    cursorAccent: s.background,
    selectionBackground: s.selection,
  };
}
