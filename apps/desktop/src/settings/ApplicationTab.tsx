import type { TabProps } from "./tabs";

export function ApplicationTab({ settings, apply }: TabProps) {
  return (
      <fieldset>
        <legend>Application</legend>
        <label className="inline">
          <input data-setting="closeButton"
            type="radio"
            name="closeButton"
            checked={settings.closeButton === "keepRunning"}
            onChange={() => apply({ ...settings, closeButton: "keepRunning" })}
          />
          Close button keeps vocal running in the notification area
        </label>
        <label className="inline">
          <input data-setting="closeButton"
            type="radio"
            name="closeButton"
            checked={settings.closeButton === "quit"}
            onChange={() => apply({ ...settings, closeButton: "quit" })}
          />
          Close button quits vocal
        </label>
        <label className="inline">
          <input data-setting="startWithWindows"
            type="checkbox"
            checked={settings.startWithWindows}
            onChange={(e) => apply({ ...settings, startWithWindows: e.target.checked })}
          />
          Start with Windows (in the notification area, signed in)
        </label>
      </fieldset>
  );
}
