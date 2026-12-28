// The square of a picture kept as a profile picture. Pure functions, tested with Vitest; every
// result is made of whole pixels inside the picture, which is what the Rust side accepts.
import type { Crop } from "./api";

export type Size = { width: number; height: number };

/** Smallest square, in pixels: less is only a blur. */
const MIN_SIDE = 32;

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, Math.round(value)));

export function largestSide(size: Size): number {
  return Math.min(size.width, size.height);
}

export function smallestSide(size: Size): number {
  return Math.min(MIN_SIDE, largestSide(size));
}

function at(size: Size, x: number, y: number, side: number): Crop {
  return { x: clamp(x, 0, size.width - side), y: clamp(y, 0, size.height - side), side };
}

/** The largest square, in the middle. */
export function startCrop(size: Size): Crop {
  const side = largestSide(size);
  return at(size, (size.width - side) / 2, (size.height - side) / 2, side);
}

/** Another size around the same middle. */
export function resizeCrop(crop: Crop, size: Size, side: number): Crop {
  const next = clamp(side, smallestSide(size), largestSide(size));
  const shift = (crop.side - next) / 2;
  return at(size, crop.x + shift, crop.y + shift, next);
}

export function moveCrop(crop: Crop, size: Size, dx: number, dy: number): Crop {
  return at(size, crop.x + dx, crop.y + dy, crop.side);
}

/** What a key does to the square: the arrows move it, `+` and `-` change its size. */
export function cropAfterKey(crop: Crop, size: Size, key: string): Crop | null {
  const step = Math.max(1, Math.round(crop.side / 20));
  switch (key) {
    case "ArrowLeft":
      return moveCrop(crop, size, -step, 0);
    case "ArrowRight":
      return moveCrop(crop, size, step, 0);
    case "ArrowUp":
      return moveCrop(crop, size, 0, -step);
    case "ArrowDown":
      return moveCrop(crop, size, 0, step);
    case "+":
    case "=":
      return resizeCrop(crop, size, crop.side - 2 * step);
    case "-":
      return resizeCrop(crop, size, crop.side + 2 * step);
    default:
      return null;
  }
}
