import { describe, expect, it } from "vitest";
import { contrastRatio, over, parseHex } from "./color";
import {
  DEFAULT_THEME,
  MAX_THEME_BYTES,
  contrastWarnings,
  exportTheme,
  loadSavedTheme,
  parseTheme,
  resolvePalette,
  withAccent,
  withColor,
  withoutColor,
  type ThemeFile,
} from "./model";
import { BASE_NAMES, COLOR_NAMES, COLORS } from "./variables";

const valid = (): ThemeFile => ({
  format: "vocal-theme",
  version: 1,
  name: "Mine",
  base: "dark",
  colors: { accent: "#ff8800", "chat-bg": "#101010cc" },
});

function refused(text: string): string {
  const result = parseTheme(text);
  if (result.ok) {
    throw new Error("the theme was accepted");
  }
  return result.error;
}

describe("colors", () => {
  it("reads #rrggbb and #rrggbbaa only", () => {
    expect(parseHex("#ff8800")).toEqual({ r: 255, g: 136, b: 0, a: 255 });
    expect(parseHex("#ff880080")).toEqual({ r: 255, g: 136, b: 0, a: 128 });
    expect(parseHex("#f80")).toBeNull();
    expect(parseHex("red")).toBeNull();
    expect(parseHex("#ff8800; background: url(x)")).toBeNull();
  });

  it("computes WCAG contrast ratios", () => {
    expect(contrastRatio("#000000", "#ffffff")).toBeCloseTo(21, 1);
    expect(contrastRatio("#ffffff", "#ffffff")).toBeCloseTo(1, 5);
  });
});

describe("layers", () => {
  it("a translucent color over an opaque one gives the color seen", () => {
    expect(over("#ffffff80", "#000000")).toBe("#808080");
    expect(over("#ffffff00", "#123456")).toBe("#123456");
    expect(over("#abcdef", "#123456")).toBe("#abcdef");
  });
});

describe("built-in themes", () => {
  it("define every color", () => {
    for (const base of BASE_NAMES) {
      const palette = resolvePalette({ ...DEFAULT_THEME, base });
      for (const name of COLOR_NAMES) {
        expect(parseHex(palette[name]), `${base} ${name}`).not.toBeNull();
      }
    }
  });

  it("pass their own contrast checks", () => {
    for (const base of BASE_NAMES) {
      expect(contrastWarnings(resolvePalette({ ...DEFAULT_THEME, base })), base).toEqual([]);
    }
  });

  it("have no gloss, glow or see-through surface in high contrast", () => {
    const palette = resolvePalette({ ...DEFAULT_THEME, base: "highContrast" });
    for (const name of ["gloss-top", "gloss-bottom", "frame-shine", "text-glow"] as const) {
      expect(parseHex(palette[name])?.a, name).toBe(0);
    }
    for (const name of ["button", "selection", "bg-raised", "frame"] as const) {
      expect(parseHex(palette[name])?.a, name).toBe(255);
    }
  });

  it("default to Dark", () => {
    expect(DEFAULT_THEME.base).toBe("dark");
  });
});

