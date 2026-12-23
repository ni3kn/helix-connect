import { afterEach, describe, expect, it, vi } from "vitest";

function fakeStorage(entries: Record<string, string>): Storage {
  const map = new Map(Object.entries(entries));
  return {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
    removeItem: (k: string) => void map.delete(k),
    clear: () => map.clear(),
    key: () => null,
    get length() {
      return map.size;
    },
  };
}

describe("theme module init", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it("restores a stored screen reader mode", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-screen-reader": "1" }));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.screenReader).toBe(true);
  });

  it("defaults screen reader mode to off", async () => {
    vi.stubGlobal("localStorage", fakeStorage({}));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.screenReader).toBe(false);
  });
});

describe("mode", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it("is always dark for Graphite, Phosphor and Obsidian", async () => {
    const { effectiveMode } = await import("./theme.svelte");
    for (const id of ["graphite", "phosphor", "obsidian"] as const) {
      for (const mode of ["dark", "light", "system"] as const) {
        expect(effectiveMode(id, mode, false)).toBe("dark");
        expect(effectiveMode(id, mode, true)).toBe("dark");
      }
    }
  });

  it("follows the mode in the Mica family, and the system in System", async () => {
    const { effectiveMode } = await import("./theme.svelte");
    for (const id of ["mica", "mica-alt", "acrylic"] as const) {
      expect(effectiveMode(id, "dark", false)).toBe("dark");
      expect(effectiveMode(id, "light", true)).toBe("light");
      expect(effectiveMode(id, "system", true)).toBe("dark");
      expect(effectiveMode(id, "system", false)).toBe("light");
    }
  });

  it("gives the window the effective mode, or the system's in System", async () => {
    const { windowTheme } = await import("./theme.svelte");
    expect(windowTheme("mica", "light", "light")).toBe("light");
    expect(windowTheme("mica", "dark", "dark")).toBe("dark");
    // In System the window follows Windows itself, so WebView2's prefers-color-scheme does too.
    expect(windowTheme("acrylic", "system", "light")).toBeNull();
    expect(windowTheme("graphite", "light", "dark")).toBe("dark");
    expect(windowTheme("phosphor", "system", "dark")).toBe("dark");
    // Obsidian has no light tokens, so its title bar stays dark on a light Windows too.
    expect(windowTheme("obsidian", "light", "dark")).toBe("dark");
    expect(windowTheme("obsidian", "system", "dark")).toBe("dark");
  });

  it("knows which themes take a mode", async () => {
    const { supportsMode } = await import("./theme.svelte");
    expect(["mica", "mica-alt", "acrylic", "graphite", "phosphor", "obsidian"].map((id) => supportsMode(id as never))).toEqual([
      true,
      true,
      true,
      false,
      false,
      false,
    ]);
  });

  it("parses a stored mode, falling back to dark", async () => {
    const { parseMode } = await import("./theme.svelte");
    expect(parseMode("dark")).toBe("dark");
    expect(parseMode("light")).toBe("light");
    expect(parseMode("system")).toBe("system");
    for (const bad of [null, "", "Light", "auto", " dark"]) expect(parseMode(bad)).toBe("dark");
  });

  it("lists Obsidian last, without a window material", async () => {
    const { THEMES, parseTheme } = await import("./theme.svelte");
    expect(parseTheme("obsidian")).toBe("obsidian");
    expect(THEMES.map((t) => t.id)).toEqual(["mica", "mica-alt", "acrylic", "graphite", "phosphor", "obsidian"]);
    expect(THEMES.at(-1)).toEqual({ id: "obsidian", label: "Obsidian", palette: "obsidian" });
  });

  it("restores a stored mode and computes the effective one", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-theme": "mica", "helix-mode": "light" }));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.mode).toBe("light");
    expect(theme.effective).toBe("light");
  });

  it("keeps Graphite dark whatever mode is stored", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-theme": "graphite", "helix-mode": "light" }));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.mode).toBe("light");
    expect(theme.effective).toBe("dark");
  });

  it("reads System from prefers-color-scheme", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-mode": "system" }));
    vi.stubGlobal("matchMedia", (q: string) => ({ matches: q === "(prefers-color-scheme: dark)" ? false : true }));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.effective).toBe("light");
  });

  it("falls back to dark when the stored mode is invalid or storage is unavailable", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-mode": "sepia" }));
    vi.resetModules();
    expect((await import("./theme.svelte")).theme.mode).toBe("dark");
    vi.stubGlobal("localStorage", undefined);
    vi.resetModules();
    expect((await import("./theme.svelte")).theme.mode).toBe("dark");
  });
});

describe("system mode cache", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
    vi.resetModules();
  });

  const darkMedia = (dark: boolean) => (q: string) => ({
    matches: q === "(prefers-color-scheme: dark)" ? dark : false,
    addEventListener: () => {},
  });

  it("picks the cache before the listener has run, else the media query, else dark", async () => {
    const { systemDark } = await import("./theme.svelte");
    expect(systemDark("light", false, true)).toBe(false); // first paint: cache beats the forced-dark webview
    expect(systemDark("dark", false, false)).toBe(true);
    expect(systemDark("light", true, true)).toBe(true); // settled: the media query wins
    expect(systemDark(null, false, false)).toBe(false);
    expect(systemDark("sepia", false, false)).toBe(false); // an invalid cache is no cache
    expect(systemDark(null, false, null)).toBe(true); // no matchMedia: dark
  });

  it("starts System in the cached mode while the webview still reports dark", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-theme": "mica", "helix-mode": "system", "helix-mode-effective": "light" }));
    vi.stubGlobal("matchMedia", darkMedia(true));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.effective).toBe("light");
  });

  it("ignores the cache in a manual mode", async () => {
    vi.stubGlobal("localStorage", fakeStorage({ "helix-theme": "mica", "helix-mode": "dark", "helix-mode-effective": "light" }));
    vi.stubGlobal("matchMedia", darkMedia(false));
    vi.resetModules();
    const { theme } = await import("./theme.svelte");
    expect(theme.effective).toBe("dark");
  });

  it("does not let a manual Light or Dark overwrite the cache, but caches System once settled", async () => {
    const storage = fakeStorage({ "helix-theme": "mica", "helix-mode": "dark", "helix-mode-effective": "dark" });
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("matchMedia", darkMedia(false));
    vi.stubGlobal("document", { documentElement: { dataset: {}, classList: { toggle() {}, remove() {} } } });
    vi.useFakeTimers();
    vi.resetModules();
    const { setMode } = await import("./theme.svelte");
    await setMode("light");
    await vi.advanceTimersByTimeAsync(1000);
    expect(storage.getItem("helix-mode-effective")).toBe("dark");
    await setMode("system");
    await vi.advanceTimersByTimeAsync(1000); // the fallback timer settles
    expect(storage.getItem("helix-mode-effective")).toBe("light");
  });
});
