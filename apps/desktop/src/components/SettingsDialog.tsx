import { useEffect, useState } from "react";
import { api, errorText, type DeviceLists, type Settings, type Transmit } from "../api";
import { keyLabel, meterPercent, processingShown, withProcessing } from "../settings";
import { ThemeSettings } from "../theme/ThemeSettings";
import { loadSavedTheme } from "../theme/model";
import { applyTransitions } from "../transitions";
import { Dialog } from "./Dialog";

type Props = {
  /** Live microphone level and voice activity, from the event stream. */
  levelDb: number;
  speaking: boolean;
  /** Profile of the channel the user is in, if any. */
  profile: string | null;
  /** The chat's GIF setting changed ("always" or "onHover"; null: the system's choice). */
  onPlayGifs?: (mode: Settings["playGifs"]) => void;
  onClose: () => void;
};

const TRANSMIT: { value: Transmit; label: string }[] = [
  { value: "pushToTalk", label: "Push-to-talk" },
  { value: "voiceActivity", label: "Voice activity" },
  { value: "continuous", label: "Continuous" },
];

export function SettingsDialog({ levelDb, speaking, profile, onPlayGifs, onClose }: Props) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [devices, setDevices] = useState<DeviceLists>({ inputs: [], outputs: [] });
  const [error, setError] = useState<string | null>(null);
  const [capturing, setCapturing] = useState(false);

  useEffect(() => {
    api.getSettings().then(setSettings, (e: unknown) => setError(errorText(e)));
  }, []);
  const api_ = settings?.audio.api;
  useEffect(() => {
    if (api_) {
      api.listDevices().then(setDevices, () => setDevices({ inputs: [], outputs: [] }));
    }
  }, [api_]);

  if (!settings) {
    return null;
  }
  const apply = (next: Settings) => {
    setSettings(next);
    setError(null);
    api.updateSettings(next).catch((e: unknown) => {
      setError(errorText(e));
      // Show what is really in use (a failed device change is undone).
      api.getSettings().then(setSettings, () => {});
    });
  };
  const setKey = () => {
    setCapturing(true);
    api
      .capturePttKey()
      .then((key) => key && apply({ ...settings, pttKey: key }))
      .catch((e: unknown) => setError(errorText(e)))
      .finally(() => setCapturing(false));
  };
  const processingOff = !settings.processing.enabled;

  return (
    // While a key is being chosen, Escape is a key like any other.
    <Dialog title="Settings" className="settings" ignoreEscape={capturing} onClose={onClose}>
      {error && <p className="notice">{error}</p>}

      <fieldset>
        <legend>Transmit</legend>
        {TRANSMIT.map((t) => (
          <label key={t.value} className="inline">
            <input
              type="radio"
              name="transmit"
              checked={settings.transmit === t.value}
              onChange={() => apply({ ...settings, transmit: t.value })}
            />
            {t.label}
          </label>
        ))}
        {settings.transmit === "pushToTalk" && (
          <p>
            Key: <strong>{keyLabel(settings.pttKey)}</strong>{" "}
            <button onClick={setKey} disabled={capturing}>
              {capturing ? "Press a key or a side mouse button…" : "Set key"}
            </button>
          </p>
        )}
        {settings.transmit === "voiceActivity" && (
          <label>
            Threshold: {settings.vadThresholdDb} dB
            <input
              type="range"
              min={-90}
              max={0}
              step={1}
              value={settings.vadThresholdDb}
              onChange={(e) => apply({ ...settings, vadThresholdDb: Number(e.target.value) })}
            />
          </label>
        )}
        <div className="meter" aria-label="Microphone level">
          <div
            className={speaking ? "meter-fill speaking" : "meter-fill"}
            style={{ width: `${meterPercent(levelDb)}%` }}
          />
          {settings.transmit === "voiceActivity" && (
            <div
              className="meter-threshold"
              style={{ left: `${meterPercent(settings.vadThresholdDb)}%` }}
            />
          )}
        </div>
        <small>The level moves while you are in a voice channel.</small>
      </fieldset>

      <fieldset>
        <legend>Devices</legend>
        <label>
          Microphone
          <select
            value={settings.audio.inputDevice ?? ""}
            onChange={(e) =>
              apply({ ...settings, audio: { ...settings.audio, inputDevice: e.target.value || null } })
            }
          >
            <option value="">System default</option>
            {devices.inputs.map((d) => (
              <option key={d} value={d}>
                {d}
              </option>
            ))}
          </select>
        </label>
        <label>
          Speakers or headset
          <select
            value={settings.audio.outputDevice ?? ""}
            onChange={(e) =>
              apply({ ...settings, audio: { ...settings.audio, outputDevice: e.target.value || null } })
            }
          >
            <option value="">System default</option>
            {devices.outputs.map((d) => (
              <option key={d} value={d}>
                {d}
              </option>
            ))}
          </select>
        </label>
        <label>
          Audio API
          <select
            value={settings.audio.api}
            onChange={(e) =>
              apply({
                ...settings,
                audio: { ...settings.audio, api: e.target.value as Settings["audio"]["api"] },
              })
            }
          >
            <option value="wasapi">WASAPI (recommended)</option>
            <option value="cpal">cpal</option>
          </select>
        </label>
        <label className="inline">
          <input
            type="checkbox"
            checked={settings.audio.exclusive}
            onChange={(e) =>
              apply({ ...settings, audio: { ...settings.audio, exclusive: e.target.checked } })
            }
          />
          Exclusive mode (lower latency; other applications lose the devices)
        </label>
      </fieldset>

      <fieldset>
        <legend>Processing</legend>
        {profile === "music" && <p>This channel uses the Music profile: processing is always off.</p>}
        <label className="inline">
          <input
            type="checkbox"
            checked={processingOff}
            onChange={(e) => apply(withProcessing(settings, { enabled: !e.target.checked }))}
          />
          All off
        </label>
        {(
          [
            ["noiseSuppression", "Noise suppression"],
            ["gainControl", "Automatic gain"],
            ["echoCancellation", "Echo cancellation (with loudspeakers only: it can cut your voice with a headset)"],
          ] as const
        ).map(([key, label]) => (
          <label key={key} className="inline">
            <input
              type="checkbox"
              disabled={processingOff}
              checked={processingShown(settings, key)}
              onChange={(e) => apply(withProcessing(settings, { [key]: e.target.checked }))}
            />
            {label}
          </label>
        ))}
        {processingOff && <small>Your choices come back when you untick “All off”.</small>}
      </fieldset>

      <fieldset>
        <legend>Application</legend>
        <label className="inline">
          <input
            type="radio"
            name="closeButton"
            checked={settings.closeButton === "keepRunning"}
            onChange={() => apply({ ...settings, closeButton: "keepRunning" })}
          />
          Close button keeps vocal running in the notification area
        </label>
        <label className="inline">
          <input
            type="radio"
            name="closeButton"
            checked={settings.closeButton === "quit"}
            onChange={() => apply({ ...settings, closeButton: "quit" })}
          />
          Close button quits vocal
        </label>
        <label className="inline">
          <input
            type="checkbox"
            checked={settings.startWithWindows}
            onChange={(e) => apply({ ...settings, startWithWindows: e.target.checked })}
          />
          Start with Windows (in the notification area, signed in)
        </label>
      </fieldset>

      <fieldset>
        <legend>Chat</legend>
        <label>
          Notify on
          <select
            value={settings.notifyOn}
            onChange={(e) => apply({ ...settings, notifyOn: e.target.value as Settings["notifyOn"] })}
          >
            <option value="mentions">Mentions</option>
            <option value="all">All messages</option>
            <option value="nothing">Nothing</option>
          </select>
        </label>
        <label className="inline">
          <input
            type="checkbox"
            checked={settings.notificationText}
            onChange={(e) => apply({ ...settings, notificationText: e.target.checked })}
          />
          Show message text in notifications (Windows keeps notifications outside the encrypted
          store)
        </label>
        <label>
          Play GIFs
          <select
            value={settings.playGifs ?? ""}
            onChange={(e) => {
              const playGifs = (e.target.value || null) as Settings["playGifs"];
              apply({ ...settings, playGifs });
              onPlayGifs?.(playGifs);
            }}
          >
            <option value="">As the system prefers (on hover with reduced motion)</option>
            <option value="always">Always</option>
            <option value="onHover">On hover</option>
          </select>
        </label>
        <label>
          Upload limit (MiB/s, 0 = none; applies at the next sign-in)
          <input
            type="number"
            min={0}
            max={1000}
            value={settings.maxUploadMibPerS}
            onChange={(e) =>
              apply({
                ...settings,
                maxUploadMibPerS: Math.max(0, Math.min(1000, Math.floor(Number(e.target.value) || 0))),
              })
            }
          />
        </label>
      </fieldset>
      <fieldset>
        <legend>Effects</legend>
        <label className="inline">
          <input
            type="checkbox"
            checked={settings.glassTransparency}
            onChange={(e) => apply({ ...settings, glassTransparency: e.target.checked })}
          />
          Glass transparency: the desktop shows through the window&apos;s frame
        </label>
        {settings.glassTransparency && (
          <label>
            Behind the glass
            <select
              value={settings.glassBehind}
              onChange={(e) =>
                apply({ ...settings, glassBehind: e.target.value as Settings["glassBehind"] })
              }
            >
              <option value="wallpaper">Your wallpaper</option>
              <option value="windows">Everything behind the window (no blur)</option>
            </select>
          </label>
        )}
        {settings.glassTransparency && settings.glassBehind === "wallpaper" && (
          <label>
            Blur: {settings.glassBlur === 0 ? "none" : settings.glassBlur}
            <input
              type="range"
              min={0}
              max={60}
              step={1}
              value={settings.glassBlur}
              onChange={(e) => apply({ ...settings, glassBlur: Number(e.target.value) })}
            />
          </label>
        )}
        <label className="inline">
          <input
            type="checkbox"
            checked={settings.shortTransitions}
            onChange={(e) => {
              applyTransitions(e.target.checked);
              apply({ ...settings, shortTransitions: e.target.checked });
            }}
          />
          Short transitions (never when Windows asks for reduced motion)
        </label>
      </fieldset>
      <ThemeSettings
        theme={loadSavedTheme(settings.theme).theme}
        onSave={(theme) => apply({ ...settings, theme })}
      />
    </Dialog>
  );
}
