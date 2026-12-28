// The only bridge to the Rust side: Tauri commands and one event stream. The webview never
// opens network connections itself.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** Glass of the frame. `wallpaper`: it is drawn behind the frame, with this blur. */
export type Glass = { transparent: boolean; wallpaper: boolean; blur: number };

/** The desktop wallpaper; `version` changes with the picture, null: a plain color. */
export type Wallpaper = {
  version: string | null;
  placement: "fill" | "fit" | "stretch" | "center" | "tile" | "span";
  color: string;
};

export type Channel = {
  id: number;
  parentId: number;
  name: string;
  position: number;
  profile: string;
  /** Voice bitrate in kb/s; 0 = the profile's own. */
  bitrateKbps: number;
  canSend: boolean;
  canAttach: boolean;
  /** May delete others' messages. */
  canManageMessages: boolean;
};

export type Member = {
  sessionId: number;
  userId: number;
  displayName: string;
  channelId: number;
  muted: boolean;
  deafened: boolean;
  connected: boolean;
  /** One line under the name; empty without one. */
  personalMessage: string;
  /** Names the picture, see `avatarUrl`; empty without one. */
  avatar: string;
};

/** What an account shows beside its name, also when it is away. */
export type Profile = { userId: number; displayName: string; personalMessage: string; avatar: string };

/** The drawings of `assets/avatars`, for those who have no picture at hand. */
export type Drawing = "moon" | "cactus" | "cassette" | "plane" | "gamepad" | "tea" | "light" | "vinyl";

/** A square of a picture, in pixels of the picture as it is shown. */
export type Crop = { x: number; y: number; side: number };

/** An absent field is unchanged. */
export type ProfileChange = {
  personalMessage?: string;
  /** Empty: the username again. */
  displayName?: string;
  avatar?: { type: "remove" } | { type: "drawing"; name: Drawing } | { type: "picture"; avatar: string };
};

export type ChatStatus = "off" | "waiting" | "needsSetup" | "needsRecovery" | "ready";

export type Badge = { name: string; /** `#rrggbb` or empty. */ color: string };

export type Attachment = {
  index: number;
  name: string;
  mime: string;
  size: number;
  width: number;
  height: number;
  thumbnail: boolean;
  thumbnailWidth: number;
  thumbnailHeight: number;
  animated: boolean;
  /** A picture type the chat may show (checked again from the bytes when served). */
  image: boolean;
};

export type Message = {
  id: number;
  channelId: number;
  authorId: number;
  authorName: string;
  authorBadges: Badge[];
  /** Event number; 0 for a message from the history. */
  seq: number;
  replyTo: number;
  createdAtMs: number;
  editedAtMs: number;
  mentions: number[];
  mentionsMe: boolean;
  own: boolean;
  kind: "content" | "deleted" | "unreadable";
  text: string;
  attachments: Attachment[];
};

export type HistoryPage = { items: Message[]; hasMore: boolean; /** The authors. */ profiles: Profile[] };

export type Draft = { text: string; replyTo: number };

export type SendRequest = {
  channelId: number;
  text: string;
  replyTo: number;
  mentions: number[];
  attachments: number[];
  sendId: number;
};

export type ChatSummary = {
  status: ChatStatus;
  unread: { channelId: number; count: number; mentions: number }[];
};

export type UiEvent =
  | {
      type: "state";
      sessionId: number | null;
      canInvite: boolean;
      canKick: boolean;
      canManageChannels: boolean;
      /** First state of a connection; false when only channels or permissions changed. */
      newConnection: boolean;
      channels: Channel[];
      members: Member[];
    }
  | { type: "member"; member: Member }
  | { type: "speaking"; sessionId: number; active: boolean }
  | { type: "localActivity"; speaking: boolean; sending: boolean; levelDb: number }
  | { type: "reconnecting" }
  | { type: "reconnected"; sessionId: number | null }
  | { type: "kicked"; by: string }
  | { type: "disconnected"; reason: string }
  | { type: "audioUnavailable"; reason: string }
  | { type: "chat"; status: ChatStatus }
  | { type: "message"; message: Message }
  | { type: "messageDeleted"; channelId: number; messageId: number }
  | { type: "unread"; channelId: number; count: number; mentions: number }
  | { type: "typing"; channelId: number; userId: number; name: string }
  | { type: "upload"; sendId: number; sent: number; total: number }
  | { type: "membership"; channelId: number; userId: number; name: string; joined: boolean }
  | { type: "identityChanged"; userId: number; name: string }
  | { type: "profiles"; profiles: Profile[] }
  | { type: "openChat"; channelId: number };

export type Device = {
  deviceId: number;
  name: string;
  createdAtMs: number;
  /** 0 = active. */
  revokedAtMs: number;
  /** This device. */
  current: boolean;
};

