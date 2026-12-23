// Checks that the app version is the same in the three files that hold it, and that it is a
// version an MSI accepts. Usage: node scripts/check-version.mjs [--tag <tag>]
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

/** The files that hold the version, relative to the repository root. */
export const VERSION_FILES = {
  cargo: "Cargo.toml",
  tauri: "app/src-tauri/tauri.conf.json",
  npm: "app/package.json",
};

const VERSION = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
// An MSI ProductVersion is major.minor.build with these maxima.
const LIMITS = [
  ["major", 255],
  ["minor", 255],
  ["patch", 65535],
];

/**
 * Why `version` is not a release version, or null if it is one.
 * @param {string} version
 * @returns {string | null}
 */
export function versionProblem(version) {
  const m = VERSION.exec(version);
  if (!m) {
    return `"${version}" is not a release version: use X.Y.Z with digits only, no leading zeros and no suffix (an MSI takes no prerelease version)`;
  }
  for (let i = 0; i < LIMITS.length; i++) {
    const [part, max] = LIMITS[i];
    if (Number(m[i + 1]) > max) return `"${version}": ${part} must be at most ${max} (MSI ProductVersion)`;
  }
  return null;
}

/**
 * The parts of a valid version.
 * @param {string} version
 * @returns {[number, number, number]}
 */
export function versionParts(version) {
  const m = VERSION.exec(version);
  if (!m) throw new Error(`"${version}" is not a release version`);
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

/**
 * Negative, zero or positive as `a` is lower than, equal to or higher than `b`.
 * @param {string} a
 * @param {string} b
 */
export function compareVersions(a, b) {
  const pa = versionParts(a);
  const pb = versionParts(b);
  for (let i = 0; i < 3; i++) if (pa[i] !== pb[i]) return pa[i] - pb[i];
  return 0;
}

/**
 * Where the `version` value of `[workspace.package]` sits in a Cargo.toml.
 * @param {string} text
 * @returns {{ start: number, end: number, value: string }}
 */
export function cargoVersionSpan(text) {
  const header = /^\[workspace\.package\][ \t]*\r?$/m.exec(text);
  if (!header) throw new Error("Cargo.toml has no [workspace.package] section");
  const from = header.index + header[0].length;
  const next = /^\[/m.exec(text.slice(from));
  const section = text.slice(from, next ? from + next.index : text.length);
  const line = /^version[ \t]*=[ \t]*"([^"]*)"/m.exec(section);
  if (!line) throw new Error("Cargo.toml has no version in [workspace.package]");
  const start = from + line.index + line[0].length - 1 - line[1].length;
  return { start, end: start + line[1].length, value: line[1] };
}

/**
 * The version in a JSON file's top-level `version` field.
 * @param {string} text
 * @returns {string}
 */
export function jsonVersion(text) {
  const version = JSON.parse(text).version;
  if (typeof version !== "string") throw new Error("no top-level version");
  return version;
}

/**
 * The problems with the versions read from the three files, empty if there are none.
 * @param {{ cargo: string, tauri: string, npm: string }} versions
 * @param {string} [tag] the tag being built, which must be `v<version>`
 * @returns {string[]}
 */
export function checkVersions(versions, tag) {
  const values = Object.values(versions);
  if (values.some((v) => v !== values[0])) {
    const lines = Object.entries(versions).map(([k, v]) => `  ${VERSION_FILES[k]}: ${v}`);
    return [`Versions differ:\n${lines.join("\n")}`];
  }
  const version = values[0];
  const problems = [];
  const problem = versionProblem(version);
  if (problem) problems.push(problem);
  if (tag !== undefined && tag !== `v${version}`) {
    problems.push(`Tag "${tag}" does not match version ${version}: expected "v${version}"`);
  }
  return problems;
}

/**
 * Reads the versions from the files under `root`.
 * @param {string} root the repository root
 */
export function readVersions(root) {
  const read = (/** @type {keyof typeof VERSION_FILES} */ k) => readFileSync(join(root, VERSION_FILES[k]), "utf8");
  return {
    cargo: cargoVersionSpan(read("cargo")).value,
    tauri: jsonVersion(read("tauri")),
    npm: jsonVersion(read("npm")),
  };
}

/** The repository root, two levels above this script. */
export const REPO_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

function main(argv) {
  let tag;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--tag" && i + 1 < argv.length) tag = argv[++i];
    else {
      console.error(`Unknown argument: ${argv[i]}\nUsage: check-version.mjs [--tag <tag>]`);
      return 2;
    }
  }
  const versions = readVersions(REPO_ROOT);
  const problems = checkVersions(versions, tag);
  for (const p of problems) console.error(p);
  if (problems.length > 0) return 1;
  console.log(`Version ${versions.npm} is consistent${tag === undefined ? "" : ` and matches ${tag}`}.`);
  return 0;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exitCode = main(process.argv.slice(2));
}
