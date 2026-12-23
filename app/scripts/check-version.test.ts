import { describe, expect, it } from "vitest";
import { cargoVersionSpan, checkVersions, compareVersions, jsonVersion, readVersions, REPO_ROOT, versionProblem } from "./check-version.mjs";

const CARGO = `[workspace]
resolver = "2"
members = ["app/src-tauri"]

[workspace.package]
version = "0.1.0"
edition = "2024"

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
`;

describe("versionProblem", () => {
  it.each(["0.1.0", "1.0.0", "10.20.30", "255.255.65535"])("accepts %s", (v) => {
    expect(versionProblem(v)).toBeNull();
  });

  it.each(["1.0.0-beta", "1.0.0+build", "01.0.0", "1.02.0", "1.0", "1.0.0.0", "v1.0.0", ""])("refuses %s with the rule", (v) => {
    expect(versionProblem(v)).toMatch(/use X\.Y\.Z with digits only, no leading zeros and no suffix/);
  });

  it("refuses a major or minor above 255 and a patch above 65535", () => {
    expect(versionProblem("256.0.0")).toBe('"256.0.0": major must be at most 255 (MSI ProductVersion)');
    expect(versionProblem("1.256.0")).toBe('"1.256.0": minor must be at most 255 (MSI ProductVersion)');
    expect(versionProblem("1.0.65536")).toBe('"1.0.65536": patch must be at most 65535 (MSI ProductVersion)');
  });
});

describe("compareVersions", () => {
  it("compares numerically, not as text", () => {
    expect(compareVersions("0.10.0", "0.9.0")).toBeGreaterThan(0);
    expect(compareVersions("0.1.0", "0.1.0")).toBe(0);
    expect(compareVersions("1.0.0", "1.0.1")).toBeLessThan(0);
  });
});

describe("cargoVersionSpan", () => {
  it("finds the version of [workspace.package], not a dependency version", () => {
    const span = cargoVersionSpan(CARGO);
    expect(span.value).toBe("0.1.0");
    expect(CARGO.slice(span.start, span.end)).toBe("0.1.0");
    expect(CARGO.slice(span.start - 12, span.start)).toBe('\nversion = "');
  });

  it("works with CRLF line endings", () => {
    const crlf = CARGO.replace(/\n/g, "\r\n");
    const span = cargoVersionSpan(crlf);
    expect(crlf.slice(span.start, span.end)).toBe("0.1.0");
  });

  it("fails without a [workspace.package] version", () => {
    expect(() => cargoVersionSpan('[package]\nversion = "1.0.0"\n')).toThrow(/no \[workspace\.package\] section/);
    expect(() => cargoVersionSpan('[workspace.package]\nedition = "2024"\n[x]\nversion = "1.0.0"\n')).toThrow(/no version/);
  });
});

describe("jsonVersion", () => {
  it("reads the top-level version", () => {
    expect(jsonVersion('{ "name": "x", "version": "0.1.0" }')).toBe("0.1.0");
    expect(() => jsonVersion('{ "name": "x" }')).toThrow(/no top-level version/);
  });
});

describe("checkVersions", () => {
  const same = { cargo: "0.1.0", tauri: "0.1.0", npm: "0.1.0" };

  it("passes equal, valid versions", () => {
    expect(checkVersions(same)).toEqual([]);
  });

  it("names the value of each file when they differ", () => {
    expect(checkVersions({ ...same, tauri: "0.2.0" })).toEqual([
      "Versions differ:\n  Cargo.toml: 0.1.0\n  app/src-tauri/tauri.conf.json: 0.2.0\n  app/package.json: 0.1.0",
    ]);
  });

  it("refuses an equal version that breaks the rule", () => {
    expect(checkVersions({ cargo: "1.0.0-rc1", tauri: "1.0.0-rc1", npm: "1.0.0-rc1" })).toEqual([
      expect.stringMatching(/^"1\.0\.0-rc1" is not a release version/),
    ]);
  });

  it("checks the tag against the version", () => {
    expect(checkVersions(same, "v0.1.0")).toEqual([]);
    expect(checkVersions(same, "v0.2.0")).toEqual(['Tag "v0.2.0" does not match version 0.1.0: expected "v0.1.0"']);
    expect(checkVersions(same, "0.1.0")).toEqual(['Tag "0.1.0" does not match version 0.1.0: expected "v0.1.0"']);
  });
});

describe("readVersions", () => {
  it("reads the same version from the repository's three files", () => {
    const v = readVersions(REPO_ROOT);
    expect(v.tauri).toBe(v.cargo);
    expect(v.npm).toBe(v.cargo);
  });
});
