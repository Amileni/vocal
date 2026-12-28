// The encryption screens: the chat password chosen at the first sign-in, asked on a new device,
// and what to do when it is forgotten (the 24 words of an older account, or a reset).
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { api, errorText, type ChatPassword } from "../api";
import { PHRASE_WORDS, normalizePhrase, passwordProblem, wordCount } from "./password";

/** A form around one action: its error, and its button disabled while it runs. */
function ActionForm({
  label,
  danger = false,
  disabled = false,
  action,
  onDone,
  children,
}: {
  label: string;
  danger?: boolean;
  disabled?: boolean;
  action: () => Promise<void>;
  onDone?: () => void;
  children: ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    action()
      .then(onDone, (e: unknown) => setError(errorText(e)))
      .finally(() => setBusy(false));
  };
  return (
    <form className="password-form" onSubmit={submit}>
      {children}
      {error && <p className="notice">{error.charAt(0).toUpperCase() + error.slice(1)}</p>}
      <button type="submit" className={danger ? "danger" : "primary"} disabled={busy || disabled}>
        {busy ? "Please wait…" : label}
      </button>
    </form>
  );
}

function PasswordField({
  label,
  value,
  isNew = false,
  wrong = false,
  onChange,
}: {
  label: string;
  value: string;
  isNew?: boolean;
  wrong?: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <label>
      <strong>{label}</strong>
      <input
        type="password"
        aria-invalid={wrong}
        autoComplete={isNew ? "new-password" : "off"}
        value={value}
        onChange={(e) => onChange(e.target.value)}
      />
    </label>
  );
}

type NewPassword = { password: string; again: string };
const EMPTY: NewPassword = { password: "", again: "" };

/** A new chat password, typed twice, with the rules that matter. */
function NewPasswordFields({ value, onChange }: { value: NewPassword; onChange: (v: NewPassword) => void }) {
  const problem = passwordProblem(value.password, value.again);
  return (
    <>
      <PasswordField
        label="New chat password"
        isNew
        value={value.password}
        onChange={(password) => onChange({ ...value, password })}
      />
      <p className="hint">
        At least 10 characters, and not your account password: the server receives that one. A few
        unrelated words are easy to remember and hard to guess.
      </p>
      <PasswordField
        label="Same password again"
        isNew
        wrong={value.again !== "" && problem !== null}
        value={value.again}
        onChange={(again) => onChange({ ...value, again })}
      />
      {value.again !== "" && problem && <p className="hint field-error">{problem}</p>}
    </>
  );
}

const usable = (v: NewPassword) => passwordProblem(v.password, v.again) === null;

/** First sign-in of the account: creates its identity. */
export function IdentitySetup() {
  const [next, setNext] = useState(EMPTY);
  return (
    <section className="chat identity">
      <h2>Choose a chat password</h2>
      <p>
        Messages are encrypted on your devices: the server cannot read them. This password unlocks
        your messages on a new device or after a reinstall. This device will not ask for it again.
      </p>
      <p className="notice warning">
        Nobody can recover a forgotten chat password, not even the server's administrator: keep it
        in a password manager or on paper.
      </p>
      <ActionForm
        label="Start chatting"
        disabled={!usable(next)}
        action={() => api.createIdentity(next.password)}
      >
        <NewPasswordFields value={next} onChange={setNext} />
      </ActionForm>
    </section>
  );
}

/** The 24 words of an account made with 0.3.0-rc.1; they also set a chat password. */
function PhraseForm({ label, withPassword, onDone }: { label: string; withPassword: boolean; onDone?: () => void }) {
  const [words, setWords] = useState("");
  const [next, setNext] = useState(EMPTY);
  const count = wordCount(words);
  return (
    <ActionForm
      label={label}
      disabled={count !== PHRASE_WORDS || (withPassword && !usable(next))}
      action={() => api.recoverIdentity(normalizePhrase(words), withPassword ? next.password : "")}
      onDone={onDone}
    >
      <label className="wide">
        Your 24 words
        <textarea
          className="phrase-input"
          rows={3}
          autoComplete="off"
          spellCheck={false}
          value={words}
          onChange={(e) => setWords(e.target.value)}
        />
      </label>
      <p className="chat-time">
        {count} of {PHRASE_WORDS} words
      </p>
      {withPassword && <NewPasswordFields value={next} onChange={setNext} />}
    </ActionForm>
  );
}

function ResetForm({ onDone }: { onDone?: () => void }) {
  const [next, setNext] = useState(EMPTY);
  return (
    <>
      <ul>
        <li>Messages you could read before cannot be read on this or any new device.</li>
        <li>Your other devices are signed out of the chat.</li>
        <li>Everyone in your channels sees a warning that your identity changed.</li>
      </ul>
      <ActionForm
        label="Reset my identity"
        danger
        disabled={!usable(next)}
        action={() => api.resetIdentity(next.password)}
        onDone={onDone}
      >
        <NewPasswordFields value={next} onChange={setNext} />
      </ActionForm>
    </>
  );
}

