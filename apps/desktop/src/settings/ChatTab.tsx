import type { Settings } from "../api";
import type { TabProps } from "./tabs";

export function ChatTab({
  settings,
  apply,
  onPlayGifs,
}: TabProps & {
  /** The GIF setting changed ("always" or "onHover"; null: the system's choice). */
  onPlayGifs?: (mode: Settings["playGifs"]) => void;
}) {
  return (
      <fieldset>
        <legend>Chat</legend>
        <label>
          Notify on
          <select data-setting="notifyOn"
            value={settings.notifyOn}
            onChange={(e) => apply({ ...settings, notifyOn: e.target.value as Settings["notifyOn"] })}
          >
            <option value="mentions">Mentions</option>
            <option value="all">All messages</option>
            <option value="nothing">Nothing</option>
          </select>
        </label>
        <label className="inline">
          <input data-setting="notificationText"
            type="checkbox"
            checked={settings.notificationText}
            onChange={(e) => apply({ ...settings, notificationText: e.target.checked })}
          />
          Show message text in notifications (Windows keeps notifications outside the encrypted
          store)
        </label>
        <label>
          Play GIFs
          <select data-setting="playGifs"
            value={settings.playGifs ?? ""}
            onChange={(e) => {
              const playGifs = (e.target.value || null) as Settings["playGifs"];
              apply({ ...settings, playGifs });
              onPlayGifs?.(playGifs);
            }}
          >
            <option value="">As the system prefers (on hover with reduced motion)</option>
            <option value="always">Always</option>
            <option value="onHover">On hover</option>
          </select>
        </label>
        <label>
          Upload limit (MiB/s, 0 = none; applies at the next sign-in)
          <input data-setting="maxUploadMibPerS"
            type="number"
            min={0}
            max={1000}
            value={settings.maxUploadMibPerS}
            onChange={(e) =>
              apply({
                ...settings,
                maxUploadMibPerS: Math.max(0, Math.min(1000, Math.floor(Number(e.target.value) || 0))),
              })
            }
          />
        </label>
      </fieldset>
  );
}
