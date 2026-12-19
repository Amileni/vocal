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
  | { type: "state"; sessionId: number | null; channels: Channel[]; members: Member[] }
  | { type: "member"; member: Member }
  | { type: "speaking"; sessionId: number; active: boolean }
  | { type: "localActivity"; speaking: boolean; levelDb: number }
  | { type: "reconnecting" }
  | { type: "reconnected"; sessionId: number | null }
  | { type: "disconnected"; reason: string }
  | { type: "audioUnavailable"; reason: string };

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

export type About = { version: string; license: string; sourceUrl: string };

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
  onEvent: (handler: (event: UiEvent) => void): Promise<UnlistenFn> =>
    listen<UiEvent>(EVENT, (e) => handler(e.payload)),
};
