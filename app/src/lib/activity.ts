/** Leading edge: calls `fn` at once, then ignores calls for `ms`. */
export function throttle(fn: () => void, ms: number, now: () => number = () => performance.now()): () => void {
  let last = -Infinity;
  return () => {
    const t = now();
    if (t - last < ms) return;
    last = t;
    fn();
  };
}
