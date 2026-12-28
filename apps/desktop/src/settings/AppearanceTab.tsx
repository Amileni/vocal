import type { Settings } from "../api";
import { ThemeSettings } from "../theme/ThemeSettings";
import { loadSavedTheme } from "../theme/model";
import { applyTransitions } from "../transitions";
import type { TabProps } from "./tabs";

export function AppearanceTab({ settings, apply }: TabProps) {
  return (
    <>
      <ThemeSettings
        theme={loadSavedTheme(settings.theme).theme}
        onSave={(theme) => apply({ ...settings, theme })}
      />
      <fieldset>
        <legend>Effects</legend>
        <label className="inline">
          <input data-setting="glassTransparency"
            type="checkbox"
            checked={settings.glassTransparency}
            onChange={(e) => apply({ ...settings, glassTransparency: e.target.checked })}
          />
          Glass transparency: the desktop shows through the window&apos;s frame
        </label>
        {settings.glassTransparency && (
          <label>
            Behind the glass
            <select data-setting="glassBehind"
              value={settings.glassBehind}
              onChange={(e) =>
                apply({ ...settings, glassBehind: e.target.value as Settings["glassBehind"] })
              }
            >
              <option value="wallpaper">Your wallpaper</option>
              <option value="windows">Everything behind the window (no blur)</option>
            </select>
          </label>
        )}
        {settings.glassTransparency && settings.glassBehind === "wallpaper" && (
          <label>
            Blur: {settings.glassBlur === 0 ? "none" : settings.glassBlur}
            <input data-setting="glassBlur"
              type="range"
              min={0}
              max={60}
              step={1}
              value={settings.glassBlur}
              onChange={(e) => apply({ ...settings, glassBlur: Number(e.target.value) })}
            />
          </label>
        )}
        <label className="inline">
          <input data-setting="shortTransitions"
            type="checkbox"
            checked={settings.shortTransitions}
            onChange={(e) => {
              applyTransitions(e.target.checked);
              apply({ ...settings, shortTransitions: e.target.checked });
            }}
          />
          Short transitions (never when Windows asks for reduced motion)
        </label>
      </fieldset>
    </>
  );
}
