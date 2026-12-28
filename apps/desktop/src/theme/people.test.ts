import { describe, expect, it } from "vitest";
import { contrastRatio, over } from "./color";
import { DEFAULT_THEME, resolvePalette, withColor } from "./model";
import { PERSON_COLORS, personColors } from "./people";
import { BASE_NAMES } from "./variables";

describe("colors of people", () => {
  it("are readable on every background of the chat, in every theme", () => {
    const pink = withColor({ ...DEFAULT_THEME, base: "light" }, "chat-bg", "#ff9ecb");
    for (const theme of [...BASE_NAMES.map((base) => ({ ...DEFAULT_THEME, base })), pink]) {
      const palette = resolvePalette(theme);
      const colors = personColors(palette);
      expect(new Set(colors).size).toBe(PERSON_COLORS);
      for (const color of colors) {
        for (const name of ["chat-bg", "chat-hover", "chat-mention-bg"] as const) {
          const under = over(palette[name], palette["chat-bg"]);
          expect(contrastRatio(color, under), `${color} on ${name}`).toBeGreaterThanOrEqual(4.5);
        }
      }
    }
  });
});
