// Generates THIRD-PARTY-NOTICES.md (repo root): licences of the Rust crates in the app binary's
// dependency graph (Windows + Linux, normal deps only) and the production npm packages.
// Usage: node scripts/third-party-notices.mjs   (needs cargo, and `npm ci` in app/ done)
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const APP = join(dirname(fileURLToPath(import.meta.url)), "..");
const ROOT = join(APP, "..");
const TARGETS = ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"];
const LICENSE_FILE = /^(licen[sc]e|copying|unlicense|notice)/i;

/** @type {Map<string, {name: string, version: string, license: string, dir: string, source: string}>} */
const items = new Map(); // key: "rust|npm:name@version"
const missing = [];

function rustDeps(target) {
  const r = spawnSync("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", target], {
    cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 28,
  });
  if (r.status !== 0) throw new Error(r.stderr);
  const meta = JSON.parse(r.stdout);
  const pkgs = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const root = meta.packages.find((p) => p.name === "helix-app").id;
  const seen = new Set([root]);
  const stack = [root];
  while (stack.length) {
    for (const d of nodes.get(stack.pop()).deps) {
      if (!d.dep_kinds.some((k) => k.kind === null) || seen.has(d.pkg)) continue; // skip dev/build-only
      seen.add(d.pkg);
      stack.push(d.pkg);
    }
  }
  for (const id of seen) {
    const p = pkgs.get(id);
    if (!p.source) continue; // workspace crates: covered by LICENSE
    items.set(`rust:${p.name}@${p.version}`, {
      name: p.name, version: p.version, license: p.license ?? p.license_file ?? "UNKNOWN",
      dir: dirname(p.manifest_path), source: p.repository ?? `https://crates.io/crates/${p.name}/${p.version}`,
    });
  }
}

function npmDeps(name, from) {
  let dir = from;
  while (!existsSync(join(dir, "node_modules", name, "package.json"))) {
    const up = dirname(dirname(dir));
    if (up === dir || !dir.includes("node_modules")) { dir = join(APP); if (!existsSync(join(dir, "node_modules", name, "package.json"))) return; break; }
    dir = up;
  }
  const pdir = join(dir, "node_modules", name);
  const pj = JSON.parse(readFileSync(join(pdir, "package.json"), "utf8"));
  const key = `npm:${pj.name}@${pj.version}`;
  if (items.has(key)) return;
  items.set(key, {
    name: pj.name, version: pj.version, license: typeof pj.license === "string" ? pj.license : String(JSON.stringify(pj.license)),
    dir: pdir, source: `https://www.npmjs.com/package/${pj.name}/v/${pj.version}`,
  });
  for (const dep of Object.keys(pj.dependencies ?? {})) npmDeps(dep, pdir);
}

for (const t of TARGETS) rustDeps(t);
const appPkg = JSON.parse(readFileSync(join(APP, "package.json"), "utf8"));
for (const dep of Object.keys(appPkg.dependencies)) npmDeps(dep, APP);

// npm package without licence metadata; upstream (CrabNebula-Dev/drag-rs) is MIT.
for (const it of items.values()) if (it.name === "@crabnebula/tauri-plugin-drag" && it.license === "undefined") it.license = "MIT";

