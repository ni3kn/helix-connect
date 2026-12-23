import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { REPO_ROOT } from "./check-version.mjs";
import { bumpTexts, jsonStringSpan, parseArgs, release, RELEASE_FILES, releaseProblems } from "./release.mjs";

const TAURI = `{\r\n\t"productName": "Helix",\r\n\t"version": "0.1.0",\r\n\t"plugins": { "x": { "version": "0.1.0" } }\r\n}\r\n`;
const NPM = `{
  "name": "helix-app",
  "private": true,
  "version": "0.1.0",
  "dependencies": { "pinned": "0.1.0" }
}
`;
// A nested "version" comes before the top-level one, and node_modules entries have their own.
const LOCK = `{
  "name": "helix-app",
  "meta": { "version": "0.1.0" },
  "version": "0.1.0",
  "lockfileVersion": 3,
  "packages": {
    "": {
      "name": "helix-app",
      "version": "0.1.0"
    },
    "node_modules/x": {
      "version": "0.1.0"
    }
  }
}
`;
const CARGO_MISSING = 'cargo is not on PATH; it updates Cargo.lock. In Git Bash: export PATH="$HOME/.cargo/bin:$PATH"';
const CARGO = `[workspace]\nmembers = ["app"]\n\n[workspace.package]\nversion = "0.1.0"\nedition = "2024"\n\n[workspace.dependencies]\nx = { version = "0.1.0" }\n`;

/** Replaces the first occurrence of `find` after `after` (the version fields expected to change). */
function replaceAfter(text: string, after: string, find: string, by: string) {
  const at = text.indexOf(find, text.indexOf(after) + after.length);
  return text.slice(0, at) + by + text.slice(at + find.length);
}

