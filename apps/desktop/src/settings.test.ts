import { describe, expect, it } from "vitest";
import type { Settings } from "./api";
import { keyLabel, meterPercent, processingShown, volumeOf, withProcessing } from "./settings";

const base = {
  server: "vocal.example.org:4433",
  volumes: { "vocal.example.org:4433": { "7": { volume: 1.5, muted: true } } },
  processing: { enabled: true, noiseSuppression: true, gainControl: false, echoCancellation: true },
} as unknown as Settings;

describe("settings helpers", () => {
  it("maps the level to the meter, from -90 dBFS to 0", () => {
    expect(meterPercent(-100)).toBe(0);
    expect(meterPercent(-90)).toBe(0);
    expect(meterPercent(-45)).toBe(50);
    expect(meterPercent(0)).toBe(100);
    expect(meterPercent(6)).toBe(100);
  });

  it("finds a person's volume on the current server, 100 % by default", () => {
    expect(volumeOf(base, 7)).toEqual({ volume: 1.5, muted: true });
    expect(volumeOf(base, 8)).toEqual({ volume: 1, muted: false });
    expect(volumeOf({ ...base, server: "other:1" }, 7)).toEqual({ volume: 1, muted: false });
  });

  it("changes one processing switch and keeps the others", () => {
    const next = withProcessing(base, { gainControl: true });
    expect(next.processing).toEqual({ ...base.processing, gainControl: true });
    expect(base.processing.gainControl).toBe(false);
  });

  it("shows every processing step as off while all are off, and the choices again after", () => {
    const off = withProcessing(base, { enabled: false });
    expect(processingShown(off, "noiseSuppression")).toBe(false);
    expect(processingShown(off, "echoCancellation")).toBe(false);
    const on = withProcessing(off, { enabled: true });
    expect(processingShown(on, "noiseSuppression")).toBe(true);
    expect(processingShown(on, "gainControl")).toBe(false);
  });

  it("names keys and mouse buttons for people", () => {
    expect(keyLabel(null)).toBe("not set");
    expect(keyLabel("Mouse4")).toBe("Mouse button 4");
    expect(keyLabel("LControl")).toBe("Left Ctrl");
    expect(keyLabel("F13")).toBe("F13");
  });
});
