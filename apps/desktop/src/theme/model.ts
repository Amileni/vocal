// Themes: a built-in base plus color overrides (decision D16). A theme holds colors only, and
// every value is checked before use, so a shared theme file cannot run or load anything.
import { BASES } from "./builtin";
import { BLACK, WHITE, contrastRatio, isHexColor, luminance, mix, over, textOn } from "./color";
import {
  BASE_NAMES,
  COLOR_NAMES,
  isBaseName,
  isColorName,
  type BaseName,
  type ColorName,
  type Palette,
} from "./variables";

export const THEME_FORMAT = "vocal-theme";
export const THEME_VERSION = 1;
export const MAX_THEME_BYTES = 64 * 1024;
export const MAX_NAME_LENGTH = 64;

export type ThemeFile = {
  format: typeof THEME_FORMAT;
  version: typeof THEME_VERSION;
  name: string;
  base: BaseName;
  /** Overrides of the base theme's colors; a missing color takes the base value. */
  colors: Partial<Palette>;
};

export type ThemeResult = { ok: true; theme: ThemeFile } | { ok: false; error: string };

export const DEFAULT_THEME: ThemeFile = {
  format: THEME_FORMAT,
  version: THEME_VERSION,
  name: "",
  base: "dark",
  colors: {},
};

const KEYS = ["format", "version", "name", "base", "colors"] as const;

function fail(error: string): ThemeResult {
  return { ok: false, error };
}

/** Checks a parsed value; the error names the first faulty key. */
export function validateTheme(value: unknown): ThemeResult {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return fail("the theme must be a JSON object");
  }
  const input = value as Record<string, unknown>;
  for (const [key, v] of Object.entries(input)) {
    switch (key) {
      case "format":
        if (v !== THEME_FORMAT) {
          return fail(`format: expected "${THEME_FORMAT}"`);
        }
        break;
      case "version":
        if (v !== THEME_VERSION) {
          return fail(`version: only version ${THEME_VERSION} is known`);
        }
        break;
      case "name":
        if (typeof v !== "string" || v.length > MAX_NAME_LENGTH) {
          return fail(`name: expected text of ${MAX_NAME_LENGTH} characters at most`);
        }
        break;
      case "base":
        if (!isBaseName(v)) {
          return fail(`base: expected one of ${BASE_NAMES.join(", ")}`);
        }
        break;
      case "colors": {
        if (typeof v !== "object" || v === null || Array.isArray(v)) {
          return fail("colors: expected an object of colors");
        }
        for (const [name, color] of Object.entries(v as Record<string, unknown>)) {
          if (!isColorName(name)) {
            return fail(`colors.${name}: unknown color name`);
          }
          if (!isHexColor(color)) {
            return fail(`colors.${name}: expected #rrggbb or #rrggbbaa`);
          }
        }
        break;
      }
      default:
        return fail(`${key}: unknown key`);
    }
  }
  for (const key of KEYS) {
    if (key !== "name" && !(key in input)) {
      return fail(`${key}: missing`);
    }
  }
  const colors: Partial<Palette> = {};
  for (const [name, color] of Object.entries(input.colors as Record<string, string>)) {
    colors[name as ColorName] = color.toLowerCase();
  }
  return {
    ok: true,
    theme: {
      format: THEME_FORMAT,
      version: THEME_VERSION,
      name: typeof input.name === "string" ? input.name : "",
      base: input.base as BaseName,
      colors,
    },
  };
}

/** Checks a theme file's text: size, JSON, then [`validateTheme`]. */
export function parseTheme(text: string): ThemeResult {
  if (new TextEncoder().encode(text).length > MAX_THEME_BYTES) {
    return fail("the file is larger than 64 KiB");
  }
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return fail("the file is not valid JSON");
  }
  return validateTheme(value);
}

/** Every color of the theme: base values, then overrides, then the shades derived from the
 * accents where they are not overridden. */
export function resolvePalette(theme: ThemeFile): Palette {
  const base = BASES[theme.base];
  const merged = { ...base, ...theme.colors } as Record<string, string>;
  // Dark backgrounds lighten the accent under the pointer, light ones darken it.
  const toward = luminance(merged["bg-app"]) < 0.2 ? WHITE : BLACK;
  const derived: Record<string, string> = {
    "accent-hover": mix(merged.accent, toward, 0.15),
    "accent-pressed": mix(merged.accent, toward, 0.3),
    "text-on-accent": textOn(merged.accent),
    "accent-2-hover": mix(merged["accent-2"], toward, 0.15),
    "accent-2-pressed": mix(merged["accent-2"], toward, 0.3),
    "text-on-accent-2": textOn(merged["accent-2"]),
  };
  const palette = {} as Palette;
  for (const name of COLOR_NAMES) {
    palette[name] = theme.colors[name] ?? base[name as keyof typeof base] ?? derived[name];
  }
  return palette;
}

