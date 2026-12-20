// Every color of the theme, grouped, with a live preview: the whole window is the preview,
// since each change is applied at once.
import { useState } from "react";
import { isHexColor, opaquePart } from "./color";
import { resolvePalette, withColor, withoutColor, type ThemeFile } from "./model";
import { COLORS, GROUPS, type ColorName } from "./variables";

type Props = {
  theme: ThemeFile;
  warnings: string[];
  onChange: (theme: ThemeFile) => void;
  onClose: () => void;
};

export function ThemeEditor({ theme, warnings, onChange, onClose }: Props) {
  const palette = resolvePalette(theme);
  return (
    <div className="overlay" role="dialog" aria-label="Theme colors">
      <div className="dialog theme-editor">
        <h2>Theme colors</h2>
        <label>
          Name
          <input
            value={theme.name}
            maxLength={64}
            onChange={(e) => onChange({ ...theme, name: e.target.value })}
          />
        </label>
        <div className="preview" aria-label="Preview">
          <span>
            <strong>Alice</strong> <span className="muted">12:04 (edited)</span>
          </span>
          <span>
            Hello <span className="mention">@you</span>, see{" "}
            <span className="preview-link">the guide</span> and <code>config.toml</code>.
          </span>
          <span className="badge">3 unread</span>
          <span className="theme-row">
            <button className="primary" tabIndex={-1}>
              Connect
            </button>
            <button aria-pressed tabIndex={-1}>
              Unmute
            </button>
            <button tabIndex={-1}>Settings</button>
          </span>
        </div>
        {warnings.length > 0 && (
          <ul className="warnings">
            {warnings.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
        )}
        {GROUPS.map((group) => (
          <fieldset key={group.id}>
            <legend>{group.label}</legend>
            {COLORS.filter((c) => c.group === group.id).map((c) => (
              <ColorRow
                key={c.name}
                name={c.name}
                label={c.label}
                value={palette[c.name]}
                custom={theme.colors[c.name] !== undefined}
                onChange={(value) => onChange(withColor(theme, c.name, value))}
                onReset={() => onChange(withoutColor(theme, c.name))}
              />
            ))}
          </fieldset>
        ))}
        <div className="theme-row">
          <button
            disabled={Object.keys(theme.colors).length === 0}
            onClick={() => onChange({ ...theme, colors: {} })}
          >
            Reset the whole theme
          </button>
          <span className="spacer" />
          <button onClick={onClose}>Close</button>
        </div>
      </div>
    </div>
  );
}

type RowProps = {
  name: ColorName;
  label: string;
  value: string;
  custom: boolean;
  onChange: (value: string) => void;
  onReset: () => void;
};

function ColorRow({ name, label, value, custom, onChange, onReset }: RowProps) {
  const [draft, setDraft] = useState<string | null>(null);
  const alpha = value.length === 9 ? value.slice(7) : "";
  return (
    <div className="theme-row">
      <span className="color-name">
        {label} <code>--{name}</code>
      </span>
      <input
        type="color"
        aria-label={label}
        value={opaquePart(value)}
        onChange={(e) => onChange(`${e.target.value}${alpha}`)}
      />
      <input
        className="theme-hex"
        aria-label={`${label}, hexadecimal`}
        value={draft ?? value}
        aria-invalid={draft !== null && !isHexColor(draft)}
        onChange={(e) => {
          setDraft(e.target.value);
          if (isHexColor(e.target.value)) {
            onChange(e.target.value);
          }
        }}
        onBlur={() => setDraft(null)}
      />
      <button disabled={!custom} onClick={onReset}>
        Reset
      </button>
    </div>
  );
}
