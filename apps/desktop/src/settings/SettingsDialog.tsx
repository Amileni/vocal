import { useEffect, useRef, useState } from "react";
import { api, errorText, type Settings } from "../api";
import { Dialog } from "../components/Dialog";
import { Icon } from "../components/Icon";
import { AboutTab } from "./AboutTab";
import { AppearanceTab } from "./AppearanceTab";
import { ApplicationTab } from "./ApplicationTab";
import { ChatDevicesTab, type ChatAccess } from "./ChatDevicesTab";
import { ChatTab } from "./ChatTab";
import { ShortcutsTab } from "./ShortcutsTab";
import { SoundsTab } from "./SoundsTab";
import { TABS, lastTab, rememberTab, tabAfterKey, type TabId } from "./tabs";
import { VoiceTab } from "./VoiceTab";

type Props = {
  /** Opens on this tab instead of the last one. */
  initialTab?: TabId;
  levelDb: number;
  speaking: boolean;
  profile: string | null;
  chat: ChatAccess;
  userId: number | undefined;
  onPlayGifs?: (mode: Settings["playGifs"]) => void;
  onClose: () => void;
};

/** The tabs are then a row above, as in `dialogs.css`. */
const NARROW = "(max-width: 40rem)";

export function SettingsDialog(props: Props) {
  const { initialTab, levelDb, speaking, profile, chat, userId, onPlayGifs, onClose } = props;
  const [tab, setTab] = useState<TabId>(initialTab ?? lastTab);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [capturing, setCapturing] = useState(false);
  const tabs = useRef<HTMLDivElement>(null);

  useEffect(() => {
    api.getSettings().then(setSettings, (e: unknown) => setError(errorText(e)));
  }, []);
  useEffect(() => rememberTab(tab), [tab]);

  const apply = (next: Settings) => {
    setSettings(next);
    setError(null);
    api.updateSettings(next).catch((e: unknown) => {
      setError(errorText(e));
      // Show what is really in use (a failed device change is undone).
      api.getSettings().then(setSettings, () => {});
    });
  };
  const show = (next: TabId) => {
    setError(null);
    setTab(next);
  };

  return (
    // While a key is being chosen, Escape is a key like any other.
    <Dialog title="Settings" className="settings" ignoreEscape={capturing} onClose={onClose}>
      <div
        ref={tabs}
        className="settings-tabs"
        role="tablist"
        aria-label="Settings"
        aria-orientation={matchMedia(NARROW).matches ? "horizontal" : "vertical"}
        onKeyDown={(e) => {
          const next = tabAfterKey(tab, e.key);
          if (next && !capturing) {
            e.preventDefault();
            show(next);
            tabs.current?.querySelector<HTMLElement>(`#settings-tab-${next}`)?.focus();
          }
        }}
      >
        {TABS.map((t) => (
          <button
            key={t.id}
            id={`settings-tab-${t.id}`}
            className="settings-tab"
            role="tab"
            aria-selected={t.id === tab}
            aria-controls="settings-panel"
            tabIndex={t.id === tab ? 0 : -1}
            // Another tab would lose the key being chosen.
            disabled={capturing}
            onClick={() => show(t.id)}
          >
            <Icon name={t.icon} />
            {t.label}
          </button>
        ))}
      </div>
      <div
        // A new element for each tab: it starts scrolled to the top.
        key={tab}
        id="settings-panel"
        className="settings-panel"
        role="tabpanel"
        aria-labelledby={`settings-tab-${tab}`}
      >
        {error && <p className="notice">{error}</p>}
        {tab === "about" && <AboutTab />}
        {tab === "chatDevices" && <ChatDevicesTab access={chat} userId={userId} />}
        {settings && (
          <>
            {tab === "voice" && (
              <VoiceTab
                settings={settings}
                apply={apply}
                levelDb={levelDb}
                speaking={speaking}
                profile={profile}
                onShortcuts={() => show("shortcuts")}
              />
            )}
            {tab === "shortcuts" && (
              <ShortcutsTab
                settings={settings}
                apply={apply}
                capturing={capturing}
                onCapturing={setCapturing}
                onError={setError}
              />
            )}
            {tab === "sounds" && <SoundsTab settings={settings} apply={apply} onError={setError} />}
            {tab === "appearance" && <AppearanceTab settings={settings} apply={apply} />}
            {tab === "chat" && <ChatTab settings={settings} apply={apply} onPlayGifs={onPlayGifs} />}
            {tab === "application" && <ApplicationTab settings={settings} apply={apply} />}
          </>
        )}
      </div>
      <div className="settings-actions">
        <button className="primary" onClick={onClose}>
          Close
        </button>
      </div>
    </Dialog>
  );
}
