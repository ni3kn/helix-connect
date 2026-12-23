// Writes the JSON body for the GitLab Releases API (POST /projects/:id/releases) to stdout:
// the release "Helix <version>" with the notes and links to the uploaded installers.
// Usage: node scripts/release-payload.mjs <tag> --notes <file> --files <file>
// The files list holds one uploaded file name per line; the package URL comes from
// $CI_API_V4_URL and $CI_PROJECT_ID.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { versionProblem } from "./check-version.mjs";

/** The installers in the order the release lists them. */
export const ASSETS = [
  { name: "Windows installer (MSI)", extension: ".msi" },
  { name: "Linux package (deb)", extension: ".deb" },
  { name: "Linux AppImage", extension: ".AppImage" },
];

/**
 * The folder of a version of the generic package `helix`.
 * @param {string} apiUrl e.g. $CI_API_V4_URL
 * @param {string} projectId
 * @param {string} version
 */
export function packageUrl(apiUrl, projectId, version) {
  return `${apiUrl}/projects/${projectId}/packages/generic/helix/${version}`;
}

/**
 * @param {{ tag: string, notes: string, files: string[], packageUrl: string }} input
 *   files: the uploaded file names; packageUrl: the folder they were uploaded to
 */
export function releasePayload({ tag, notes, files, packageUrl }) {
  const version = tag.startsWith("v") ? tag.slice(1) : "";
  if (version === "" || versionProblem(version) !== null) throw new Error(`Tag "${tag}" is not a release tag (v<version>)`);
  if (notes.trim() === "") throw new Error("The release notes are empty");
  for (const file of files) {
    if (!ASSETS.some((a) => file.endsWith(a.extension))) throw new Error(`Unexpected uploaded file ${file}`);
  }
  const links = ASSETS.map((asset) => {
    const matches = files.filter((f) => f.endsWith(asset.extension));
    if (matches.length !== 1) {
      throw new Error(
        `Expected one ${asset.name} (*${asset.extension}) among the uploaded files, found ${matches.length}: ${files.join(", ")}`,
      );
    }
    return { name: asset.name, url: `${packageUrl}/${matches[0]}`, link_type: "package" };
  });
  return { tag_name: tag, name: `Helix ${version}`, description: notes, assets: { links } };
}

function main(/** @type {string[]} */ argv) {
  let tag;
  let notesFile;
  let filesFile;
  let usage = false;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--notes" && i + 1 < argv.length) notesFile = argv[++i];
    else if (argv[i] === "--files" && i + 1 < argv.length) filesFile = argv[++i];
    else if (tag === undefined && !argv[i].startsWith("--")) tag = argv[i];
    else usage = true;
  }
  if (tag === undefined || notesFile === undefined || filesFile === undefined || usage) {
    console.error("Usage: release-payload.mjs <tag> --notes <file> --files <file>");
    return 2;
  }
  const { CI_API_V4_URL, CI_PROJECT_ID } = process.env;
  if (!CI_API_V4_URL || !CI_PROJECT_ID) throw new Error("CI_API_V4_URL and CI_PROJECT_ID must be set");
  const files = readFileSync(filesFile, "utf8")
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l !== "");
  const notes = readFileSync(notesFile, "utf8");
  const url = packageUrl(CI_API_V4_URL, CI_PROJECT_ID, tag.slice(1));
  process.stdout.write(`${JSON.stringify(releasePayload({ tag, notes, files, packageUrl: url }), null, 2)}\n`);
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
