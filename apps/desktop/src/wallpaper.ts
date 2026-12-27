// Where the wallpaper goes: one layer per screen, in CSS pixels from the desktop's origin.
import { convertFileSrc } from "@tauri-apps/api/core";
import type { CSSProperties } from "react";
import type { Wallpaper } from "./api";

type Screen = { position: { x: number; y: number }; size: { width: number; height: number } };
type Rect = { left: number; top: number; width: number; height: number };

/** One rectangle around all the screens. */
function around(rects: Rect[]): Rect {
  const left = Math.min(...rects.map((r) => r.left));
  const top = Math.min(...rects.map((r) => r.top));
  return {
    left,
    top,
    width: Math.max(...rects.map((r) => r.left + r.width)) - left,
    height: Math.max(...rects.map((r) => r.top + r.height)) - top,
  };
}

const SIZE = {
  fill: "cover",
  fit: "contain",
  stretch: "100% 100%",
  center: "auto",
  tile: "auto",
  span: "cover",
} as const;

export function layers(wallpaper: Wallpaper, monitors: Screen[], blur: number, scale: number) {
  if (wallpaper.version === null || monitors.length === 0) {
    return [];
  }
  const rects = monitors.map(({ position, size }) => ({
    left: position.x / scale,
    top: position.y / scale,
    width: size.width / scale,
    height: size.height / scale,
  }));
  const url = convertFileSrc(`wallpaper/${wallpaper.version}`, "vocal-media");
  const picture: CSSProperties = {
    position: "absolute",
    // Past the edges of the screen, where the blur would fade out.
    inset: `${-2 * blur}px`,
    filter: `blur(${blur}px)`,
    // One pixel of the picture is one pixel of the screen when it is not resized.
    backgroundImage: `image-set(url("${url}") ${scale}x)`,
    backgroundSize: SIZE[wallpaper.placement],
    backgroundPosition: wallpaper.placement === "tile" ? "0 0" : "center",
    backgroundRepeat: wallpaper.placement === "tile" ? "repeat" : "no-repeat",
  };
  return (wallpaper.placement === "span" ? [around(rects)] : rects).map((screen) => ({
    key: `${screen.left},${screen.top}`,
    screen,
    picture,
  }));
}
