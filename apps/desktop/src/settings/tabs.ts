// The tabs of the settings and how the keyboard moves between them.
import type { Settings } from "../api";
import type { IconName } from "../components/Icon";

export type TabProps = { settings: Settings; apply: (next: Settings) => void };

export const TABS = [
  { id: "voice", label: "Voice", icon: "microphone" },
  { id: "sounds", label: "Sounds", icon: "speaker" },
  { id: "shortcuts", label: "Shortcuts", icon: "keyboard" },
  { id: "appearance", label: "Appearance", icon: "settings" },
  { id: "chat", label: "Chat", icon: "chat" },
  { id: "chatDevices", label: "Chat devices", icon: "screen" },
  { id: "application", label: "Application", icon: "window" },
  { id: "about", label: "About", icon: "about" },
] as const satisfies readonly { id: string; label: string; icon: IconName }[];

export type TabId = (typeof TABS)[number]["id"];

/** The tab a key leads to from `from`, or null when the key does not move. */
export function tabAfterKey(from: TabId, key: string): TabId | null {
  const at = TABS.findIndex((t) => t.id === from);
  const last = TABS.length - 1;
  const to: Record<string, number> = {
    ArrowDown: at === last ? 0 : at + 1,
    ArrowRight: at === last ? 0 : at + 1,
    ArrowUp: at === 0 ? last : at - 1,
    ArrowLeft: at === 0 ? last : at - 1,
    Home: 0,
    End: last,
  };
  return TABS[to[key] ?? -1]?.id ?? null;
}

let last: TabId = "voice";

/** The tab shown when the settings open: the last one, until the application quits. */
export const lastTab = () => last;
export const rememberTab = (tab: TabId) => {
  last = tab;
};
