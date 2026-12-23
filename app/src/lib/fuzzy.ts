// The command palette's matcher: a case-insensitive subsequence match that scores word
// starts and runs of characters, and penalises gaps. No dependency.

export interface FuzzyMatch {
  /** Higher is better; above 0 for every non-empty match. */
  score: number;
  /** The matched characters' indices in the text, ascending. */
  positions: number[];
}

const MATCH = 16;
/** At the start, after a space, - _ . / or at a camelCase boundary. */
const BONUS_WORD_START = 10;
const BONUS_CONSECUTIVE = 6;
const GAP_START = 3;
const GAP_EXTEND = 1;

const SEPARATORS = new Set([" ", "-", "_", ".", "/"]);

function isLower(ch: string): boolean {
  return ch !== ch.toUpperCase() && ch === ch.toLowerCase();
}

function isUpper(ch: string): boolean {
  return ch !== ch.toLowerCase() && ch === ch.toUpperCase();
}

function wordStart(text: string, i: number): boolean {
  if (i === 0) return true;
  const prev = text[i - 1];
  return SEPARATORS.has(prev) || (isLower(prev) && isUpper(text[i]));
}

/**
 * The best match of `query` in `text`, or null. Whitespace in the query is ignored, so
 * "prod web" finds "Prod / web01". Every alignment is weighed (not just the first one):
 * per matched character MATCH, plus a bonus at a word start and for following the
 * previous match directly, minus a penalty that grows with each gap between matches.
 */
export function fuzzyMatch(query: string, text: string): FuzzyMatch | null {
  const q = [...query.replace(/\s+/g, "")].map((c) => c.toLowerCase());
  const m = q.length;
  const n = text.length;
  if (m === 0) return { score: 0, positions: [] };
  if (m > n) return null;
  const lower = Array.from({ length: n }, (_, j) => text[j].toLowerCase());
  const bonus = Array.from({ length: n }, (_, j) => (wordStart(text, j) ? BONUS_WORD_START : 0));

  // score[i][j]: the best score with query[i] matched at text[j]; from[i][j]: where query[i-1] was.
  const score = Array.from({ length: m }, () => new Float64Array(n).fill(-Infinity));
  const from = Array.from({ length: m }, () => new Int32Array(n).fill(-1));
  for (let j = 0; j < n; j++) if (lower[j] === q[0]) score[0][j] = MATCH + bonus[j];
  for (let i = 1; i < m; i++) {
    const prev = score[i - 1];
    const cur = score[i];
    // The best predecessor with at least one character in between, penalty included.
    let gap = -Infinity;
    let gapFrom = -1;
    for (let j = i; j < n; j++) {
      if (j >= 2) {
        gap -= GAP_EXTEND;
        const opened = prev[j - 2] - GAP_START;
        if (opened > gap) {
          gap = opened;
          gapFrom = j - 2;
        }
      }
      if (lower[j] !== q[i]) continue;
      let best = prev[j - 1] + BONUS_CONSECUTIVE;
      let k = j - 1;
      if (gap > best) {
        best = gap;
        k = gapFrom;
      }
      if (best === -Infinity) continue;
      cur[j] = best + MATCH + bonus[j];
      from[i][j] = k;
    }
  }
  let end = -1;
  let best = -Infinity;
  for (let j = 0; j < n; j++) {
    if (score[m - 1][j] > best) {
      best = score[m - 1][j];
      end = j;
    }
  }
  if (end === -1) return null;
  const positions: number[] = new Array(m);
  for (let i = m - 1, j = end; i >= 0; i--) {
    positions[i] = j;
    j = from[i][j];
  }
  // Long gaps can push the sum below zero; any match still beats none.
  return { score: Math.max(1, best), positions };
}

/** A match in the group path counts for this much of one in the name. */
export const PATH_WEIGHT = 0.5;
const PATH_JOIN = " / ";

export interface HostMatch {
  score: number;
  /** Matched indices in the name and in the path. */
  name: number[];
  path: number[];
}

/**
 * A host matched on its name and its group path ("Prod / Web"). A match in the name
 * weighs more; a match in the path, or across the path and the name, counts for
 * PATH_WEIGHT, so searching for a group's name finds the hosts under it.
 */
export function matchHost(query: string, name: string, path: string): HostMatch | null {
  const inName = fuzzyMatch(query, name);
  let result: HostMatch | null = inName ? { score: inName.score, name: inName.positions, path: [] } : null;
  if (!path) return result;
  const joined = fuzzyMatch(query, path + PATH_JOIN + name);
  if (!joined) return result;
  const score = joined.score * PATH_WEIGHT;
  if (result && result.score >= score) return result;
  const offset = path.length + PATH_JOIN.length;
  result = {
    score,
    name: joined.positions.filter((p) => p >= offset).map((p) => p - offset),
    path: joined.positions.filter((p) => p < path.length),
  };
  return result;
}

export interface Ranked {
  score: number;
  /** False for an "Open files" row. */
  primary: boolean;
  label: string;
  /** The original order. */
  index: number;
}

/** Score (high first), then the primary action before Open files, the shorter label, the original order. */
export function compareRanked(a: Ranked, b: Ranked): number {
  return (
    b.score - a.score ||
    Number(b.primary) - Number(a.primary) ||
    a.label.length - b.label.length ||
    a.index - b.index
  );
}

/** A sorted copy. */
export function rank<T extends Ranked>(items: readonly T[]): T[] {
  return [...items].sort(compareRanked);
}
