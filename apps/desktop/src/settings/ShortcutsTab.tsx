import { useEffect, useEffectEvent, useState } from "react";
import { api, errorText, type Shortcuts } from "../api";
import { DEFAULT_SHORTCUTS, FRONT_ROWS, GLOBAL_ROWS, keyLabels, shortcutOf } from "../shortcuts";
import type { TabProps } from "./tabs";

type Key = keyof Shortcuts;

type Props = TabProps & {
  /** A key is being chosen. */
  capturing: boolean;
  onCapturing: (capturing: boolean) => void;
  onError: (message: string) => void;
};

/** How long a new key is awaited, as on the Rust side. */
const CAPTURE_MS = 10_000;

export function ShortcutsTab({ settings, apply, capturing, onCapturing, onError }: Props) {
  const { shortcuts } = settings;
  const [awaited, setAwaited] = useState<Key | null>(null);
  const set = (key: Key, value: string | null) =>
    apply({ ...settings, shortcuts: { ...shortcuts, [key]: value } });
  const start = (key: Key) => {
    setAwaited(key);
    onCapturing(true);
  };
  const stop = () => {
    setAwaited(null);
    onCapturing(false);
  };
  const changeGlobal = (key: Key) => {
    start(key);
    api
      .captureShortcut(key === "pushToTalk")
      .then((value) => value && set(key, value))
      .catch((e: unknown) => onError(errorText(e)))
      .finally(stop);
  };

  const front = FRONT_ROWS.some((row) => row.key === awaited) ? awaited : null;
  const take = useEffectEvent((key: Key, value: string) => set(key, value));
  const end = useEffectEvent(stop);
  useEffect(() => {
    if (!front) {
      return;
    }
    void api.pauseShortcuts(true).catch(() => {});
    const onKey = (e: KeyboardEvent) => {
      // Neither the window nor its dialogs see the keys pressed meanwhile.
      e.preventDefault();
      e.stopImmediatePropagation();
      if (e.key === "Escape") {
        end();
        return;
      }
      const value = shortcutOf(e);
      if (value) {
        take(front, value);
        end();
      }
    };
    const timer = setTimeout(() => end(), CAPTURE_MS);
    window.addEventListener("keydown", onKey, { capture: true });
    return () => {
      clearTimeout(timer);
      window.removeEventListener("keydown", onKey, { capture: true });
      void api.pauseShortcuts(false).catch(() => {});
    };
  }, [front]);

  const row = (key: Key, label: string, change: () => void) => {
    const value = shortcuts[key];
    const awaiting = awaited === key;
    return (
      <div key={key} className="shortcut" role="group" aria-label={label}>
        <span className="shortcut-name">{label}</span>
        <span className="shortcut-keys" aria-live="polite">
          {awaiting ? (
            "Press the keys…"
          ) : value ? (
            keyLabels(value).map((name) => <kbd key={name}>{name}</kbd>)
          ) : (
            <span className="shortcut-none">None</span>
          )}
        </span>
        <button data-setting={`shortcuts.${key}`} disabled={capturing} onClick={change}>
          Change
        </button>
        <button disabled={capturing || !value} onClick={() => set(key, null)}>
          Clear
        </button>
        <button
          disabled={capturing || value === DEFAULT_SHORTCUTS[key]}
          title="Back to the default"
          onClick={() => set(key, DEFAULT_SHORTCUTS[key])}
        >
          Default
        </button>
      </div>
    );
  };

  return (
    <>
      <fieldset>
        <legend>Everywhere, even in a game</legend>
        {GLOBAL_ROWS.map(({ key, label }) => row(key, label, () => changeGlobal(key)))}
        <small>
          The game still receives these keys. Windows hides from vocal the keys pressed in a game that
          runs as administrator.
        </small>
        {settings.transmit !== "pushToTalk" && (
          <small>Push-to-talk works once it is chosen in the Voice tab.</small>
        )}
      </fieldset>
      <fieldset>
        <legend>When vocal is in front</legend>
        {FRONT_ROWS.map(({ key, label }) => row(key, label, () => start(key)))}
      </fieldset>
      <button disabled={capturing} onClick={() => apply({ ...settings, shortcuts: DEFAULT_SHORTCUTS })}>
        Restore the defaults
      </button>
    </>
  );
}
