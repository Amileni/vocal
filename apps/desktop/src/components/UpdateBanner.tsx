import { useEffect, useState } from "react";
import { api, errorText, type UpdateInfo } from "../api";

/** Checks for an update once at startup; installs it only if the user agrees. */
export function UpdateBanner() {
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [state, setState] = useState<"offer" | "installing" | "hidden">("offer");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    // No release yet, offline, or a development build: nothing to offer.
    api.checkUpdate().then(setUpdate, () => setUpdate(null));
  }, []);

  if (!update || state === "hidden") {
    return null;
  }
  const install = () => {
    setState("installing");
    setError(null);
    api.installUpdate().catch((e: unknown) => {
      setError(errorText(e));
      setState("offer");
    });
  };
  return (
    <div className="update" role="status">
      <span>
        Version {update.version} is available.
        {state === "installing" && " Downloading and installing; vocal restarts by itself…"}
      </span>
      {error && <span className="notice">{error}</span>}
      {state === "offer" && (
        <>
          <button onClick={install}>Install and restart</button>
          <button className="link" onClick={() => setState("hidden")}>
            Later
          </button>
        </>
      )}
    </div>
  );
}