// Licence files are deduplicated: copyright lines are split off, and what remains is emitted once per
// distinct text (whitespace/case-insensitive). NOTICE files stay verbatim per package.
const COPYRIGHT = /^\s*(Copyright(?!\s+(notice|owner|holder|law|license|and|in\b|of\b|statement))|\(c\)\s*\d|©)/i;
const norm = (t) => t.replace(/\s+/g, " ").trim().toLowerCase();
const blocks = new Map(); // normalized text -> { id, text, count }
const byLicense = new Map(); // SPDX string -> Map(blockKey -> count)
for (const it of items.values()) {
  const files = readdirSync(it.dir).filter((f) => LICENSE_FILE.test(f) && statSync(join(it.dir, f)).isFile()).sort();
  it.copyright = new Set();
  it.notice = [];
  it.blocks = [];
  for (const f of files) {
    const text = readFileSync(join(it.dir, f), "utf8").replace(/\r\n/g, "\n").trim();
    if (/^notice/i.test(f)) { it.notice.push(text); continue; }
    const lines = text.split("\n");
    for (const l of lines) if (COPYRIGHT.test(l) && !/\[/.test(l)) it.copyright.add(l.trim());
    const body = lines.filter((l) => !COPYRIGHT.test(l)).join("\n").trim();
    const key = norm(body);
    if (!key) continue;
    if (!blocks.has(key)) blocks.set(key, { text: body, count: 0 });
    blocks.get(key).count++;
    it.blocks.push(key);
    const m = byLicense.get(it.license) ?? new Map();
    m.set(key, (m.get(key) ?? 0) + 1);
    byLicense.set(it.license, m);
  }
}
[...blocks.values()].sort((a, b) => b.count - a.count).forEach((b, i) => (b.id = `L${i + 1}`));
// Packages without a licence file point at the most common text for each declared SPDX id.
for (const it of items.values()) {
  if (it.blocks.length || it.notice.length) continue;
  missing.push(`${it.name}@${it.version} (${it.license})`);
  const ids = it.license.split(/[\s/()]+|\bAND\b|\bOR\b|\bWITH\b/).filter(Boolean);
  for (const id of ids) {
    const m = byLicense.get(id);
    if (m) it.blocks.push([...m].sort((a, b) => b[1] - a[1])[0][0]);
  }
  it.noFile = true;
}

const sorted = [...items.values()].sort((a, b) => a.name.localeCompare(b.name));
const mpl = sorted.filter((i) => /MPL/.test(i.license));
const out = [
  "# Third-party notices",
  "",
  "Helix includes the software listed below. Generated by `app/scripts/third-party-notices.mjs`; do not edit by hand.",
  "Each package lists its licence, source and own copyright lines; the licence texts themselves (L1, L2, ...) follow once at the end.",
  "",
];
if (mpl.length) {
  out.push("## MPL-2.0 components", "",
    "These crates are licensed under the Mozilla Public License 2.0 (text below). Their unmodified source code is available at:", "",
    ...mpl.map((i) => `- ${i.name} ${i.version}: https://crates.io/crates/${i.name}/${i.version} (${i.source})`), "");
}
out.push("## Fonts (SIL Open Font License 1.1)", "",
  "The bundled fonts come from the npm packages @fontsource/ibm-plex-mono, @fontsource/ibm-plex-sans and @fontsource/martian-mono; their copyright lines are in the package entries below and the OFL text is the block referenced there.", "");
out.push("## Packages", "");
for (const it of sorted) {
  const refs = [...new Set(it.blocks)].map((k) => blocks.get(k).id).join(", ");
  out.push(`### ${it.name} ${it.version}`, `- License: ${it.license}; source: ${it.source}`);
  if (it.noFile) out.push(`- No licence file in the published package; standard text(s) of the declared licence: ${refs || "none available"}`);
  else out.push(`- Licence text: ${refs || "see NOTICE"}`);
  for (const c of it.copyright) out.push(`- ${c}`);
  for (const n of it.notice) out.push("", "NOTICE:", "```text", n, "```");
  out.push("");
}
out.push("## Licence texts", "");
for (const b of [...blocks.values()].sort((a, c) => a.count - c.count || 0).sort((a, c) => +a.id.slice(1) - +c.id.slice(1))) {
  out.push(`### ${b.id} (used by ${b.count} package${b.count > 1 ? "s" : ""})`, "", "```text", b.text, "```", "");
}
writeFileSync(join(ROOT, "THIRD-PARTY-NOTICES.md"), out.join("\n"));
const bad = sorted.filter((i) => /GPL|AGPL|SSPL|UNKNOWN/.test(i.license) && !/LGPL.*OR|OR.*(MIT|Apache)/.test(i.license));
console.log(`${items.size} packages, ${blocks.size} distinct licence texts`);
if (missing.length) console.log("No licence file:\n  " + missing.join("\n  "));
if (bad.length) console.log("CHECK COPYLEFT/UNKNOWN:\n  " + bad.map((i) => `${i.name}@${i.version}: ${i.license}`).join("\n  "));
