// The colors of people's names and initials: eight hues, made dark or light enough to be read on
// every background of the theme's chat, custom themes included.
import { BLACK, WHITE, contrastRatio, luminance, mix, over } from "./color";
import type { Palette } from "./variables";

const HUES = ["#1c7fd6", "#3f9a1c", "#d8700c", "#8b52dc", "#d8367c", "#0d9ba1", "#a98700", "#d2402c"];

export const PERSON_COLORS = HUES.length;

const MIN_CONTRAST = 4.5;

/** One color per hue, for the variables `--person-0` and up. */
export function personColors(palette: Palette): string[] {
  const chat = over(palette["chat-bg"], palette["bg-app"]);
  const surfaces = [
    chat,
    over(palette["chat-hover"], chat),
    over(palette["chat-mention-bg"], chat),
    over(palette["bg-raised"], palette["bg-app"]),
  ];
  const toward = luminance(chat) < 0.2 ? WHITE : BLACK;
  return HUES.map((hue) => {
    let color = hue;
    for (let step = 1; step <= 20; step++) {
      if (surfaces.every((surface) => contrastRatio(color, surface) >= MIN_CONTRAST)) {
        break;
      }
      color = mix(hue, toward, step / 20);
    }
    return color;
  });
}
