import { useEffect, useState } from "react";
import { api, errorText, type KickScope, type Member, type PersonVolume, type Profile } from "../api";
import { volumeOf } from "../settings";
import { Avatar } from "./Avatar";
import { ContextMenu, MenuItem } from "./ContextMenu";

type Props = {
  member: Member;
  person: Profile;
  speaking: boolean;
  x: number;
  y: number;
  chatReady?: boolean;
  canKick?: boolean;
  onClose: () => void;
};

/**
 * Local volume (0 to 200 %) and local mute of one person, remembered per server and user; with
 * the permission, removing them from the channel or from the server.
 */
export function MemberMenu({ member, person, speaking, x, y, chatReady, canKick, onClose }: Props) {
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

  const kick = (scope: KickScope) =>
    api.kick(member.sessionId, scope).then(onClose, (e: unknown) => setError(errorText(e)));

  return (
    <ContextMenu
      x={x}
      y={y}
      label={member.displayName}
      onClose={onClose}
      heading={
        <div className="menu-person">
          <Avatar person={person} size="medium" speaking={speaking} />
          <div>
            <strong>{member.displayName}</strong>
            {person.personalMessage && <div className="hint">{person.personalMessage}</div>}
          </div>
        </div>
      }
    >
      {error && <p className="notice">{error}</p>}
      <hr />
      {volume && (
        <>
          <label>
            <span className="menu-value">
              Volume <span>{Math.round(volume.volume * 100)} %</span>
            </span>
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
      {chatReady && <hr />}
      {chatReady &&
        (code === null ? (
          <MenuItem
            onClick={() =>
              api.safetyCode(member.userId).then(
                (c) => setCode(c ?? "Not met in the chat yet."),
                (e: unknown) => setError(errorText(e)),
              )
            }
          >
            Safety code
          </MenuItem>
        ) : (
          <p className="safety-code" title="Compare it with the code their vocal shows for them">
            {code}
          </p>
        ))}
      {canKick && (
        <>
          <hr />
          <MenuItem icon="leave" danger onClick={() => void kick("channel")}>
            Kick from channel
          </MenuItem>
          <MenuItem icon="leave" danger onClick={() => void kick("server")}>
            Kick from server
          </MenuItem>
        </>
      )}
    </ContextMenu>
  );
}
