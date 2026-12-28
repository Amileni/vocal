import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { Channel, Message, UiEvent } from "../api";
import { MessageText, QuoteText } from "./Markdown";
import {
  addPage,
  applyMention,
  channelChat,
  initialChat,
  mediaUrl,
  mentionCandidates,
  mentionQuery,
  mentionedIds,
  reduceChat,
  setIdentityChanges,
  shortTime,
  timeline,
  switchDraft,
  pictureUrl,
  retryPicture,
  typingNames,
  typingText,
  TYPING_SHOWN_MS,
  type ChatState,
} from "./model";

function message(id: number, text: string, extra: Partial<Message> = {}): Message {
  return {
    id,
    channelId: 1,
    authorId: 7,
    authorName: "Alice",
    authorBadges: [],
    seq: id,
    replyTo: 0,
    createdAtMs: 0,
    editedAtMs: 0,
    mentions: [],
    mentionsMe: false,
    own: false,
    kind: "content",
    text,
    attachments: [],
    ...extra,
  };
}

const run = (events: UiEvent[], now = 0, from: ChatState = initialChat) =>
  events.reduce((s, e) => reduceChat(s, e, now), from);

describe("message list", () => {
  it("is built from events: new, edited and deleted messages", () => {
    const state = run([
      { type: "message", message: message(2, "second") },
      { type: "message", message: message(1, "first") },
      { type: "message", message: message(2, "second!", { editedAtMs: 5 }) },
      { type: "message", message: message(3, "third") },
      { type: "messageDeleted", channelId: 1, messageId: 3 },
    ]);
    const list = channelChat(state, 1).messages;
    expect(list.map((m) => [m.id, m.text, m.kind])).toEqual([
      [1, "first", "content"],
      [2, "second!", "content"],
      [3, "", "deleted"],
    ]);
    expect(list[1].editedAtMs).toBe(5);
  });

  it("merges older history pages before live messages", () => {
    let state = run([{ type: "message", message: message(10, "live") }]);
    state = addPage(state, 1, { items: [message(8, "a"), message(10, "live")], hasMore: true, profiles: [] }, false);
    expect(channelChat(state, 1).hasMore).toBe(true);
    state = addPage(state, 1, { items: [message(5, "old")], hasMore: false, profiles: [] }, true);
    const chat = channelChat(state, 1);
    expect(chat.messages.map((m) => m.id)).toEqual([5, 8, 10]);
    expect(chat.hasMore).toBe(false);
    expect(chat.loaded).toBe(true);
  });

  it("forgets everything on a new connection, keeping the chat status", () => {
    const state = run([
      { type: "chat", status: "ready" },
      { type: "message", message: message(1, "x") },
      { type: "state", sessionId: 1, canInvite: false, canKick: false, canManageChannels: false, newConnection: true, channels: [], members: [] },
    ]);
    expect(state.status).toBe("ready");
    expect(state.channels.size).toBe(0);
  });

  it("stays when only the channels changed, without the deleted ones", () => {
    const kept: Channel = {
      id: 1,
      parentId: 0,
      name: "Lobby",
      position: 0,
      profile: "voice",
      bitrateKbps: 0,
      canSend: true,
      canAttach: true,
      canManageMessages: false,
    };
    const state = run([
      { type: "chat", status: "ready" },
      { type: "message", message: message(1, "x") },
      { type: "message", message: message(2, "y", { channelId: 2 }) },
      { type: "unread", channelId: 1, count: 1, mentions: 0 },
      { type: "unread", channelId: 2, count: 1, mentions: 0 },
      { type: "state", sessionId: 1, canInvite: false, canKick: false, canManageChannels: false, newConnection: false, channels: [kept], members: [] },
    ]);
    expect(channelChat(state, 1).messages).toHaveLength(1);
    expect([...state.channels.keys()]).toEqual([1]);
    expect([...state.unread.keys()]).toEqual([1]);
  });
});

