import { useEffect, useState } from "react";
import { api, errorText, type DeviceLists, type Settings, type Transmit } from "../api";
import { keyLabel, meterPercent, processingShown, withProcessing } from "../settings";
import type { TabProps } from "./tabs";

type Props = TabProps & {
  /** Live microphone level and voice activity, from the event stream. */
  levelDb: number;
  speaking: boolean;
  /** Profile of the channel the user is in, if any. */
  profile: string | null;
  /** A key is being chosen. */
  capturing: boolean;
  onCapturing: (capturing: boolean) => void;
  onError: (message: string) => void;
};

const TRANSMIT: { value: Transmit; label: string }[] = [
  { value: "pushToTalk", label: "Push-to-talk" },
  { value: "voiceActivity", label: "Voice activity" },
  { value: "continuous", label: "Continuous" },
];

export function VoiceTab(props: Props) {
  const { settings, apply, levelDb, speaking, profile, capturing, onCapturing, onError } = props;
  const [devices, setDevices] = useState<DeviceLists>({ inputs: [], outputs: [] });
  const { api: audioApi } = settings.audio;
  useEffect(() => {
    api.listDevices().then(setDevices, () => setDevices({ inputs: [], outputs: [] }));
  }, [audioApi]);
  const setKey = () => {
    onCapturing(true);
    api
      .capturePttKey()
      .then((key) => key && apply({ ...settings, pttKey: key }))
      .catch((e: unknown) => onError(errorText(e)))
      .finally(() => onCapturing(false));
  };
  const processingOff = !settings.processing.enabled;
  return (
    <>
      <fieldset>
        <legend>Devices</legend>
        <div className="settings-pair">
        <label>
          Microphone
          <select data-setting="audio.inputDevice"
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
          <select data-setting="audio.outputDevice"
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
        </div>
        <span>Microphone level</span>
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
        <label>
          Audio API
          <select data-setting="audio.api"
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
          <input data-setting="audio.exclusive"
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
        <legend>Transmit</legend>
        {TRANSMIT.map((t) => (
          <label key={t.value} className="inline">
            <input data-setting="transmit"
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
            <button data-setting="pttKey" onClick={setKey} disabled={capturing}>
              {capturing ? "Press a key or a side mouse button…" : "Set key"}
            </button>
          </p>
        )}
        {settings.transmit === "voiceActivity" && (
          <label>
            Threshold: {settings.vadThresholdDb} dB
            <input data-setting="vadThresholdDb"
              type="range"
              min={-90}
              max={0}
              step={1}
              value={settings.vadThresholdDb}
              onChange={(e) => apply({ ...settings, vadThresholdDb: Number(e.target.value) })}
            />
          </label>
        )}
      </fieldset>

      <fieldset>
        <legend>Processing</legend>
        {profile === "music" && <p>This channel uses the Music profile: processing is always off.</p>}
        <label className="inline">
          <input data-setting="processing.enabled"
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
              data-setting={`processing.${key}`}
              disabled={processingOff}
              checked={processingShown(settings, key)}
              onChange={(e) => apply(withProcessing(settings, { [key]: e.target.checked }))}
            />
            {label}
          </label>
        ))}
        {processingOff && <small>Your choices come back when you untick “All off”.</small>}
      </fieldset>
    </>
  );
}
