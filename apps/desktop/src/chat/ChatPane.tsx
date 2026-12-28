// The chat of one channel: messages, older pages, replies, edits, deletions, the composer with
// mentions, attachments and the typing indicator (T3.9).
import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { api, errorText, type Attachment, type Channel, type Draft, type Member, type Message, type Profile } from "../api";
import { ContextMenu, MenuItem } from "../components/ContextMenu";
import { Dialog } from "../components/Dialog";
import { Icon } from "../components/Icon";
import { Avatar } from "../components/Avatar";
import { personClass, personOf, type People } from "../people";
import { nativeMenuAllowed } from "../ui";
import { MessageText, QuoteText } from "./Markdown";
import {
  applyMention,
  formatSize,
  mentionChoice,
  mentionQuery,
  mentionedIds,
  shortTime,
  stepMention,
  timeline,
  typingNames,
  typingText,
  type ChannelChat,
  type ChatState,
  type Completion,
} from "./model";
import { Picture, PictureViewer, type GifMode } from "./Picture";

type Props = {
  channel: Channel;
  chat: ChannelChat;
  state: ChatState;
  /** Connected members. */
  members: Member[];
  /** Pictures and names of the authors. */
  people: People;
  myUserId: number | undefined;
  /** Which connection this is: see `reconnections` in `state.ts`. */
  connection: number;
  composer: Draft;
  onComposer: (draft: Draft) => void;
  gifMode: GifMode;
  onLoadOlder: () => void;
  /** The file field, which a shortcut opens too. */
  attachRef: RefObject<HTMLInputElement | null>;
  onLink: (href: string) => void;
  /** Accepts an account's new identity key. */
  onAccept: (userId: number) => void;
};

type Pending = { key: number; name: string; size: number; id: number | null; error?: string };

let nextKey = 1;

const fullTime = (ms: number) => new Date(ms).toLocaleString(undefined, { dateStyle: "full", timeStyle: "short" });

const mentionId = (userId: number) => `chat-mention-${userId}`;

const messageId = (id: number) => `chat-message-${id}`;

