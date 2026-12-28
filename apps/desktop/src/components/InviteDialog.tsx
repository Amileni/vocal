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
    <Dialog
      title="Invite a friend"
      label="Invite"
      keepOnOutsideClick
      ignoreEscape
      onClose={onClose}
      footer={
        <>
          <span className="spacer" />
          <button onClick={onClose}>Close</button>
        </>
      }>
      {error && <p className="notice">{error}</p>}
      {invite && (
        <>
          <p>
            Send this link to <strong>one person</strong>. It creates one account and stops working after
            that.
          </p>
          <div className="invite-row">
            <input
              className="invite-url"
              aria-label="Invitation link"
              readOnly
              value={invite.url}
              onFocus={(e) => e.target.select()}
            />
            <button className="primary" autoFocus onClick={copy}>
              {copied ? "Copied" : "Copy"}
            </button>
          </div>
          <p className="hint">
            Valid until {new Date(invite.expiresAtMs).toLocaleDateString(undefined, { dateStyle: "long" })}. This
            link is shown only once.
          </p>
          <p className="notice good">Your friend picks a name, downloads vocal and joins.</p>
        </>
      )}
    </Dialog>
  );
}
