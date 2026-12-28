import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { Settings } from "../api";
import { DEFAULT_SHORTCUTS } from "../shortcuts";
import { DEFAULT_THEME } from "../theme/model";
import { AboutTab } from "./AboutTab";
import { AppearanceTab } from "./AppearanceTab";
import { ApplicationTab } from "./ApplicationTab";
import { ChatDevicesTab } from "./ChatDevicesTab";
import { ChatTab } from "./ChatTab";
import { ShortcutsTab } from "./ShortcutsTab";
import { SoundsTab } from "./SoundsTab";
import { TABS, lastTab, rememberTab, tabAfterKey, type TabId } from "./tabs";
import { VoiceTab } from "./VoiceTab";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => Promise.reject(new Error("no server")) }));

const SETTINGS: Required<Settings> = {
  settingsVersion: 2,
  server: "vocal.example.org:4433",
  username: "alice",
  fingerprint: "",
  transmit: "voiceActivity",
  shortcuts: DEFAULT_SHORTCUTS,
  vadThresholdDb: -45,
  processing: { enabled: true, noiseSuppression: true, gainControl: true, echoCancellation: false },
  audio: { api: "wasapi", exclusive: false, inputDevice: null, outputDevice: null },
  volumes: {},
  closeButton: "keepRunning",
  startWithWindows: false,
  backgroundNoticeShown: true,
  notifyOn: "mentions",
  notificationText: false,
  playGifs: "always",
  sounds: {
    volume: 70,
    peerJoined: true,
    peerLeft: true,
    ownChannel: true,
    mute: true,
    deafen: false,
    mention: true,
    connectionLost: true,
  },
  maxUploadMibPerS: 1,
  glassTransparency: true,
  glassBehind: "wallpaper",
  glassBlur: 20,
  shortTransitions: true,
  theme: DEFAULT_THEME,
};

/** Set elsewhere: the sign-in form, the member menu, or the application itself. */
const ELSEWHERE = [
  "settingsVersion",
  "server",
  "username",
  "fingerprint",
  "volumes",
  "backgroundNoticeShown",
];

/** `audio.api` and the like; a theme is one setting. */
function keys(settings: Settings): string[] {
  return Object.entries(settings).flatMap(([key, value]) =>
    ["processing", "audio", "shortcuts", "sounds"].includes(key)
      ? Object.keys(value as object).map((k) => `${key}.${k}`)
      : [key],
  );
}

/** The settings a tab has a control for, in every transmission mode. */
function controls(tab: TabId): Set<string> {
  const found = new Set<string>();
  for (const transmit of ["voiceActivity", "pushToTalk"] as const) {
    const common = { settings: { ...SETTINGS, transmit }, apply: () => {} };
    const element = {
      voice: () =>
        h(VoiceTab, {
          ...common,
          levelDb: -60,
          speaking: false,
          profile: null,
          onShortcuts: () => {},
        }),
      shortcuts: () =>
        h(ShortcutsTab, { ...common, capturing: false, onCapturing: () => {}, onError: () => {} }),
      sounds: () => h(SoundsTab, { ...common, onError: () => {} }),
      appearance: () => h(AppearanceTab, common),
      chat: () => h(ChatTab, common),
      chatDevices: () => h(ChatDevicesTab, { access: "ready", userId: 1 }),
      application: () => h(ApplicationTab, common),
      about: () => h(AboutTab),
    }[tab]();
    for (const match of renderToStaticMarkup(element).matchAll(/data-setting="([^"]+)"/g)) {
      found.add(match[1] ?? "");
    }
  }
  return found;
}

describe("settings", () => {
  it("every setting is still reachable, in one tab", () => {
    const all = TABS.flatMap((t) => [...controls(t.id)]);
    const expected = keys(SETTINGS).filter((key) => !ELSEWHERE.includes(key));
    expect(all.sort()).toEqual(expected.sort());
  });

  it("the microphone level is right above the threshold it is compared with", () => {
    const page = renderToStaticMarkup(
      h(VoiceTab, { settings: SETTINGS, apply: () => {}, levelDb: -60, speaking: false, profile: null, onShortcuts: () => {} }),
    );
    const transmit = page.slice(page.indexOf("<legend>Transmit"), page.indexOf("<legend>Processing"));
    expect(transmit).toContain('class="meter"');
    expect(transmit.indexOf('class="meter"')).toBeLessThan(transmit.indexOf('data-setting="vadThresholdDb"'));
    expect(page.match(/class="meter"/g)).toHaveLength(1);
  });

  it("keys move between the tabs and wrap", () => {
    expect(tabAfterKey("voice", "ArrowDown")).toBe("sounds");
    expect(tabAfterKey("voice", "ArrowUp")).toBe("about");
    expect(tabAfterKey("about", "ArrowRight")).toBe("voice");
    expect(tabAfterKey("chat", "Home")).toBe("voice");
    expect(tabAfterKey("chat", "End")).toBe("about");
    expect(tabAfterKey("chat", "a")).toBeNull();
  });

  it("remembers the last tab", () => {
    expect(lastTab()).toBe("voice");
    rememberTab("chat");
    expect(lastTab()).toBe("chat");
  });

  it("sounds: every switch has its Play button, on or off", () => {
    const page = renderToStaticMarkup(h(SoundsTab, { settings: SETTINGS, apply: () => {}, onError: () => {} }));
    expect(page.match(/<button/g)).toHaveLength(7);
    expect(page).not.toContain("disabled");
    expect(page.match(/checked=""/g)).toHaveLength(6);
    expect(page).toContain("70 %");
  });

  it("signed out, the chat devices ask for a connection", () => {
    const page = renderToStaticMarkup(h(ChatDevicesTab, { access: "signedOut", userId: undefined }));
    expect(page).toContain("Sign in");
    expect(page).not.toContain("<button");
  });
});