export function ChatPane(props: Props) {
  const { channel, chat, state, members, myUserId, composer, onComposer, attachRef } = props;
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [caret, setCaret] = useState(0);
  /** The latest name completed with Tab. */
  const [completion, setCompletion] = useState<Completion | null>(null);
  /** Who may see the channel, connected or not; null while unknown, or with an older server. */
  const [listed, setListed] = useState<{ channelId: number; people: Profile[] } | null>(null);
  const [pending, setPending] = useState<Pending[]>([]);
  const [sending, setSending] = useState<{ sendId: number; sent: number; total: number } | null>(null);
  const [editing, setEditing] = useState<{ id: number; text: string } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<number | null>(null);
  const [viewer, setViewer] = useState<{ messageId: number; attachment: Attachment } | null>(null);
  const [menu, setMenu] = useState<{
    message: Message;
    x: number;
    y: number;
    /** Text selected, and the link under the pointer, when the menu opened. */
    selection: string;
    link: string | null;
  } | null>(null);
  const [now, setNow] = useState(() => Date.now());

  // The typing indicator expires on its own.
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);

  // Progress of the current send.
  useEffect(() => {
    if (!sending) {
      return;
    }
    const stop = api.onEvent((event) => {
      if (event.type === "upload" && event.sendId === sending.sendId) {
        setSending({ sendId: event.sendId, sent: event.sent, total: event.total });
      }
    });
    return () => {
      void stop.then((f) => f());
    };
  }, [sending?.sendId]); // eslint-disable-line react-hooks/exhaustive-deps

  // Stay at the bottom when new messages arrive, if already there.
  const atBottom = useRef(true);
  const last = chat.messages.at(-1)?.id;
  useEffect(() => {
    const list = listRef.current;
    if (list && atBottom.current) {
      list.scrollTop = list.scrollHeight;
    }
    // The quote above the field takes some of the list's height.
  }, [last, channel.id, composer.replyTo]);

  // Attachments waiting are dropped when the channel changes.
  useEffect(() => {
    return () => {
      setPending((files) => {
        for (const f of files) {
          if (f.id !== null) {
            void api.discardAttachment(f.id);
          }
        }
        return [];
      });
    };
  }, [channel.id]);

  const byId = new Map(chat.messages.map((m) => [m.id, m]));
  const connected = new Set(members.map((m) => m.userId));
  const mentionable = listed?.channelId === channel.id ? listed.people : members;
  const choice = mentionChoice(composer.text, caret, completion, mentionable);
  const { candidates } = choice;
  const highlighted = candidates.at(choice.selected);

  // Asked again at each `@`: someone may have signed up since.
  const mentioning = mentionQuery(choice.typed.text, choice.typed.caret) !== null;
  useEffect(() => {
    let stale = false;
    api.channelMembers(channel.id).then(
      (found) => {
        if (!stale) {
          setListed({ channelId: channel.id, people: found });
        }
      },
      // An older server: the connected members remain.
      () => {},
    );
    return () => {
      stale = true;
    };
  }, [channel.id, mentioning]);

  useEffect(() => {
    if (highlighted) {
      document.getElementById(mentionId(highlighted.userId))?.scrollIntoView({ block: "nearest" });
    }
  }, [highlighted?.userId]); // eslint-disable-line react-hooks/exhaustive-deps

  // Where the caret goes once a name is in the field.
  const nextCaret = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (nextCaret.current !== null) {
      inputRef.current?.setSelectionRange(nextCaret.current, nextCaret.current);
      nextCaret.current = null;
    }
  }, [composer.text]);

  const typing = typingText(typingNames(state, channel.id, now, myUserId));

  const addFiles = (files: FileList | File[]) => {
    if (!channel.canAttach) {
      setError("You may not attach files in this channel.");
      return;
    }
    for (const file of Array.from(files)) {
      const key = nextKey++;
      setPending((p) => [...p, { key, name: file.name || "pasted", size: file.size, id: null }]);
      api.attach(file).then(
        (id) => setPending((p) => p.map((f) => (f.key === key ? { ...f, id } : f))),
        (e: unknown) =>
          setPending((p) => p.map((f) => (f.key === key ? { ...f, error: errorText(e) } : f))),
      );
    }
  };

  const removePending = (file: Pending) => {
    if (file.id !== null) {
      void api.discardAttachment(file.id);
    }
    setPending((p) => p.filter((f) => f.key !== file.key));
  };

  const send = () => {
    const text = composer.text.trim();
    const ready = pending.filter((f) => f.id !== null && !f.error);
    if ((text === "" && ready.length === 0) || sending) {
      return;
    }
    if (pending.some((f) => f.id === null && !f.error)) {
      setError("Wait until the files are read.");
      return;
    }
    const sendId = Date.now();
    const mentions = mentionedIds(
      text,
      mentionable.map((p) => ({ userId: p.userId, name: p.displayName })),
    );
    setError(null);
    setSending({ sendId, sent: 0, total: ready.reduce((n, f) => n + f.size, 0) });
    api
      .send({
        channelId: channel.id,
        text,
        replyTo: composer.replyTo,
        mentions,
        attachments: ready.map((f) => f.id as number),
        sendId,
      })
      .then(
        () => {
          onComposer({ text: "", replyTo: 0 });
          setPending([]);
          atBottom.current = true;
        },
        (e: unknown) => {
          setError(errorText(e));
          // The attachments were used by the attempt.
          setPending([]);
        },
      )
      .finally(() => setSending(null));
  };

  const writeMention = (next: { text: string; caret: number }) => {
    if (next.text !== composer.text) {
      nextCaret.current = next.caret;
      onComposer({ ...composer, text: next.text });
    }
    setCaret(next.caret);
    inputRef.current?.focus();
  };

  /** Puts a name in the text and closes the list. */
  const pickMention = (name: string) => {
    setCompletion(null);
    writeMention(applyMention(choice.typed.text, choice.typed.caret, name));
  };

  const renderMessage = (m: Message, continued: boolean) => {
    const parent = m.replyTo ? byId.get(m.replyTo) : undefined;
    const mayDelete = m.own || channel.canManageMessages;
    const edited = m.editedAtMs !== 0 && m.kind === "content";
    const author = personOf(props.people, m.authorId, m.authorName);
    const classes = ["chat-message", personClass(m.authorId), m.mentionsMe && "mention", continued && "continued"];
    return (
      <article
        key={m.id}
        id={messageId(m.id)}
        // A quote of this message moves here.
        tabIndex={-1}
        className={classes.filter(Boolean).join(" ")}
        aria-label={`${author.displayName}, ${fullTime(m.createdAtMs)}`}
        onContextMenu={(e) => {
          const target = e.target as Element;
          if (m.kind !== "content" || nativeMenuAllowed(target)) {
            return;
          }
          e.preventDefault();
          setMenu({
            message: m,
            x: e.clientX,
            y: e.clientY,
            selection: window.getSelection()?.toString() ?? "",
            link: target.closest("a")?.getAttribute("href") ?? null,
          });
        }}
      >
        {!continued && <Avatar person={author} size="small" />}
        <header>
          {!continued && <span className="chat-author">{author.displayName}</span>}
          {(continued ? [] : m.authorBadges).map((b) => (
            <span
              key={b.name}
              className="chat-badge"
              // A badge color is `#rrggbb`, checked in Rust; set as a property, never as CSS text.
              ref={(el) => {
                if (el && b.color) {
                  el.style.setProperty("color", b.color);
                }
              }}
            >
              {b.name}
            </span>
          ))}
          <time className="chat-time" title={fullTime(m.createdAtMs)}>
            {shortTime(m.createdAtMs, now)}
          </time>
          {edited && !continued && <span className="chat-time">(edited)</span>}
          <span className="spacer" />
          {m.kind === "content" && channel.canSend && (
            <button className="link" onClick={() => onComposer({ ...composer, replyTo: m.id })}>
              Reply
            </button>
          )}
          {m.kind === "content" && m.own && (
            <button className="link" onClick={() => setEditing({ id: m.id, text: m.text })}>
              Edit
            </button>
          )}
          {m.kind === "content" && mayDelete && (
            <button className="link" onClick={() => setConfirmDelete(m.id)}>
              Delete
            </button>
          )}
        </header>
        {m.replyTo !== 0 && (
          <Quote
            message={parent}
            people={props.people}
            onClick={() => {
              const original = parent && document.getElementById(messageId(parent.id));
              original?.scrollIntoView({ block: "center" });
              original?.focus({ preventScroll: true });
            }}
          />
        )}
        {confirmDelete === m.id && (
          <p className="chat-confirm">
            Delete this message for everyone?{" "}
            <button
              onClick={() => {
                setConfirmDelete(null);
                api.remove(m.id).catch((e: unknown) => setError(errorText(e)));
              }}
            >
              Delete
            </button>{" "}
            <button onClick={() => setConfirmDelete(null)}>Cancel</button>
          </p>
        )}
        {m.kind === "deleted" && <p className="chat-placeholder">Message deleted</p>}
        {m.kind === "unreadable" && (
          <p className="chat-placeholder">Sent before this device could read the channel</p>
        )}
        {m.kind === "content" &&
          (editing?.id === m.id ? (
            <textarea
              className="chat-edit"
              autoFocus
              value={editing.text}
              onChange={(e) => setEditing({ id: m.id, text: e.target.value })}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  setEditing(null);
                } else if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  const text = editing.text.trim();
                  setEditing(null);
                  if (text && text !== m.text) {
                    api.edit(m.id, text).catch((err: unknown) => setError(errorText(err)));
                  }
                }
              }}
            />
          ) : (
            m.text && <MessageText text={m.text} onLink={props.onLink} />
          ))}
        {edited && continued && <span className="chat-time">(edited)</span>}
        {m.attachments.length > 0 && (
          <div className="chat-attachments">
            {m.attachments.map((a) =>
              a.image && (a.thumbnail || a.size <= 8 * 1024 * 1024) ? (
                <Picture
                  key={a.index}
                  messageId={m.id}
                  attachment={a}
                  connection={props.connection}
                  gifMode={props.gifMode}
                  onOpen={() => setViewer({ messageId: m.id, attachment: a })}
                />
              ) : (
                <button
                  key={a.index}
                  className="chat-file"
                  title="Save in Downloads"
                  onClick={() =>
                    api.saveAttachment(m.id, a.index).catch((e: unknown) => setError(errorText(e)))
                  }
                >
                  {a.name} ({formatSize(a.size)})
                </button>
              ),
            )}
          </div>
        )}
      </article>
    );
  };

  const replyTarget = composer.replyTo ? byId.get(composer.replyTo) : undefined;

  return (
    <section
      className="chat"
      aria-label={`Chat of ${channel.name}`}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes("Files")) {
          e.preventDefault();
        }
      }}
      onDrop={(e) => {
        if (e.dataTransfer.files.length > 0) {
          e.preventDefault();
          addFiles(e.dataTransfer.files);
        }
      }}
    >
      <h2 className="chat-title">{channel.name}</h2>
      <div
        className="chat-list"
        ref={listRef}
        onScroll={(e) => {
          const list = e.currentTarget;
          atBottom.current = list.scrollHeight - list.scrollTop - list.clientHeight < 40;
        }}
      >
        {chat.loaded && chat.hasMore && (
          <button className="link chat-older" onClick={props.onLoadOlder}>
            Load older messages
          </button>
        )}
        {chat.loaded && chat.messages.length === 0 && (
          <p className="chat-empty">
            <strong>No message yet</strong>
            {channel.canSend ? "Write the first one below." : "You may read this channel, not write in it."}
          </p>
        )}
        {timeline(chat, state.notices.get(channel.id)).map((item) =>
          item.kind === "message" ? (
            renderMessage(item.message, item.continued)
          ) : (
            <p key={`n${item.notice.key}`} className="chat-placeholder chat-notice">
              {item.notice.text}
            </p>
          ),
        )}
      </div>
      <p className="chat-typing" aria-live="polite">
        {typing}
      </p>
      {error && <p className="notice">{error}</p>}
      {[...state.identityChanges].map(([userId, name]) => (
        <IdentityWarning key={userId} userId={userId} name={name} onAccept={props.onAccept} />
      ))}
      {replyTarget && (
        <div className="chat-replying">
          <span>Replying to</span>
          <Quote message={replyTarget} people={props.people} />
          <button className="link" onClick={() => onComposer({ ...composer, replyTo: 0 })}>
            Cancel
          </button>
        </div>
      )}
      {pending.length > 0 && (
        <ul className="chat-pending">
          {pending.map((f) => (
            <li key={f.key}>
              {f.name} ({formatSize(f.size)}){f.error && ` — ${f.error}`}
              {!sending && (
                <button className="link" onClick={() => removePending(f)}>
                  Remove
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {sending && sending.total > 0 && (
        <div className="chat-progress">
          <progress value={sending.sent} max={sending.total} />
          <button onClick={() => void api.cancelSend(sending.sendId)}>Cancel</button>
        </div>
      )}
      {candidates.length > 0 && (
        <ul className="chat-mentions" id="chat-mentions" role="listbox" aria-label="People to mention">
          {candidates.map((m) => (
            <li
              key={m.userId}
              id={mentionId(m.userId)}
              role="option"
              aria-selected={m === highlighted}
              className={connected.has(m.userId) ? undefined : "away"}
              title={connected.has(m.userId) ? undefined : "Not connected"}
              // The field keeps the focus.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => pickMention(m.displayName)}
            >
              @{m.displayName}
            </li>
          ))}
        </ul>
      )}
      <div className="chat-composer">
        <textarea
          ref={inputRef}
          rows={2}
          disabled={!channel.canSend}
          placeholder={channel.canSend ? `Message ${channel.name}` : "You may not write in this channel"}
          value={composer.text}
          maxLength={4000}
          onChange={(e) => {
            onComposer({ ...composer, text: e.target.value });
            setCaret(e.target.selectionStart);
            if (e.target.value) {
              void api.typing(channel.id).catch(() => {});
            }
          }}
          onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
          onPaste={(e) => {
            if (e.clipboardData.files.length > 0) {
              e.preventDefault();
              addFiles(e.clipboardData.files);
            }
          }}
          aria-controls={highlighted && "chat-mentions"}
          aria-activedescendant={highlighted && mentionId(highlighted.userId)}
          onKeyDown={(e) => {
            if (e.key === "Tab" && !e.ctrlKey && !e.altKey && !e.metaKey) {
              const next = stepMention(choice, e.shiftKey ? -1 : 1);
              if (next) {
                e.preventDefault();
                setCompletion(next);
                writeMention(next);
              }
            } else if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              if (highlighted && !choice.completed) {
                pickMention(highlighted.displayName);
              } else {
                send();
              }
            }
          }}
        />
        {channel.canAttach && (
          <label className="chat-attach">
            <input
              ref={attachRef}
              className="visually-hidden"
              type="file"
              multiple
              onChange={(e) => {
                if (e.target.files) {
                  addFiles(e.target.files);
                }
                e.target.value = "";
              }}
            />
            <span className="button">
              <Icon name="attach" /> Attach
            </span>
          </label>
        )}
        <button className="primary" disabled={!channel.canSend || sending !== null} onClick={send}>
          Send
        </button>
      </div>
      {viewer && <PictureViewer {...viewer} onClose={() => setViewer(null)} />}
      {menu && (
        <MessageMenu
          {...menu}
          author={personOf(props.people, menu.message.authorId, menu.message.authorName).displayName}
          canReply={channel.canSend}
          canDelete={menu.message.own || channel.canManageMessages}
          onCopy={(text) =>
            navigator.clipboard.writeText(text).catch(() => setError("Cannot copy the text."))
          }
          onReply={() => onComposer({ ...composer, replyTo: menu.message.id })}
          onEdit={() => setEditing({ id: menu.message.id, text: menu.message.text })}
          onDelete={() => setConfirmDelete(menu.message.id)}
          onClose={() => setMenu(null)}
        />
      )}
    </section>
  );
}

/**
 * The message a reply answers: in its own frame and in the color of its author, so that it is
 * not taken for the reply. `message` is undefined when it was not loaded.
 */
function Quote({ message, people, onClick }: { message: Message | undefined; people: People; onClick?: () => void }) {
  if (!message) {
    return <blockquote className="chat-quote chat-placeholder">Reply to an earlier message</blockquote>;
  }
  return (
    <blockquote className={`chat-quote ${personClass(message.authorId)}`}>
      <span className="chat-author">{personOf(people, message.authorId, message.authorName).displayName}</span>
      <span className="chat-quote-text">
        {message.kind !== "content" ? (
          "Message deleted"
        ) : message.text ? (
          <QuoteText text={message.text} />
        ) : (
          message.attachments.map((a) => a.name).join(", ")
        )}
      </span>
      {onClick && (
        <button className="chat-quote-go" aria-label="Show the original message" title="Show the original message" onClick={onClick} />
      )}
    </blockquote>
  );
}

/** Right-click on a message. */
function MessageMenu(props: {
  message: Message;
  author: string;
  x: number;
  y: number;
  selection: string;
  link: string | null;
  canReply: boolean;
  canDelete: boolean;
  onCopy: (text: string) => void;
  onReply: () => void;
  onEdit: () => void;
  onDelete: () => void;
  onClose: () => void;
}) {
  const { message, selection, link } = props;
  const pick = (action: () => void) => () => {
    props.onClose();
    action();
  };
  return (
    <ContextMenu x={props.x} y={props.y} label={props.author} onClose={props.onClose}>
      {selection && <MenuItem onClick={pick(() => props.onCopy(selection))}>Copy selection</MenuItem>}
      {link && <MenuItem onClick={pick(() => props.onCopy(link))}>Copy link</MenuItem>}
      {message.text && <MenuItem onClick={pick(() => props.onCopy(message.text))}>Copy message</MenuItem>}
      {props.canReply && <MenuItem onClick={pick(props.onReply)}>Reply</MenuItem>}
      {message.own && <MenuItem onClick={pick(props.onEdit)}>Edit</MenuItem>}
      {props.canDelete && (
        <MenuItem danger onClick={pick(props.onDelete)}>
          Delete
        </MenuItem>
      )}
    </ContextMenu>
  );
}

/** Asks before a link of a message opens in the system browser. */
export function LinkDialog({ href, onClose }: { href: string; onClose: () => void }) {
  const [error, setError] = useState<string | null>(null);
  return (
    <Dialog title="Open this link?" label="Open link" onClose={onClose}>
      <p className="chat-link-target">{href}</p>
      {error && <p className="notice">{error}</p>}
      <button
        className="primary"
        onClick={() =>
          api.openLink(href).then(onClose, (e: unknown) => setError(errorText(e)))
        }
      >
        Open in the browser
      </button>{" "}
      <button onClick={onClose}>Cancel</button>
    </Dialog>
  );
}

/** An account's identity changed: its new safety code, and sending waits for "Accept". */
function IdentityWarning({
  userId,
  name,
  onAccept,
}: {
  userId: number;
  name: string;
  onAccept: (userId: number) => void;
}) {
  const [code, setCode] = useState<string | null>(null);
  return (
    <div className="notice warning identity-change">
      {name}&apos;s identity changed (new device setup or a reset). Messages to channels where{" "}
      {name} is wait until you accept it. If you can, compare the safety code with {name} first.{" "}
      {code ? (
        <span className="safety-code">{code}</span>
      ) : (
        <button className="link" onClick={() => api.safetyCode(userId).then(setCode, () => {})}>
          Show the safety code
        </button>
      )}{" "}
      <button onClick={() => onAccept(userId)}>Accept</button>
    </div>
  );
}
