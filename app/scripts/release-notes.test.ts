import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { LOG_FORMAT, noteLine, notesForTag, parseLog, releaseNotes } from "./release-notes.mjs";

const URL = "https://gitlab.example.com/ni3kn/helix";

// Literal subjects and bodies from `git log --first-parent main` (merges of !23, !24, !25 and
// older direct commits on main). A change in GitLab's merge-commit format turns these red.
const MR25 = { subject: "Merge branch 'feat/splits' into 'main'", body: "Split panes (plan 15, step 10b)\n\nSee merge request ni3kn/helix!25\n" };
const MR24 = {
  subject: "Merge branch 'feat/polish-ui' into 'main'",
  body: "UI/UX polish: command palette, settings, light mode, terminal themes, resizable sidebar\n\nSee merge request ni3kn/helix!24\n",
};
const MR23 = { subject: "Merge branch 'feat/sync' into 'main'", body: "Vault sync via Git (step 9)\n\nSee merge request ni3kn/helix!23\n" };
const MR15 = { subject: "Merge branch 'feat/docker-env' into 'main'", body: "feat: Docker containers in the host tree (step 6a)\n\nSee merge request ni3kn/helix!15\n" };
// Older direct commits on main (their bodies are trailers only, left out here).
const INITIAL_MERGE = { subject: "chore: merge gitlab initial commit", body: "" };
const DOCS = { subject: "docs: add Helix design spec", body: "" };

describe("parseLog", () => {
  it("splits the records of LOG_FORMAT into subject and body", () => {
    const raw = `${MR25.subject}\x1f${MR25.body}\x1e\n${DOCS.subject}\x1f\x1e\n`;
    expect(parseLog(raw)).toEqual([MR25, DOCS]);
    expect(parseLog("")).toEqual([]);
  });

  it("uses a format with unit and record separators", () => {
    expect(LOG_FORMAT).toBe("%s%x1f%b%x1e");
  });
});

describe("noteLine", () => {
  it("turns a merge into its MR title with a link", () => {
    expect(noteLine(MR25, URL)).toBe(`- Split panes (plan 15, step 10b) ([!25](${URL}/-/merge_requests/25))`);
    expect(noteLine(MR24, URL)).toBe(
      `- UI/UX polish: command palette, settings, light mode, terminal themes, resizable sidebar ([!24](${URL}/-/merge_requests/24))`,
    );
    expect(noteLine(MR15, URL)).toBe(`- feat: Docker containers in the host tree (step 6a) ([!15](${URL}/-/merge_requests/15))`);
  });

  it("writes a plain !N without a project URL", () => {
    expect(noteLine(MR23, undefined)).toBe("- Vault sync via Git (step 9) (!23)");
  });

  it("uses the branch name when the merge has no title", () => {
    const bare = { subject: "Merge branch 'feat/x' into 'main'", body: "See merge request ni3kn/helix!26\n" };
    expect(noteLine(bare, URL)).toBe(`- feat/x ([!26](${URL}/-/merge_requests/26))`);
    expect(noteLine({ subject: bare.subject, body: "\n\n" }, URL)).toBe("- feat/x");
  });

  it("keeps direct feat and fix commits and drops the rest", () => {
    expect(noteLine({ subject: "feat: release notes", body: "" }, URL)).toBe("- feat: release notes");
    expect(noteLine({ subject: "feat(ui): version in settings", body: "x" }, URL)).toBe("- feat(ui): version in settings");
    expect(noteLine({ subject: "fix!: breaking fix", body: "" }, URL)).toBe("- fix!: breaking fix");
    for (const subject of ["docs: x", "chore: x", "test: x", "refactor: x", "ci: x", "chore: release 0.2.0", "featured: x", "fixup! feat: x"]) {
      expect(noteLine({ subject, body: "" }, URL)).toBeNull();
    }
    expect(noteLine(INITIAL_MERGE, URL)).toBeNull();
    expect(noteLine(DOCS, URL)).toBeNull();
  });
});

describe("releaseNotes", () => {
  it("lists the changes newest first under a heading", () => {
    expect(releaseNotes({ previousTag: "v0.1.0", commits: [MR25, DOCS, MR24, { subject: "chore: release 0.1.1", body: "" }, MR23], projectUrl: URL })).toBe(
      [
        "## Changes",
        "",
        `- Split panes (plan 15, step 10b) ([!25](${URL}/-/merge_requests/25))`,
        `- UI/UX polish: command palette, settings, light mode, terminal themes, resizable sidebar ([!24](${URL}/-/merge_requests/24))`,
        `- Vault sync via Git (step 9) ([!23](${URL}/-/merge_requests/23))`,
        "",
      ].join("\n"),
    );
  });

  it("says so when nothing changed", () => {
    expect(releaseNotes({ previousTag: "v0.1.0", commits: [DOCS, { subject: "chore: release 0.1.1", body: "" }], projectUrl: URL })).toBe(
      "## Changes\n\nNo changes since v0.1.0.\n",
    );
  });

  it("writes no list for the first release", () => {
    expect(releaseNotes({ previousTag: null, commits: [MR25, MR24], projectUrl: URL })).toBe(
      `## Changes\n\nFirst release of Helix. See the [merged merge requests](${URL}/-/merge_requests?state=merged).\n`,
    );
    expect(releaseNotes({ previousTag: null, commits: [], projectUrl: undefined })).toBe("## Changes\n\nFirst release of Helix.\n");
  });
});

