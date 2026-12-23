import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { packageUrl, releasePayload } from "./release-payload.mjs";

const PACKAGE = "https://gitlab.example.com/api/v4/projects/3/packages/generic/helix/0.1.0";
// File names as Tauri makes them (measured on the runners).
const FILES = ["Helix_0.1.0_amd64.deb", "Helix_0.1.0_x64_en-US.msi", "Helix_0.1.0_amd64.AppImage"];
const NOTES = "## Changes\n\nFirst release of Helix.\n";

describe("packageUrl", () => {
  it("points at the version folder of the generic package helix", () => {
    expect(packageUrl("https://gitlab.example.com/api/v4", "3", "0.1.0")).toBe(PACKAGE);
  });
});

describe("releasePayload", () => {
  it("names the release after the version and links the three installers as packages", () => {
    expect(releasePayload({ tag: "v0.1.0", notes: NOTES, files: FILES, packageUrl: PACKAGE })).toEqual({
      tag_name: "v0.1.0",
      name: "Helix 0.1.0",
      description: NOTES,
      assets: {
        links: [
          { name: "Windows installer (MSI)", url: `${PACKAGE}/Helix_0.1.0_x64_en-US.msi`, link_type: "package" },
          { name: "Linux package (deb)", url: `${PACKAGE}/Helix_0.1.0_amd64.deb`, link_type: "package" },
          { name: "Linux AppImage", url: `${PACKAGE}/Helix_0.1.0_amd64.AppImage`, link_type: "package" },
        ],
      },
    });
  });

  it("refuses a tag that is not v<version>", () => {
    expect(() => releasePayload({ tag: "0.1.0", notes: NOTES, files: FILES, packageUrl: PACKAGE })).toThrow(
      'Tag "0.1.0" is not a release tag (v<version>)',
    );
    expect(() => releasePayload({ tag: "v0.1.0-beta", notes: NOTES, files: FILES, packageUrl: PACKAGE })).toThrow(
      'Tag "v0.1.0-beta" is not a release tag (v<version>)',
    );
  });

  it("refuses a missing or doubled installer", () => {
    expect(() => releasePayload({ tag: "v0.1.0", notes: NOTES, files: FILES.slice(0, 2), packageUrl: PACKAGE })).toThrow(
      "Expected one Linux AppImage (*.AppImage) among the uploaded files, found 0: Helix_0.1.0_amd64.deb, Helix_0.1.0_x64_en-US.msi",
    );
    expect(() =>
      releasePayload({ tag: "v0.1.0", notes: NOTES, files: [...FILES, "Helix_0.0.9_amd64.deb"], packageUrl: PACKAGE }),
    ).toThrow("Expected one Linux package (deb) (*.deb) among the uploaded files, found 2");
  });

  it("refuses an unexpected file and empty notes", () => {
    expect(() => releasePayload({ tag: "v0.1.0", notes: NOTES, files: [...FILES, "notes.txt"], packageUrl: PACKAGE })).toThrow(
      "Unexpected uploaded file notes.txt",
    );
    expect(() => releasePayload({ tag: "v0.1.0", notes: " \n", files: FILES, packageUrl: PACKAGE })).toThrow("The release notes are empty");
  });
});

describe("CLI", () => {
  let dir: string;
  const script = fileURLToPath(new URL("./release-payload.mjs", import.meta.url));

  beforeAll(() => {
    dir = mkdtempSync(join(tmpdir(), "helix-payload-"));
    writeFileSync(join(dir, "notes.md"), NOTES);
    // As the upload job writes it: one name per line, trailing newline.
    writeFileSync(join(dir, "uploaded.txt"), `${FILES.join("\n")}\n`);
  });
  afterAll(() => rmSync(dir, { recursive: true, force: true }));

  it("prints the JSON payload from the notes, the file list and the CI variables", () => {
    const out = execFileSync(process.execPath, [script, "v0.1.0", "--notes", join(dir, "notes.md"), "--files", join(dir, "uploaded.txt")], {
      env: { ...process.env, CI_API_V4_URL: "https://gitlab.example.com/api/v4", CI_PROJECT_ID: "3" },
      encoding: "utf8",
    });
    const payload = JSON.parse(out);
    expect(payload.name).toBe("Helix 0.1.0");
    expect(payload.description).toBe(NOTES);
    expect(payload.assets.links.map((l: { url: string }) => l.url)).toEqual([
      `${PACKAGE}/Helix_0.1.0_x64_en-US.msi`,
      `${PACKAGE}/Helix_0.1.0_amd64.deb`,
      `${PACKAGE}/Helix_0.1.0_amd64.AppImage`,
    ]);
  });

  it("prints usage without the arguments", () => {
    let status = 0;
    let stderr = "";
    try {
      execFileSync(process.execPath, [script, "v0.1.0"], { encoding: "utf8", stdio: "pipe" });
    } catch (e) {
      const err = e as { status: number; stderr: string };
      status = err.status;
      stderr = err.stderr;
    }
    expect(status).toBe(2);
    expect(stderr).toContain("Usage: release-payload.mjs <tag> --notes <file> --files <file>");
  });
});
