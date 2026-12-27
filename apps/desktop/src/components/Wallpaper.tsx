import { availableMonitors, getCurrentWindow, type Monitor } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "react";
import { api, type Wallpaper as Desktop } from "../api";
import { layers } from "../wallpaper";

/** The blurred desktop behind the frame: the wallpaper, drawn where the desktop shows it. */
export function Wallpaper({ blur }: { blur: number }) {
  const [desktop, setDesktop] = useState<Desktop | null>(null);
  const [monitors, setMonitors] = useState<Monitor[]>([]);
  const screens = useRef<HTMLDivElement>(null);

  // Read again with the focus: the wallpaper or the screens may have changed meanwhile.
  useEffect(() => {
    const read = () => {
      void api.wallpaper().then(setDesktop, () => {});
      void availableMonitors().then(setMonitors, () => {});
    };
    read();
    window.addEventListener("focus", read);
    return () => window.removeEventListener("focus", read);
  }, []);

  // Keeps the picture still on the screen while the window moves.
  useEffect(() => {
    const target = getCurrentWindow();
    let busy = false;
    let again = false;
    let stopped = false;
    const place = async () => {
      if (busy) {
        again = true;
        return;
      }
      busy = true;
      do {
        again = false;
        const at = await target.innerPosition().catch(() => null);
        if (at && screens.current && !stopped) {
          const scale = window.devicePixelRatio;
          screens.current.style.transform = `translate(${-at.x / scale}px, ${-at.y / scale}px)`;
        }
      } while (again && !stopped);
      busy = false;
    };
    const onChange = () => void place();
    onChange();
    const moved = target.onMoved(onChange);
    window.addEventListener("resize", onChange);
    return () => {
      stopped = true;
      window.removeEventListener("resize", onChange);
      void moved.then((stop) => stop());
    };
  }, [desktop, monitors]);

  if (!desktop) {
    return null;
  }
  const scale = window.devicePixelRatio;
  return (
    <div className="wallpaper" style={{ backgroundColor: desktop.color }} aria-hidden>
      <div className="wallpaper-screens" ref={screens}>
        {layers(desktop, monitors, blur, scale).map(({ key, screen, picture }) => (
          <div key={key} className="wallpaper-screen" style={screen}>
            <div style={picture} />
          </div>
        ))}
      </div>
    </div>
  );
}
