export interface JobState {
  label: string;
  status: "queued" | "running" | "done" | "failed" | "cancelled";
  failed: number;
  error: string | null;
}

/**
 * What a screen reader should hear when a job changes. `prev` is the job as
 * last seen (undefined if new). Progress is never announced, only transitions.
 */
export function transferAnnouncement(prev: JobState | undefined, next: JobState): string | null {
  if (prev && prev.status === next.status) return null;
  switch (next.status) {
    case "queued":
    case "running":
      return prev ? null : `${next.label} started`;
    case "done":
      return `${next.label} finished`;
    case "failed": {
      const reason = next.error ?? `${next.failed} ${next.failed === 1 ? "item" : "items"} failed`;
      return `${next.label} failed: ${reason}`;
    }
    case "cancelled":
      return `${next.label} cancelled`;
  }
}

/**
 * Feeds a live region without losing messages: texts that arrive before the
 * region is updated are joined, and the region is cleared first so the same
 * text is read again.
 */
export function createAnnouncer(
  set: (text: string) => void,
  defer: (fn: () => void) => void = (fn) => setTimeout(fn, 0),
): (text: string) => void {
  let pending: string[] = [];
  return (text) => {
    pending.push(text);
    if (pending.length > 1) return;
    set("");
    defer(() => {
      const joined = pending.join(". ");
      pending = [];
      set(joined);
    });
  };
}