/** Formatted JSON with every color, ready to share. */
export function exportTheme(theme: ThemeFile): string {
  const file: ThemeFile = {
    format: THEME_FORMAT,
    version: THEME_VERSION,
    name: theme.name,
    base: theme.base,
    colors: resolvePalette(theme),
  };
  return `${JSON.stringify(file, null, 2)}\n`;
}

const ACCENT_SHADES: Record<1 | 2, ColorName[]> = {
  1: ["accent", "accent-hover", "accent-pressed", "text-on-accent"],
  2: ["accent-2", "accent-2-hover", "accent-2-pressed", "text-on-accent-2"],
};

/** Sets an accent (`null`: back to the base theme's); its shades are derived again. */
export function withAccent(theme: ThemeFile, which: 1 | 2, color: string | null): ThemeFile {
  const colors = { ...theme.colors };
  for (const name of ACCENT_SHADES[which]) {
    delete colors[name];
  }
  if (color !== null) {
    if (!isHexColor(color)) {
      throw new Error(`invalid color ${color}`);
    }
    colors[ACCENT_SHADES[which][0]] = color.toLowerCase();
  }
  return { ...theme, colors };
}

export function withColor(theme: ThemeFile, name: ColorName, color: string): ThemeFile {
  if (!isHexColor(color)) {
    throw new Error(`invalid color ${color}`);
  }
  return { ...theme, colors: { ...theme.colors, [name]: color.toLowerCase() } };
}

export function withoutColor(theme: ThemeFile, name: ColorName): ThemeFile {
  const colors = { ...theme.colors };
  delete colors[name];
  return { ...theme, colors };
}

const MIN_CONTRAST = 4.5;

const CHECKED_PAIRS: [ColorName, ColorName][] = [
  ["text", "bg-app"],
  ["text", "frame"],
  ["text", "bg-surface"],
  ["text", "bg-raised"],
  ["text", "bg-input"],
  ["text", "warning-bg"],
  ["text", "info-bg"],
  ["chat-text", "chat-bg"],
  ["text-on-accent", "accent"],
  ["text-on-accent-2", "accent-2"],
  ["speaking", "chat-bg"],
  ["warning", "chat-bg"],
  ["danger", "chat-bg"],
  ["chat-unread", "bg-app"],
  ["chat-link", "chat-bg"],
  ["link", "bg-raised"],
  ["text", "bg-hover"],
  ["danger", "bg-hover"],
  ["text", "button"],
  ["text", "selection"],
];

// Surfaces painted under the gloss: their text is checked over both of its ends.
const GLOSSY_PAIRS: [ColorName, ColorName][] = [
  ["text", "button"],
  ["text", "selection"],
  ["danger", "bg-input"],
  ["text-on-accent", "accent"],
  ["text-on-accent-2", "accent-2"],
];

// The ring around the control in use: a shape, not text, so 3:1 is enough.
const MIN_SHAPE_CONTRAST = 3;
const SHAPE_PAIRS: [ColorName, ColorName][] = [
  ["field-focus", "bg-raised"],
  ["field-focus", "bg-app"],
  ["field-focus", "frame"],
];

/** Pairs too close to read or see, as readable warnings. A warning never stops a theme. */
export function contrastWarnings(palette: Palette): string[] {
  const check = (fg: ColorName, background: string, label: string, min = MIN_CONTRAST) => {
    const ratio = contrastRatio(palette[fg], background);
    return ratio < min ? [`${fg} on ${label}: ${ratio.toFixed(1)}:1, under ${min}:1`] : [];
  };
  return [
    ...CHECKED_PAIRS.flatMap(([fg, bg]) => check(fg, palette[bg], bg)),
    ...GLOSSY_PAIRS.flatMap(([fg, bg]) =>
      (["gloss-top", "gloss-bottom"] as const).flatMap((gloss) =>
        check(fg, over(palette[gloss], palette[bg]), `${bg} with ${gloss}`),
      ),
    ),
    ...SHAPE_PAIRS.flatMap(([fg, bg]) => check(fg, palette[bg], bg, MIN_SHAPE_CONTRAST)),
  ];
}

/** The theme saved in `settings.json`, checked like an imported file. On error the base
 * theme applies (Dark if the base itself is unknown) and the notice says why. */
export function loadSavedTheme(saved: unknown): { theme: ThemeFile; notice: string | null } {
  if (saved === undefined || saved === null) {
    return { theme: DEFAULT_THEME, notice: null };
  }
  const result = validateTheme(saved);
  if (result.ok) {
    return { theme: result.theme, notice: null };
  }
  const base = (saved as { base?: unknown }).base;
  return {
    theme: { ...DEFAULT_THEME, base: isBaseName(base) ? base : DEFAULT_THEME.base },
    notice: `The saved theme was not used (${result.error}); the base theme applies.`,
  };
}
