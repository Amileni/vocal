import { useEffect, useState } from "react";
import { api, errorText, type Invite } from "../api";
import { Dialog } from "./Dialog";

/** Creates a single-use invitation link and shows it, ready to copy. */
export function InviteDialog({ onClose }: { onClose: () => void }) {
  const [invite, setInvite] = useState<Invite | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    api.createInvite().then(setInvite, (e: unknown) => setError(errorText(e)));
  }, []);
  const copy = () => {
    if (invite) {
      navigator.clipboard.writeText(invite.url).then(
        () => setCopied(true),
        () => setError("Cannot copy: select the link and copy it."),
      );
    }
  };
  return (
    // The link is shown once: only the close buttons lose it.
    <Dialog title="Invite a friend" label="Invite" keepOnOutsideClick ignoreEscape onClose={onClose}>
      {error && <p className="notice">{error}</p>}
      {invite && (
        <>
          <p>Send this link to one person. It works once, until {new Date(invite.expiresAtMs).toLocaleDateString()}.</p>
          <input className="invite-url" readOnly value={invite.url} onFocus={(e) => e.target.select()} />
          <p>
            <button onClick={copy}>{copied ? "Copied" : "Copy"}</button>
          </p>
        </>
      )}
      <button onClick={onClose}>Close</button>
    </Dialog>
  );
}
