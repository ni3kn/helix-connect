/** WCAG 2.x contrast helpers. Colors are `#rgb`, `#rrggbb`, `rgb()` or `rgba()` strings. */

export interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

export function parseColor(input: string): Rgba {
  const s = input.trim().toLowerCase();
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/.exec(s);
  if (hex) {
    const h = hex[1].length === 3 ? [...hex[1]].map((c) => c + c).join("") : hex[1];
    return { r: parseInt(h.slice(0, 2), 16), g: parseInt(h.slice(2, 4), 16), b: parseInt(h.slice(4, 6), 16), a: 1 };
  }
  const fn = /^rgba?\(\s*([^)]+)\)$/.exec(s);
  if (fn) {
    const parts = fn[1].split(/[\s,/]+/).filter(Boolean);
    if (parts.length === 3 || parts.length === 4) {
      const [r, g, b] = parts.slice(0, 3).map(Number);
      const a = parts.length === 4 ? (parts[3].endsWith("%") ? parseFloat(parts[3]) / 100 : Number(parts[3])) : 1;
      if ([r, g, b, a].every(Number.isFinite)) return { r, g, b, a };
    }
  }
  throw new Error(`Unsupported color: ${input}`);
}

function toHex(c: Rgba): string {
  return "#" + [c.r, c.g, c.b].map((v) => Math.round(Math.min(255, Math.max(0, v))).toString(16).padStart(2, "0")).join("");
}

/** Composites `fg` at `alpha` (multiplied with fg's own alpha) over the opaque `bg`; returns `#rrggbb`. */
export function mix(fg: string, alpha: number, bg: string): string {
  const f = parseColor(fg);
  const b = parseColor(bg);
  const a = alpha * f.a;
  return toHex({ r: f.r * a + b.r * (1 - a), g: f.g * a + b.g * (1 - a), b: f.b * a + b.b * (1 - a), a: 1 });
}

function luminance(c: Rgba): number {
  const lin = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
}

/** Contrast ratio (1..21). Both colors must be opaque; use `mix` first for translucent ones. */
export function ratio(a: string, b: string): number {
  const ca = parseColor(a);
  const cb = parseColor(b);
  if (ca.a < 1 || cb.a < 1) throw new Error("ratio needs opaque colors; composite with mix() first");
  const [hi, lo] = [luminance(ca), luminance(cb)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}
