// Color arithmetic on #rrggbb and #rrggbbaa strings, the only form themes accept.

export type Rgba = { r: number; g: number; b: number; a: number };

const HEX = /^#([0-9a-fA-F]{6})([0-9a-fA-F]{2})?$/;

export function parseHex(value: unknown): Rgba | null {
  if (typeof value !== "string") {
    return null;
  }
  const m = HEX.exec(value);
  if (!m) {
    return null;
  }
  const n = parseInt(m[1], 16);
  return {
    r: (n >> 16) & 0xff,
    g: (n >> 8) & 0xff,
    b: n & 0xff,
    a: m[2] === undefined ? 255 : parseInt(m[2], 16),
  };
}

export function isHexColor(value: unknown): value is string {
  return parseHex(value) !== null;
}

function hex2(n: number): string {
  return Math.round(Math.min(255, Math.max(0, n)))
    .toString(16)
    .padStart(2, "0");
}

export function toHex({ r, g, b, a }: Rgba): string {
  return `#${hex2(r)}${hex2(g)}${hex2(b)}${a === 255 ? "" : hex2(a)}`;
}

/** `#rrggbb` part of a color, for `<input type="color">`. */
export function opaquePart(value: string): string {
  return value.slice(0, 7).toLowerCase();
}

/** `color` moved toward `target` by `amount` (0 to 1); alpha kept. */
export function mix(color: string, target: string, amount: number): string {
  const c = parseHex(color);
  const t = parseHex(target);
  if (!c || !t) {
    return color;
  }
  return toHex({
    r: c.r + (t.r - c.r) * amount,
    g: c.g + (t.g - c.g) * amount,
    b: c.b + (t.b - c.b) * amount,
    a: c.a,
  });
}

/** The opaque color seen when `color` is painted over the opaque `under`. */
export function over(color: string, under: string): string {
  const c = parseHex(color);
  if (!c || !parseHex(under)) {
    return under;
  }
  return mix(opaquePart(under), opaquePart(color), c.a / 255);
}

function channel(v: number): number {
  const s = v / 255;
  return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

/** WCAG relative luminance; alpha is ignored. */
export function luminance(value: string): number {
  const c = parseHex(value);
  if (!c) {
    return 0;
  }
  return 0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b);
}

/** WCAG contrast ratio, 1 to 21. */
export function contrastRatio(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

export const BLACK = "#000000";
export const WHITE = "#ffffff";

/** Black or white, whichever contrasts more with `background`. */
export function textOn(background: string): string {
  return contrastRatio(BLACK, background) >= contrastRatio(WHITE, background) ? BLACK : WHITE;
}
