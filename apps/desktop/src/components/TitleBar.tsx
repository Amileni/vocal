import { getCurrentWindow } from "@tauri-apps/api/window";
import type { ReactNode } from "react";
import { useGlass } from "../glass";
import { Wallpaper } from "./Wallpaper";

const WINDOW_BUTTONS = [
  { label: "Minimize", action: "minimize", path: "M3 8.5h10" },
  { label: "Maximize or restore", action: "toggleMaximize", path: "M4 4h8v8H4z" },
  { label: "Close", action: "close", path: "M4 4l8 8M12 4l-8 8" },
] as const;

/** The window's own title bar: dragged to move the window, double-clicked to maximize it. */
export function TitleBar() {
  return (
    <div className="title-bar" data-tauri-drag-region>
      <span className="title-name" data-tauri-drag-region>
        vocal
      </span>
      <span className="window-buttons">
        {WINDOW_BUTTONS.map(({ label, action, path }) => (
          <button
            key={action}
            className={`window-button ${action}`}
            aria-label={label}
            title={label}
            // Close goes through the close button setting, like the system's own button.
            onClick={() => void getCurrentWindow()[action]()}
          >
            <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden>
              <path d={path} fill="none" stroke="currentColor" strokeWidth="1.6" />
            </svg>
          </button>
        ))}
      </span>
    </div>
  );
}

/** The glass frame around every screen. */
export function Frame({ children }: { children: ReactNode }) {
  const { wallpaper, blur } = useGlass();
  return (
    <>
      {wallpaper && <Wallpaper blur={blur} />}
      <div className="frame">
        <TitleBar />
        {children}
      </div>
    </>
  );
}
