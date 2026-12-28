// Keyboard shortcuts (T3.5.6): how they read, and those that work while vocal is in front. The
// ones that work everywhere are read by the Rust side, which also judges every new choice.
import type { Shortcuts } from "./api";
import type { TreeNode } from "./state";

/** The same as in `shortcuts.rs`, where a test compares them. */
export const DEFAULT_SHORTCUTS: Shortcuts = {
  pushToTalk: null,
  mute: null,
  deafen: null,
  leaveVoice: null,
  showWindow: null,
  previousChannel: "Alt+Up",
  nextChannel: "Alt+Down",
  nextUnread: "Ctrl+U",
  attachFile: "Ctrl+O",
  openSettings: "Ctrl+,",
};

type Row<K> = { key: K; label: string };

export type GlobalKey = "pushToTalk" | "mute" | "deafen" | "leaveVoice" | "showWindow";
export type FrontKey = Exclude<keyof Shortcuts, GlobalKey>;

export const GLOBAL_ROWS: Row<GlobalKey>[] = [
  { key: "pushToTalk", label: "Push-to-talk" },
  { key: "mute", label: "Mute or unmute" },
  { key: "deafen", label: "Deafen or undeafen" },
  { key: "leaveVoice", label: "Leave voice" },
  { key: "showWindow", label: "Show vocal" },
];

export const FRONT_ROWS: Row<FrontKey>[] = [
  { key: "previousChannel", label: "Previous channel" },
  { key: "nextChannel", label: "Next channel" },
  { key: "nextUnread", label: "Next unread channel" },
  { key: "attachFile", label: "Attach a file" },
  { key: "openSettings", label: "Open the settings" },
];

const KEY_NAMES: Record<string, string> = {
  LControl: "Left Ctrl",
  RControl: "Right Ctrl",
  LShift: "Left Shift",
  RShift: "Right Shift",
  LAlt: "Left Alt",
  RAlt: "Right Alt",
  LMeta: "Left Win",
  RMeta: "Right Win",
  CapsLock: "Caps Lock",
  PageUp: "Page Up",
  PageDown: "Page Down",
  Up: "↑",
  Down: "↓",
  Left: "←",
  Right: "→",
  // Named after their place on a US keyboard.
  Comma: ",",
  Dot: ".",
  Minus: "-",
  Equal: "=",
  Slash: "/",
  BackSlash: "\\",
  Semicolon: ";",
  Apostrophe: "'",
  Grave: "`",
  LeftBracket: "[",
  RightBracket: "]",
};

/** The keys of a saved shortcut, as shown: `Ctrl+Mouse4` is "Ctrl" and "Mouse 4". */
export function keyLabels(shortcut: string): string[] {
  const labels: string[] = [];
  let rest = shortcut;
  for (let found = MODIFIER.exec(rest); found; found = MODIFIER.exec(rest)) {
    labels.push(found[1] ?? "");
    rest = rest.slice(found[0].length);
  }
  const numbered = /^(Mouse|Numpad|Key)(\d+)$/.exec(rest);
  if (numbered) {
    const [, kind, number] = numbered;
    labels.push(kind === "Key" ? `${number}` : `${kind} ${number}`);
  } else {
    labels.push(KEY_NAMES[rest] ?? rest);
  }
  return labels;
}

const MODIFIER = /^(Ctrl|Alt|Shift|Win)\+/;

const NAMED: Record<string, string> = {
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  " ": "Space",
};
const KEPT = new Set([
  "Home", "End", "PageUp", "PageDown", "Insert", "Delete", "Backspace", "Escape", "Tab", "Enter", "CapsLock",
]);

type KeyPress = Pick<
  KeyboardEvent,
  "key" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey" | "getModifierState"
>;

/**
 * The shortcut of a key press, as saved, or null for a modifier alone or a dead key. It uses the
 * character typed, not the key's place, so `Ctrl+,` works on every keyboard. AltGr types a
 * character: it is not Ctrl+Alt.
 */
export function shortcutOf(e: KeyPress): string | null {
  if (e.getModifierState("AltGraph")) {
    return null;
  }
  const character = [...e.key].length === 1 && e.key !== " ";
  const key = character
    ? e.key.toUpperCase()
    : (NAMED[e.key] ?? (KEPT.has(e.key) || /^F\d{1,2}$/.test(e.key) ? e.key : null));
  if (key === null) {
    return null;
  }
  // Shift may be how a sign is typed (`?`, or a digit on some keyboards): it is in the
  // character already.
  const shift = e.shiftKey && (!character || key !== key.toLowerCase());
  return [e.ctrlKey && "Ctrl", e.altKey && "Alt", shift && "Shift", e.metaKey && "Win", key]
    .filter(Boolean)
    .join("+");
}

/** What a key press asks while vocal is in front. */
export function frontAction(e: KeyPress, shortcuts: Shortcuts): FrontKey | null {
  const pressed = shortcutOf(e);
  return pressed === null ? null : (FRONT_ROWS.find((row) => shortcuts[row.key] === pressed)?.key ?? null);
}

/** Channel ids from top to bottom. */
export function channelOrder(tree: TreeNode[]): number[] {
  return tree.flatMap((node) => [node.channel.id, ...channelOrder(node.children)]);
}

/** The next channel down (`step` 1) or up (-1) that `wanted` accepts, going round; null if none. */
export function channelFrom(
  order: number[],
  open: number | null,
  step: 1 | -1,
  wanted: (id: number) => boolean = () => true,
): number | null {
  const at = open === null ? -1 : order.indexOf(open);
  const start = at === -1 && step === -1 ? order.length : at;
  for (let i = 1; i <= order.length; i++) {
    const id = order[(start + step * i + order.length * 2) % order.length];
    if (id !== undefined && id !== open && wanted(id)) {
      return id;
    }
  }
  return null;
}
