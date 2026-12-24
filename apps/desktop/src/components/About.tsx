import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type About as AboutInfo } from "../api";
import { Dialog } from "./Dialog";

export function About({ onClose }: { onClose: () => void }) {
  const [about, setAbout] = useState<AboutInfo | null>(null);
  useEffect(() => {
    api.about().then(setAbout, () => setAbout(null));
  }, []);
  return (
    <Dialog title="vocal" label="About vocal" onClose={onClose}>
      {about && (
        <>
          <p>Version {about.version}</p>
          <p>
            Free software under the {about.license} license: you may use, study, share and change
            it. The source code of this version:
          </p>
          <p>
            <button className="link" onClick={() => void openUrl(about.sourceUrl)}>
              {about.sourceUrl}
            </button>
          </p>
        </>
      )}
      <button onClick={onClose}>Close</button>
    </Dialog>
  );
}
