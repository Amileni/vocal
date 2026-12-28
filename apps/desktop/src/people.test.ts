import { describe, expect, it } from "vitest";
import { cropAfterKey, moveCrop, resizeCrop, startCrop } from "./crop";
import { layoutFor } from "./layout";
import { avatarUrl, characterCount, initials, learn, personClass, personOf } from "./people";
import { initialState, reduce } from "./state";
import { PERSON_COLORS } from "./theme/people";

describe("initials", () => {
  it("one word, two words, more", () => {
    expect(initials("alice")).toBe("A");
    expect(initials("Alice Martin")).toBe("AM");
    expect(initials("jean-luc de la tour")).toBe("JL");
    expect(initials("élise_b")).toBe("ÉB");
  });

  it("emoji are whole characters", () => {
    expect(initials("👩‍👩‍👧 family")).toBe("👩‍👩‍👧F");
    expect(initials("🇫🇷")).toBe("🇫🇷");
  });

  it("a name without letters still shows something", () => {
    expect(initials("  ")).toBe("?");
    expect(initials("--")).toBe("?");
  });
});

describe("colors of people", () => {
  it("one per account, the same everywhere", () => {
    expect(personClass(3)).toBe(personClass(3 + PERSON_COLORS));
    const all = new Set(Array.from({ length: PERSON_COLORS }, (_, id) => personClass(id)));
    expect(all.size).toBe(PERSON_COLORS);
  });
});

describe("personal message", () => {
  it("is counted as the server does", () => {
    expect(characterCount("é")).toBe(1);
    // Two scalar values, as in Rust's `chars()`.
    expect(characterCount("e\u0301")).toBe(2);
    expect(characterCount("🎧")).toBe(1);
    expect(characterCount("👩‍👩‍👧")).toBe(5);
    expect(characterCount("  coffee ready ")).toBe(12);
  });
});

describe("what is known of people", () => {
  const bob = { userId: 2, displayName: "Bob", personalMessage: "New PC", avatar: "ab" };

  it("comes from members and from looked up profiles, and outlives their session", () => {
    const member = { ...bob, sessionId: 7, channelId: 0, muted: false, deafened: false, connected: true };
    let state = reduce(initialState, { type: "member", member });
    state = reduce(state, { type: "member", member: { ...member, connected: false } });
    state = reduce(state, { type: "profiles", profiles: [{ ...bob, userId: 3, displayName: "Carol" }] });
    expect(personOf(state.people, 2, "?")).toEqual(bob);
    expect(personOf(state.people, 3, "?").displayName).toBe("Carol");
    expect(personOf(state.people, 4, "Dave")).toEqual({
      userId: 4,
      displayName: "Dave",
      personalMessage: "",
      avatar: "",
    });
  });

  it("the latest wins", () => {
    const known = learn(learn(new Map(), [bob]), [{ ...bob, avatar: "" }]);
    expect(known.get(2)?.avatar).toBe("");
  });

  it("pictures have an address per system", () => {
    expect(avatarUrl("ab", true)).toBe("http://vocal-media.localhost/avatar/ab");
    expect(avatarUrl("ab", false)).toBe("vocal-media://localhost/avatar/ab");
  });
});

describe("layout", () => {
  it("at 480, 900 and 1120 pixels", () => {
    expect(layoutFor(480)).toEqual({ foldChannels: true, pictures: false });
    expect(layoutFor(899)).toEqual({ foldChannels: false, pictures: false });
    expect(layoutFor(900)).toEqual({ foldChannels: false, pictures: true });
    expect(layoutFor(1120)).toEqual({ foldChannels: false, pictures: true });
  });
});

describe("the square of a picture", () => {
  const size = { width: 401, height: 200 };

  it("starts as the largest one, in the middle", () => {
    expect(startCrop(size)).toEqual({ x: 101, y: 0, side: 200 });
  });

  it("changes size around its middle, within limits", () => {
    const smaller = resizeCrop({ x: 100, y: 0, side: 200 }, size, 100);
    expect(smaller).toEqual({ x: 150, y: 50, side: 100 });
    expect(resizeCrop(smaller, size, 5).side).toBe(32);
    expect(resizeCrop({ x: 0, y: 0, side: 100 }, size, 999)).toEqual({ x: 0, y: 0, side: 200 });
    expect(startCrop({ width: 10, height: 20 }).side).toBe(10);
    expect(resizeCrop({ x: 0, y: 0, side: 10 }, { width: 10, height: 20 }, 1).side).toBe(10);
  });

  it("never leaves the picture", () => {
    expect(moveCrop({ x: 150, y: 50, side: 100 }, size, 999, -999)).toEqual({ x: 301, y: 0, side: 100 });
  });

  it("follows the keyboard", () => {
    const crop = { x: 100, y: 50, side: 100 };
    expect(cropAfterKey(crop, size, "ArrowRight")).toEqual({ x: 105, y: 50, side: 100 });
    expect(cropAfterKey(crop, size, "+")?.side).toBe(90);
    expect(cropAfterKey(crop, size, "-")?.side).toBe(110);
    expect(cropAfterKey(crop, size, "a")).toBeNull();
  });
});
