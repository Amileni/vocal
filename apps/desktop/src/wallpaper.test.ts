import { describe, expect, it, vi } from "vitest";
import type { Wallpaper } from "./api";
import { layers } from "./wallpaper";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string, protocol: string) =>
    `http://${protocol}.localhost/${encodeURIComponent(path)}`,
}));

const screen = (x: number, y: number, width: number, height: number) => ({
  position: { x, y },
  size: { width, height },
});
const wallpaper = (placement: Wallpaper["placement"] = "fill"): Wallpaper => ({
  version: "1-2",
  placement,
  color: "",
});

describe("wallpaper", () => {
  it("covers each screen, in CSS pixels", () => {
    const found = layers(wallpaper(), [screen(0, 0, 3840, 2160), screen(-1920, 100, 1920, 1080)], 10, 2);
    expect(found.map((l) => l.screen)).toEqual([
      { left: 0, top: 0, width: 1920, height: 1080 },
      { left: -960, top: 50, width: 960, height: 540 },
    ]);
    expect(found[0]?.picture).toMatchObject({
      inset: "-20px",
      filter: "blur(10px)",
      backgroundSize: "cover",
      backgroundImage: 'image-set(url("http://vocal-media.localhost/wallpaper%2F1-2") 2x)',
    });
  });

  it("spans all the screens with one picture", () => {
    const found = layers(wallpaper("span"), [screen(0, 0, 100, 50), screen(100, -10, 50, 80)], 0, 1);
    expect(found.map((l) => l.screen)).toEqual([{ left: 0, top: -10, width: 150, height: 80 }]);
  });

  it("has no layer without a picture", () => {
    expect(layers({ ...wallpaper(), version: null }, [screen(0, 0, 10, 10)], 5, 1)).toEqual([]);
  });
});