describe("export and import", () => {
  it("export then import gives the same theme", () => {
    const theme = valid();
    const text = exportTheme(theme);
    const back = parseTheme(text);
    expect(back.ok).toBe(true);
    if (back.ok) {
      expect(resolvePalette(back.theme)).toEqual(resolvePalette(theme));
      expect(back.theme.name).toBe("Mine");
      expect(back.theme.base).toBe("dark");
    }
  });

  it("exports formatted JSON with every color", () => {
    const text = exportTheme(valid());
    expect(text).toContain('\n  "format": "vocal-theme"');
    const parsed = JSON.parse(text) as ThemeFile;
    expect(Object.keys(parsed)).toEqual(["format", "version", "name", "base", "colors"]);
    expect(Object.keys(parsed.colors).sort()).toEqual([...COLOR_NAMES].sort());
  });

  it("a theme file of phase 3 still imports, with the base's glass colors", () => {
    const glass = COLORS.filter((v) => v.group === "glass").map((v) => v.name);
    const phase3 = COLOR_NAMES.filter((name) => !(glass as string[]).includes(name));
    expect(phase3).toHaveLength(39);
    const colors = Object.fromEntries(
      phase3.map((name, i) => [name, `#${(i * 1000 + 1).toString(16).padStart(6, "0")}`]),
    );
    const back = parseTheme(JSON.stringify({ ...valid(), base: "light", colors }));
    expect(back.ok).toBe(true);
    if (back.ok) {
      const palette = resolvePalette(back.theme);
      const base = resolvePalette({ ...DEFAULT_THEME, base: "light" });
      expect(palette).toMatchObject(colors);
      for (const name of glass) {
        expect(palette[name], name).toBe(base[name]);
      }
    }
  });

  it("a missing color takes the base theme's value", () => {
    const result = parseTheme(JSON.stringify({ ...valid(), colors: {} }));
    expect(result.ok).toBe(true);
    if (result.ok) {
      expect(resolvePalette(result.theme)).toEqual(resolvePalette(DEFAULT_THEME));
    }
  });
});

describe("validation refuses", () => {
  it("files over 64 KiB", () => {
    const big = JSON.stringify({ ...valid(), name: "x".repeat(MAX_THEME_BYTES) });
    expect(refused(big)).toMatch(/64 KiB/);
  });

  it("text that is not JSON", () => {
    expect(refused("{ not json")).toMatch(/JSON/);
  });

  it("anything but an object", () => {
    expect(refused("[]")).toMatch(/object/);
  });

  it("an unknown format", () => {
    expect(refused(JSON.stringify({ ...valid(), format: "other" }))).toMatch(/^format/);
  });

  it("an unknown version", () => {
    expect(refused(JSON.stringify({ ...valid(), version: 2 }))).toMatch(/^version/);
  });

  it("an unknown base", () => {
    expect(refused(JSON.stringify({ ...valid(), base: "solarized" }))).toMatch(/^base/);
  });

  it("a name that is not a short string", () => {
    expect(refused(JSON.stringify({ ...valid(), name: 3 }))).toMatch(/^name/);
    expect(refused(JSON.stringify({ ...valid(), name: "n".repeat(65) }))).toMatch(/^name/);
  });

  it("an unknown color name", () => {
    const text = JSON.stringify({ ...valid(), colors: { accent: "#000000", sparkle: "#ffffff" } });
    expect(refused(text)).toMatch(/^colors\.sparkle/);
  });

  it("an unknown top-level key", () => {
    expect(refused(JSON.stringify({ ...valid(), css: "body{}" }))).toMatch(/^css/);
  });

  it("a value that is not #rrggbb or #rrggbbaa", () => {
    for (const bad of ["red", "#fff", "rgb(0,0,0)", "#00000g", "#000000;x:y", 12]) {
      const text = JSON.stringify({ ...valid(), colors: { text: bad } });
      expect(refused(text), String(bad)).toMatch(/^colors\.text/);
    }
  });

  it("colors that are not an object", () => {
    expect(refused(JSON.stringify({ ...valid(), colors: [] }))).toMatch(/^colors/);
  });

  it("missing required keys", () => {
    const { base: _base, ...rest } = valid();
    void _base;
    expect(refused(JSON.stringify(rest))).toMatch(/^base/);
  });

  it("and names the first faulty key", () => {
    const text = JSON.stringify({
      ...valid(),
      colors: { accent: "#000000", text: "nope", "bg-app": "nope" },
    });
    expect(refused(text)).toMatch(/^colors\.text/);
  });
});

