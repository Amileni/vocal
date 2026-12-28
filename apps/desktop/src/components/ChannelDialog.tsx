import { useId, useState } from "react";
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
  const [custom, setCustom] = useState(!!current?.bitrateKbps);
  const [bitrate, setBitrate] = useState(String(current?.bitrateKbps || 96));
  const form = useId();
  const { busy, error, run } = useChange(onClose);
  const parent = task.kind === "create" ? task.parent : null;
  const title = current ? "Edit channel" : parent ? `New channel in ${parent.name}` : "New channel";
  return (
    <Dialog
      title={title}
      keepOnOutsideClick
      onClose={onClose}
      footer={
        <>
          <span className="spacer" />
          <button onClick={onClose}>Cancel</button>
          <button type="submit" form={form} className="primary" disabled={busy || name.trim() === ""}>
            {current ? "Save" : "Create"}
          </button>
        </>
      }
    >
      <form
        id={form}
        className="channel-form"
        onSubmit={(e) => {
          e.preventDefault();
          const kbps = custom ? Number(bitrate) : 0;
          run(
            current
              ? api.updateChannel(current.id, name.trim(), profile, kbps)
              : api.createChannel(parent?.id ?? 0, name.trim(), profile, kbps),
          );
        }}
      >
        <label>
          <strong>Name</strong>
          <input autoFocus required maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <fieldset className="choices">
          <legend>Audio profile</legend>
          {PROFILES.map((p) => (
            <label key={p.value} className="choice">
              <input
                type="radio"
                name="profile"
                checked={profile === p.value}
                onChange={() => setProfile(p.value)}
              />
              <span>
                <strong>{p.label}</strong>
                <span className="hint">{p.use.charAt(0).toUpperCase() + p.use.slice(1)}</span>
              </span>
            </label>
          ))}
        </fieldset>
        <fieldset className="choices">
          <legend>Bitrate</legend>
          <label className="choice">
            <input type="radio" name="bitrate" checked={!custom} onChange={() => setCustom(false)} />
            The profile&apos;s own
          </label>
          <div className="choice">
            <label className="choice">
              <input type="radio" name="bitrate" checked={custom} onChange={() => setCustom(true)} />
              Custom
            </label>
            <input
              type="number"
              aria-label="Bitrate in kb/s"
              min={16}
              max={384}
              required={custom}
              disabled={!custom}
              value={bitrate}
              onChange={(e) => setBitrate(e.target.value)}
            />
            <span className="hint">kb/s, from 16 to 384</span>
          </div>
        </fieldset>
        {error && <p className="notice">{error}</p>}
      </form>
    </Dialog>
  );
}

function DeleteChannel({ channel, onClose }: { channel: Channel; onClose: () => void }) {
  const { busy, error, run } = useChange(onClose);
  return (
    <Dialog
      title={`Delete ${channel.name}?`}
      label="Delete channel"
      onClose={onClose}
      footer={
        <>
          <span className="spacer" />
          <button autoFocus onClick={onClose}>
            Cancel
          </button>
          <button className="danger" disabled={busy} onClick={() => run(api.deleteChannel(channel.id))}>
            Delete the channel
          </button>
        </>
      }
    >
      <p>
        Its messages, files and sub-channels are deleted for everyone, and people talking there
        leave voice. This cannot be undone.
      </p>
      {error && <p className="notice">{error}</p>}
    </Dialog>
  );
}
