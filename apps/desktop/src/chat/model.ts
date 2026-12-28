// The chat as the interface shows it, built from the event stream and history pages. Pure
// functions, tested with Vitest.
import type { ChatStatus, Draft, HistoryPage, Member, Message, UiEvent } from "../api";

/** How long "… is typing" stays after the last notice (decision D17). */
export const TYPING_SHOWN_MS = 5000;

export interface ChannelChat {
  /** Oldest first, one entry per message id. */
  messages: Message[];
  /** Older messages remain on the server. */
  hasMore: boolean;
  /** The latest page was loaded once. */
  loaded: boolean;
}

/** A line of the chat that is not a message: a device joined or left. */
export interface Notice {
  key: number;
  atMs: number;
  text: string;
}

export interface ChatState {
  status: ChatStatus;
  /** Per channel. */
  notices: Map<number, Notice[]>;
  /** Accounts whose identity changed, not accepted yet: id to name. */
  identityChanges: Map<number, string>;
  channels: Map<number, ChannelChat>;
  unread: Map<number, { count: number; mentions: number }>;
  /** Per channel, per user: the name and until when it shows. */
  typing: Map<number, Map<number, { name: string; until: number }>>;
}

export const initialChat: ChatState = {
  status: "off",
  notices: new Map(),
  identityChanges: new Map(),
  channels: new Map(),
  unread: new Map(),
  typing: new Map(),
};

const empty: ChannelChat = { messages: [], hasMore: true, loaded: false };

/** Messages merged by id: a later version replaces an earlier one; sorted by id. */
function merge(messages: Message[], added: Message[]): Message[] {
  const byId = new Map(messages.map((m) => [m.id, m]));
  for (const message of added) {
    byId.set(message.id, message);
  }
  return [...byId.values()].sort((a, b) => a.id - b.id);
}

function withChannel(state: ChatState, channelId: number, f: (c: ChannelChat) => ChannelChat) {
  const channels = new Map(state.channels);
  channels.set(channelId, f(state.channels.get(channelId) ?? empty));
  return channels;
}

function stopTyping(state: ChatState, channelId: number, userId: number) {
  const current = state.typing.get(channelId);
  if (!current?.has(userId)) {
    return state.typing;
  }
  const typing = new Map(state.typing);
  const users = new Map(current);
  users.delete(userId);
  typing.set(channelId, users);
  return typing;
}

export function reduceChat(state: ChatState, event: UiEvent, now: number): ChatState {
  switch (event.type) {
    case "chat":
      return { ...state, status: event.status };
    case "state": {
      if (event.newConnection) {
        // What was loaded may be stale, counters come again.
        return { ...initialChat, status: state.status };
      }
      const visible = new Set(event.channels.map((c) => c.id));
      const keep = <T>(map: Map<number, T>) => new Map([...map].filter(([id]) => visible.has(id)));
      return {
        ...state,
        channels: keep(state.channels),
        notices: keep(state.notices),
        typing: keep(state.typing),
        unread: keep(state.unread),
      };
    }
    case "disconnected":
      return initialChat;
    case "message": {
      const m = event.message;
      return {
        ...state,
        channels: withChannel(state, m.channelId, (c) => ({
          ...c,
          messages: merge(c.messages, [m]),
        })),
        // Their message arrived: they no longer type.
        typing: stopTyping(state, m.channelId, m.authorId),
      };
    }
    case "messageDeleted":
      return {
        ...state,
        channels: withChannel(state, event.channelId, (c) => ({
          ...c,
          messages: c.messages.map((m) =>
            m.id === event.messageId ? { ...m, kind: "deleted", text: "", attachments: [] } : m,
          ),
        })),
      };
    case "unread": {
      const unread = new Map(state.unread);
      if (event.count === 0 && event.mentions === 0) {
        unread.delete(event.channelId);
      } else {
        unread.set(event.channelId, { count: event.count, mentions: event.mentions });
      }
      return { ...state, unread };
    }
    case "membership": {
      const notices = new Map(state.notices);
      const list = state.notices.get(event.channelId) ?? [];
      const text = event.joined
        ? `${event.name} joined the encrypted chat with a device`
        : `A device of ${event.name} left the encrypted chat`;
      notices.set(event.channelId, [...list, { key: list.length + 1, atMs: now, text }]);
      return { ...state, notices };
    }
    case "identityChanged": {
      const identityChanges = new Map(state.identityChanges);
      identityChanges.set(event.userId, event.name);
      return { ...state, identityChanges };
    }
    case "typing": {
      const typing = new Map(state.typing);
      const users = new Map(state.typing.get(event.channelId));
      users.set(event.userId, { name: event.name, until: now + TYPING_SHOWN_MS });
      typing.set(event.channelId, users);
      return { ...state, typing };
    }
    default:
      return state;
  }
}

