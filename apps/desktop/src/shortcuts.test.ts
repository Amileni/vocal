import { describe, expect, it } from "vitest";
import type { Channel } from "./api";
import { buildTree } from "./state";
import { channelFrom, channelOrder, DEFAULT_SHORTCUTS, frontAction, keyLabels, shortcutOf } from "./shortcuts";

/** A key press as Chromium reports it; `held` as in "Ctrl+Shift". */
function press(key: string, held = "") {
  const has = (name: string) => held.split("+").includes(name);
  return {
    key,
    // Windows reports AltGr as Ctrl with Alt.
    ctrlKey: has("Ctrl") || has("AltGraph"),
    altKey: has("Alt") || has("AltGraph"),
    shiftKey: has("Shift"),
    metaKey: has("Win"),
    getModifierState: (name: string) => has(name),
  };
}

describe("shortcuts", () => {
  it("a key press becomes the text that is saved", () => {
    expect(shortcutOf(press("u", "Ctrl"))).toBe("Ctrl+U");
    expect(shortcutOf(press("U", "Ctrl+Shift"))).toBe("Ctrl+Shift+U");
    expect(shortcutOf(press("ArrowUp", "Alt"))).toBe("Alt+Up");
    expect(shortcutOf(press("F5"))).toBe("F5");
    expect(shortcutOf(press(" ", "Ctrl"))).toBe("Ctrl+Space");
    expect(shortcutOf(press("é", "Alt"))).toBe("Alt+É");
    for (const key of ["Control", "Shift", "Dead", "Process", "Unidentified"]) {
      expect(shortcutOf(press(key, "Ctrl"))).toBeNull();
    }
  });

  it("uses the character typed, whatever the keyboard", () => {
    // The comma is another key on AZERTY, and `?` needs Shift there as on QWERTY.
    expect(frontAction(press(",", "Ctrl"), DEFAULT_SHORTCUTS)).toBe("openSettings");
    expect(shortcutOf(press("?", "Ctrl+Shift"))).toBe("Ctrl+?");
    expect(shortcutOf(press("1", "Ctrl+Shift"))).toBe("Ctrl+1");
    // Caps Lock on.
    expect(frontAction(press("U", "Ctrl"), DEFAULT_SHORTCUTS)).toBe("nextUnread");
  });

  it("altgr is not ctrl alt", () => {
    const shortcuts = { ...DEFAULT_SHORTCUTS, attachFile: "Ctrl+Alt+E" };
    expect(frontAction(press("e", "Ctrl+Alt"), shortcuts)).toBe("attachFile");
    expect(frontAction(press("e", "AltGraph"), shortcuts)).toBeNull();
    expect(shortcutOf(press("€", "AltGraph"))).toBeNull();
  });

  it("a cleared shortcut does nothing", () => {
    expect(frontAction(press("o", "Ctrl"), { ...DEFAULT_SHORTCUTS, attachFile: null })).toBeNull();
    expect(frontAction(press("o"), DEFAULT_SHORTCUTS)).toBeNull();
    // The global ones are not for the window.
    expect(frontAction(press("m", "Ctrl"), { ...DEFAULT_SHORTCUTS, mute: "Ctrl+M" })).toBeNull();
  });

  it("shows the keys", () => {
    expect(keyLabels("Ctrl+Shift+M")).toEqual(["Ctrl", "Shift", "M"]);
    expect(keyLabels("Mouse4")).toEqual(["Mouse 4"]);
    expect(keyLabels("LControl")).toEqual(["Left Ctrl"]);
    expect(keyLabels("Alt+Up")).toEqual(["Alt", "↑"]);
    expect(keyLabels("Ctrl+Key1")).toEqual(["Ctrl", "1"]);
    expect(keyLabels("Ctrl++")).toEqual(["Ctrl", "+"]);
  });

  it("goes through the channels as the tree shows them, and round", () => {
    const channel = (id: number, position: number, parentId = 0) => ({ id, position, parentId, name: `c${id}` }) as Channel;
    const order = channelOrder(buildTree([channel(1, 0), channel(2, 1), channel(3, 0, 1)], []));
    expect(order).toEqual([1, 3, 2]);
    expect(channelFrom(order, 1, 1)).toBe(3);
    expect(channelFrom(order, 2, 1)).toBe(1);
    expect(channelFrom(order, 1, -1)).toBe(2);
    expect(channelFrom(order, null, 1)).toBe(1);
    expect(channelFrom(order, null, -1)).toBe(2);
    // The next unread one, never the one that is open.
    expect(channelFrom(order, 3, 1, (id) => id === 1)).toBe(1);
    expect(channelFrom(order, 3, 1, (id) => id === 3)).toBeNull();
    expect(channelFrom([], null, 1)).toBeNull();
    expect(channelFrom([7], 7, 1)).toBeNull();
  });
});