describe("notesForTag in a throwaway repository", () => {
  let dir: string;
  const git = (...args: string[]) => execFileSync("git", args, { cwd: dir, encoding: "utf8" }).trim();
  const commit = (subject: string, body = "") => {
    writeFileSync(join(dir, "f.txt"), `${subject}\n`);
    git("add", "f.txt");
    git("commit", "-q", "-m", body ? `${subject}\n\n${body}` : subject);
  };
  /** A branch with one commit, merged into main the way GitLab does it. */
  const merge = (m: { subject: string; body: string }) => {
    const branch = /'(.+)' into/.exec(m.subject)![1];
    git("switch", "-q", "-c", branch);
    commit(`work on ${branch}`);
    git("switch", "-q", "main");
    git("merge", "-q", "--no-ff", "-m", `${m.subject}\n\n${m.body}`, branch);
  };

  beforeAll(() => {
    dir = mkdtempSync(join(tmpdir(), "helix-notes-test-"));
    git("init", "-q", "-b", "main");
    for (const [k, v] of Object.entries({ "user.name": "Test", "user.email": "test@example.invalid", "commit.gpgsign": "false", "tag.gpgsign": "false" })) {
      git("config", k, v);
    }
    commit(DOCS.subject);
    merge(MR23);
    git("tag", "-a", "v0.1.0", "-m", "Helix 0.1.0");
    merge(MR24);
    commit("fix(ui): a direct fix");
    git("tag", "not-a-version");
    merge(MR25);
    commit("chore: release 0.2.0");
    git("tag", "-a", "v0.2.0", "-m", "Helix 0.2.0");
    commit("docs: only docs");
    git("tag", "-a", "v0.2.1", "-m", "Helix 0.2.1");
  });

  afterAll(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  it("takes the commits since the previous v-tag, merges by their first parent only", () => {
    expect(notesForTag("v0.2.0", { cwd: dir, projectUrl: URL })).toBe(
      [
        "## Changes",
        "",
        `- Split panes (plan 15, step 10b) ([!25](${URL}/-/merge_requests/25))`,
        "- fix(ui): a direct fix",
        `- UI/UX polish: command palette, settings, light mode, terminal themes, resizable sidebar ([!24](${URL}/-/merge_requests/24))`,
        "",
      ].join("\n"),
    );
  });

  it("treats a tag without an earlier v-tag as the first release", () => {
    expect(notesForTag("v0.1.0", { cwd: dir, projectUrl: URL })).toBe(
      `## Changes\n\nFirst release of Helix. See the [merged merge requests](${URL}/-/merge_requests?state=merged).\n`,
    );
  });

  it("reports no changes", () => {
    expect(notesForTag("v0.2.1", { cwd: dir, projectUrl: URL })).toBe("## Changes\n\nNo changes since v0.2.0.\n");
  });

  it("fails on an unknown tag", () => {
    expect(() => notesForTag("v9.9.9", { cwd: dir, projectUrl: URL })).toThrow(/v9\.9\.9/);
  });
}, 60_000);

describe("notesForTag when an earlier v-tag is out of reach", () => {
  let dir: string;
  const git = (...args: string[]) => execFileSync("git", args, { cwd: dir, encoding: "utf8" }).trim();

  beforeAll(() => {
    dir = mkdtempSync(join(tmpdir(), "helix-notes-cut-test-"));
    git("init", "-q", "-b", "main");
    for (const [k, v] of Object.entries({ "user.name": "Test", "user.email": "test@example.invalid", "commit.gpgsign": "false", "tag.gpgsign": "false" })) {
      git("config", k, v);
    }
    git("commit", "-q", "--allow-empty", "-m", "feat: first");
    git("tag", "-a", "v0.1.0", "-m", "Helix 0.1.0");
    // History cut off below v0.2.0, as in a shallow clone: describe cannot reach v0.1.0.
    git("switch", "-q", "--orphan", "cut");
    git("commit", "-q", "--allow-empty", "-m", "feat: second");
    git("commit", "-q", "--allow-empty", "-m", "chore: release 0.2.0");
    git("tag", "-a", "v0.2.0", "-m", "Helix 0.2.0");
  });

  afterAll(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  it("fails instead of writing first-release notes", () => {
    expect(() => notesForTag("v0.2.0", { cwd: dir, projectUrl: URL })).toThrow(/No version tag found before v0\.2\.0.*v0\.1\.0/s);
  });
}, 60_000);
