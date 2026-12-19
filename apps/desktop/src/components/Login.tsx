import { useEffect, useState, type FormEvent } from "react";
import { api, errorText } from "../api";

type Props = { notice: string | null; onConnected: () => void };

export function Login({ notice, onConnected }: Props) {
  const [server, setServer] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [fingerprint, setFingerprint] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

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
      {(error ?? notice) && <p className="notice">{error ?? notice}</p>}
      <button type="submit" disabled={busy}>
        {busy ? "Connecting…" : "Connect"}
      </button>
    </form>
  );
}
