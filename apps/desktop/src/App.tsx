import { useEffect, useReducer, useState } from "react";
import { api, errorText } from "./api";
import { About } from "./components/About";
import { ChannelTree } from "./components/ChannelTree";
import { Login } from "./components/Login";
import { initialState, reduce } from "./state";

export function App() {
  const [state, dispatch] = useReducer(reduce, initialState);
  const [connected, setConnected] = useState(false);
  const [showAbout, setShowAbout] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const unlisten = api.onEvent((event) => {
      dispatch(event);
      if (event.type === "disconnected") {
        setConnected(false);
      }
    });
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
        <button className="link" onClick={() => setShowAbout(true)}>
          About
        </button>
      </header>
      {(error ?? state.notice) && <p className="notice">{error ?? state.notice}</p>}
      <ChannelTree state={state} onJoin={(id) => run(api.join(id))} />
      {showAbout && <About onClose={() => setShowAbout(false)} />}
    </main>
  );
}
