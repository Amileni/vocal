// The account's devices, with revoke, the chat password and the user's own safety code.
import { useEffect, useState } from "react";
import { api, errorText, type Device } from "../api";
import { ChatPasswordSettings } from "./IdentityScreens";

export function DevicesDialog({ userId, onClose }: { userId: number | undefined; onClose: () => void }) {
  const [devices, setDevices] = useState<Device[] | null>(null);
  const [code, setCode] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<number | null>(null);
  const load = () => api.devices().then(setDevices, (e: unknown) => setError(errorText(e)));
  useEffect(() => {
    void load();
    if (userId !== undefined) {
      api.safetyCode(userId).then(setCode, () => {});
    }
  }, [userId]);
  return (
    <div className="overlay" role="dialog" aria-label="Devices">
      <div className="dialog devices-dialog">
        <h2>Your devices</h2>
        {error && <p className="notice">{error}</p>}
        <ul className="devices">
          {devices?.map((d) => (
            <li key={d.deviceId}>
              <span>
                {d.name}
                {d.current && " (this device)"}
                <span className="chat-time">
                  {" "}
                  added {new Date(d.createdAtMs).toLocaleDateString()}
                  {d.revokedAtMs !== 0 && `, revoked ${new Date(d.revokedAtMs).toLocaleDateString()}`}
                </span>
              </span>
              {d.revokedAtMs === 0 && !d.current && confirm !== d.deviceId && (
                <button onClick={() => setConfirm(d.deviceId)}>Revoke</button>
              )}
              {confirm === d.deviceId && (
                <span>
                  It leaves every channel.{" "}
                  <button
                    className="danger"
                    onClick={() => {
                      setConfirm(null);
                      api.revokeDevice(d.deviceId).then(load, (e: unknown) => setError(errorText(e)));
                    }}
                  >
                    Revoke
                  </button>{" "}
                  <button onClick={() => setConfirm(null)}>Cancel</button>
                </span>
              )}
            </li>
          ))}
        </ul>
        <ChatPasswordSettings />
        {code && (
          <>
            <h3>Your safety code</h3>
            <p>Others compare it with the code their vocal shows for you.</p>
            <p className="safety-code">{code}</p>
          </>
        )}
        <button onClick={onClose}>Close</button>
      </div>
    </div>
  );
}
