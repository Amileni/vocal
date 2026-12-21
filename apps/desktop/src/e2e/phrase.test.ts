import { describe, expect, it } from "vitest";
import { checkPositions, normalizePhrase, wordCount, wordsMatch } from "./phrase";

const phrase = Array.from({ length: 24 }, (_, i) => `word${"abcdefghijklmnopqrstuvwx"[i]}`).join(" ");

describe("recovery phrase", () => {
  it("is normalized as typed", () => {
    expect(normalizePhrase("  Abandon,  ABILITY\n able. ")).toBe("abandon ability able");
    expect(wordCount("a b  c\n")).toBe(3);
    expect(wordCount("")).toBe(0);
  });

  it("asks for two different positions", () => {
    for (const r of [0, 0.5, 0.999]) {
      const [a, b] = checkPositions(() => r);
      expect(a).toBeLessThan(b);
      expect(b).toBeLessThan(24);
      expect(a).toBeGreaterThanOrEqual(0);
    }
  });

  it("checks the typed words", () => {
    expect(wordsMatch(phrase, [0, 23], ["worda", " WordX "])).toBe(true);
    expect(wordsMatch(phrase, [0, 23], ["worda", "wordw"])).toBe(false);
    expect(wordsMatch(phrase, [0, 23], ["worda"])).toBe(false);
  });
});