/** The identity changes waiting for the user, as the client reports them. */
export function setIdentityChanges(state: ChatState, changes: { userId: number; name: string }[]) {
  return { ...state, identityChanges: new Map(changes.map((c) => [c.userId, c.name])) };
}

/** A longer pause between two messages of the same author names the author again. */
export const GROUP_PAUSE_MS = 7 * 60 * 1000;

export type TimelineItem =
  /** `continued`: same author as the message just above, whose name is not repeated. */
  | { kind: "message"; message: Message; continued: boolean }
  | { kind: "notice"; notice: Notice };

function continues(message: Message, above: Message): boolean {
  return (
    message.authorId === above.authorId &&
    message.replyTo === 0 &&
    message.createdAtMs - above.createdAtMs < GROUP_PAUSE_MS
  );
}

/** Messages and notices of a channel in time order. */
export function timeline(chat: ChannelChat, notices: Notice[] = []): TimelineItem[] {
  const items: ({ kind: "message"; message: Message } | { kind: "notice"; notice: Notice })[] = [
    ...chat.messages.map((message) => ({ kind: "message" as const, message })),
    ...notices.map((notice) => ({ kind: "notice" as const, notice })),
  ];
  const at = (i: (typeof items)[number]) =>
    i.kind === "message" ? i.message.createdAtMs : i.notice.atMs;
  // Stable: messages keep their id order, notices their arrival order.
  return items
    .map((item, index) => ({ item, index }))
    .sort((a, b) => at(a.item) - at(b.item) || a.index - b.index)
    .map(({ item }, i, sorted) => {
      if (item.kind === "notice") {
        return item;
      }
      const above = sorted[i - 1]?.item;
      const continued = above?.kind === "message" && continues(item.message, above.message);
      return { ...item, continued };
    });
}

/** Adds a history page: older messages go before what is there. */
export function addPage(state: ChatState, channelId: number, page: HistoryPage, older: boolean) {
  return {
    ...state,
    channels: withChannel(state, channelId, (c) => ({
      messages: merge(c.messages, page.items),
      // Only a page of older messages says whether more remain before it.
      hasMore: older || !c.loaded ? page.hasMore : c.hasMore,
      loaded: true,
    })),
  };
}

export function channelChat(state: ChatState, channelId: number): ChannelChat {
  return state.channels.get(channelId) ?? empty;
}

/** Names typing in a channel now, the user excepted. */
export function typingNames(state: ChatState, channelId: number, now: number, me?: number) {
  return [...(state.typing.get(channelId) ?? new Map<number, { name: string; until: number }>())]
    .filter(([id, t]) => t.until > now && id !== me)
    .map(([, t]) => t.name)
    .sort((a, b) => a.localeCompare(b));
}

export function typingText(names: string[]): string {
  switch (names.length) {
    case 0:
      return "";
    case 1:
      return `${names[0]} is typing…`;
    case 2:
      return `${names[0]} and ${names[1]} are typing…`;
    default:
      return "Several people are typing…";
  }
}

// ---------------------------------------------------------------- drafts

/** The composer's text and reply target, per channel, while the application runs. */
export type Drafts = Map<number, Draft>;

/**
 * Switching from channel `from` (composer holding `current`) to channel `to`: the current
 * composer is kept for `from`, and `to`'s draft comes back (or an empty one).
 */
export function switchDraft(drafts: Drafts, from: number | null, current: Draft, to: number) {
  const next = new Map(drafts);
  if (from !== null) {
    if (current.text === "" && current.replyTo === 0) {
      next.delete(from);
    } else {
      next.set(from, current);
    }
  }
  return { drafts: next, composer: next.get(to) ?? { text: "", replyTo: 0 } };
}

// ---------------------------------------------------------------- mentions

/** The name being typed after `@` before the caret, if any. */
export function mentionQuery(text: string, caret: number): string | null {
  const before = text.slice(0, caret);
  const at = before.lastIndexOf("@");
  if (at < 0 || (at > 0 && !/\s/.test(before[at - 1]))) {
    return null;
  }
  const query = before.slice(at + 1);
  return /[\n@]/.test(query) || query.length > 32 ? null : query;
}

/** Someone who can be mentioned. */
export type Mentionable = Pick<Member, "userId" | "displayName">;

/** People whose name starts with the query, without repeats, at most `limit`. */
export function mentionCandidates<P extends Mentionable>(people: Iterable<P>, query: string, limit = 20): P[] {
  const seen = new Set<number>();
  const q = query.toLocaleLowerCase();
  const found: P[] = [];
  for (const p of people) {
    if (!seen.has(p.userId) && p.displayName.toLocaleLowerCase().startsWith(q)) {
      seen.add(p.userId);
      found.push(p);
    }
  }
  return found
    .sort((a, b) => a.displayName.localeCompare(b.displayName))
    .slice(0, limit);
}

