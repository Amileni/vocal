// Applies a checked theme. Values go through `style.setProperty` one by one, never as CSS
// text, and only after validation, so a theme cannot inject CSS.
import { isHexColor } from "./color";
import { resolvePalette, type ThemeFile } from "./model";
import { COLOR_NAMES } from "./variables";

export function applyTheme(theme: ThemeFile, root: HTMLElement = document.documentElement) {
  const palette = resolvePalette(theme);
  for (const name of COLOR_NAMES) {
    const value = palette[name];
    if (isHexColor(value)) {
      root.style.setProperty(`--${name}`, value);
    }
  }
  root.style.setProperty("color-scheme", theme.base === "light" ? "light" : "dark");
}
