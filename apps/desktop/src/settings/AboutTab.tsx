import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type About } from "../api";

export function AboutTab() {
  const [about, setAbout] = useState<About | null>(null);
  useEffect(() => {
    api.about().then(setAbout, () => setAbout(null));
  }, []);
  return (
    <fieldset>
      <legend>vocal</legend>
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
    </fieldset>
  );
}
