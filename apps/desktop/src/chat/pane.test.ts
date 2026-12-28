import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import type { Channel, Message } from "../api";
import { learn } from "../people";
import { ChatPane } from "./ChatPane";
import { initialChat } from "./model";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => Promise.reject(new Error("no server")) }));

const message = (id: number, extra: Partial<Message>): Message => ({
  id,
  channelId: 1,
  authorId: 7,
  authorName: "alice",
  authorBadges: [],
  seq: id,
  replyTo: 0,
  createdAtMs: 0,
  editedAtMs: 0,
  mentions: [],
  mentionsMe: false,
  own: false,
  kind: "content",
  text: "hello",
  attachments: [],
  ...extra,
});

it("messages already loaded, and quotes of them, follow a change of name", () => {
  const messages = [message(1, {}), message(2, { authorId: 8, authorName: "bob", replyTo: 1 })];
  const channel = { id: 1, parentId: 0, name: "Lobby", position: 0, canSend: true } as Channel;
  const people = learn(new Map(), [{ userId: 7, displayName: "Alice du 44", personalMessage: "", avatar: "" }]);
  const page = renderToStaticMarkup(
    h(ChatPane, {
      channel,
      chat: { messages, hasMore: false, loaded: true },
      state: initialChat,
      members: [],
      people,
      myUserId: 9,
      connection: 0,
      composer: { text: "", replyTo: 0 },
      onComposer: () => {},
      gifMode: "always",
      onLoadOlder: () => {},
      attachRef: { current: null },
      onLink: () => {},
      onAccept: () => {},
    }),
  );
  const authors = [...page.matchAll(/class="chat-author">([^<]*)</g)].map((m) => m[1]);
  // Someone never met keeps the name that came with the message.
  expect(authors).toEqual(["Alice du 44", "bob", "Alice du 44"]);
  expect(page).toContain('aria-label="Alice du 44, ');
});
