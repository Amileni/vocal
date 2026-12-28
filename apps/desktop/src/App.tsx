import { useCallback, useEffect, useEffectEvent, useReducer, useRef, useState } from "react";
import {
  api,
  errorText,
  type Channel,
  type Draft,
  type HistoryPage,
  type Member,
  type Shortcuts,
  type UiEvent,
} from "./api";
import { ChatPane, LinkDialog } from "./chat/ChatPane";
import {
  addPage,
  channelChat,
  initialChat,
  reduceChat,
  setIdentityChanges,
  switchDraft,
  type ChatState,
  type Drafts,
} from "./chat/model";
import { IdentityRecovery, IdentitySetup } from "./e2e/IdentityScreens";
import type { GifMode } from "./chat/Picture";
import { ChannelDialog, type ChannelTask } from "./components/ChannelDialog";
import { ChannelMenu } from "./components/ChannelMenu";
import { ChannelTree } from "./components/ChannelTree";
import { ContextMenu, MenuItem } from "./components/ContextMenu";
import { listenForEscape } from "./components/Dialog";
import { Header } from "./components/Header";
import { InviteDialog } from "./components/InviteDialog";
import { Login } from "./components/Login";
import { MemberMenu } from "./components/MemberMenu";
import { ProfileDialog } from "./components/ProfileDialog";
import { UpdateBanner } from "./components/UpdateBanner";
import { VoicePictures } from "./components/VoicePictures";
import { useLayout } from "./layout";
import { personOf } from "./people";
import { SettingsDialog } from "./settings/SettingsDialog";
import type { TabId } from "./settings/tabs";
import { channelFrom, channelOrder, DEFAULT_SHORTCUTS, frontAction } from "./shortcuts";
import { buildTree, initialState, isSpeaking, ownVoiceChannel, reduce, voiceRestart } from "./state";
import { applyTheme } from "./theme/apply";
import { applyTransitions } from "./transitions";
import { loadSavedTheme } from "./theme/model";
import { nativeMenuAllowed } from "./ui";

type ChatAction =
  | { kind: "event"; event: UiEvent }
  | { kind: "page"; channelId: number; page: HistoryPage; older: boolean }
  | { kind: "changes"; changes: import("./api").IdentityChange[] };

function chatReducer(state: ChatState, action: ChatAction): ChatState {
  switch (action.kind) {
    case "event":
      return reduceChat(state, action.event, Date.now());
    case "page":
      return addPage(state, action.channelId, action.page, action.older);
    case "changes":
      return setIdentityChanges(state, action.changes);
  }
}

const loadChanges = (dispatch: (a: ChatAction) => void) =>
  api.identityChanges().then(
    (changes) => dispatch({ kind: "changes", changes }),
    () => {},
  );

function defaultGifMode(): GifMode {
  return typeof matchMedia !== "undefined" && matchMedia("(prefers-reduced-motion: reduce)").matches
    ? "onHover"
    : "always";
}

