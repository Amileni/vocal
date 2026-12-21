import { useEffect, useReducer, useState } from "react";
import { api, errorText, type Member } from "./api";
import { About } from "./components/About";
import { ChannelTree } from "./components/ChannelTree";
import { InviteDialog } from "./components/InviteDialog";
import { Login } from "./components/Login";
import { MemberMenu } from "./components/MemberMenu";
import { SettingsDialog } from "./components/SettingsDialog";
import { UpdateBanner } from "./components/UpdateBanner";
import { initialState, reduce } from "./state";
import { applyTheme } from "./theme/apply";
import { loadSavedTheme } from "./theme/model";

export function App() {
  const [state, dispatch] = useReducer(reduce, initialState);
  const [connected, setConnected] = useState(false);
  const [showAbout, setShowAbout] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [showInvite, setShowInvite] = useState(false);
  const [menu, setMenu] = useState<{ member: Member; x: number; y: number } | null>(null);
  const [themeNotice, setThemeNotice] = useState<string | null>(null);

  useEffect(() => {
    api.getSettings().then(
      (settings) => {
        const { theme, notice } = loadSavedTheme(settings.theme);
        applyTheme(theme);
        setThemeNotice(notice);
      },
      () => {},
    );
  }, []);

  useEffect(() => {
    const unlisten = api.onEvent((event) => {
      dispatch(event);
      if (event.type === "disconnected") {
        setConnected(false);
      } else if (event.type === "state") {
        // Also signed in by the start with Windows, without the form.
        setConnected(true);
      }
    });
    // Signed in before this page listened (start in the background): take the state now.
    api.currentView().then(
      (view) => {
        if (view) {
          dispatch(view);
          setConnected(true);
        }
      },
      () => {},
    );
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  const me = state.sessionId === null ? undefined : state.members.get(state.sessionId);
  const run = (action: Promise<unknown>) => {
    setError(null);
    action.catch((e: unknown) => setError(errorText(e)));
  };

  if (!connected) {
    return (
      <main className="login-page">
        <UpdateBanner />
        {themeNotice && <p className="notice">{themeNotice}</p>}
        <Login notice={state.notice} onConnected={() => setConnected(true)} />
        <button className="link" onClick={() => setShowAbout(true)}>
          About vocal
        </button>
        {showAbout && <About onClose={() => setShowAbout(false)} />}
      </main>
    );
  }

  return (
    <main className="app">
      <header>
        <span className="who">{me?.displayName ?? "…"}</span>
        {state.connection === "reconnecting" && <span className="status">Reconnecting…</span>}
        <span className="spacer" />
        <button
          aria-pressed={me?.muted ?? false}
          disabled={!me}
          onClick={() => me && run(api.setVoiceState(!me.muted, me.deafened))}
        >
          {me?.muted ? "Unmute" : "Mute"}
        </button>
        <button
          aria-pressed={me?.deafened ?? false}
          disabled={!me}
          onClick={() => me && run(api.setVoiceState(me.muted, !me.deafened))}
        >
          {me?.deafened ? "Undeafen" : "Deafen"}
        </button>
        {me && me.channelId !== 0 && <button onClick={() => run(api.leave())}>Leave</button>}
        <button
          onClick={() => {
            setConnected(false);
            run(api.disconnect());
          }}
        >
          Sign out
        </button>
        {state.canInvite && <button onClick={() => setShowInvite(true)}>Invite</button>}
        <button onClick={() => setShowSettings(true)}>Settings</button>
        <button className="link" onClick={() => setShowAbout(true)}>
          About
        </button>
      </header>
      {(error ?? state.notice) && <p className="notice">{error ?? state.notice}</p>}
      {themeNotice && <p className="notice">{themeNotice}</p>}
      <ChannelTree
        state={state}
        onJoin={(id) => run(api.join(id))}
        onMemberMenu={(member, x, y) => setMenu({ member, x, y })}
      />
      {menu && <MemberMenu {...menu} onClose={() => setMenu(null)} />}
      {showSettings && (
        <SettingsDialog
          levelDb={state.levelDb}
          speaking={state.localSpeaking}
          profile={state.channels.find((c) => c.id === me?.channelId)?.profile ?? null}
          onClose={() => setShowSettings(false)}
        />
      )}
      {showInvite && <InviteDialog onClose={() => setShowInvite(false)} />}
      {showAbout && <About onClose={() => setShowAbout(false)} />}
    </main>
  );
}
