import { describe, expect, it } from "vitest";
import { createLayers, nativeMenuAllowed, placeMenu } from "./ui";

describe("right-click", () => {
  const inside = (matches: boolean) => ({ closest: () => (matches ? {} : null) }) as unknown as Element;

  it("keeps the system menu (cut, copy, paste) in text fields only", () => {
    expect(nativeMenuAllowed(inside(true))).toBe(true);
    expect(nativeMenuAllowed(inside(false))).toBe(false);
    expect(nativeMenuAllowed(null)).toBe(false);
  });

  it("opens the menu at the pointer, moved back inside the window near an edge", () => {
    const menu = { width: 200, height: 100 };
    const view = { width: 960, height: 640 };
    expect(placeMenu({ x: 50, y: 60 }, menu, view)).toEqual({ left: 50, top: 60 });
    expect(placeMenu({ x: 950, y: 630 }, menu, view)).toEqual({ left: 752, top: 532 });
    // Larger than the window: the top left corner stays visible.
    expect(placeMenu({ x: 50, y: 60 }, { width: 2000, height: 2000 }, view)).toEqual({ left: 8, top: 8 });
  });
});

describe("Escape", () => {
  it("closes only the topmost dialog", () => {
    const closed: string[] = [];
    const layers = createLayers();
    layers.open(() => closed.push("settings"));
    const closeEditor = layers.open(() => closed.push("editor"));
    layers.escape();
    expect(closed).toEqual(["editor"]);
    closeEditor();
    layers.escape();
    expect(closed).toEqual(["editor", "settings"]);
  });

  it("does nothing without a dialog", () => {
    expect(createLayers().escape()).toBe(false);
  });
});
