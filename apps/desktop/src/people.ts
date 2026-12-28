// How people are shown: their picture or initials, their color, and the length of the line under
// their name. Pure functions, tested with Vitest.
import type { Member, Profile } from "./api";
import { PERSON_COLORS } from "./theme/people";

/** Longest personal message, as the server counts it. */
export const MAX_PERSONAL_MESSAGE = 80;

/** Longest display name, as the server counts it. */
export const MAX_DISPLAY_NAME = 32;

/** Characters as the server counts them: Unicode scalar values, without the spaces around. */
export function characterCount(text: string): number {
  return [...text.trim()].length;
}

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });

function firstCharacter(word: string): string {
  // A family emoji is one character here, not its first person.
  return graphemes.segment(word)[Symbol.iterator]().next().value?.segment ?? "";
}

/** "A" for "alice", "AB" for "alice b" and "alice-b", the emoji for a name that is one. */
export function initials(name: string): string {
  const words = name.split(/[\s._-]+/u).filter((word) => word !== "");
  return words.slice(0, 2).map(firstCharacter).join("").toLocaleUpperCase() || "?";
}

/** The class that gives a person their color, `--person`; the same one everywhere. */
export function personClass(userId: number): string {
  return `person-${userId % PERSON_COLORS}`;
}

/** The `vocal-media` URL of a profile picture. */
export function avatarUrl(avatar: string, windows: boolean): string {
  return windows ? `http://vocal-media.localhost/avatar/${avatar}` : `vocal-media://localhost/avatar/${avatar}`;
}

export type People = ReadonlyMap<number, Profile>;

/** Adds or replaces what is known of accounts. */
export function learn(people: People, profiles: Iterable<Profile | Member>): People {
  const next = new Map(people);
  for (const { userId, displayName, personalMessage, avatar } of profiles) {
    next.set(userId, { userId, displayName, personalMessage, avatar });
  }
  return next;
}

/** What is known of an account; only its name when it was never met. */
export function personOf(people: People, userId: number, displayName: string): Profile {
  return people.get(userId) ?? { userId, displayName, personalMessage: "", avatar: "" };
}
