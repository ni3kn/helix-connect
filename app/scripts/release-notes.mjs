// Writes the release notes for a tag as Markdown to stdout: the merge requests and direct
// feat/fix commits on main since the previous version tag.
// Usage: node scripts/release-notes.mjs <tag> [--project-url <url>] (default: $CI_PROJECT_URL)
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { REPO_ROOT } from "./check-version.mjs";

/** Subject and body, split by a unit separator, one record per commit. */
export const LOG_FORMAT = "%s%x1f%b%x1e";

const MERGE = /^Merge branch '(.+)' into 'main'$/;
const MR_REF = /^See merge request \S+!(\d+)\s*$/m;
const FEAT_OR_FIX = /^(feat|fix)(\([^)]*\))?!?:/;

/**
 * @typedef {{ subject: string, body: string }} Commit
 */

/**
 * @param {string} raw output of `git log --format=LOG_FORMAT`
 * @returns {Commit[]}
 */
export function parseLog(raw) {
  return raw
    .split("\x1e")
    .map((record) => record.replace(/^\r?\n/, ""))
    .filter((record) => record !== "")
    .map((record) => {
      const at = record.indexOf("\x1f");
      return { subject: record.slice(0, at), body: record.slice(at + 1) };
    });
}

/**
 * The notes line for one commit on main, or null if it does not belong in the notes.
 * @param {Commit} commit
 * @param {string | undefined} projectUrl
 * @returns {string | null}
 */
export function noteLine({ subject, body }, projectUrl) {
  const merge = MERGE.exec(subject);
  if (merge) {
    const first = body.split(/\r?\n/).find((line) => line.trim() !== "")?.trim();
    const title = first === undefined || MR_REF.test(first) ? merge[1] : first;
    const mr = MR_REF.exec(body);
    if (!mr) return `- ${title}`;
    const ref = projectUrl ? `[!${mr[1]}](${projectUrl}/-/merge_requests/${mr[1]})` : `!${mr[1]}`;
    return `- ${title} (${ref})`;
  }
  return FEAT_OR_FIX.test(subject) ? `- ${subject}` : null;
}

/**
 * The notes as Markdown.
 * @param {{ previousTag: string | null, commits: Commit[], projectUrl: string | undefined }} input
 *   previousTag null means the first release; commits newest first
 */
export function releaseNotes({ previousTag, commits, projectUrl }) {
  if (previousTag === null) {
    const link = projectUrl ? ` See the [merged merge requests](${projectUrl}/-/merge_requests?state=merged).` : "";
    return `## Changes\n\nFirst release of Helix.${link}\n`;
  }
  const lines = commits.map((c) => noteLine(c, projectUrl)).filter((l) => l !== null);
  if (lines.length === 0) return `## Changes\n\nNo changes since ${previousTag}.\n`;
  return `## Changes\n\n${lines.join("\n")}\n`;
}

/**
 * @param {string} cwd
 * @param {string[]} args
 */
function git(cwd, args) {
  const r = spawnSync("git", args, { cwd, encoding: "utf8" });
  return { ok: r.status === 0, out: r.stdout, err: r.stderr.trim() };
}

/**
 * The notes for `tag`, from the git history in `cwd`.
 * @param {string} tag
 * @param {{ cwd?: string, projectUrl?: string }} [opts]
 */
export function notesForTag(tag, { cwd = REPO_ROOT, projectUrl } = {}) {
  if (!git(cwd, ["rev-parse", "--verify", "--quiet", `refs/tags/${tag}`]).ok) throw new Error(`Unknown tag ${tag}`);
  const previous = git(cwd, ["describe", "--tags", "--abbrev=0", "--match", "v[0-9]*", `${tag}^`]);
  if (!previous.ok) {
    // A first release only if every other v-tag is a later one; an earlier tag that describe
    // cannot reach means cut-off history (a shallow clone), not a first release.
    const others = git(cwd, ["tag", "-l", "--no-contains", tag, "v[0-9]*"]);
    if (!others.ok) throw new Error(`git tag -l --no-contains ${tag} failed:\n${others.err}`);
    const earlier = others.out.split(/\r?\n/).filter((t) => t !== "");
    if (earlier.length > 0) {
      throw new Error(
        `No version tag found before ${tag} (git describe: ${previous.err}), but the repository has ${earlier.join(", ")}.\n` +
          "Is the clone shallow? Fetch the full history and the tags (GIT_DEPTH: 0, git fetch --tags).",
      );
    }
    return releaseNotes({ previousTag: null, commits: [], projectUrl });
  }
  const previousTag = previous.out.trim();
  const log = git(cwd, ["log", "--first-parent", `--format=${LOG_FORMAT}`, `${previousTag}..${tag}`]);
  if (!log.ok) throw new Error(`git log ${previousTag}..${tag} failed:\n${log.err}`);
  return releaseNotes({ previousTag, commits: parseLog(log.out), projectUrl });
}

function main(/** @type {string[]} */ argv) {
  let tag;
  let projectUrl = process.env.CI_PROJECT_URL || undefined;
  let usage = false;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--project-url" && i + 1 < argv.length) projectUrl = argv[++i];
    else if (tag === undefined && !argv[i].startsWith("--")) tag = argv[i];
    else usage = true;
  }
  if (tag === undefined || usage) {
    console.error("Usage: release-notes.mjs <tag> [--project-url <url>]");
    return 2;
  }
  process.stdout.write(notesForTag(tag, { projectUrl }));
  return 0;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exitCode = 1;
  }
}
