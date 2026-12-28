// What the interface shows, built from the event stream. Pure functions, tested with Vitest.
import type { Channel, Member, UiEvent } from "./api";
import { learn, type People } from "./people";

export type Connection = "connected" | "reconnecting" | "disconnected";

export interface ViewState {
  sessionId: number | null;
  /** May create invitation links. */
  canInvite: boolean;
  /** May remove people from a channel or from the server. */
  canKick: boolean;
  /** May create, edit and delete channels. */
  canManageChannels: boolean;
  channels: Channel[];
  members: Map<number, Member>;
  /** What is known of accounts, by user id; those who left stay. */
  people: People;
  /** Goes up at each reconnection, whose session id may be the one of before. */
  reconnections: number;
  /** Remote sessions currently speaking. */
  speaking: Set<number>;
  /** The own microphone, from the voice activity detector. */
  localSpeaking: boolean;
  levelDb: number;
  connection: Connection;
  /** Last problem worth showing, if any. */
  notice: string | null;
  /** Who removed the user from the voice channel, until they join one again. */
  kickedBy: string | null;
}

export const initialState: ViewState = {
  sessionId: null,
  canInvite: false,
  canKick: false,
  canManageChannels: false,
  channels: [],
  members: new Map(),
  people: new Map(),
  reconnections: 0,
  speaking: new Set(),
  localSpeaking: false,
  levelDb: -100,
  connection: "disconnected",
  notice: null,
  kickedBy: null,
};

export function reduce(state: ViewState, event: UiEvent): ViewState {
  switch (event.type) {
    case "state": {
      const members = new Map(event.members.filter((m) => m.connected).map((m) => [m.sessionId, m]));
      return {
        ...state,
        sessionId: event.sessionId ?? state.sessionId,
        canInvite: event.canInvite,
        canKick: event.canKick,
        canManageChannels: event.canManageChannels,
        channels: event.channels,
        members,
        people: learn(state.people, event.members),
        speaking: new Set(event.newConnection ? [] : [...state.speaking].filter((id) => members.has(id))),
        connection: "connected",
        notice: null,
      };
    }
    case "member": {
      const members = new Map(state.members);
      const speaking = new Set(state.speaking);
      if (event.member.connected) {
        members.set(event.member.sessionId, event.member);
      } else {
        members.delete(event.member.sessionId);
        speaking.delete(event.member.sessionId);
      }
      const joined = event.member.sessionId === state.sessionId && event.member.channelId !== 0;
      const people = learn(state.people, [event.member]);
      return { ...state, members, people, speaking, kickedBy: joined ? null : state.kickedBy };
    }
    case "profiles":
      return { ...state, people: learn(state.people, event.profiles) };
    case "speaking": {
      const speaking = new Set(state.speaking);
      if (event.active) {
        speaking.add(event.sessionId);
      } else {
        speaking.delete(event.sessionId);
      }
      return { ...state, speaking };
    }
    case "localActivity":
      return { ...state, localSpeaking: event.speaking, levelDb: event.levelDb };
    case "reconnecting":
      return { ...state, connection: "reconnecting", speaking: new Set() };
    case "reconnected":
      return {
        ...state,
        connection: "connected",
        sessionId: event.sessionId ?? state.sessionId,
        reconnections: state.reconnections + 1,
      };
    case "kicked":
      return { ...state, kickedBy: event.by };
    case "disconnected":
      return { ...initialState, notice: event.reason };
    case "audioUnavailable":
      return { ...state, notice: `No sound: ${event.reason}.` };
    default:
      // Chat events: see `chat/model.ts`.
      return state;
  }
}

/** Whether a member shows as speaking. The own session follows the local microphone. */
export function isSpeaking(state: ViewState, sessionId: number): boolean {
  if (sessionId === state.sessionId) {
    const me = state.members.get(sessionId);
    return state.localSpeaking && !!me && me.channelId !== 0 && !me.muted && !me.deafened;
  }
  return state.speaking.has(sessionId);
}

type VoiceChannel = { id: number; name: string; profile: string };
type RunningVoice = Pick<VoiceChannel, "id" | "profile">;

/** The voice channel the user is in, if any. */
export function ownVoiceChannel(state: ViewState): VoiceChannel | null {
  const me = state.sessionId === null ? undefined : state.members.get(state.sessionId);
  return state.channels.find((c) => c.id === me?.channelId) ?? null;
}

/**
 * The channel to join again so that the voice uses its new profile, which only applies when
 * the audio starts; null if its profile did not change.
 */
export function voiceRestart(before: RunningVoice | null, after: RunningVoice | null): number | null {
  return before && after && before.id === after.id && before.profile !== after.profile ? after.id : null;
}

export interface TreeNode {
  channel: Channel;
  members: Member[];
  children: TreeNode[];
}

const byPosition = (a: Channel, b: Channel) =>
  a.position - b.position || a.name.localeCompare(b.name);
const byName = (a: Member, b: Member) =>
  a.displayName.localeCompare(b.displayName, undefined, { sensitivity: "base" });

/** The people in a voice channel, by name. */
export function membersOf(state: ViewState, channelId: number): Member[] {
  return [...state.members.values()].filter((m) => m.channelId === channelId).sort(byName);
}

/** Sub-channels go one level deep; the server refuses more. Deeper ones made before stay. */
export function canHaveSubChannels(channel: Channel): boolean {
  return channel.parentId === 0;
}

/** Channels nested by parent, with the members in each; a missing parent puts it at the top. */
export function buildTree(channels: Channel[], members: Iterable<Member>): TreeNode[] {
  const nodes = new Map<number, TreeNode>();
  for (const channel of [...channels].sort(byPosition)) {
    nodes.set(channel.id, { channel, members: [], children: [] });
  }
  for (const member of members) {
    nodes.get(member.channelId)?.members.push(member);
  }
  const roots: TreeNode[] = [];
  for (const node of nodes.values()) {
    node.members.sort(byName);
    const parent = nodes.get(node.channel.parentId);
    if (parent && parent !== node) {
      parent.children.push(node);
    } else {
      roots.push(node);
    }
  }
  return roots;
}