/** How the account's chat is protected; `phraseOnly`: an account made with 0.3.0-rc.1. */
export type ChatPassword = {
  status: "set" | "phraseOnly" | "unsupported";
  /** Changing the password on this device takes the current one (or the 24 words). */
  needsCurrent: boolean;
};

export type IdentityChange = { userId: number; name: string };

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
  kind:
    | "invalid"
    | "authFailed"
    | "passwordNeeded"
    | "notConnected"
    | "cancelled"
    | "identityChangePending"
    | "failed";
  message?: string;
};

export type KickScope = "channel" | "server";

export type Invite = { url: string; expiresAtMs: number };

export type UpdateInfo = { version: string; notes: string | null };

export type About = { version: string; license: string; sourceUrl: string };

export type Transmit = "pushToTalk" | "voiceActivity" | "continuous";

export type PersonVolume = { volume: number; muted: boolean };

/** Keyboard shortcuts as saved (`Ctrl+Shift+M`, `Mouse4`); null: none. */
export type Shortcuts = {
  /** The first five work everywhere, the others while vocal is in front. */
  pushToTalk: string | null;
  mute: string | null;
  deafen: string | null;
  leaveVoice: string | null;
  showWindow: string | null;
  previousChannel: string | null;
  nextChannel: string | null;
  nextUnread: string | null;
  attachFile: string | null;
  openSettings: string | null;
};

export type Settings = {
  /** Written by the application; sent back unchanged. */
  settingsVersion: number;
  server: string;
  username: string;
  fingerprint: string;
  transmit: Transmit;
  shortcuts: Shortcuts;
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
  /** Which chat messages show a Windows notification. */
  notifyOn: "mentions" | "all" | "nothing";
  /** The message text goes into notifications. */
  notificationText: boolean;
  /** Absent: always, or on hover when the system asks for reduced motion. */
  playGifs: "always" | "onHover" | null;
  /** Notification sounds: volume 0 to 100, and a switch per cue. */
  sounds: { volume: number } & Record<SoundCue, boolean>;
  /** Pace of uploads in MiB/s; 0 = no limit. */
  maxUploadMibPerS: number;
  /** The window's frame is translucent. */
  glassTransparency: boolean;
  /** What shows through the frame, whatever the blur. */
  glassBehind: "wallpaper" | "windows";
  /** Blur of the wallpaper seen through the frame, 0 to 60. */
  glassBlur: number;
  /** Controls and dialogs change with a short transition. */
  shortTransitions: boolean;
  /** Interface theme, checked by `loadSavedTheme` before use; absent: the default. */
  theme?: unknown;
  /** Keys from newer versions, kept as they are. */
  [unknown: string]: unknown;
};

/** What makes a sound: one switch of the settings. */
export type SoundCue =
  | "peerJoined"
  | "peerLeft"
  | "ownChannel"
  | "mute"
  | "deafen"
  | "mention"
  | "connectionLost";

export type DeviceLists = { inputs: string[]; outputs: string[] };

export const EVENT = "vocal:event";