describe("jsonStringSpan", () => {
  it("finds a top-level key, not a nested one with the same name", () => {
    const span = jsonStringSpan(LOCK, ["version"]);
    expect(span.value).toBe("0.1.0");
    expect(LOCK.slice(span.start - 15, span.end + 1)).toBe('\n  "version": "0.1.0"');
  });

  it('finds packages[""].version', () => {
    const span = jsonStringSpan(LOCK, ["packages", "", "version"]);
    expect(LOCK.slice(0, span.start)).toMatch(/"": \{\n {6}"name": "helix-app",\n {6}"version": "$/);
  });

  it("skips arrays, numbers, literals and escaped quotes", () => {
    const text = '{"a": [1, {"version": "x"}], "b": "say \\"hi\\"", "c": true, "d": null, "e": -1.5e3, "version": "2.0.0"}';
    expect(jsonStringSpan(text, ["version"]).value).toBe("2.0.0");
  });

  it("fails when the path holds no string", () => {
    expect(() => jsonStringSpan('{"version": 1}', ["version"])).toThrow(/no string at version/);
    expect(() => jsonStringSpan("{}", ["packages", "", "version"])).toThrow(/no string at packages\.""\.version/);
  });
});

describe("bumpTexts", () => {
  it("changes only the version fields and keeps line endings and indentation", () => {
    const { texts, changes } = bumpTexts({ cargo: CARGO, tauri: TAURI, npm: NPM, lock: LOCK }, "0.2.0");
    expect(texts.cargo).toBe(CARGO.replace('version = "0.1.0"\nedition', 'version = "0.2.0"\nedition'));
    expect(texts.tauri).toBe(TAURI.replace('\t"version": "0.1.0"', '\t"version": "0.2.0"'));
    expect(texts.npm).toBe(NPM.replace('"version": "0.1.0"', '"version": "0.2.0"'));
    let lock = replaceAfter(LOCK, '"meta": { "version": "0.1.0" },', '"0.1.0"', '"0.2.0"');
    lock = replaceAfter(lock, '"": {', '"0.1.0"', '"0.2.0"');
    expect(texts.lock).toBe(lock);
    expect(changes).toEqual([
      { file: "Cargo.toml", from: "0.1.0", to: "0.2.0" },
      { file: "app/src-tauri/tauri.conf.json", from: "0.1.0", to: "0.2.0" },
      { file: "app/package.json", from: "0.1.0", to: "0.2.0" },
      { file: "app/package-lock.json", from: "0.1.0", to: "0.2.0" },
      { file: 'app/package-lock.json packages[""]', from: "0.1.0", to: "0.2.0" },
    ]);
  });
});

describe("parseArgs", () => {
  it("reads the version and the flags", () => {
    expect(parseArgs(["0.2.0"])).toEqual({ version: "0.2.0", dryRun: false, tagOnly: false });
    expect(parseArgs(["--dry-run", "0.2.0", "--tag-only"])).toEqual({ version: "0.2.0", dryRun: true, tagOnly: true });
  });

  it("refuses a missing version, two versions and unknown flags", () => {
    expect(() => parseArgs([])).toThrow(/Usage: npm run release -- <version> \[--dry-run\] \[--tag-only\]/);
    expect(() => parseArgs(["0.2.0", "0.3.0"])).toThrow(/Usage/);
    expect(() => parseArgs(["0.2.0", "--push"])).toThrow(/Unknown option --push/);
  });
});

describe("releaseProblems", () => {
  const ok = { clean: true, branch: "main", head: "abc", originMain: "abc", current: "0.1.0", tagLocal: false, tagRemote: false, cargo: true };

  it("passes a clean, synced main and a higher version", () => {
    expect(releaseProblems(ok, { version: "0.2.0", tagOnly: false })).toEqual([]);
    expect(releaseProblems(ok, { version: "0.1.0", tagOnly: true })).toEqual([]);
  });

  it("names every refusal", () => {
    const bad = { clean: false, branch: "feat/x", head: "abc", originMain: "def", current: "0.1.0", tagLocal: true, tagRemote: true, cargo: false };
    expect(releaseProblems(bad, { version: "0.1.0", tagOnly: false })).toEqual([
      "The working tree is not clean: commit or stash first.",
      "Not on main (on feat/x).",
      "main is not equal to origin/main after git fetch.",
      "0.1.0 is not higher than the current version 0.1.0.",
      "Tag v0.1.0 already exists locally.",
      "Tag v0.1.0 already exists on origin.",
      CARGO_MISSING,
    ]);
    expect(releaseProblems({ ...bad, cargo: false }, { version: "0.1.0", tagOnly: true })).not.toContain(CARGO_MISSING);
  });

  it("refuses an invalid version with the rule, and only that", () => {
    expect(releaseProblems(ok, { version: "1.0.0-beta", tagOnly: false })).toEqual([
      expect.stringMatching(/^"1\.0\.0-beta" is not a release version: use X\.Y\.Z/),
    ]);
    expect(releaseProblems(ok, { version: "1.256.0", tagOnly: false })).toEqual(['"1.256.0": minor must be at most 255 (MSI ProductVersion)']);
  });

  it("compares versions numerically and wants the current version with --tag-only", () => {
    expect(releaseProblems({ ...ok, current: "0.9.0" }, { version: "0.10.0", tagOnly: false })).toEqual([]);
    expect(releaseProblems(ok, { version: "0.0.9", tagOnly: false })).toEqual(["0.0.9 is not higher than the current version 0.1.0."]);
    expect(releaseProblems(ok, { version: "0.2.0", tagOnly: true })).toEqual(["--tag-only needs the current version 0.1.0, not 0.2.0."]);
  });

  it("reports a missing origin/main", () => {
    expect(releaseProblems({ ...ok, originMain: null }, { version: "0.2.0", tagOnly: false })).toEqual([
      "main is not equal to origin/main after git fetch.",
    ]);
  });
});

describe("release in a throwaway repository", () => {
  let dir: string;
  let root: string;
  let origin: string;
  let out: string[];
  let lockUpdates: number;
  const originals: Record<string, string> = {};

  const git = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
  const read = (file: string) => readFileSync(join(root, file), "utf8");
  const run = (
    version: string,
    flags: { dryRun?: boolean; tagOnly?: boolean; hasCargo?: (root: string) => boolean; updateLock?: (root: string) => void } = {},
  ) =>
    release({
      root,
      version,
      dryRun: flags.dryRun ?? false,
      tagOnly: flags.tagOnly ?? false,
      hasCargo: flags.hasCargo ?? (() => true),
      updateLock:
        flags.updateLock ??
        ((cwd: string) => {
          lockUpdates++;
          const lock = readFileSync(join(cwd, "Cargo.lock"), "utf8");
          writeFileSync(join(cwd, "Cargo.lock"), lock.replace(/version = "[^"]*"/, `version = "${version}"`));
        }),
      log: (line: string) => out.push(line),
      error: (line: string) => out.push(line),
    });

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "helix-release-test-"));
    origin = join(dir, "origin.git");
    root = join(dir, "work");
    out = [];
    lockUpdates = 0;
    git(dir, "init", "-q", "--bare", "-b", "main", origin);
    git(dir, "init", "-q", "-b", "main", root);
    for (const [k, v] of Object.entries({
      "user.name": "Test",
      "user.email": "test@example.invalid",
      "commit.gpgsign": "false",
      "tag.gpgsign": "false",
      "core.autocrlf": "false",
    })) {
      git(root, "config", k, v);
    }
    // The real files, with tauri.conf.json in CRLF to show that line endings stay.
    for (const file of [RELEASE_FILES.cargo, RELEASE_FILES.npm, RELEASE_FILES.lock]) {
      originals[file] = readFileSync(join(REPO_ROOT, file), "utf8");
    }
    originals[RELEASE_FILES.tauri] = readFileSync(join(REPO_ROOT, RELEASE_FILES.tauri), "utf8").replace(/\r?\n/g, "\r\n");
    originals["Cargo.lock"] = '[[package]]\nname = "helix-app"\nversion = "0.1.0"\n';
    mkdirSync(join(root, "app", "src-tauri"), { recursive: true });
    for (const [file, text] of Object.entries(originals)) writeFileSync(join(root, file), text);
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "init");
    git(root, "remote", "add", "origin", origin);
    git(root, "push", "-q", "origin", "main");
  });

  afterEach(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  it("bumps the version fields, commits, tags and prints the push command without pushing", () => {
    const current = JSON.parse(originals[RELEASE_FILES.npm]).version as string;
    const [maj, min] = current.split(".").map(Number);
    const next = `${maj}.${min + 1}.0`;
    expect(run(next)).toBe(0);

    const cargo = read(RELEASE_FILES.cargo);
    expect(cargo).toBe(originals[RELEASE_FILES.cargo].replace(`[workspace.package]\nversion = "${current}"`, `[workspace.package]\nversion = "${next}"`));
    expect(read(RELEASE_FILES.tauri)).toBe(originals[RELEASE_FILES.tauri].replace(`"version": "${current}"`, `"version": "${next}"`));
    expect(read(RELEASE_FILES.tauri)).toContain("\r\n");
    expect(read(RELEASE_FILES.npm)).toBe(originals[RELEASE_FILES.npm].replace(`"version": "${current}"`, `"version": "${next}"`));
    expect(read(RELEASE_FILES.lock)).toBe(
      originals[RELEASE_FILES.lock].replace(
        `"name": "helix-app",\n  "version": "${current}",`,
        `"name": "helix-app",\n  "version": "${next}",`,
      ).replace(`"": {\n      "name": "helix-app",\n      "version": "${current}",`, `"": {\n      "name": "helix-app",\n      "version": "${next}",`),
    );
    expect(lockUpdates).toBe(1);
    expect(read("Cargo.lock")).toContain(`version = "${next}"`);

    expect(git(root, "log", "-1", "--format=%B")).toBe(`chore: release ${next}`);
    expect(git(root, "status", "--porcelain")).toBe("");
    expect(git(root, "show", "--name-only", "--format=", "HEAD").split("\n").sort()).toEqual([
      "Cargo.lock",
      "Cargo.toml",
      "app/package-lock.json",
      "app/package.json",
      "app/src-tauri/tauri.conf.json",
    ]);
    expect(git(root, "cat-file", "-t", `v${next}`)).toBe("tag");
    expect(git(root, "tag", "-l", "--format=%(contents:subject)", `v${next}`)).toBe(`Helix ${next}`);
    expect(git(root, "rev-parse", `v${next}^{commit}`)).toBe(git(root, "rev-parse", "HEAD"));

    expect(out.at(-1)).toBe(`git push origin main v${next}`);
    expect(git(root, "ls-remote", "--tags", "origin")).toBe("");
    expect(git(root, "rev-parse", "origin/main")).toBe(git(root, "rev-parse", "HEAD~1"));
  });

  it("--dry-run shows the changes and writes nothing", () => {
    const head = git(root, "rev-parse", "HEAD");
    expect(run("9.0.0", { dryRun: true })).toBe(0);
    expect(out).toEqual([
      expect.stringMatching(/^Cargo\.toml: \d+\.\d+\.\d+ -> 9\.0\.0$/),
      expect.stringMatching(/^app\/src-tauri\/tauri\.conf\.json: \d+\.\d+\.\d+ -> 9\.0\.0$/),
      expect.stringMatching(/^app\/package\.json: \d+\.\d+\.\d+ -> 9\.0\.0$/),
      expect.stringMatching(/^app\/package-lock\.json: \d+\.\d+\.\d+ -> 9\.0\.0$/),
      expect.stringMatching(/^app\/package-lock\.json packages\[""\]: \d+\.\d+\.\d+ -> 9\.0\.0$/),
      "Cargo.lock: cargo update --workspace",
      'Would commit "chore: release 9.0.0" and create tag v9.0.0 ("Helix 9.0.0").',
    ]);
    for (const [file, text] of Object.entries(originals)) expect(read(file)).toBe(text);
    expect(lockUpdates).toBe(0);
    expect(git(root, "rev-parse", "HEAD")).toBe(head);
    expect(git(root, "tag", "-l")).toBe("");

    out = [];
    const current = JSON.parse(originals[RELEASE_FILES.npm]).version as string;
    expect(run(current, { dryRun: true, tagOnly: true })).toBe(0);
    expect(out).toEqual([`Would create tag v${current} ("Helix ${current}") on HEAD.`]);
    expect(git(root, "tag", "-l")).toBe("");
  });

  it("--tag-only tags HEAD with the current version and changes no files", () => {
    const current = JSON.parse(originals[RELEASE_FILES.npm]).version as string;
    const head = git(root, "rev-parse", "HEAD");
    expect(run(current, { tagOnly: true })).toBe(0);
    for (const [file, text] of Object.entries(originals)) expect(read(file)).toBe(text);
    expect(git(root, "rev-parse", "HEAD")).toBe(head);
    expect(git(root, "rev-parse", `v${current}^{commit}`)).toBe(head);
    expect(git(root, "tag", "-l", "--format=%(contents:subject)", `v${current}`)).toBe(`Helix ${current}`);
    expect(out.at(-1)).toBe(`git push origin v${current}`);
  });

  it("refuses a dirty tree, another branch, a main behind origin and existing tags", () => {
    writeFileSync(join(root, "untracked.txt"), "x");
    expect(run("9.0.0")).toBe(1);
    expect(out).toContain("The working tree is not clean: commit or stash first.");
    rmSync(join(root, "untracked.txt"));

    git(root, "switch", "-q", "-c", "feat/x");
    out = [];
    expect(run("9.0.0")).toBe(1);
    expect(out).toContain("Not on main (on feat/x).");
    git(root, "switch", "-q", "main");

    // origin/main moves on after a fetch: someone else pushed.
    const other = join(dir, "other");
    git(dir, "clone", "-q", origin, other);
    git(other, "-c", "user.name=O", "-c", "user.email=o@example.invalid", "commit", "-q", "--allow-empty", "-m", "elsewhere");
    git(other, "push", "-q", "origin", "main");
    out = [];
    expect(run("9.0.0")).toBe(1);
    expect(out).toContain("main is not equal to origin/main after git fetch.");
    git(root, "merge", "-q", "--ff-only", "origin/main");

    git(other, "tag", "v9.0.0");
    git(other, "push", "-q", "origin", "v9.0.0");
    git(root, "tag", "v9.0.0");
    out = [];
    expect(run("9.0.0")).toBe(1);
    expect(out).toEqual(expect.arrayContaining(["Tag v9.0.0 already exists locally.", "Tag v9.0.0 already exists on origin."]));
    expect(git(root, "log", "-1", "--format=%s")).toBe("elsewhere");
    for (const [file, text] of Object.entries(originals)) expect(read(file)).toBe(text);
  });

  it("refuses a release without cargo before writing anything", () => {
    const head = git(root, "rev-parse", "HEAD");
    expect(run("9.0.0", { hasCargo: () => false })).toBe(1);
    expect(out).toContain(CARGO_MISSING);
    for (const [file, text] of Object.entries(originals)) expect(read(file)).toBe(text);
    expect(lockUpdates).toBe(0);
    expect(git(root, "rev-parse", "HEAD")).toBe(head);

    out = [];
    expect(run("9.0.0", { dryRun: true, hasCargo: () => false })).toBe(1);
    expect(out).toContain(CARGO_MISSING);

    // --tag-only changes no files and does not need cargo.
    out = [];
    const current = JSON.parse(originals[RELEASE_FILES.npm]).version as string;
    expect(run(current, { tagOnly: true, hasCargo: () => false })).toBe(0);
    expect(out).not.toContain(CARGO_MISSING);
  });

  it("restores the files when cargo update fails", () => {
    const head = git(root, "rev-parse", "HEAD");
    const updateLock = (cwd: string) => {
      writeFileSync(join(cwd, "Cargo.lock"), "half-written");
      throw new Error("cargo update --workspace failed");
    };
    expect(() => run("9.0.0", { updateLock })).toThrow(/cargo update --workspace failed/);
    for (const [file, text] of Object.entries(originals)) expect(read(file)).toBe(text);
    expect(git(root, "status", "--porcelain")).toBe("");
    expect(git(root, "rev-parse", "HEAD")).toBe(head);
    expect(git(root, "tag", "-l")).toBe("");
    expect(out.at(-1)).toBe("The release was undone: the version files and Cargo.lock are back as they were.");
  });

  it("restores and unstages the files when the commit fails", () => {
    const head = git(root, "rev-parse", "HEAD");
    git(root, "config", "core.hooksPath", join(dir, "hooks"));
    mkdirSync(join(dir, "hooks"));
    writeFileSync(join(dir, "hooks", "pre-commit"), "#!/bin/sh\necho rejected >&2\nexit 1\n", { mode: 0o755 });
    expect(() => run("9.0.0")).toThrow(/git commit .* failed/);
    for (const [file, text] of Object.entries(originals)) expect(read(file)).toBe(text);
    expect(git(root, "status", "--porcelain")).toBe("");
    expect(git(root, "rev-parse", "HEAD")).toBe(head);
    expect(git(root, "tag", "-l")).toBe("");
  });

  it("prints how to restore the files when restoring them fails", () => {
    const updateLock = (cwd: string) => {
      // A directory where Cargo.lock was: writing the original text back fails.
      rmSync(join(cwd, "Cargo.lock"));
      mkdirSync(join(cwd, "Cargo.lock"));
      throw new Error("cargo update --workspace failed");
    };
    expect(() => run("9.0.0", { updateLock })).toThrow(/cargo update --workspace failed/);
    expect(out).toContain(
      "Restore the files with: git checkout HEAD -- Cargo.toml app/src-tauri/tauri.conf.json app/package.json app/package-lock.json Cargo.lock",
    );
  });

  it("finds a tag that exists only on origin", () => {
    const other = join(dir, "other");
    git(dir, "clone", "-q", origin, other);
    git(other, "tag", "v9.0.0");
    git(other, "push", "-q", "origin", "v9.0.0");
    git(root, "fetch", "-q", "--no-tags", "origin");
    expect(run("9.0.0")).toBe(1);
    expect(out).toContain("Tag v9.0.0 already exists on origin.");
  });
}, 60_000);
