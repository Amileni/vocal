import { api, errorText, type SoundCue } from "../api";
import type { TabProps } from "./tabs";

const CUES: { cue: SoundCue; label: string }[] = [
  { cue: "peerJoined", label: "Someone joins my channel" },
  { cue: "peerLeft", label: "Someone leaves my channel" },
  { cue: "ownChannel", label: "I join or leave a channel" },
  { cue: "mute", label: "I mute or unmute" },
  { cue: "deafen", label: "I deafen or undeafen" },
  { cue: "mention", label: "Someone mentions me" },
  { cue: "connectionLost", label: "The connection is lost" },
];

export function SoundsTab({
  settings,
  apply,
  onError,
}: TabProps & { onError: (error: string | null) => void }) {
  const { sounds } = settings;
  const change = (next: Partial<typeof sounds>) =>
    apply({ ...settings, sounds: { ...sounds, ...next } });
  return (
    <>
      <fieldset>
        <legend>Notification sounds</legend>
        <label>
          Volume: {sounds.volume} %
          <input data-setting="sounds.volume"
            type="range"
            min={0}
            max={100}
            step={5}
            value={sounds.volume}
            onChange={(e) => change({ volume: Number(e.target.value) })}
          />
        </label>
        <p className="hint">Only you hear them, on your output device.</p>
      </fieldset>
      <fieldset>
        <legend>Play a sound when</legend>
        {CUES.map(({ cue, label }) => (
          <div key={cue} className="sound-row">
            <label className="inline">
              <input data-setting={`sounds.${cue}`}
                type="checkbox"
                checked={sounds[cue]}
                onChange={(e) => change({ [cue]: e.target.checked })}
              />
              {label}
            </label>
            <button
              aria-label={`Play: ${label}`}
              onClick={() => api.previewSound(cue).catch((e: unknown) => onError(errorText(e)))}
            >
              Play
            </button>
          </div>
        ))}
        <p className="hint">
          A mention also makes a sound in the channel you are reading, but none with "Notify on: Nothing" in Chat.
        </p>
      </fieldset>
    </>
  );
}