describe("message groups", () => {
  const minute = 60_000;
  /** Which messages continue the one above, and so do not repeat its author. */
  const continued = (messages: Message[], notices?: Parameters<typeof timeline>[1]) =>
    timeline({ messages, hasMore: false, loaded: true }, notices)
      .filter((i) => i.kind === "message")
      .map((i) => i.continued);

  it("name the author once for messages in a row", () => {
    expect(continued([message(1, "a"), message(2, "b"), message(3, "c")])).toEqual([false, true, true]);
  });

  it("start again with another author", () => {
    expect(continued([message(1, "a"), message(2, "b", { authorId: 8 }), message(3, "c")])).toEqual([
      false,
      false,
      false,
    ]);
  });

  it("start again after a pause of seven minutes", () => {
    const at = (id: number, createdAtMs: number) => message(id, "x", { createdAtMs });
    expect(continued([at(1, 0), at(2, 6 * minute), at(3, 13 * minute)])).toEqual([false, true, false]);
  });

  it("start again with a reply, and after a notice", () => {
    expect(continued([message(1, "a"), message(2, "b", { replyTo: 1 })])).toEqual([false, false]);
    expect(
      continued(
        [message(1, "a", { createdAtMs: 100 }), message(2, "b", { createdAtMs: 300 })],
        [{ key: 1, atMs: 200, text: "Bob joined" }],
      ),
    ).toEqual([false, false]);
  });
});

describe("unread counters", () => {
  it("follow the unread events and disappear at zero", () => {
    let state = run([
      { type: "unread", channelId: 1, count: 3, mentions: 1 },
      { type: "unread", channelId: 2, count: 1, mentions: 0 },
    ]);
    expect(state.unread.get(1)).toEqual({ count: 3, mentions: 1 });
    state = run([{ type: "unread", channelId: 1, count: 0, mentions: 0 }], 0, state);
    expect(state.unread.has(1)).toBe(false);
    expect(state.unread.get(2)).toEqual({ count: 1, mentions: 0 });
  });
});

describe("markdown", () => {
  const render = (text: string) =>
    renderToStaticMarkup(createElement(MessageText, { text, onLink: () => {} }));

  it("refuses raw HTML", () => {
    const html = render('<b onclick="x()">bold</b> <script>alert(1)</script> <img src=x onerror=y>');
    expect(html).not.toContain("<b");
    expect(html).not.toContain("<script");
    expect(html).not.toContain("<img");
    expect(html).not.toContain("onerror");
  });

  it("a quote keeps the words, without links or blocks", () => {
    const html = renderToStaticMarkup(
      createElement(QuoteText, {
        text: "# Title\n\nSee [the plan](https://vocal.example.org/plan) and `config.toml`\n\n- <b>one</b>\n- **two**",
      }),
    );
    expect(html.replace(/\s+/g, " ").trim()).toBe(
      "Title See the plan and <code>config.toml</code> one <strong>two</strong>",
    );
  });

  it("shows no images, keeps links and formatting", () => {
    const html = render("**strong** `code` ![cat](https://vocal.example.org/cat.png) [site](https://vocal.example.org)");
    expect(html).toContain("<strong>strong</strong>");
    expect(html).toContain("<code>code</code>");
    expect(html).not.toContain("<img");
    expect(html).not.toContain("cat.png");
    expect(html).toContain('href="https://vocal.example.org"');
  });

  it("drops javascript links", () => {
    const html = render("[x](javascript:alert(1))");
    expect(html).not.toContain("javascript:");
  });
});

describe("typing indicator", () => {
  it("names who types and expires after 5 s", () => {
    let state = run([{ type: "typing", channelId: 1, userId: 7, name: "Alice" }], 1000);
    state = run([{ type: "typing", channelId: 1, userId: 8, name: "Bob" }], 3000, state);
    expect(typingText(typingNames(state, 1, 3000))).toBe("Alice and Bob are typing…");
    expect(typingText(typingNames(state, 1, 1000 + TYPING_SHOWN_MS))).toBe("Bob is typing…");
    expect(typingText(typingNames(state, 1, 3000 + TYPING_SHOWN_MS))).toBe("");
    state = run([{ type: "typing", channelId: 1, userId: 9, name: "Carol" }], 3000, state);
    expect(typingText(typingNames(state, 1, 3000))).toBe("Several people are typing…");
    // The user's own notices are not shown.
    expect(typingNames(state, 1, 3000, 9)).toEqual(["Alice", "Bob"]);
  });

  it("clears a member when their message arrives", () => {
    let state = run([{ type: "typing", channelId: 1, userId: 7, name: "Alice" }], 0);
    state = run([{ type: "message", message: message(1, "done") }], 10, state);
    expect(typingNames(state, 1, 10)).toEqual([]);
  });
});

describe("drafts", () => {
  it("are kept across a channel switch", () => {
    let { drafts, composer } = switchDraft(new Map(), null, { text: "", replyTo: 0 }, 1);
    expect(composer).toEqual({ text: "", replyTo: 0 });
    ({ drafts, composer } = switchDraft(drafts, 1, { text: "half", replyTo: 4 }, 2));
    expect(composer).toEqual({ text: "", replyTo: 0 });
    ({ drafts, composer } = switchDraft(drafts, 2, { text: "", replyTo: 0 }, 1));
    expect(composer).toEqual({ text: "half", replyTo: 4 });
    expect(drafts.has(2)).toBe(false);
  });
});

