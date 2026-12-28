import { getCurrentWindow } from "@tauri-apps/api/window";
import type { ReactNode } from "react";
import { useGlass } from "../glass";
import logo from "../../src-tauri/icons/64x64.png";
import { Icon } from "./Icon";
import { Wallpaper } from "./Wallpaper";

const WINDOW_BUTTONS = [
  { label: "Minimize", action: "minimize", icon: "minimize" },
  { label: "Maximize or restore", action: "toggleMaximize", icon: "maximize" },
  { label: "Close", action: "close", icon: "close" },
] as const;

/** The window's own title bar: dragged to move the window, double-clicked to maximize it. */
export function TitleBar() {
  return (
    <div className="title-bar" data-tauri-drag-region>
      <img className="title-logo" src={logo} width={16} height={16} alt="" draggable={false} data-tauri-drag-region />
      <span className="title-name" data-tauri-drag-region>
        vocal
      </span>
      <span className="window-buttons">
        {WINDOW_BUTTONS.map(({ label, action, icon }) => (
          <button
            key={action}
            className={`window-button ${action}`}
            aria-label={label}
            title={label}
            // Close goes through the close button setting, like the system's own button.
            onClick={() => void getCurrentWindow()[action]()}
          >
            <Icon name={icon} size={12} />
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
