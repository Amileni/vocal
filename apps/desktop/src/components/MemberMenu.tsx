import { useEffect, useState } from "react";
import { api, errorText, type Member, type PersonVolume } from "../api";
import { volumeOf } from "../settings";

type Props = { member: Member; x: number; y: number; chatReady?: boolean; onClose: () => void };

/** Local volume (0 to 200 %) and local mute of one person, remembered per server and user. */
export function MemberMenu({ member, x, y, chatReady, onClose }: Props) {
  const [volume, setVolume] = useState<PersonVolume | null>(null);
  const [code, setCode] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.getSettings().then(
      (s) => setVolume(volumeOf(s, member.userId)),
      (e: unknown) => setError(errorText(e)),
    );
  }, [member.userId]);

  const apply = (next: PersonVolume) => {
    setVolume(next);
    api.setVolume(member.userId, next).catch((e: unknown) => setError(errorText(e)));
  };

  return (
    <div className="menu-backdrop" onClick={onClose} onContextMenu={(e) => e.preventDefault()}>
      <div className="menu" style={{ left: x, top: y }} onClick={(e) => e.stopPropagation()}>
        <strong>{member.displayName}</strong>
        {error && <p className="notice">{error}</p>}
        {volume && (
          <>
            <label>
              Volume: {Math.round(volume.volume * 100)} %
              <input
                type="range"
                min={0}
                max={200}
                step={5}
                value={Math.round(volume.volume * 100)}
                onChange={(e) => apply({ ...volume, volume: Number(e.target.value) / 100 })}
              />
            </label>
            <label className="inline">
              <input
                type="checkbox"
                checked={volume.muted}
                onChange={(e) => apply({ ...volume, muted: e.target.checked })}
              />
              Mute for me
            </label>
          </>
        )}
        {chatReady &&
          (code === null ? (
            <button
              className="link"
              onClick={() =>
                api.safetyCode(member.userId).then(
                  (c) => setCode(c ?? "Not met in the chat yet."),
                  (e: unknown) => setError(errorText(e)),
                )
              }
            >
              Safety code
            </button>
          ) : (
            <p className="safety-code" title="Compare it with the code their vocal shows for them">
              {code}
            </p>
          ))}
      </div>
    </div>
  );
}
