import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type About as AboutInfo } from "../api";

export function About({ onClose }: { onClose: () => void }) {
  const [about, setAbout] = useState<AboutInfo | null>(null);
  useEffect(() => {
    api.about().then(setAbout, () => setAbout(null));
  }, []);
  return (
    <div className="overlay" role="dialog" aria-label="About vocal">
      <div className="dialog">
        <h2>vocal</h2>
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
      </div>
    </div>
  );
}
