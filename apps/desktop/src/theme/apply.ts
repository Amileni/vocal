// Applies a checked theme. Values go through `style.setProperty` one by one, never as CSS
// text, and only after validation, so a theme cannot inject CSS.
import { isHexColor } from "./color";
import { loadSavedTheme, resolvePalette, type ThemeFile } from "./model";
import { personColors } from "./people";
import { COLOR_NAMES } from "./variables";

export function applyTheme(theme: ThemeFile, root: HTMLElement = document.documentElement) {
  const palette = resolvePalette(theme);
  for (const name of COLOR_NAMES) {
    const value = palette[name];
    if (isHexColor(value)) {
      root.style.setProperty(`--${name}`, value);
    }
  }
  for (const [i, color] of personColors(palette).entries()) {
    root.style.setProperty(`--person-${i}`, color);
  }
  root.style.setProperty("color-scheme", theme.base === "light" ? "light" : "dark");
  try {
    localStorage.setItem(CACHE_KEY, JSON.stringify(theme));
  } catch {
    // No storage: the next start shows the default colors until the settings are read.
  }
}

const CACHE_KEY = "vocal.theme";

/** The theme applied last, kept by the webview so the first frame already has its colors;
 * checked again like any saved theme. `settings.json` stays the reference. */
export function cachedTheme(): ThemeFile {
  try {
    const text = localStorage.getItem(CACHE_KEY);
    return loadSavedTheme(text === null ? null : JSON.parse(text)).theme;
  } catch {
    return loadSavedTheme(null).theme;
  }
}
