// The dots on the activity bar: something in a view needs the user. The reason goes into the
// icon's name and tooltip, so the colour is not the only sign.
import type { ForwardInfo, SyncStatus } from "./types";

/** Port Forwards: "2 failed"; null when none failed. */
export function forwardsAttention(list: readonly ForwardInfo[]): string | null {
  const failed = list.filter((f) => f.status === "failed").length;
  return failed ? `${failed} failed` : null;
}

/** Sync: "failed", "2 conflicts" or both; null otherwise (offline alone is no dot). */
export function syncAttention(status: SyncStatus | null): string | null {
  if (!status?.enabled) return null;
  const parts: string[] = [];
  if (status.state === "failed") parts.push("failed");
  if (status.conflicts > 0) parts.push(`${status.conflicts} ${status.conflicts === 1 ? "conflict" : "conflicts"}`);
  return parts.length ? parts.join(", ") : null;
}

/** "Port Forwards, 1 failed"; the name alone without a reason. */
export function railLabel(name: string, attention: string | null): string {
  return attention ? `${name}, ${attention}` : name;
}