export function errorText(error: unknown): string {
  const e = error as CommandError;
  switch (e?.kind) {
    case "passwordNeeded":
      return "Enter your password.";
    case "notConnected":
      return "Not connected.";
    case "cancelled":
      return "Cancelled.";
    case "identityChangePending":
      return "Someone in this channel has a new identity: compare their safety code and accept it first.";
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
  /** Makes a profile picture of a file and returns its name, for `avatarUrl` and `setProfile`. */
  cropAvatar: async (file: Blob, crop: Crop) =>
    invoke<string>("crop_avatar", new Uint8Array(await file.arrayBuffer()), {
      headers: { "x-crop": `${crop.x},${crop.y},${crop.side}` },
    }),
  setProfile: (request: ProfileChange) => invoke<void>("set_profile", { request }),
  createInvite: () => invoke<Invite>("create_invite"),
  /** Removes someone from their voice channel or from the server; not a ban. */
  kick: (sessionId: number, scope: KickScope) => invoke<void>("kick", { sessionId, scope }),
  createChannel: (parentId: number, name: string, profile: string, bitrateKbps: number) =>
    invoke<void>("create_channel", { parentId, name, profile, bitrateKbps }),
  updateChannel: (channelId: number, name: string, profile: string, bitrateKbps: number) =>
    invoke<void>("update_channel", { channelId, name, profile, bitrateKbps }),
  deleteChannel: (channelId: number) => invoke<void>("delete_channel", { channelId }),
  getSettings: () => invoke<Settings>("get_settings"),
  updateSettings: (settings: Settings) => invoke<void>("update_settings", { settings }),
  glass: () => invoke<Glass>("glass"),
  wallpaper: () => invoke<Wallpaper>("wallpaper"),
  onGlass: (handler: (glass: Glass) => void): Promise<UnlistenFn> =>
    listen<Glass>("vocal:glass", (e) => handler(e.payload)),
  setVolume: (userId: number, volume: PersonVolume) =>
    invoke<void>("set_volume", { userId, volume }),
  previewSound: (cue: SoundCue) => invoke<void>("preview_sound", { cue }),
  listDevices: () => invoke<DeviceLists>("list_devices"),
  /** The full state when signed in (also after a start in the background), else null. */
  currentView: () => invoke<UiEvent | null>("current_view"),
  /** Unread mentions were seen: removes the dot of the notification area icon. */
  mentionsRead: () => invoke<void>("mentions_read"),
  chatSummary: () => invoke<ChatSummary>("chat_summary"),
  history: (channelId: number, before: number) =>
    invoke<HistoryPage>("chat_history", { channelId, before }),
  /** Who can be mentioned in a channel: the accounts that may see it, connected or not. */
  channelMembers: (channelId: number) => invoke<Profile[]>("channel_members", { channelId }),
  send: (request: SendRequest) => invoke<number>("chat_send", { request }),
  cancelSend: (sendId: number) => invoke<void>("chat_cancel_send", { sendId }),
  /** Keeps a file for the next message; returns its id. */
  attach: async (file: File) =>
    invoke<number>("chat_attach", new Uint8Array(await file.arrayBuffer()), {
      headers: { "x-file-name": encodeURIComponent(file.name || "pasted") },
    }),
  discardAttachment: (id: number) => invoke<void>("chat_discard_attachment", { id }),
  edit: (messageId: number, text: string) => invoke<void>("chat_edit", { messageId, text }),
  remove: (messageId: number) => invoke<void>("chat_delete", { messageId }),
  markRead: (channelId: number) => invoke<void>("chat_mark_read", { channelId }),
  typing: (channelId: number) => invoke<void>("chat_typing", { channelId }),
  draft: (channelId: number) => invoke<Draft | null>("chat_draft", { channelId }),
  saveDraft: (channelId: number, draft: Draft | null) =>
    invoke<void>("chat_save_draft", { channelId, draft }),
  /** The channel whose chat is open (null: none), for notifications. */
  openChat: (channelId: number | null) => invoke<void>("chat_open", { channelId }),
  /** Saves an attachment in Downloads and shows it there; returns the path. */
  saveAttachment: (messageId: number, index: number) =>
    invoke<string>("chat_save_attachment", { messageId, index }),
  /** Opens an http(s) link in the system browser. */
  openLink: (url: string) => invoke<void>("open_link", { url }),
  /** Creates the account's identity, under the chat password. */
  createIdentity: (password: string) => invoke<void>("identity_create", { password }),
  /** Unlocks the chat on this device with the chat password. */
  unlockIdentity: (password: string) => invoke<void>("identity_unlock", { password }),
  /** The 24 words of an older account: unlock if needed, and set the password (empty: none). */
  recoverIdentity: (words: string, password: string) =>
    invoke<void>("identity_recover", { words, password }),
  /** Replaces a lost identity, under a new chat password. */
  resetIdentity: (password: string) => invoke<void>("identity_reset", { password }),
  chatPassword: () => invoke<ChatPassword>("chat_password"),
  /** `current` may be empty unless `needsCurrent`. */
  changeChatPassword: (current: string, next: string) =>
    invoke<void>("change_chat_password", { current, new: next }),
  devices: () => invoke<Device[]>("account_devices"),
  revokeDevice: (deviceId: number) => invoke<void>("revoke_device", { deviceId }),
  safetyCode: (userId: number) => invoke<string | null>("safety_code", { userId }),
  identityChanges: () => invoke<IdentityChange[]>("identity_changes"),
  acceptIdentityChange: (userId: number) => invoke<void>("accept_identity_change", { userId }),
  captureShortcut: (pushToTalk: boolean) =>
    invoke<string | null>("capture_shortcut", { pushToTalk }),
  /** No global shortcut acts while the window awaits a key. */
  pauseShortcuts: (paused: boolean) => invoke<void>("pause_shortcuts", { paused }),
  takeOpenLink: () => invoke<LinkOutcome | null>("take_open_link"),
  /// A nudge only: the link itself is taken with `takeOpenLink`, so it is used once.
  onOpenLink: (handler: () => void): Promise<UnlistenFn> =>
    listen("vocal:open-link", () => handler()),
  onEvent: (handler: (event: UiEvent) => void): Promise<UnlistenFn> =>
    listen<UiEvent>(EVENT, (e) => handler(e.payload)),
};
