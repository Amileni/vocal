// The recovery phrase screens' logic (decision D5). Pure functions, tested with Vitest.

/** Lower case, single spaces, no punctuation: as the phrase was shown. */
export function normalizePhrase(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z\s]/g, " ")
    .split(/\s+/)
    .filter(Boolean)
    .join(" ");
}

export function wordCount(text: string): number {
  return normalizePhrase(text).split(" ").filter(Boolean).length;
}

/** Two different positions (0-based) of a 24-word phrase to type back. */
export function checkPositions(random: () => number = Math.random): [number, number] {
  const first = Math.floor(random() * 24) % 24;
  let second = Math.floor(random() * 23) % 23;
  if (second >= first) {
    second += 1;
  }
  return first < second ? [first, second] : [second, first];
}

/** Whether the typed words are the phrase's words at these positions. */
export function wordsMatch(phrase: string, positions: number[], typed: string[]): boolean {
  const words = normalizePhrase(phrase).split(" ");
  return positions.every((p, i) => normalizePhrase(typed[i] ?? "") === words[p]);
}
