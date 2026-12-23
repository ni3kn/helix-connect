// The logic of a remote desktop tab without the DOM: sizes, coordinates, the wheel, the
// cursor cache and the tab's phase after a failed connect.
import { hostKeyPrompt, isApiError } from "./errors";
import type { ApiError, DesktopSize, HostKeyDetails, RdpCertDetails, RdpInput } from "./types";

export const MIN_SIDE = 200;
export const MAX_SIDE = 8192;
export const SCALES = [100, 125, 150, 175, 200];

/** Like helix_rdp::clamp_size: 200 to 8192, an even width; null for a hidden (0×0) tab. */
export function clampSize(width: number, height: number): DesktopSize | null {
  const w = Math.round(width);
  const h = Math.round(height);
  if (w <= 0 || h <= 0) return null;
  const clamp = (v: number) => Math.min(MAX_SIDE, Math.max(MIN_SIDE, v));
  return { width: clamp(w) & ~1, height: clamp(h) };
}

/** The DPI scale for a device pixel ratio: the nearest of 100…200 percent; a tie goes to the smaller. */
export function scaleFor(dpr: number): number {
  const wanted = dpr * 100;
  return SCALES.reduce((best, s) => (Math.abs(s - wanted) < Math.abs(best - wanted) ? s : best));
}

/** The desktop size and scale for a box of `cssWidth`×`cssHeight` CSS pixels; null when hidden. */
export function serverSize(cssWidth: number, cssHeight: number, dpr: number): { size: DesktopSize; scale: number } | null {
  const size = clampSize(cssWidth * dpr, cssHeight * dpr);
  return size ? { size, scale: scaleFor(dpr) } : null;
}

/** CSS pixels per desktop pixel: 1:1 on device pixels, smaller when the desktop doesn't fit (contain). */
export function cssScale(box: { width: number; height: number }, desktop: DesktopSize, dpr: number): number {
  return Math.min(box.width / desktop.width, box.height / desktop.height, 1 / dpr);
}

/** A pointer position over the canvas (its bounding rect) in desktop pixels, kept on the desktop. */
export function toServer(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  desktop: DesktopSize,
): { x: number; y: number } {
  const clamp = (v: number, max: number) => Math.min(max - 1, Math.max(0, Math.floor(v)));
  return {
    x: clamp(((clientX - rect.left) * desktop.width) / rect.width, desktop.width),
    y: clamp(((clientY - rect.top) * desktop.height) / rect.height, desktop.height),
  };
}

/** One wheel notch in RDP units. */
export const NOTCH = 120;
/** Chromium's pixels per wheel notch. */
const NOTCH_PIXELS = 100;
/** Lines per notch (deltaMode 1). */
const NOTCH_LINES = 3;

/** Turns wheel events (notches, or a touchpad's small pixel deltas) into whole RDP notches. */
export class WheelAccumulator {
  private x = 0;
  private y = 0;

  push(e: { deltaX: number; deltaY: number; deltaMode: number }): RdpInput[] {
    const units = (d: number) =>
      e.deltaMode === 1 ? (d * NOTCH) / NOTCH_LINES : e.deltaMode === 2 ? d * NOTCH : (d * NOTCH) / NOTCH_PIXELS;
    // DOM: positive deltaY scrolls down; RDP: positive scrolls up. Horizontal agrees.
    this.y -= units(e.deltaY);
    this.x += units(e.deltaX);
    const out: RdpInput[] = [];
    const drain = (vertical: boolean) => {
      let acc = vertical ? this.y : this.x;
      while (Math.abs(acc) >= NOTCH) {
        const step = Math.sign(acc) * NOTCH;
        out.push({ type: "wheel", vertical, delta: step });
        acc -= step;
      }
      if (vertical) this.y = acc;
      else this.x = acc;
    };
    drain(true);
    drain(false);
    return out;
  }
}

/** Chromium ignores cursors larger than this. */
export const MAX_CURSOR = 128;

export interface CursorBitmap {
  width: number;
  height: number;
  hotX: number;
  hotY: number;
  data: Uint8ClampedArray<ArrayBuffer>;
}

/** FNV-1a over the size, hotspot and pixels. */
export function cursorHash(c: CursorBitmap): number {
  let h = 0x811c9dc5;
  const mix = (b: number) => {
    h ^= b & 0xff;
    h = Math.imul(h, 0x01000193) >>> 0;
  };
  for (const v of [c.width, c.height, c.hotX, c.hotY]) {
    mix(v);
    mix(v >> 8);
  }
  for (const b of c.data) mix(b);
  return h;
}

/** CSS cursors for server cursors; keeps the last `max` PNGs, so a cursor that comes back is not encoded again. */
export class CursorCache {
  private urls = new Map<number, string>();

  constructor(
    private toPng: (c: CursorBitmap) => string,
    private max = 16,
  ) {}

  css(c: CursorBitmap): string {
    if (c.width > MAX_CURSOR || c.height > MAX_CURSOR || c.width === 0 || c.height === 0) return "default";
    const key = cursorHash(c);
    let url = this.urls.get(key);
    if (url === undefined) {
      url = this.toPng(c);
    } else {
      this.urls.delete(key);
    }
    this.urls.set(key, url);
    while (this.urls.size > this.max) this.urls.delete(this.urls.keys().next().value as number);
    return `url(${url}) ${c.hotX} ${c.hotY}, default`;
  }

  get size(): number {
    return this.urls.size;
  }
}

/** What the tab shows. */
export type RdpPhase =
  | { phase: "connecting" }
  | { phase: "hostKey"; kind: "unknown" | "changed"; details: HostKeyDetails }
  | { phase: "cert"; kind: "unknown" | "changed"; details: RdpCertDetails }
  | { phase: "password"; error: string | null }
  | { phase: "connected" }
  | { phase: "ended"; reason: string };

function isCertDetails(d: unknown): d is RdpCertDetails {
  const v = d as RdpCertDetails | null;
  return typeof v?.key === "string" && typeof v.sha256 === "string";
}

/** The phase after `rdp_open` failed: a prompt, or Ended with the message. */
export function phaseAfterError(e: unknown): RdpPhase {
  const message = typeof e === "object" && e !== null && "message" in e ? String((e as ApiError).message) : String(e);
  if (typeof e !== "object" || e === null) return { phase: "ended", reason: message };
  const hostKey = hostKeyPrompt(e as ApiError);
  if (hostKey) return { phase: "hostKey", ...hostKey };
  if ((isApiError(e, "rdp_cert_unknown") || isApiError(e, "rdp_cert_changed")) && isCertDetails(e.details)) {
    return { phase: "cert", kind: e.code === "rdp_cert_unknown" ? "unknown" : "changed", details: e.details };
  }
  if (isApiError(e, "rdp_password_required")) return { phase: "password", error: null };
  if (isApiError(e, "rdp_auth_failed")) return { phase: "password", error: message };
  if (isApiError(e, "cancelled")) return { phase: "ended", reason: "Not connected" };
  return { phase: "ended", reason: message };
}

/** The status bar text of a connected tab, e.g. `rdp · 1920×1080 · NLA`. */
export function statusText(size: DesktopSize, security: "tls" | "nla"): string {
  return `rdp · ${size.width}×${size.height} · ${security.toUpperCase()}`;
}