describe("accents", () => {
  it("derive hover, pressed and text-on-accent shades", () => {
    const theme = withAccent(DEFAULT_THEME, 1, "#ffff00");
    const palette = resolvePalette(theme);
    expect(palette.accent).toBe("#ffff00");
    expect(palette["accent-hover"]).not.toBe("#ffff00");
    expect(palette["accent-pressed"]).not.toBe(palette["accent-hover"]);
    expect(palette["text-on-accent"]).toBe("#000000");
    const dark = resolvePalette(withAccent(DEFAULT_THEME, 1, "#202080"));
    expect(dark["text-on-accent"]).toBe("#ffffff");
  });

  it("second accent has its own shades", () => {
    const palette = resolvePalette(withAccent(DEFAULT_THEME, 2, "#000080"));
    expect(palette["accent-2"]).toBe("#000080");
    expect(palette["text-on-accent-2"]).toBe("#ffffff");
  });

  it("back to the default removes the overrides", () => {
    const theme = withAccent(withAccent(DEFAULT_THEME, 1, "#ffff00"), 1, null);
    expect(theme.colors).toEqual({});
  });
});

describe("single colors", () => {
  it("set and reset one color", () => {
    const theme = withColor(DEFAULT_THEME, "chat-bg", "#123456");
    expect(resolvePalette(theme)["chat-bg"]).toBe("#123456");
    expect(withoutColor(theme, "chat-bg").colors).toEqual({});
  });

  it("refuse an invalid value", () => {
    expect(() => withColor(DEFAULT_THEME, "chat-bg", "url(x)")).toThrow();
  });
});

describe("contrast warnings", () => {
  it("warn when main text is under 4.5:1 on a background", () => {
    const theme = withColor(DEFAULT_THEME, "bg-surface", "#d0d0d0");
    const warnings = contrastWarnings(resolvePalette(theme));
    expect(warnings.some((w) => w.includes("text") && w.includes("bg-surface"))).toBe(true);
  });

  it("warn for text on a selection and on both ends of the gloss", () => {
    const dark = withColor(DEFAULT_THEME, "selection", "#ffffff");
    expect(contrastWarnings(resolvePalette(dark)).join()).toMatch(/text on selection/);
    const top = withColor(DEFAULT_THEME, "gloss-top", "#ffffffff");
    expect(contrastWarnings(resolvePalette(top)).join()).toMatch(/text on button with gloss-top/);
    const bottom = withColor(DEFAULT_THEME, "gloss-bottom", "#ffffffff");
    expect(contrastWarnings(resolvePalette(bottom)).join()).toMatch(
      /text-on-accent on accent with gloss-bottom/,
    );
  });

  it("warn for a red button and an unseen focus ring", () => {
    const warnings = (name: "danger" | "field-focus") =>
      contrastWarnings(resolvePalette(withColor(DEFAULT_THEME, name, "#123c52"))).join();
    expect(warnings("danger")).toMatch(/danger on bg-input with gloss-top/);
    expect(warnings("field-focus")).toMatch(/field-focus on frame: 1\.0:1, under 3:1/);
  });

  it("warn for status colors on the chat background", () => {
    const theme = withColor(DEFAULT_THEME, "danger", "#2a2a2a");
    expect(contrastWarnings(resolvePalette(theme)).some((w) => w.includes("danger"))).toBe(true);
  });
});

describe("saved theme", () => {
  it("nothing saved gives the default theme without a notice", () => {
    expect(loadSavedTheme(undefined)).toEqual({ theme: DEFAULT_THEME, notice: null });
    expect(loadSavedTheme(null)).toEqual({ theme: DEFAULT_THEME, notice: null });
  });

  it("a valid saved theme is used", () => {
    expect(loadSavedTheme(valid())).toEqual({ theme: valid(), notice: null });
  });

  it("a hand-edited settings.json with a bad color falls back to the base theme", () => {
    const saved = { ...valid(), base: "light", colors: { text: "red; x" } };
    const { theme, notice } = loadSavedTheme(saved);
    expect(theme.base).toBe("light");
    expect(theme.colors).toEqual({});
    expect(notice).toMatch(/colors\.text/);
  });

  it("a saved theme with an unknown base falls back to Dark", () => {
    const { theme, notice } = loadSavedTheme({ ...valid(), base: "nope" });
    expect(theme).toEqual(DEFAULT_THEME);
    expect(notice).not.toBeNull();
  });
});
