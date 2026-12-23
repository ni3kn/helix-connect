import { describe, expect, it } from "vitest";
import { compareRanked, fuzzyMatch, matchHost, rank } from "./fuzzy";

const score = (q: string, text: string) => fuzzyMatch(q, text)?.score ?? -Infinity;

describe("fuzzyMatch", () => {
  it("matches a subsequence and returns the positions", () => {
    expect(fuzzyMatch("wb", "web")).toEqual({ score: expect.any(Number), positions: [0, 2] });
    expect(fuzzyMatch("abc", "abc")?.positions).toEqual([0, 1, 2]);
  });

  it("is not case-sensitive", () => {
    expect(fuzzyMatch("WEB", "myWebHost")?.positions).toEqual([2, 3, 4]);
    expect(fuzzyMatch("web", "WEB")?.positions).toEqual([0, 1, 2]);
  });

  it("gives a bonus to word starts: the start, after a space, - _ . / and a camelCase boundary", () => {
    expect(fuzzyMatch("gp", "git push")?.positions).toEqual([0, 4]);
    expect(score("gp", "git push")).toBeGreaterThan(score("gp", "grep"));
    for (const sep of [" ", "-", "_", ".", "/"]) {
      expect(score("b", `a${sep}b`)).toBeGreaterThan(score("b", "ab"));
    }
    expect(fuzzyMatch("wh", "myWebHost")?.positions).toEqual([2, 5]);
    expect(score("h", "webHost")).toBeGreaterThan(score("h", "webhost"));
  });

  it("gives a bonus to consecutive characters", () => {
    expect(score("abc", "abcxx")).toBeGreaterThan(score("abc", "axbxc"));
  });

  it("penalises gaps, longer ones more", () => {
    expect(score("ab", "a-b")).toBeGreaterThan(score("ab", "a----b"));
    expect(score("ac", "abc")).toBeGreaterThan(score("ac", "abbbbbc"));
  });

  it("finds the best alignment, not the first one", () => {
    // Greedy would take the first a (index 1) and leave a gap.
    expect(fuzzyMatch("ab", "xa-ab")?.positions).toEqual([3, 4]);
  });

  it("returns null without a match", () => {
    expect(fuzzyMatch("xyz", "web")).toBeNull();
    expect(fuzzyMatch("webs", "web")).toBeNull();
    expect(fuzzyMatch("bw", "web")).toBeNull();
  });

  it("matches everything with an empty query, and ignores spaces in the query", () => {
    expect(fuzzyMatch("", "web")).toEqual({ score: 0, positions: [] });
    expect(fuzzyMatch("  ", "web")).toEqual({ score: 0, positions: [] });
    expect(fuzzyMatch("w b", "web")?.positions).toEqual([0, 2]);
  });

  it("scores every match above zero, also one full of gaps", () => {
    expect(score("az", `a${"x".repeat(200)}z`)).toBeGreaterThan(0);
  });
});

describe("matchHost", () => {
  it("matches the name", () => {
    expect(matchHost("web", "web01", "Prod")).toEqual({ score: expect.any(Number), name: [0, 1, 2], path: [] });
  });

  it("finds hosts by their group path", () => {
    const m = matchHost("prod", "db01", "Prod / Data");
    expect(m).not.toBeNull();
    expect(m?.path).toEqual([0, 1, 2, 3]);
    expect(m?.name).toEqual([]);
  });

  it("matches across the path and the name", () => {
    const m = matchHost("prodweb", "web01", "Prod");
    expect(m?.path).toEqual([0, 1, 2, 3]);
    expect(m?.name).toEqual([0, 1, 2]);
  });

  it("weighs a match in the name more than one in the path", () => {
    const inName = matchHost("web", "web", "Other")!.score;
    const inPath = matchHost("web", "db", "Web")!.score;
    expect(inName).toBeGreaterThan(inPath);
  });

  it("prefers the name when both match", () => {
    expect(matchHost("web", "web", "Web")).toMatchObject({ name: [0, 1, 2], path: [] });
  });

  it("returns null without a match in either", () => {
    expect(matchHost("xyz", "web", "Prod")).toBeNull();
    expect(matchHost("web", "db", "")).toBeNull();
  });
});

describe("rank", () => {
  const item = (label: string, score: number, primary = true, index = 0) => ({ label, score, primary, index });

  it("sorts by score, highest first", () => {
    expect(rank([item("a", 1, true, 0), item("b", 5, true, 1)]).map((i) => i.label)).toEqual(["b", "a"]);
  });

  it("puts the primary action before Open files at an equal score", () => {
    const files = item("web — Open files", 10, false, 0);
    const open = item("web", 10, true, 1);
    expect(rank([files, open])).toEqual([open, files]);
    // Also when the Open files label would be shorter.
    expect(rank([item("w — Open files", 10, false, 0), item("a much longer host name", 10, true, 1)])[0].primary).toBe(true);
  });

  it("puts the shorter label first, then the original order", () => {
    expect(rank([item("web-long", 3, true, 0), item("web", 3, true, 1)]).map((i) => i.label)).toEqual(["web", "web-long"]);
    expect(rank([item("bbb", 3, true, 0), item("aaa", 3, true, 1)]).map((i) => i.label)).toEqual(["bbb", "aaa"]);
  });

  it("does not change its input", () => {
    const list = [item("a", 1), item("b", 2)];
    rank(list);
    expect(list.map((i) => i.label)).toEqual(["a", "b"]);
  });

  it("compareRanked is consistent", () => {
    expect(compareRanked(item("a", 2), item("a", 1))).toBeLessThan(0);
    expect(compareRanked(item("a", 1, true, 3), item("a", 1, true, 3))).toBe(0);
  });
});
