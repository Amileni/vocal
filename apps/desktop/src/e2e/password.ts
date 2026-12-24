// The chat password screens' logic. Pure functions, tested with Vitest. The Rust side checks
// again, and refuses passwords that are easy to guess.

export const MIN_LENGTH = 10;
export const MAX_LENGTH = 128;
export const PHRASE_WORDS = 24;

/** What is wrong with a new password typed twice; null when it can be sent. */
export function passwordProblem(password: string, again: string): string | null {
  const length = [...password.normalize("NFC")].length;
  if (length < MIN_LENGTH) {
    return `At least ${MIN_LENGTH} characters.`;
  }
  if (length > MAX_LENGTH) {
    return `At most ${MAX_LENGTH} characters.`;
  }
  return password === again ? null : "The two passwords are different.";
}

/** Lower case, single spaces, no punctuation: as the 24 words were shown. */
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