/** Replaces the `@query` before the caret with `@name `. */
export function applyMention(text: string, caret: number, name: string) {
  const at = text.slice(0, caret).lastIndexOf("@");
  const inserted = `@${name} `;
  return {
    text: text.slice(0, at) + inserted + text.slice(caret),
    caret: at + inserted.length,
  };
}

/** A name put in the text with Tab: what was typed is kept, so that Tab can go to the next. */
export interface Completion {
  /** The text and the caret it gave. It lasts while they stay so. */
  text: string;
  caret: number;
  typed: { text: string; caret: number };
  userId: number;
}

export interface MentionChoice<P extends Mentionable = Mentionable> {
  candidates: P[];
  /** Index of the highlighted candidate. */
  selected: number;
  /** The highlighted name is already in the text. */
  completed: boolean;
  typed: { text: string; caret: number };
}

/** The names to offer for the text being written, `last` being the latest completion. */
export function mentionChoice<P extends Mentionable>(
  text: string,
  caret: number,
  last: Completion | null,
  people: Iterable<P>,
): MentionChoice<P> {
  const current = last !== null && last.text === text && last.caret === caret ? last : null;
  const typed = current?.typed ?? { text, caret };
  const query = mentionQuery(typed.text, typed.caret);
  const candidates = query === null ? [] : mentionCandidates(people, query);
  const index = current ? candidates.findIndex((p) => p.userId === current.userId) : -1;
  return { candidates, selected: Math.max(index, 0), completed: index >= 0, typed };
}

/** Tab (`step` 1) or Shift+Tab (-1): the next name in place of what was typed. */
export function stepMention(choice: MentionChoice, step: 1 | -1): Completion | null {
  const { candidates, selected, completed, typed } = choice;
  const count = candidates.length;
  if (count === 0) {
    return null;
  }
  const first = step === 1 ? 0 : count - 1;
  const person = candidates[completed ? (selected + step + count) % count : first];
  return { ...applyMention(typed.text, typed.caret, person.displayName), typed, userId: person.userId };
}

/**
 * User ids mentioned in a text: `@Name` for a known member, followed by a non-word. Where
 * several names fit, the longest: `@bob-2` is not for `bob`.
 */
export function mentionedIds(text: string, people: Iterable<{ userId: number; name: string }>) {
  const known = [...people];
  const ids = new Set<number>();
  for (let i = text.indexOf("@"); i >= 0; i = text.indexOf("@", i + 1)) {
    if (i > 0 && !/\s/.test(text[i - 1])) {
      continue;
    }
    const here = known.filter(({ name }) => {
      const after = text[i + name.length + 1];
      return text.startsWith(name, i + 1) && (after === undefined || !/[\p{L}\p{N}_]/u.test(after));
    });
    const longest = Math.max(...here.map((p) => p.name.length));
    for (const p of here) {
      if (p.name.length === longest) {
        ids.add(p.userId);
      }
    }
  }
  return [...ids];
}

// ---------------------------------------------------------------- time

/** The time of a message: the hour today, the date as well before. */
export function shortTime(ms: number, now: number, locale?: string): string {
  const at = new Date(ms);
  const today = at.toDateString() === new Date(now).toDateString();
  return at.toLocaleString(locale, today ? { timeStyle: "short" } : { dateStyle: "short", timeStyle: "short" });
}

// ---------------------------------------------------------------- media

/** The `vocal-media` URL of a message's picture (decision D11). */
export function mediaUrl(messageId: number, index: number, kind: "thumb" | "file", windows: boolean) {
  const path = `${messageId}/${index}/${kind}`;
  return windows ? `http://vocal-media.localhost/${path}` : `vocal-media://localhost/${path}`;
}

/** How a picture loads: the connection it was asked on, and whether that failed. */
export type PictureLoad = { connection: number; failed: boolean; again: boolean };

/** What to do on `connection`: a picture that failed on an earlier one is asked again. */
export function retryPicture(load: PictureLoad, connection: number): PictureLoad {
  return load.failed && load.connection !== connection ? { connection, failed: false, again: true } : load;
}

/** The URL to ask; the query, which the application ignores, makes the webview ask again. */
export function pictureUrl(url: string, load: PictureLoad): string {
  return load.again ? `${url}?connection=${load.connection}` : url;
}

/** GIFs up to this size play without a click (decision D15). */
export const AUTOPLAY_GIF_BYTES = 8 * 1024 * 1024;

export function formatSize(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(0)} KiB`;
  }
  return `${(bytes / 1024 / 1024).toFixed(1)} MiB`;
}
