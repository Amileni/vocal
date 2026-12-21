// The encryption screens (T3.10, decision D5): the recovery phrase shown once and checked,
// recovery on a new device, and the reset when the phrase is lost.
import { useMemo, useState } from "react";
import { api, errorText } from "../api";
import { checkPositions, wordCount, wordsMatch } from "./phrase";

/** Shows a new phrase once, then asks for two of its words. */
export function PhraseReveal({ phrase, onDone }: { phrase: string; onDone: () => void }) {
  const [checking, setChecking] = useState(false);
  const positions = useMemo(() => checkPositions(), []);
  const [typed, setTyped] = useState(["", ""]);
  const [wrong, setWrong] = useState(false);
  const words = phrase.split(" ");
  if (!checking) {
    return (
      <section className="chat identity">
        <h2>Your recovery phrase</h2>
        <p className="notice warning">
          These 24 words are the only way back to your message history on a new device or after a
          reinstall. Write them on paper and keep them safe. They are shown only now: vocal and the
          server cannot show them again.
        </p>
        <ol className="phrase">
          {words.map((w, i) => (
            <li key={i}>{w}</li>
          ))}
        </ol>
        <button className="primary" onClick={() => setChecking(true)}>
          I wrote them down
        </button>
      </section>
    );
  }
  return (
    <section className="chat identity">
      <h2>Check your phrase</h2>
      <p>Type two words from your paper. The phrase is no longer shown.</p>
      {positions.map((p, i) => (
        <label key={p}>
          Word {p + 1}
          <input
            autoComplete="off"
            spellCheck={false}
            value={typed[i]}
            onChange={(e) => {
              const next = [...typed];
              next[i] = e.target.value;
              setTyped(next);
              setWrong(false);
            }}
          />
        </label>
      ))}
      {wrong && <p className="notice">These words do not match. Check your paper.</p>}
      <p>
        <button
          className="primary"
          onClick={() => (wordsMatch(phrase, positions, typed) ? onDone() : setWrong(true))}
        >
          Check
        </button>{" "}
        <button onClick={() => setChecking(false)}>Show the phrase again</button>
      </p>
    </section>
  );
}

/** First sign-in of the account: creates its identity. */
export function IdentitySetup({ onPhrase }: { onPhrase: (phrase: string) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <section className="chat identity">
      <h2>Set up the encrypted chat</h2>
      <p>
        Messages are encrypted on your devices: the server cannot read them. vocal now creates your
        identity and a recovery phrase of 24 words.
      </p>
      {error && <p className="notice">{error}</p>}
      <button
        className="primary"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          api.createIdentity().then(onPhrase, (e: unknown) => {
            setError(errorText(e));
            setBusy(false);
          });
        }}
      >
        Create my recovery phrase
      </button>
    </section>
  );
}

/** A device without the account's identity: the phrase, or a reset when it is lost. */
export function IdentityRecovery({ onPhrase }: { onPhrase: (phrase: string) => void }) {
  const [words, setWords] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [lost, setLost] = useState(false);
  const run = (action: Promise<unknown>) => {
    setBusy(true);
    setError(null);
    action.catch((e: unknown) => setError(errorText(e))).finally(() => setBusy(false));
  };
  if (lost) {
    return (
      <section className="chat identity">
        <h2>Reset your identity?</h2>
        <ul>
          <li>Messages you could read before cannot be read on this or any new device.</li>
          <li>Your other devices are signed out of the chat.</li>
          <li>Everyone in your channels sees a warning that your identity changed.</li>
        </ul>
        {error && <p className="notice">{error}</p>}
        <button
          className="danger"
          disabled={busy}
          onClick={() => run(api.resetIdentity().then(onPhrase))}
        >
          Reset my identity
        </button>{" "}
        <button onClick={() => setLost(false)}>Back</button>
      </section>
    );
  }
  const count = wordCount(words);
  return (
    <section className="chat identity">
      <h2>Unlock the chat on this device</h2>
      <p>Type the 24 words of your recovery phrase to read your messages here.</p>
      <textarea
        className="phrase-input"
        rows={4}
        autoComplete="off"
        spellCheck={false}
        value={words}
        onChange={(e) => setWords(e.target.value)}
      />
      <p className="chat-time">{count} of 24 words</p>
      {error && <p className="notice">{error}</p>}
      <p>
        <button
          className="primary"
          disabled={busy || count !== 24}
          onClick={() => run(api.recoverIdentity(words))}
        >
          Unlock
        </button>{" "}
        <button className="link" onClick={() => setLost(true)}>
          I lost it
        </button>
      </p>
    </section>
  );
}
