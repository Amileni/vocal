// Pure helpers for the settings screen and the member menu.
import type { PersonVolume, Settings } from "./api";

/** The level meter covers -90 to 0 dBFS. */
export function meterPercent(levelDb: number): number {
  return Math.round(Math.min(100, Math.max(0, ((levelDb + 90) / 90) * 100)));
}

const DEFAULT_VOLUME: PersonVolume = { volume: 1, muted: false };

/** A person's local volume on the server the settings were last used with. */
export function volumeOf(settings: Settings, userId: number): PersonVolume {
  return settings.volumes[settings.server]?.[String(userId)] ?? DEFAULT_VOLUME;
}

export function withProcessing(
  settings: Settings,
  change: Partial<Settings["processing"]>,
): Settings {
  return { ...settings, processing: { ...settings.processing, ...change } };
}

/** Whether a processing step shows as on. With "All off" none runs, whatever was chosen. */
export function processingShown(
  settings: Settings,
  step: Exclude<keyof Settings["processing"], "enabled">,
): boolean {
  return settings.processing.enabled && settings.processing[step];
}

const KEY_NAMES: Record<string, string> = {
  LControl: "Left Ctrl",
  RControl: "Right Ctrl",
  LShift: "Left Shift",
  RShift: "Right Shift",
  LAlt: "Left Alt",
  RAlt: "Right Alt",
  CapsLock: "Caps Lock",
};

export function keyLabel(key: string | null): string {
  if (!key) {
    return "not set";
  }
  const mouse = /^Mouse(\d+)$/.exec(key);
  if (mouse) {
    return `Mouse button ${mouse[1]}`;
  }
  return KEY_NAMES[key] ?? key;
}
