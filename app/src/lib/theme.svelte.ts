import { Effect, getCurrentWindow } from "@tauri-apps/api/window";

export type ThemeId = "mica" | "mica-alt" | "acrylic" | "graphite" | "phosphor" | "obsidian";

interface ThemeDef {
  id: ThemeId;
  label: string;
  /** Token set in app.css (`:root[data-theme=...]`). */
  palette: "mica" | "graphite" | "phosphor" | "obsidian";
  /** Windows 11 window material; only used where it is supported. */
  effect?: Effect;
}

export const THEMES: ThemeDef[] = [
  { id: "mica", label: "Mica", palette: "mica", effect: Effect.Mica },
  { id: "mica-alt", label: "Mica Alt", palette: "mica", effect: Effect.Tabbed },
  { id: "acrylic", label: "Acrylic", palette: "mica", effect: Effect.Acrylic },
  { id: "graphite", label: "Graphite", palette: "graphite" },
  { id: "phosphor", label: "Phosphor", palette: "phosphor" },
  { id: "obsidian", label: "Obsidian", palette: "obsidian" },
];

/** Light or dark tokens; System follows Windows. Only the Mica family has a light variant. */
export type Mode = "dark" | "light" | "system";
export type EffectiveMode = "dark" | "light";

export const MODES: { id: Mode; label: string }[] = [
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
  { id: "system", label: "System" },
];

const STORAGE_KEY = "helix-theme";
const MODE_KEY = "helix-mode";
const DARK_QUERY = "(prefers-color-scheme: dark)";
// The last known system mode, so System can start in it while the webview still reports the
// window theme from tauri.conf.json (Dark) instead of Windows'.
const EFFECTIVE_KEY = "helix-mode-effective";
const SETTLE_MS = 500;

function isThemeId(value: unknown): value is ThemeId {
  return THEMES.some((t) => t.id === value);
}

/** A stored theme id, or the default (Mica Alt) when it is missing or invalid. */
export function parseTheme(value: unknown): ThemeId {
  return isThemeId(value) ? value : "mica-alt";
}

/** A stored mode, or the default (dark) when it is missing or invalid. */
export function parseMode(value: unknown): Mode {
  return MODES.some((m) => m.id === value) ? (value as Mode) : "dark";
}

/** Reads a localStorage key; null when storage is unavailable. */
export function readSetting(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

/** Writes a localStorage key; without storage the setting only lasts for this session. */
export function writeSetting(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Not persisted; the setting still applies for this session.
  }
}

/** Graphite, Phosphor and Obsidian are dark only. */
export function supportsMode(id: ThemeId): boolean {
  return THEMES.find((t) => t.id === id)?.palette === "mica";
}

/** The tokens a theme shows: dark for Graphite, Phosphor and Obsidian, else the mode, with System following `systemDark`. */
export function effectiveMode(id: ThemeId, mode: Mode, systemDark: boolean): EffectiveMode {
  if (!supportsMode(id)) return "dark";
  if (mode === "system") return systemDark ? "dark" : "light";
  return mode;
}

/**
 * The window theme (the tint of the Windows material). It is the effective mode, except in
 * System: WebView2's prefers-color-scheme mirrors the window theme, so a forced theme would
 * freeze it. There the window follows Windows (null), which gives the same tint.
 */
export function windowTheme(id: ThemeId, mode: Mode, effective: EffectiveMode): EffectiveMode | null {
  return mode === "system" && supportsMode(id) ? null : effective;
}

/** The system's dark/light: the cache until the system value is trustworthy (`settled`), then the media query. */
export function systemDark(cached: string | null, settled: boolean, media: boolean | null): boolean {
  if (!settled && (cached === "dark" || cached === "light")) return cached === "dark";
  return media ?? true; // no matchMedia (tests): the window starts dark
}

function mediaDark(): boolean | null {
  try {
    return matchMedia(DARK_QUERY).matches;
  } catch {
    return null;
  }
}

// True once WebView2's prefers-color-scheme follows Windows: the change listener ran, or the
// first apply() is SETTLE_MS old (a system that is already dark never fires a change).
let settled = false;
let settleTimer: ReturnType<typeof setTimeout> | undefined;

function systemPrefersDark(): boolean {
  return systemDark(readSetting(EFFECTIVE_KEY), settled, mediaDark());
}

const SR_KEY = "helix-screen-reader";

function storedScreenReader(): boolean {
  return readSetting(SR_KEY) === "1";
}

