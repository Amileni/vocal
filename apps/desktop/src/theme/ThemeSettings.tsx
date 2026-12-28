// Colors, in the "Appearance" settings: built-in theme, accents, import and export, and the page
// with every color. Changes show at once and are saved shortly after.
import { useEffect, useRef, useState } from "react";
import { applyTheme } from "./apply";
import { opaquePart } from "./color";
import { BASES } from "./builtin";
import { ThemeEditor } from "./ThemeEditor";
import {
  MAX_THEME_BYTES,
  contrastWarnings,
  exportTheme,
  parseTheme,
  resolvePalette,
  withAccent,
  type ThemeFile,
} from "./model";
import { BASE_LABELS, BASE_NAMES } from "./variables";

const SAVE_DELAY_MS = 300;

type Props = {
  theme: ThemeFile;
  onSave: (theme: ThemeFile) => void;
};

export function ThemeSettings({ theme: initial, onSave }: Props) {
  const [theme, setTheme] = useState(initial);
  const [editing, setEditing] = useState(false);
  const [exported, setExported] = useState<string | null>(null);
  const [importText, setImportText] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const save = useRef(onSave);
  useEffect(() => {
    save.current = onSave;
  }, [onSave]);
  const timer = useRef<number | undefined>(undefined);
  const pending = useRef<ThemeFile | null>(null);
  const flush = () => {
    window.clearTimeout(timer.current);
    if (pending.current) {
      save.current(pending.current);
      pending.current = null;
    }
  };
  // Closing the settings saves a change still waiting.
  useEffect(() => flush, []);

  const change = (next: ThemeFile) => {
    setTheme(next);
    applyTheme(next);
    pending.current = next;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(flush, SAVE_DELAY_MS);
  };

  const palette = resolvePalette(theme);
  const warnings = contrastWarnings(palette);

  const importFrom = (text: string) => {
    const result = parseTheme(text);
    if (!result.ok) {
      setMessage(`Theme not imported, nothing changed: ${result.error}.`);
      return;
    }
    change(result.theme);
    setImportText(null);
    setMessage(`Theme ${result.theme.name ? `"${result.theme.name}" ` : ""}imported.`);
  };
  const pickFile = (file: File | undefined) => {
    if (!file) {
      return;
    }
    if (file.size > MAX_THEME_BYTES) {
      setMessage("Theme not imported, nothing changed: the file is larger than 64 KiB.");
      return;
    }
    file.text().then(importFrom, () => setMessage("Cannot read that file."));
  };
  const download = (text: string) => {
    const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = "vocal-theme.json";
    link.click();
    URL.revokeObjectURL(url);
  };

  return (
    <fieldset>
      <legend>Theme</legend>
      <div className="theme-cards" role="radiogroup" aria-label="Theme" data-setting="theme">
        {BASE_NAMES.map((base) => {
          const colors = BASES[base];
          return (
            <label key={base} className={base === theme.base ? "theme-card selected" : "theme-card"}>
              <input
                type="radio"
                name="theme-base"
                checked={base === theme.base}
                onChange={() => change({ ...theme, base })}
              />
              <span className="theme-swatch" style={{ background: colors.frame }} aria-hidden>
                <span style={{ background: colors["bg-raised"], color: colors.text }}>Aa</span>
              </span>
              {BASE_LABELS[base]}
            </label>
          );
        })}
      </div>
      {([1, 2] as const).map((which) => {
        const name = which === 1 ? "accent" : "accent-2";
        return (
          <div className="theme-row" key={which}>
            <span>{which === 1 ? "Accent color" : "Second accent (toggled buttons)"}</span>
            <input
              type="color"
              aria-label={which === 1 ? "Accent color" : "Second accent color"}
              value={opaquePart(palette[name])}
              onChange={(e) => change(withAccent(theme, which, e.target.value))}
            />
            <button
              disabled={theme.colors[name] === undefined}
              onClick={() => change(withAccent(theme, which, null))}
            >
              Default
            </button>
          </div>
        );
      })}
      {warnings.length > 0 && (
        <>
          <p className="notice warning">Some colors may be hard to read:</p>
          <ul className="warnings">
            {warnings.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
        </>
      )}
      <div className="theme-row">
        <button onClick={() => setEditing(true)}>Customize all colors…</button>
        <button onClick={() => setExported(exportTheme(theme))}>Export…</button>
        <button onClick={() => setImportText("")}>Import…</button>
      </div>
      {message && <p className="notice">{message}</p>}
      {exported !== null && (
        <>
          <textarea className="theme-json" readOnly value={exported} aria-label="Exported theme" />
          <div className="theme-row">
            <button
              onClick={() =>
                navigator.clipboard.writeText(exported).then(
                  () => setMessage("Theme copied."),
                  () => setMessage("Cannot copy; select the text instead."),
                )
              }
            >
              Copy
            </button>
            <button onClick={() => download(exported)}>Save as file</button>
            <button onClick={() => setExported(null)}>Close</button>
          </div>
        </>
      )}
      {importText !== null && (
        <>
          <label>
            Theme file
            <input
              type="file"
              accept=".json,application/json"
              onChange={(e) => pickFile(e.target.files?.[0])}
            />
          </label>
          <textarea
            className="theme-json"
            placeholder="Or paste a theme here"
            aria-label="Theme to import"
            value={importText}
            onChange={(e) => setImportText(e.target.value)}
          />
          <div className="theme-row">
            <button disabled={importText === ""} onClick={() => importFrom(importText)}>
              Apply
            </button>
            <button onClick={() => setImportText(null)}>Cancel</button>
          </div>
        </>
      )}
      {editing && (
        <ThemeEditor
          theme={theme}
          warnings={warnings}
          onChange={change}
          onClose={() => setEditing(false)}
        />
      )}
    </fieldset>
  );
}