export function App() {
  const [state, dispatch] = useReducer(reduce, initialState);
  const [chat, dispatchChat] = useReducer(chatReducer, initialChat);
  const [openChannel, setOpenChannel] = useState<number | null>(null);
  const [composer, setComposer] = useState<Draft>({ text: "", replyTo: 0 });
  const drafts = useRef<Drafts>(new Map());
  const [link, setLink] = useState<string | null>(null);
  const [gifMode, setGifMode] = useState<GifMode>(defaultGifMode);
  /** The account only has the 24 words of 0.3.0-rc.1: offer a chat password. */
  const [offerPassword, setOfferPassword] = useState(false);
  const [connected, setConnected] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [profileOpen, setProfileOpen] = useState(false);
  /** In a narrow window: the channels show instead of the chat. */
  const [showChannels, setShowChannels] = useState(false);
  const layout = useLayout();
  /** Open settings; `tab` when they open on one in particular. */
  const [settings, setSettings] = useState<{ tab?: TabId } | null>(null);
  const settingsOpen = settings !== null;
  const [shortcuts, setShortcuts] = useState<Shortcuts>(DEFAULT_SHORTCUTS);
  const attachRef = useRef<HTMLInputElement>(null);
  const [showInvite, setShowInvite] = useState(false);
  const [menu, setMenu] = useState<{ member: Member; x: number; y: number } | null>(null);
  const [channelMenu, setChannelMenu] = useState<{ channel: Channel; x: number; y: number } | null>(null);
  const [treeMenu, setTreeMenu] = useState<{ x: number; y: number } | null>(null);
  const [channelTask, setChannelTask] = useState<ChannelTask | null>(null);
  const [themeNotice, setThemeNotice] = useState<string | null>(null);

  useEffect(listenForEscape, []);
  // The webview is not a page to print: no browser menu, no print shortcut.
  useEffect(() => {
    const onMenu = (e: MouseEvent) => {
      if (!nativeMenuAllowed(e.target instanceof Element ? e.target : null)) {
        e.preventDefault();
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "p") {
        e.preventDefault();
      }
    };
    window.addEventListener("contextmenu", onMenu);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("contextmenu", onMenu);
      window.removeEventListener("keydown", onKey);
    };
  }, []);

  useEffect(() => {
    api.getSettings().then(
      (settings) => {
        const { theme, notice } = loadSavedTheme(settings.theme);
        applyTheme(theme);
        applyTransitions(settings.shortTransitions);
        setThemeNotice(notice);
        if (settings.playGifs) {
          setGifMode(settings.playGifs);
        }
      },
      () => {},
    );
  }, []);

  // They may have changed in the settings, where none of them acts.
  useEffect(() => {
    if (!settingsOpen) {
      api.getSettings().then(
        (saved) => setShortcuts(saved.shortcuts),
        () => {},
      );
    }
  }, [settingsOpen]);

  useEffect(() => {
    const unlisten = api.onEvent((event) => {
      dispatch(event);
      dispatchChat({ kind: "event", event });
      if (event.type === "openChat") {
        setOpenChannel(event.channelId);
      }
      if (event.type === "identityChanged" || (event.type === "chat" && event.status === "ready")) {
        void loadChanges(dispatchChat);
      }
      if (event.type === "disconnected") {
        setConnected(false);
        setOpenChannel(null);
        drafts.current = new Map();
      } else if (event.type === "state") {
        const visible = new Set(event.channels.map((c) => c.id));
        setOpenChannel((open) => (open !== null && visible.has(open) ? open : null));
        // Also signed in by the start with Windows, without the form.
        setConnected(true);
      }
    });
    // Signed in before this page listened (start in the background): take the state now.
    api.currentView().then(
      (view) => {
        if (view) {
          dispatch(view);
          dispatchChat({ kind: "event", event: view });
          setConnected(true);
          api.chatSummary().then(
            (summary) => {
              dispatchChat({ kind: "event", event: { type: "chat", status: summary.status } });
              for (const u of summary.unread) {
                dispatchChat({ kind: "event", event: { type: "unread", ...u } });
              }
            },
            () => {},
          );
        }
      },
      () => {},
    );
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  const ready = chat.status === "ready";
  const current = openChannel === null ? undefined : channelChat(chat, openChannel);

  useEffect(() => {
    if (!ready || settingsOpen) {
      return;
    }
    let stale = false;
    api.chatPassword().then(
      (password) => {
        if (!stale) {
          setOfferPassword(password.status === "phraseOnly");
        }
      },
      () => {},
    );
    return () => {
      stale = true;
    };
  }, [ready, settingsOpen]);

  const showPage = useCallback((channelId: number, page: HistoryPage, older: boolean) => {
    // Authors who are away: their names and pictures come with the page.
    dispatch({ type: "profiles", profiles: page.profiles });
    dispatchChat({ kind: "page", channelId, page, older });
  }, []);

  // The open channel, for notifications; its latest page once the chat is ready.
  useEffect(() => {
    void api.openChat(openChannel).catch(() => {});
  }, [openChannel]);
  useEffect(() => {
    if (openChannel === null || !ready || current?.loaded) {
      return;
    }
    api.history(openChannel, 0).then(
      (page) => showPage(openChannel, page, false),
      () => {},
    );
  }, [openChannel, ready, current?.loaded, showPage]);

  // Read while the chat is visible and the window focused.
  const unread = openChannel === null ? undefined : chat.unread.get(openChannel);
  useEffect(() => {
    if (openChannel === null || !unread || !ready) {
      return;
    }
    const read = () => {
      if (document.hasFocus() && document.visibilityState === "visible") {
        void api.markRead(openChannel).catch(() => {});
        if (unread.mentions > 0) {
          void api.mentionsRead().catch(() => {});
        }
      }
    };
    read();
    window.addEventListener("focus", read);
    return () => window.removeEventListener("focus", read);
  }, [openChannel, unread, ready]);

  // Drafts: in memory per channel, and in the encrypted local store (saved after a pause).
  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const changeComposer = useCallback(
    (draft: Draft) => {
      setComposer(draft);
      if (openChannel === null) {
        return;
      }
      drafts.current.set(openChannel, draft);
      if (saveTimer.current) {
        clearTimeout(saveTimer.current);
      }
      const channelId = openChannel;
      saveTimer.current = setTimeout(() => {
        void api.saveDraft(channelId, draft.text || draft.replyTo ? draft : null).catch(() => {});
      }, 800);
    },
    [openChannel],
  );
  const open = (channelId: number) => {
    setShowChannels(false);
    if (channelId === openChannel) {
      return;
    }
    if (saveTimer.current) {
      clearTimeout(saveTimer.current);
      saveTimer.current = null;
    }
    if (openChannel !== null) {
      void api
        .saveDraft(openChannel, composer.text || composer.replyTo ? composer : null)
        .catch(() => {});
    }
    const known = drafts.current.has(channelId);
    const next = switchDraft(drafts.current, openChannel, composer, channelId);
    drafts.current = next.drafts;
    setComposer(next.composer);
    setOpenChannel(channelId);
    if (!known) {
      api.draft(channelId).then(
        (saved) => {
          if (saved) {
            drafts.current.set(channelId, saved);
            setOpenChannel((now) => {
              if (now === channelId) {
                setComposer(saved);
              }
              return now;
            });
          }
        },
        () => {},
      );
    }
  };

  const me = state.sessionId === null ? undefined : state.members.get(state.sessionId);
  const person = personOf(state.people, me?.userId ?? 0, me?.displayName ?? "");

  // An administrator changed the profile of the channel the user talks in.
  const voiceChannel = ownVoiceChannel(state);
  const lastVoiceChannel = useRef(voiceChannel);
  useEffect(() => {
    const again = voiceRestart(lastVoiceChannel.current, voiceChannel);
    lastVoiceChannel.current = voiceChannel;
    if (again !== null) {
      api.join(again).catch((e: unknown) => setError(errorText(e)));
    }
  }, [voiceChannel]);
  const run = (action: Promise<unknown>) => {
    setError(null);
    action.catch((e: unknown) => setError(errorText(e)));
  };

  const onShortcut = useEffectEvent((e: KeyboardEvent) => {
    // A dialog or a menu is a layer of its own.
    if (e.defaultPrevented || document.querySelector('[role="dialog"], .menu')) {
      return;
    }
    const action = frontAction(e, shortcuts);
    if (!action || (!connected && action !== "openSettings")) {
      return;
    }
    e.preventDefault();
    const show = (channelId: number | null) => channelId !== null && open(channelId);
    const order = channelOrder(buildTree(state.channels, []));
    switch (action) {
      case "previousChannel":
        return show(channelFrom(order, openChannel, -1));
      case "nextChannel":
        return show(channelFrom(order, openChannel, 1));
      case "nextUnread":
        return show(channelFrom(order, openChannel, 1, (id) => chat.unread.has(id)));
      case "attachFile":
        return e.repeat ? undefined : attachRef.current?.click();
      case "openSettings":
        return setSettings({});
    }
  });
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => onShortcut(e);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const settingsDialog = settings && (
    <SettingsDialog
      initialTab={settings.tab}
      levelDb={state.levelDb}
      speaking={state.localSpeaking}
      profile={state.channels.find((c) => c.id === me?.channelId)?.profile ?? null}
      chat={!connected ? "signedOut" : ready ? "ready" : "notReady"}
      userId={me?.userId}
      onPlayGifs={(mode) => setGifMode(mode ?? defaultGifMode())}
      onClose={() => setSettings(null)}
    />
  );

  if (!connected) {
    return (
      <main className="login-page">
        <UpdateBanner />
        {themeNotice && <p className="notice">{themeNotice}</p>}
        <Login notice={state.notice} onConnected={() => setConnected(true)} />
        <p className="login-links">
          <button className="link" onClick={() => setSettings({})}>
            Settings
          </button>
          <button className="link" onClick={() => setSettings({ tab: "about" })}>
            About vocal
          </button>
        </p>
        {settingsDialog}
      </main>
    );
  }

  const narrowChat = layout.foldChannels && openChannel !== null && !showChannels;
  const workspace = ["workspace", layout.foldChannels && (narrowChat ? "chat-only" : "channels-only")]
    .filter(Boolean)
    .join(" ");

  return (
    <main className="app">
      <Header
        me={me}
        person={person}
        channel={voiceChannel?.name ?? null}
        speaking={state.sessionId !== null && isSpeaking(state, state.sessionId)}
        reconnecting={state.connection === "reconnecting"}
        canInvite={state.canInvite}
        channels={
          layout.foldChannels && openChannel !== null
            ? { shown: showChannels, onToggle: () => setShowChannels(!showChannels) }
            : undefined
        }
        onProfile={() => setProfileOpen(true)}
        onVoiceState={(muted, deafened) => run(api.setVoiceState(muted, deafened))}
        onLeave={() => run(api.leave())}
        onInvite={() => setShowInvite(true)}
        onSettings={() => setSettings({})}
      />
      {(error ?? state.notice) && <p className="notice">{error ?? state.notice}</p>}
      {state.kickedBy !== null && (
        <p className="notice">{state.kickedBy} removed you from the voice channel.</p>
      )}
      {themeNotice && <p className="notice">{themeNotice}</p>}
      {ready && offerPassword && (
        <p className="notice">
          A chat password can now replace your 24 recovery words.{" "}
          <button onClick={() => setSettings({ tab: "chatDevices" })}>Choose it</button>{" "}
          <button onClick={() => setOfferPassword(false)}>Later</button>
        </p>
      )}
      <div className={workspace}>
        <ChannelTree
          state={state}
          unread={chat.unread}
          openChannel={openChannel}
          onOpen={open}
          onJoin={(id) => run(api.join(id))}
          onMemberMenu={(member, x, y) => setMenu({ member, x, y })}
          onChannelMenu={(channel, x, y) => setChannelMenu({ channel, x, y })}
          onTreeMenu={(x, y) => state.canManageChannels && setTreeMenu({ x, y })}
        />
        {chat.status === "needsSetup" && <IdentitySetup />}
        {chat.status === "needsRecovery" && <IdentityRecovery />}
        {chat.status !== "needsSetup" && chat.status !== "needsRecovery" && openChannel === null && (
          <section className="chat">
            <p className="chat-empty">
              <strong>No channel open</strong>
              Click a channel to read it, double-click it to talk there.
            </p>
          </section>
        )}
        {chat.status !== "needsSetup" &&
          chat.status !== "needsRecovery" &&
          openChannel !== null &&
          current &&
          (() => {
          const channel = state.channels.find((c) => c.id === openChannel);
          if (!channel) {
            return null;
          }
          if (!ready) {
            return (
              <section className="chat">
                <h2 className="chat-title">{channel.name}</h2>
                <p className="chat-placeholder">
                  {chat.status === "off" ? "The chat is not available." : "Loading the chat…"}
                </p>
              </section>
            );
          }
          return (
            <ChatPane
              channel={channel}
              chat={current}
              state={chat}
              members={[...state.members.values()]}
              people={state.people}
              myUserId={me?.userId}
              connection={state.reconnections}
              composer={composer}
              onComposer={changeComposer}
              gifMode={gifMode}
              onLink={setLink}
              attachRef={attachRef}
              onAccept={(userId) =>
                api.acceptIdentityChange(userId).then(
                  () => loadChanges(dispatchChat),
                  (e: unknown) => setError(errorText(e)),
                )
              }
              onLoadOlder={() => {
                const first = current.messages[0]?.id ?? 0;
                api.history(openChannel, first).then(
                  (page) => showPage(openChannel, page, true),
                  (e: unknown) => setError(errorText(e)),
                );
              }}
            />
          );
        })()}
        {layout.pictures && (
          <VoicePictures state={state} onMemberMenu={(member, x, y) => setMenu({ member, x, y })} />
        )}
      </div>
      {profileOpen && me && (
        <ProfileDialog
          person={person}
          onSignOut={() => {
            setProfileOpen(false);
            setConnected(false);
            run(api.disconnect());
          }}
          onClose={() => setProfileOpen(false)}
        />
      )}
      {link && <LinkDialog href={link} onClose={() => setLink(null)} />}
      {menu && (
        <MemberMenu
          {...menu}
          person={personOf(state.people, menu.member.userId, menu.member.displayName)}
          speaking={isSpeaking(state, menu.member.sessionId)}
          chatReady={chat.status === "ready"}
          canKick={state.canKick}
          onClose={() => setMenu(null)}
        />
      )}
      {channelMenu && (
        <ChannelMenu
          {...channelMenu}
          here={me?.channelId === channelMenu.channel.id}
          unread={chat.unread.has(channelMenu.channel.id)}
          onOpen={() => open(channelMenu.channel.id)}
          onJoin={() => run(api.join(channelMenu.channel.id))}
          onLeave={() => run(api.leave())}
          onMarkRead={() => run(api.markRead(channelMenu.channel.id))}
          onManage={state.canManageChannels ? setChannelTask : undefined}
          onClose={() => setChannelMenu(null)}
        />
      )}
      {treeMenu && (
        <ContextMenu {...treeMenu} label="Channels" onClose={() => setTreeMenu(null)}>
          <MenuItem
            onClick={() => {
              setTreeMenu(null);
              setChannelTask({ kind: "create", parent: null });
            }}
          >
            New channel
          </MenuItem>
        </ContextMenu>
      )}
      {channelTask && <ChannelDialog task={channelTask} onClose={() => setChannelTask(null)} />}
      {settingsDialog}
      {showInvite && <InviteDialog onClose={() => setShowInvite(false)} />}
    </main>
  );
}
