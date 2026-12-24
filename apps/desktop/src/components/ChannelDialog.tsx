import { useState } from "react";
import { api, errorText, type Channel } from "../api";
import { PROFILES } from "../profiles";
import { Dialog } from "./Dialog";

/** What the dialog does: a new channel under `parent` (null: at the top), or one to change. */
export type ChannelTask =
  | { kind: "create"; parent: Channel | null }
  | { kind: "edit"; channel: Channel }
  | { kind: "delete"; channel: Channel };

type Props = { task: ChannelTask; onClose: () => void };

/** Creates, changes or deletes a channel (needs `MANAGE_CHANNELS`, checked by the server). */
export function ChannelDialog({ task, onClose }: Props) {
  return task.kind === "delete" ? (
    <DeleteChannel channel={task.channel} onClose={onClose} />
  ) : (
    <ChannelForm task={task} onClose={onClose} />
  );
}

/** Runs a change once at a time, and closes the dialog when the server accepted it. */
function useChange(onClose: () => void) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (change: Promise<void>) => {
    setBusy(true);
    setError(null);
    change.then(onClose, (e: unknown) => {
      setError(errorText(e));
      setBusy(false);
    });
  };
  return { busy, error, run };
}

function ChannelForm({ task, onClose }: { task: Exclude<ChannelTask, { kind: "delete" }>; onClose: () => void }) {
  const current = task.kind === "edit" ? task.channel : null;
  const [name, setName] = useState(current?.name ?? "");
  const [profile, setProfile] = useState(current?.profile ?? "voice");
  /** Empty: the profile's own. */
  const [bitrate, setBitrate] = useState(current?.bitrateKbps ? String(current.bitrateKbps) : "");
  const { busy, error, run } = useChange(onClose);
  const parent = task.kind === "create" ? task.parent : null;
  const title = current ? "Edit channel" : parent ? `New channel in ${parent.name}` : "New channel";
  return (
    <Dialog title={title} className="settings" keepOnOutsideClick onClose={onClose}>
      <form
        className="channel-form"
        onSubmit={(e) => {
          e.preventDefault();
          run(
            current
              ? api.updateChannel(current.id, name.trim(), profile, Number(bitrate))
              : api.createChannel(parent?.id ?? 0, name.trim(), profile, Number(bitrate)),
          );
        }}
      >
        <label>
          Name
          <input autoFocus required maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <label>
          Audio profile
          <select value={profile} onChange={(e) => setProfile(e.target.value)}>
            {PROFILES.map((p) => (
              <option key={p.value} value={p.value}>
                {p.label}: {p.use}
              </option>
            ))}
          </select>
        </label>
        <label>
          Bitrate in kb/s (16 to 384; empty: the profile&apos;s own)
          <input
            type="number"
            min={16}
            max={384}
            placeholder="Profile's own"
            value={bitrate}
            onChange={(e) => setBitrate(e.target.value)}
          />
        </label>
        {error && <p className="notice">{error}</p>}
        <div className="dialog-actions">
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button className="primary" disabled={busy || name.trim() === ""}>
            {current ? "Save" : "Create"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

function DeleteChannel({ channel, onClose }: { channel: Channel; onClose: () => void }) {
  const { busy, error, run } = useChange(onClose);
  return (
    <Dialog title={`Delete ${channel.name}?`} label="Delete channel" onClose={onClose}>
      <p>
        Its messages, files and sub-channels are deleted for everyone, and people talking there
        leave voice. This cannot be undone.
      </p>
      {error && <p className="notice">{error}</p>}
      <div className="dialog-actions">
        <button autoFocus onClick={onClose}>
          Cancel
        </button>
        <button className="danger" disabled={busy} onClick={() => run(api.deleteChannel(channel.id))}>
          Delete the channel
        </button>
      </div>
    </Dialog>
  );
}
