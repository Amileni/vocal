import { useEffect, useRef, useState, type FormEvent } from "react";
import { api, errorText } from "../api";
import logo from "../../src-tauri/icons/128x128.png";

type Props = { notice: string | null; onConnected: () => void };

export function Login({ notice, onConnected }: Props) {
  const [server, setServer] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [fingerprint, setFingerprint] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [linkNotice, setLinkNotice] = useState<{ server: string; newServer: boolean } | null>(
    null,
  );
  const passwordInput = useRef<HTMLInputElement>(null);

  // The last sign-in fills the form; the password is never saved.
  useEffect(() => {
    api.getSettings().then(
      (s) => {
        setServer((v) => v || s.server);
        setUsername((v) => v || s.username);
        setFingerprint((v) => v || s.fingerprint);
      },
      () => {},
    );
  }, []);

  // A `vocal://` link replaces the form, except the password. Any page can open one, so the
  // notice names the server and the Rust side refuses a changed fingerprint.
  useEffect(() => {
    const take = () =>
      api.takeOpenLink().then(
        (outcome) => {
          if (!outcome) return;
          if (outcome.type === "refused") {
            setLinkNotice(null);
            setError(
              `A link tried to change the certificate of ${outcome.server}. It was ignored and the saved fingerprint is kept.`,
            );
            return;
          }
          const { link, newServer } = outcome;
          setServer(link.server);
          setUsername(link.username);
          setFingerprint(link.fingerprint);
          setPassword("");
          setError(null);
          setLinkNotice({ server: link.server, newServer });
          passwordInput.current?.focus();
        },
        () => {},
      );
    void take();
    const unlisten = api.onOpenLink(() => void take());
    return () => {
      void unlisten.then((f) => f());
    };
  }, []);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.connect({ server, username, password, fingerprint });
      setPassword("");
      onConnected();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="login" onSubmit={submit}>
      <img className="login-logo" src={logo} width={88} height={88} alt="" draggable={false} />
      <h1>vocal</h1>
      <label>
        <strong>Server</strong>
        <input
          value={server}
          onChange={(e) => setServer(e.target.value)}
          placeholder="vocal.example.org:4433"
          required
          autoFocus
        />
      </label>
      <label>
        <strong>Username</strong>
        <input value={username} onChange={(e) => setUsername(e.target.value)} required />
      </label>
      <label>
        <strong>Password</strong>
        <input
          ref={passwordInput}
          type="password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          placeholder="Empty: use the saved sign-in"
        />
      </label>
      {linkNotice && !error && (
        <p className={linkNotice.newServer ? "notice warning" : "notice"}>
          Filled in from a link: server <strong>{linkNotice.server}</strong>. Only type your
          password if you just created your account on this server.
        </p>
      )}
      {(error ?? notice) && <p className="notice">{error ?? notice}</p>}
      <button type="submit" className="primary" disabled={busy}>
        {busy ? "Connecting…" : "Connect"}
      </button>
      <details>
        <summary>Advanced</summary>
        <label>
          Certificate fingerprint (self-signed server)
          <input
            value={fingerprint}
            onChange={(e) => setFingerprint(e.target.value)}
            placeholder="64 hexadecimal digits from the server log"
            spellCheck={false}
          />
        </label>
      </details>
    </form>
  );
}
