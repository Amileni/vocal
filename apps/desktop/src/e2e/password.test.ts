import { describe, expect, it } from "vitest";
import { normalizePhrase, passwordProblem, wordCount } from "./password";

describe("chat password", () => {
  it("needs 10 to 128 characters, typed twice the same", () => {
    expect(passwordProblem("1234", "1234")).toMatch(/At least 10/);
    expect(passwordProblem("x".repeat(129), "x".repeat(129))).toMatch(/At most 128/);
    expect(passwordProblem("sept renards", "sept renard")).toMatch(/different/);
    expect(passwordProblem("sept renards", "sept renards")).toBeNull();
  });

  it("counts characters as the Rust side does", () => {
    expect(passwordProblem("e\u0301".repeat(9), "e\u0301".repeat(9))).toMatch(/At least 10/);
    expect(passwordProblem("\u{1f98a}".repeat(9), "\u{1f98a}".repeat(9))).toMatch(/At least 10/);
    expect(passwordProblem("\u{1f98a}".repeat(10), "\u{1f98a}".repeat(10))).toBeNull();
  });
});

describe("recovery phrase of older accounts", () => {
  it("is normalized as typed", () => {
    expect(normalizePhrase("  Abandon,  ABILITY\n able. ")).toBe("abandon ability able");
    expect(wordCount("a b  c\n")).toBe(3);
    expect(wordCount("")).toBe(0);
  });
});
