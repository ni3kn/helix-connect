import { afterEach, describe, expect, it, vi } from "vitest";

// Every setting of the Settings dialog is read once, when its module loads. A missing, empty or
// invalid value, or storage that is not there, falls back silently to the default.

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

const throwing = {
  getItem: () => {
    throw new Error("SecurityError");
  },
  setItem: () => {
    throw new Error("SecurityError");
  },
};

/** The loaded value of a setting with `stored` in localStorage (undefined: no entry; "throws": storage fails). */
async function load(key: string, stored: string | undefined | "throws"): Promise<unknown> {
  vi.resetModules();
  vi.stubGlobal("localStorage", stored === "throws" ? throwing : fakeStorage(stored === undefined ? {} : { [key]: stored }));
  const { theme } = await import("./theme.svelte");
  const { termSettings } = await import("./termFont.svelte");
  const read: Record<string, () => unknown> = {
    "helix-theme": () => theme.id,
    "helix-mode": () => theme.mode,
    "helix-term-theme": () => termSettings.theme,
    "helix-term-font": () => termSettings.font,
    "helix-term-size": () => termSettings.size,
  };
  return read[key]();
}

const CASES: { key: string; fallback: unknown; valid: [string, unknown][]; invalid: string[] }[] = [
  {
    key: "helix-theme",
    fallback: "mica-alt",
    valid: [
      ["mica", "mica"],
      ["acrylic", "acrylic"],
      ["phosphor", "phosphor"],
    ],
    invalid: ["", "Mica", "solarized", "mica-alt "],
  },
  {
    key: "helix-mode",
    fallback: "dark",
    valid: [
      ["light", "light"],
      ["system", "system"],
      ["dark", "dark"],
    ],
    invalid: ["", "Light", "auto", "1"],
  },
  {
    key: "helix-term-theme",
    fallback: "follow",
    valid: [
      ["dracula", "dracula"],
      ["one-half-light", "one-half-light"],
      ["follow", "follow"],
    ],
    invalid: ["", "Dracula", "solarized", "gruvbox"],
  },
  {
    key: "helix-term-font",
    fallback: "",
    valid: [
      ["Consolas", "Consolas"],
      ["  Fira Code ", "Fira Code"],
    ],
    invalid: ["", "   ", `"';{}<>\\`],
  },
  {
    key: "helix-term-size",
    fallback: 14,
    valid: [
      ["8", 8],
      ["20", 20],
      ["32", 32],
    ],
    invalid: ["", "7", "33", "14.5", "-14", "big"],
  },
];

describe("settings from localStorage", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  for (const c of CASES) {
    describe(c.key, () => {
      it("reads a valid value", async () => {
        for (const [stored, expected] of c.valid) expect(await load(c.key, stored), stored).toEqual(expected);
      });

      it("falls back to the default when the value is invalid or empty", async () => {
        for (const stored of c.invalid) expect(await load(c.key, stored), JSON.stringify(stored)).toEqual(c.fallback);
      });

      it("falls back to the default when the value is missing", async () => {
        expect(await load(c.key, undefined)).toEqual(c.fallback);
      });

      it("falls back to the default when storage is unavailable", async () => {
        expect(await load(c.key, "throws")).toEqual(c.fallback);
      });
    });
  }
});