describe("mentions", () => {
  const members = [
    { sessionId: 1, userId: 7, displayName: "Alice", channelId: 0, muted: false, deafened: false, connected: true, personalMessage: "", avatar: "" },
    { sessionId: 2, userId: 8, displayName: "Albert", channelId: 1, muted: false, deafened: false, connected: true, personalMessage: "", avatar: "" },
    { sessionId: 3, userId: 7, displayName: "Alice", channelId: 1, muted: false, deafened: false, connected: true, personalMessage: "", avatar: "" },
    { sessionId: 4, userId: 9, displayName: "Bob", channelId: 1, muted: false, deafened: false, connected: true, personalMessage: "", avatar: "" },
  ];

  it("autocompletes after @", () => {
    expect(mentionQuery("hi @al", 6)).toBe("al");
    expect(mentionQuery("mail@al", 7)).toBeNull();
    expect(mentionQuery("hi there", 8)).toBeNull();
    expect(mentionCandidates(members, "al").map((m) => m.displayName)).toEqual(["Albert", "Alice"]);
    expect(applyMention("hi @al!", 6, "Alice")).toEqual({ text: "hi @Alice !", caret: 10 });
  });

  it("finds the mentioned ids in a text", () => {
    const people = [
      { userId: 7, name: "Alice" },
      { userId: 8, name: "Al" },
      { userId: 9, name: "Bob" },
    ];
    expect(mentionedIds("ping @Alice, and @Bobby", people)).toEqual([7]);
    expect(mentionedIds("@Al @Bob", people).sort()).toEqual([8, 9]);
  });
});

it("builds media URLs for each platform", () => {
  expect(mediaUrl(12, 0, "thumb", true)).toBe("http://vocal-media.localhost/12/0/thumb");
  expect(mediaUrl(12, 1, "file", false)).toBe("vocal-media://localhost/12/1/file");
});

it("asks again for a picture that failed, once per new connection", () => {
  const first = { connection: 5, failed: false, again: false };
  expect(pictureUrl("/12/0/thumb", first)).toBe("/12/0/thumb");
  // Shown: a new connection leaves it alone.
  expect(retryPicture(first, 6)).toBe(first);
  const failed = { ...first, failed: true };
  expect(retryPicture(failed, 5)).toBe(failed);
  const again = retryPicture(failed, 6);
  expect(again).toEqual({ connection: 6, failed: false, again: true });
  // Another URL, or the webview would not ask.
  expect(pictureUrl("/12/0/thumb", again)).toBe("/12/0/thumb?connection=6");
  expect(retryPicture({ ...again, failed: true }, 6)).toEqual({ ...again, failed: true });
});

describe("encryption events", () => {
  it("show joins and removals in their channel, in time order", () => {
    let state = run([{ type: "message", message: message(1, "hi", { createdAtMs: 100 }) }]);
    state = run(
      [{ type: "membership", channelId: 1, userId: 8, name: "Bob", joined: true }],
      150,
      state,
    );
    state = run(
      [{ type: "message", message: message(2, "welcome", { createdAtMs: 200 }) }],
      200,
      state,
    );
    state = run(
      [{ type: "membership", channelId: 1, userId: 8, name: "Bob", joined: false }],
      300,
      state,
    );
    const lines = timeline(channelChat(state, 1), state.notices.get(1)).map((i) =>
      i.kind === "message" ? i.message.text : i.notice.text,
    );
    expect(lines).toEqual([
      "hi",
      "Bob joined the encrypted chat with a device",
      "welcome",
      "A device of Bob left the encrypted chat",
    ]);
  });

  it("keep identity changes until the client says they were accepted", () => {
    let state = run([{ type: "identityChanged", userId: 8, name: "Bob" }]);
    expect([...state.identityChanges]).toEqual([[8, "Bob"]]);
    state = setIdentityChanges(state, []);
    expect(state.identityChanges.size).toBe(0);
  });
});

describe("shortTime", () => {
  const now = new Date(2026, 11, 28, 18, 0).getTime();

  it("today shows the time only, any other day its date too", () => {
    expect(shortTime(new Date(2026, 11, 28, 9, 5).getTime(), now, "en-GB")).toBe("09:05");
    expect(shortTime(new Date(2026, 11, 27, 9, 5).getTime(), now, "en-GB")).toBe("27/12/2026, 09:05");
  });
});
