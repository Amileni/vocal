import { useEffect, useRef, useState, type FormEvent } from "react";
import { api, errorText } from "../api";

type Props = { notice: string | null; onConnected: () => void };

export function Login({ notice, onConnected }: Props) {
  const [server, setServer] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [fingerprint, setFingerprint] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fromLink, setFromLink] = useState(false);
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

  // A link from the invitation page replaces the form, except the password.
  useEffect(() => {
    const take = () =>
      api.takeOpenLink().then(
        (link) => {
          if (!link) return;
          setServer(link.server);
          setUsername(link.username);
          setFingerprint(link.fingerprint);
          setPassword("");
          setError(null);
          setFromLink(true);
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
      <h1>vocal</h1>
      <label>
        Server
        <input
          value={server}
          onChange={(e) => setServer(e.target.value)}
          placeholder="vocal.example.org:4433"
          required
          autoFocus
        />
      </label>
      <label>
        Username
        <input value={username} onChange={(e) => setUsername(e.target.value)} required />
      </label>
      <label>
        Password
        <input
          ref={passwordInput}
          type="password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          placeholder="Empty: use the saved sign-in"
        />
      </label>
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
      {fromLink && !error && (
        <p className="notice">Filled in from your invitation: type your password.</p>
      )}
      {(error ?? notice) && <p className="notice">{error ?? notice}</p>}
      <button type="submit" disabled={busy}>
        {busy ? "Connecting…" : "Connect"}
      </button>
    </form>
  );
}
