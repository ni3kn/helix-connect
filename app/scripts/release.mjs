// Sets a new app version, commits and tags it; the push is left to you.
// Usage: npm run release -- <version> [--dry-run] [--tag-only]
import { execFileSync, spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { cargoVersionSpan, checkVersions, compareVersions, REPO_ROOT, VERSION_FILES, versionProblem } from "./check-version.mjs";

/** The files the release changes, relative to the repository root (Cargo.lock comes from cargo). */
export const RELEASE_FILES = { ...VERSION_FILES, lock: "app/package-lock.json" };

const USAGE = "Usage: npm run release -- <version> [--dry-run] [--tag-only]";

const CARGO_MISSING = 'cargo is not on PATH; it updates Cargo.lock. In Git Bash: export PATH="$HOME/.cargo/bin:$PATH"';

/**
 * Where the string value at `path` sits in a JSON text (the span between the quotes).
 * @param {string} text
 * @param {string[]} path object keys from the top
 * @returns {{ start: number, end: number, value: string }}
 */
export function jsonStringSpan(text, path) {
  let i = 0;
  const fail = () => {
    throw new Error(`Invalid JSON at offset ${i}`);
  };
  const ws = () => {
    while (i < text.length && " \t\r\n".includes(text[i])) i++;
  };
  const string = () => {
    if (text[i] !== '"') fail();
    const start = i++;
    while (text[i] !== '"') {
      if (i >= text.length) fail();
      i += text[i] === "\\" ? 2 : 1;
    }
    i++;
    return { start, end: i, value: /** @type {string} */ (JSON.parse(text.slice(start, i))) };
  };
  /**
   * Skips one value; returns the span of the string at the rest of `want`, if it is in there.
   * @param {string[] | null} want
   * @returns {{ start: number, end: number, value: string } | null}
   */
  const value = (want) => {
    ws();
    let found = null;
    const c = text[i];
    if (c === "{" || c === "[") {
      const close = c === "{" ? "}" : "]";
      i++;
      ws();
      if (text[i] === close) {
        i++;
        return null;
      }
      for (;;) {
        let sub = null;
        if (c === "{") {
          ws();
          const key = string();
          ws();
          if (text[i++] !== ":") fail();
          if (want && want.length > 0 && key.value === want[0]) sub = want.slice(1);
        }
        const r = value(sub);
        if (r && !found) found = r;
        ws();
        if (text[i] === ",") i++;
        else if (text[i++] === close) return found;
        else fail();
      }
    }
    if (c === '"') {
      const s = string();
      return want && want.length === 0 ? { start: s.start + 1, end: s.end - 1, value: s.value } : null;
    }
    const start = i;
    while (i < text.length && !",]} \t\r\n".includes(text[i])) i++;
    if (i === start) fail();
    return null;
  };
  const span = value(path);
  if (!span) throw new Error(`no string at ${path.map((k) => (/^[\w-]+$/.test(k) ? k : JSON.stringify(k))).join(".")}`);
  return span;
}

/**
 * @param {string} text
 * @param {{ start: number, end: number }} span
 * @param {string} value
 */
function replaceSpan(text, span, value) {
  return text.slice(0, span.start) + value + text.slice(span.end);
}

/**
 * Sets `version` in the texts of the four files; everything but the version fields stays as it is.
 * @param {{ cargo: string, tauri: string, npm: string, lock: string }} texts
 * @param {string} version
 */
export function bumpTexts(texts, version) {
  /** @type {{ file: string, from: string, to: string }[]} */
  const changes = [];
  const cargoSpan = cargoVersionSpan(texts.cargo);
  changes.push({ file: RELEASE_FILES.cargo, from: cargoSpan.value, to: version });
  const json = (/** @type {string} */ text, /** @type {string} */ file, /** @type {string[]} */ path, label = file) => {
    const span = jsonStringSpan(text, path);
    changes.push({ file: label, from: span.value, to: version });
    return replaceSpan(text, span, version);
  };
  const tauri = json(texts.tauri, RELEASE_FILES.tauri, ["version"]);
  const npm = json(texts.npm, RELEASE_FILES.npm, ["version"]);
  // Both lock fields; the second is found again in the text with the first already changed.
  let lock = json(texts.lock, RELEASE_FILES.lock, ["version"]);
  lock = json(lock, RELEASE_FILES.lock, ["packages", "", "version"], `${RELEASE_FILES.lock} packages[""]`);
  return { texts: { cargo: replaceSpan(texts.cargo, cargoSpan, version), tauri, npm, lock }, changes };
}

/**
 * @param {string[]} argv
 * @returns {{ version: string, dryRun: boolean, tagOnly: boolean }}
 */
export function parseArgs(argv) {
  let version;
  let dryRun = false;
  let tagOnly = false;
  for (const arg of argv) {
    if (arg === "--dry-run") dryRun = true;
    else if (arg === "--tag-only") tagOnly = true;
    else if (arg.startsWith("--")) throw new Error(`Unknown option ${arg}\n${USAGE}`);
    else if (version === undefined) version = arg;
    else throw new Error(USAGE);
  }
  if (version === undefined) throw new Error(USAGE);
  return { version, dryRun, tagOnly };
}

/**
 * Why the release cannot go ahead, empty if it can.
 * @param {{ clean: boolean, branch: string, head: string, originMain: string | null, current: string, tagLocal: boolean, tagRemote: boolean, cargo: boolean }} state
 * @param {{ version: string, tagOnly: boolean }} opts
 * @returns {string[]}
 */
export function releaseProblems(state, { version, tagOnly }) {
  const invalid = versionProblem(version);
  if (invalid) return [invalid];
  const problems = [];
  if (!state.clean) problems.push("The working tree is not clean: commit or stash first.");
  if (state.branch !== "main") problems.push(`Not on main (on ${state.branch}).`);
  if (state.originMain !== state.head) problems.push("main is not equal to origin/main after git fetch.");
  if (tagOnly) {
    if (version !== state.current) problems.push(`--tag-only needs the current version ${state.current}, not ${version}.`);
  } else if (compareVersions(version, state.current) <= 0) {
    problems.push(`${version} is not higher than the current version ${state.current}.`);
  }
  if (state.tagLocal) problems.push(`Tag v${version} already exists locally.`);
  if (state.tagRemote) problems.push(`Tag v${version} already exists on origin.`);
  if (!tagOnly && !state.cargo) problems.push(CARGO_MISSING);
  return problems;
}

/**
 * Runs git in `cwd`; returns trimmed stdout, or null when `allowFail` and git exits non-zero.
 * @param {string} cwd
 * @param {string[]} args
 * @param {boolean} [allowFail]
 */
function git(cwd, args, allowFail = false) {
  const r = spawnSync("git", args, { cwd, encoding: "utf8" });
  if (r.status !== 0) {
    if (allowFail) return null;
    throw new Error(`git ${args.join(" ")} failed:\n${r.stderr.trim()}`);
  }
  return r.stdout.trim();
}

/** @param {string} root */
function defaultHasCargo(root) {
  return spawnSync("cargo", ["--version"], { cwd: root, stdio: "ignore" }).status === 0;
}

/** @param {string} root */
function defaultUpdateLock(root) {
  execFileSync("cargo", ["update", "--workspace"], { cwd: root, stdio: "inherit" });
}

/**
 * The release itself; returns the exit code.
 * @param {{ root?: string, version: string, dryRun: boolean, tagOnly: boolean,
 *   hasCargo?: (root: string) => boolean, updateLock?: (root: string) => void,
 *   log?: (line: string) => void, error?: (line: string) => void }} opts
 */
export function release({
  root = REPO_ROOT,
  version,
  dryRun,
  tagOnly,
  hasCargo = defaultHasCargo,
  updateLock = defaultUpdateLock,
  log = console.log,
  error = console.error,
}) {
  const read = (/** @type {string} */ file) => readFileSync(join(root, file), "utf8");
  const texts = { cargo: read(RELEASE_FILES.cargo), tauri: read(RELEASE_FILES.tauri), npm: read(RELEASE_FILES.npm), lock: read(RELEASE_FILES.lock) };
  const versions = { cargo: cargoVersionSpan(texts.cargo).value, tauri: JSON.parse(texts.tauri).version, npm: JSON.parse(texts.npm).version };
  const inconsistent = checkVersions(versions);
  if (inconsistent.length > 0) {
    for (const p of inconsistent) error(p);
    return 1;
  }

  git(root, ["fetch", "--quiet", "origin"]);
  const tag = `v${version}`;
  const state = {
    clean: git(root, ["status", "--porcelain"]) === "",
    branch: /** @type {string} */ (git(root, ["rev-parse", "--abbrev-ref", "HEAD"])),
    head: /** @type {string} */ (git(root, ["rev-parse", "HEAD"])),
    originMain: git(root, ["rev-parse", "--verify", "--quiet", "refs/remotes/origin/main"], true),
    current: versions.npm,
    tagLocal: git(root, ["rev-parse", "--verify", "--quiet", `refs/tags/${tag}`], true) !== null,
    tagRemote: git(root, ["ls-remote", "--tags", "origin", `refs/tags/${tag}`]) !== "",
    cargo: tagOnly || hasCargo(root),
  };
  const problems = releaseProblems(state, { version, tagOnly });

  if (dryRun) {
    if (!tagOnly && !versionProblem(version)) {
      for (const c of bumpTexts(texts, version).changes) log(`${c.file}: ${c.from} -> ${c.to}`);
      log("Cargo.lock: cargo update --workspace");
      log(`Would commit "chore: release ${version}" and create tag ${tag} ("Helix ${version}").`);
    } else if (tagOnly) {
      log(`Would create tag ${tag} ("Helix ${version}") on HEAD.`);
    }
    for (const p of problems) error(p);
    return problems.length > 0 ? 1 : 0;
  }
  if (problems.length > 0) {
    for (const p of problems) error(p);
    return 1;
  }

  if (!tagOnly) {
    const files = [...Object.values(RELEASE_FILES), "Cargo.lock"];
    const originals = {
      [RELEASE_FILES.cargo]: texts.cargo,
      [RELEASE_FILES.tauri]: texts.tauri,
      [RELEASE_FILES.npm]: texts.npm,
      [RELEASE_FILES.lock]: texts.lock,
      "Cargo.lock": read("Cargo.lock"),
    };
    const bumped = bumpTexts(texts, version).texts;
    try {
      writeFileSync(join(root, RELEASE_FILES.cargo), bumped.cargo);
      writeFileSync(join(root, RELEASE_FILES.tauri), bumped.tauri);
      writeFileSync(join(root, RELEASE_FILES.npm), bumped.npm);
      writeFileSync(join(root, RELEASE_FILES.lock), bumped.lock);
      updateLock(root);
      git(root, ["add", "--", ...files]);
      git(root, ["commit", "--quiet", "-m", `chore: release ${version}`]);
    } catch (e) {
      // The tree was clean, so putting back the texts read above undoes the release.
      try {
        for (const file of files) writeFileSync(join(root, file), originals[file]);
        git(root, ["reset", "--quiet", "--", ...files]);
        error("The release was undone: the version files and Cargo.lock are back as they were.");
      } catch {
        error(`Restore the files with: git checkout HEAD -- ${files.join(" ")}`);
      }
      throw e;
    }
  }
  git(root, ["tag", "-a", tag, "-m", `Helix ${version}`]);
  log(tagOnly ? `Created tag ${tag} on HEAD. Push it with:` : `Created commit "chore: release ${version}" and tag ${tag}. Push both with:`);
  log(tagOnly ? `git push origin ${tag}` : `git push origin main ${tag}`);
  return 0;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    process.exitCode = release(parseArgs(process.argv.slice(2)));
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exitCode = 2;
  }
}
