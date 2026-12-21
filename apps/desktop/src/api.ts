// The only bridge to the Rust side: Tauri commands and one event stream. The webview never
// opens network connections itself.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Channel = {
  id: number;
  parentId: number;
  name: string;
  position: number;
  profile: string;
};

export type Member = {
  sessionId: number;
  userId: number;
  displayName: string;
  channelId: number;
  muted: boolean;
  deafened: boolean;
  connected: boolean;
};

export type UiEvent =
  | {
      type: "state";
      sessionId: number | null;
      canInvite: boolean;
      channels: Channel[];
      members: Member[];
    }
  | { type: "member"; member: Member }
  | { type: "speaking"; sessionId: number; active: boolean }
  | { type: "localActivity"; speaking: boolean; levelDb: number }
  | { type: "reconnecting" }
  | { type: "reconnected"; sessionId: number | null }
  | { type: "disconnected"; reason: string }
  | { type: "audioUnavailable"; reason: string };

/// A `vocal://connect` link from the invitation page: fills in the sign-in form.
export type OpenLink = { server: string; username: string; fingerprint: string };
/// What the sign-in form does with a link, decided on the Rust side.
export type LinkOutcome =
  | { type: "fill"; link: OpenLink; newServer: boolean }
  | { type: "refused"; server: string };

export type ConnectRequest = {
  server: string;
  username: string;
  /** Empty: use the saved token. */
  password: string;
  /** Empty: public certificate. */
  fingerprint: string;
};

export type CommandError = {
  kind: "invalid" | "authFailed" | "passwordNeeded" | "notConnected" | "failed";
  message?: string;
};

export type Invite = { url: string; expiresAtMs: number };

export type UpdateInfo = { version: string; notes: string | null };

export type About = { version: string; license: string; sourceUrl: string };

export type Transmit = "pushToTalk" | "voiceActivity" | "continuous";

export type PersonVolume = { volume: number; muted: boolean };

export type Settings = {
  server: string;
  username: string;
  fingerprint: string;
  transmit: Transmit;
  pttKey: string | null;
  vadThresholdDb: number;
  processing: {
    enabled: boolean;
    noiseSuppression: boolean;
    gainControl: boolean;
    echoCancellation: boolean;
  };
  audio: {
    api: "wasapi" | "cpal";
    exclusive: boolean;
    inputDevice: string | null;
    outputDevice: string | null;
  };
  /** Per server, then per user id (as a string key). */
  volumes: Record<string, Record<string, PersonVolume>>;
  /** What the window's close button does. */
  closeButton: "keepRunning" | "quit";
  /** Start hidden in the notification area, signed in, when Windows starts. */
  startWithWindows: boolean;
  backgroundNoticeShown: boolean;
  /** Interface theme, checked by `loadSavedTheme` before use; absent: the default. */
  theme?: unknown;
  /** Keys from newer versions, kept as they are. */
  [unknown: string]: unknown;
};

export type DeviceLists = { inputs: string[]; outputs: string[] };

export const EVENT = "vocal:event";

export function errorText(error: unknown): string {
  const e = error as CommandError;
  switch (e?.kind) {
    case "passwordNeeded":
      return "Enter your password.";
    case "notConnected":
      return "Not connected.";
    case "authFailed":
      return `Sign-in refused: ${e.message ?? ""}`.trim();
    case "invalid":
    case "failed":
      return e.message ?? "Something went wrong.";
    default:
      return String(error);
  }
}

export const api = {
  connect: (request: ConnectRequest) => invoke<number>("connect", { request }),
  disconnect: () => invoke<void>("disconnect"),
  join: (channelId: number) => invoke<void>("join", { channelId }),
  leave: () => invoke<void>("leave"),
  setVoiceState: (muted: boolean, deafened: boolean) =>
    invoke<void>("set_voice_state", { muted, deafened }),
  about: () => invoke<About>("about"),
  checkUpdate: () => invoke<UpdateInfo | null>("check_update"),
  installUpdate: () => invoke<void>("install_update"),
  createInvite: () => invoke<Invite>("create_invite"),
  getSettings: () => invoke<Settings>("get_settings"),
  updateSettings: (settings: Settings) => invoke<void>("update_settings", { settings }),
  setVolume: (userId: number, volume: PersonVolume) =>
    invoke<void>("set_volume", { userId, volume }),
  listDevices: () => invoke<DeviceLists>("list_devices"),
  /** The full state when signed in (also after a start in the background), else null. */
  currentView: () => invoke<UiEvent | null>("current_view"),
  /** Unread mentions were seen: removes the dot of the notification area icon. */
  mentionsRead: () => invoke<void>("mentions_read"),
  capturePttKey: () => invoke<string | null>("capture_ptt_key"),
  takeOpenLink: () => invoke<LinkOutcome | null>("take_open_link"),
  /// A nudge only: the link itself is taken with `takeOpenLink`, so it is used once.
  onOpenLink: (handler: () => void): Promise<UnlistenFn> =>
    listen("vocal:open-link", () => handler()),
  onEvent: (handler: (event: UiEvent) => void): Promise<UnlistenFn> =>
    listen<UiEvent>(EVENT, (e) => handler(e.payload)),
};