const initialId = parseTheme(readSetting(STORAGE_KEY));
const initialMode = parseMode(readSetting(MODE_KEY));

/**
 * Current theme; `mica` is true while the Windows 11 effect is live (it changes the tokens).
 * `effective` is the mode the tokens show (see `effectiveMode`).
 */
export const theme = $state<{
  id: ThemeId;
  mode: Mode;
  effective: EffectiveMode;
  mica: boolean;
  screenReader: boolean;
}>({
  id: initialId,
  mode: initialMode,
  effective: effectiveMode(initialId, initialMode, systemPrefersDark()),
  mica: false,
  screenReader: storedScreenReader(),
});

/** Screen reader mode: open terminals mirror their output into an accessible DOM (off by default). */
export function setScreenReaderMode(on: boolean): void {
  theme.screenReader = on;
  writeSetting(SR_KEY, on ? "1" : "0");
}

/** The materials are Windows 11 only; Windows 10 and Linux keep the opaque palette. */
async function micaSupported(): Promise<boolean> {
  const uaData = (navigator as Navigator & {
    userAgentData?: { getHighEntropyValues(hints: string[]): Promise<{ platform?: string; platformVersion?: string }> };
  }).userAgentData;
  if (!uaData) return false;
  try {
    const { platform, platformVersion } = await uaData.getHighEntropyValues(["platformVersion"]);
    // Windows 11 reports platformVersion 13.0.0 or higher.
    return platform === "Windows" && Number(platformVersion?.split(".")[0]) >= 13;
  } catch {
    return false;
  }
}

let micaCheck: Promise<boolean> | undefined;
let generation = 0;
let followingSystem = false;

/** Sets the tokens for the current theme and mode: `data-theme` and `data-mode` on :root. */
function applyTokens(): void {
  const def = THEMES.find((t) => t.id === theme.id)!;
  const dark = systemPrefersDark();
  theme.effective = effectiveMode(theme.id, theme.mode, dark);
  // Only the system's own stand is cached, never a manual Light or Dark.
  if (settled && theme.mode === "system") writeSetting(EFFECTIVE_KEY, dark ? "dark" : "light");
  const root = document.documentElement;
  root.dataset.theme = def.palette;
  root.dataset.mode = theme.effective;
}

/** In System, a change of the Windows colour mode (it reaches WebView2 as prefers-color-scheme) switches the tokens live. */
function followSystem(): void {
  if (followingSystem) return;
  followingSystem = true;
  try {
    matchMedia(DARK_QUERY).addEventListener("change", () => {
      settled = true;
      if (theme.mode === "system") applyTokens();
    });
  } catch {
    // No matchMedia: System stays at the value read at start.
  }
}

export async function applyTheme(id: ThemeId): Promise<void> {
  theme.id = id;
  writeSetting(STORAGE_KEY, id);
  await apply();
}

export async function setMode(mode: Mode): Promise<void> {
  theme.mode = mode;
  writeSetting(MODE_KEY, mode);
  await apply();
}

/** Tokens first (synchronously, so main.ts can call this before the first render), then the window theme and material. */
async function apply(): Promise<void> {
  const mine = ++generation;
  const id = theme.id;
  const def = THEMES.find((t) => t.id === id)!;
  const root = document.documentElement;
  applyTokens();
  followSystem();
  // shortcut: a fixed 500 ms fallback instead of detecting the first media-query update; upgrade if it ever flashes.
  settleTimer ??= setTimeout(() => {
    settled = true;
    if (theme.mode === "system") applyTokens();
  }, SETTLE_MS);
  micaCheck ??= micaSupported();
  const effect = def.effect && (await micaCheck) ? def.effect : undefined;
  if (mine !== generation) return; // a newer applyTheme or setMode call won
  try {
    await getCurrentWindow().setTheme(windowTheme(id, theme.mode, theme.effective));
  } catch {
    // The window keeps its theme; the tokens are already right.
  }
  if (mine !== generation) return;
  try {
    const win = getCurrentWindow();
    if (effect) await win.setEffects({ effects: [effect] });
    else await win.clearEffects();
    root.classList.toggle("mica-on", effect !== undefined);
    // Acrylic gets denser surface tints (app.css) so text stays readable over a bright wallpaper.
    root.classList.toggle("acrylic", effect === Effect.Acrylic);
    theme.mica = effect !== undefined;
  } catch {
    root.classList.remove("mica-on", "acrylic");
    theme.mica = false;
  }
}

/** Reads a theme token; used for xterm, which cannot take CSS variables. */
export function token(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}
