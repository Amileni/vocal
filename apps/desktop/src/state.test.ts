import { describe, expect, it } from "vitest";
import type { Channel, Member } from "./api";
import { buildTree, canHaveSubChannels, initialState, isSpeaking, ownVoiceChannel, reduce, voiceRestart } from "./state";

const channel = (id: number, parentId: number, name: string, position = 0): Channel => ({
  id,
  parentId,
  name,
  position,
  profile: "voice",
  bitrateKbps: 0,
  canSend: true,
  canAttach: true,
  canManageMessages: false,
});

const member = (sessionId: number, displayName: string, channelId: number): Member => ({
  sessionId,
  userId: sessionId * 10,
  displayName,
  channelId,
  muted: false,
  deafened: false,
  personalMessage: "",
  avatar: "",
  connected: true,
});

describe("buildTree", () => {
  it("nests channels by parent and sorts them by position, then name", () => {
    const tree = buildTree(
      [channel(3, 1, "Zeta"), channel(1, 0, "Lobby", 1), channel(2, 0, "Music", 0), channel(4, 1, "Alpha")],
      [],
    );
    expect(tree.map((n) => n.channel.name)).toEqual(["Music", "Lobby"]);
    expect(tree[1].children.map((n) => n.channel.name)).toEqual(["Alpha", "Zeta"]);
  });

  it("puts members in their channel, sorted by name, and skips those outside voice", () => {
    const tree = buildTree(
      [channel(1, 0, "Lobby")],
      [member(1, "bob", 1), member(2, "Alice", 1), member(3, "carol", 0)],
    );
    expect(tree[0].members.map((m) => m.displayName)).toEqual(["Alice", "bob"]);
  });

  it("offers sub-channels in top channels only", () => {
    expect(canHaveSubChannels(channel(1, 0, "Lobby"))).toBe(true);
    expect(canHaveSubChannels(channel(4, 1, "Games"))).toBe(false);
  });

  it("keeps a channel whose parent is unknown at the top", () => {
    const tree = buildTree([channel(5, 99, "Orphan")], []);
    expect(tree.map((n) => n.channel.name)).toEqual(["Orphan"]);
  });
});

describe("reduce", () => {
  const connected = reduce(initialState, {
    type: "state",
    sessionId: 1,
    canInvite: true,
    canKick: true,
    canManageChannels: true,
    newConnection: true,
    channels: [channel(1, 0, "Lobby")],
    members: [member(1, "alice", 1), member(2, "bob", 1)],
  });

  it("takes the full state and the own session", () => {
    expect(connected.sessionId).toBe(1);
    expect(connected.connection).toBe("connected");
    expect(connected.canInvite).toBe(true);
    expect(connected.canKick).toBe(true);
    expect([...connected.members.keys()]).toEqual([1, 2]);
  });

  it("updates and removes members", () => {
    const moved = reduce(connected, { type: "member", member: { ...member(2, "bob", 0), muted: true } });
    expect(moved.members.get(2)?.muted).toBe(true);
    const gone = reduce(moved, { type: "member", member: { ...member(2, "bob", 0), connected: false } });
    expect(gone.members.has(2)).toBe(false);
    expect(connected.members.has(2)).toBe(true);
  });

  it("follows who speaks, and forgets it with a new state", () => {
    const speaking = reduce(connected, { type: "speaking", sessionId: 2, active: true });
    expect(isSpeaking(speaking, 2)).toBe(true);
    expect(isSpeaking(reduce(speaking, { type: "speaking", sessionId: 2, active: false }), 2)).toBe(false);
    const state = { type: "state", sessionId: 1, canInvite: false, canKick: false, canManageChannels: false, channels: [] } as const;
    const fresh = reduce(speaking, { ...state, channels: [], members: [], newConnection: true });
    expect(isSpeaking(fresh, 2)).toBe(false);
    // The channels changed on the same connection: whoever speaks still does.
    const members = [member(1, "alice", 1), member(2, "bob", 1)];
    const changed = reduce(speaking, { ...state, channels: [], members, newConnection: false });
    expect(isSpeaking(changed, 2)).toBe(true);
    const left = reduce(speaking, { ...state, channels: [], members: [members[0]], newConnection: false });
    expect(isSpeaking(left, 2)).toBe(false);
  });

  it("restarts the voice only when the profile of the own channel changed", () => {
    expect(connected.canManageChannels).toBe(true);
    const before = ownVoiceChannel(connected);
    const music = { ...channel(1, 0, "Lobby"), profile: "music" };
    const after = ownVoiceChannel({ ...connected, channels: [music] });
    expect(voiceRestart(before, after)).toBe(1);
    expect(voiceRestart(before, ownVoiceChannel({ ...connected, channels: [channel(1, 0, "Hall")] }))).toBeNull();
    // Joined another channel, or left: the voice already follows.
    const moved = reduce(connected, { type: "member", member: member(1, "alice", 0) });
    expect(voiceRestart(before, ownVoiceChannel(moved))).toBeNull();
    expect(voiceRestart(before, { id: 2, profile: "music" })).toBeNull();
    expect(voiceRestart(null, after)).toBeNull();
  });

  it("shows the own speaking state from the local activity, unless muted or deafened", () => {
    const talking = reduce(connected, { type: "localActivity", speaking: true, sending: true, levelDb: -20 });
    expect(isSpeaking(talking, 1)).toBe(true);
    expect(talking.levelDb).toBe(-20);
    const muted = reduce(talking, { type: "member", member: { ...member(1, "alice", 1), muted: true } });
    expect(isSpeaking(muted, 1)).toBe(false);
    const deafened = reduce(talking, { type: "member", member: { ...member(1, "alice", 1), deafened: true } });
    expect(isSpeaking(deafened, 1)).toBe(false);
  });

  it("tracks the connection", () => {
    const lost = reduce(connected, { type: "reconnecting" });
    expect(lost.connection).toBe("reconnecting");
    const back = reduce(lost, { type: "reconnected", sessionId: 9 });
    expect(back.connection).toBe("connected");
    expect(back.sessionId).toBe(9);
    // A server that started again may give the same session id: still another connection.
    expect(back.reconnections).toBe(lost.reconnections + 1);
    const again = reduce(reduce(back, { type: "reconnecting" }), { type: "reconnected", sessionId: 9 });
    expect(again.reconnections).toBe(back.reconnections + 1);
    const over = reduce(back, { type: "disconnected", reason: "authentication refused" });
    expect(over.connection).toBe("disconnected");
    expect(over.notice).toBe("authentication refused");
  });

  it("says who removed the user from the channel, until they join one again", () => {
    const kicked = reduce(connected, { type: "kicked", by: "carol" });
    expect(kicked.kickedBy).toBe("carol");
    const out = reduce(kicked, { type: "member", member: member(1, "alice", 0) });
    const other = reduce(out, { type: "member", member: member(2, "bob", 1) });
    expect(other.kickedBy).toBe("carol");
    const back = reduce(other, { type: "member", member: member(1, "alice", 1) });
    expect(back.kickedBy).toBeNull();
  });

  it("keeps a notice when the audio is unavailable", () => {
    const silent = reduce(connected, { type: "audioUnavailable", reason: "no microphone" });
    expect(silent.notice).toContain("no microphone");
  });
});