/** A device without the account's identity: the chat password, the 24 words, or a reset. */
export function IdentityRecovery() {
  const [status, setStatus] = useState<ChatPassword["status"] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [password, setPassword] = useState("");
  const [screen, setScreen] = useState<"unlock" | "phrase" | "reset">("unlock");
  useEffect(() => {
    api.chatPassword().then(
      (password) => setStatus(password.status),
      (e: unknown) => setError(errorText(e)),
    );
  }, []);
  if (status === null) {
    return (
      <section className="chat identity">
        <h2>Unlock the chat on this device</h2>
        {error ? <p className="notice">{error}</p> : <p className="chat-placeholder">Loading…</p>}
      </section>
    );
  }
  if (screen === "reset") {
    return (
      <section className="chat identity">
        <h2>Reset your identity?</h2>
        <ResetForm />
        <button onClick={() => setScreen("unlock")}>Back</button>
      </section>
    );
  }
  if (status !== "set" || screen === "phrase") {
    return (
      <section className="chat identity">
        <h2>{status === "set" ? "Use your 24 words" : "Unlock the chat on this device"}</h2>
        <p>
          {status === "unsupported"
            ? "Type the 24 words of your recovery phrase to read your messages here."
            : "Type the 24 words of your recovery phrase one last time, and choose the password that replaces them."}
        </p>
        <PhraseForm label="Unlock" withPassword={status !== "unsupported"} />
        <p>
          {status === "set" && <button onClick={() => setScreen("unlock")}>Back</button>}{" "}
          {status !== "unsupported" && (
            <button className="link" onClick={() => setScreen("reset")}>
              I lost them
            </button>
          )}
        </p>
      </section>
    );
  }
  return (
    <section className="chat identity">
      <h2>Unlock the chat on this device</h2>
      <p>Type your chat password to read your messages here. It is not your account password.</p>
      <ActionForm label="Unlock" disabled={password === ""} action={() => api.unlockIdentity(password)}>
        <PasswordField label="Chat password" value={password} onChange={setPassword} />
      </ActionForm>
      <p>
        <button className="link" onClick={() => setScreen("phrase")}>
          I have 24 recovery words
        </button>
        {" · "}
        <button className="link" onClick={() => setScreen("reset")}>
          I forgot it
        </button>
      </p>
    </section>
  );
}

/** The chat password of a device that works, and the reset after a theft. */
export function ChatPasswordSettings() {
  const [password, setPassword] = useState<ChatPassword | null>(null);
  const [open, setOpen] = useState<"password" | "reset" | null>(null);
  const [done, setDone] = useState(false);
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState(EMPTY);
  useEffect(() => {
    api.chatPassword().then(setPassword, () => {});
  }, []);
  if (password === null || password.status === "unsupported") {
    return null;
  }
  const { status, needsCurrent } = password;
  const finish = () => {
    setPassword({ status: "set", needsCurrent: false });
    setDone(true);
    setOpen(null);
    setCurrent("");
    setNext(EMPTY);
  };
  if (open === "reset") {
    return (
      <>
        <h3>Reset your identity?</h3>
        <p>
          Do this when a device was stolen: revoking it is not enough if someone can open its
          Windows session.
        </p>
        <ResetForm onDone={finish} />
        <button onClick={() => setOpen(null)}>Back</button>
      </>
    );
  }
  return (
    <>
      <h3>Chat password</h3>
      {done && <p>Saved. Use it to unlock the chat on a new device.</p>}
      {open === null && (
        <p>
          {status === "phraseOnly" && "Replace your 24 recovery words with a password you choose. "}
          <button onClick={() => setOpen("password")}>
            {status === "set" ? "Change the chat password" : "Choose a chat password"}
          </button>{" "}
          <button className="link" onClick={() => setOpen("reset")}>
            A device was stolen
          </button>
        </p>
      )}
      {open === "password" &&
        (needsCurrent && status === "phraseOnly" ? (
          <PhraseForm label="Save" withPassword onDone={finish} />
        ) : (
          <ActionForm
            label="Save"
            disabled={(needsCurrent && current === "") || !usable(next)}
            action={() => api.changeChatPassword(current, next.password)}
            onDone={finish}
          >
            {needsCurrent && (
              <PasswordField label="Current chat password" value={current} onChange={setCurrent} />
            )}
            <NewPasswordFields value={next} onChange={setNext} />
          </ActionForm>
        ))}
    </>
  );
}
