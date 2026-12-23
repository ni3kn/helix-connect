import type { ApiError, HostKeyDetails } from "./types";

export function isApiError(e: unknown, code: string): e is ApiError {
  return typeof e === "object" && e !== null && (e as ApiError).code === code;
}

/** The host key to confirm carried by a `host_key_unknown` / `host_key_changed` error, if any. */
export function hostKeyPrompt(e: ApiError): { kind: "unknown" | "changed"; details: HostKeyDetails } | null {
  if (e.code !== "host_key_unknown" && e.code !== "host_key_changed") return null;
  const d = e.details as HostKeyDetails | null | undefined;
  if (typeof d?.host !== "string" || typeof d.port !== "number" || typeof d.key?.fingerprint !== "string") return null;
  return { kind: e.code === "host_key_unknown" ? "unknown" : "changed", details: d };
}

/** The first failed list whose host key error was not dismissed; a new error object (a later failed load) asks again. */
export function pendingHostKey(
  lists: { key: string; error: ApiError | null }[],
  dismissed: readonly ApiError[],
) {
  for (const { key, error } of lists) {
    if (!error || dismissed.includes(error)) continue;
    const p = hostKeyPrompt(error);
    if (p) return { key, error, ...p };
  }
  return null;
}

export function errorMessage(e: unknown): string {
  if (typeof e === "object" && e !== null && "message" in e) {
    return (e as ApiError).message;
  }
  return String(e);
}
