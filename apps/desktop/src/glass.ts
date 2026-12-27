// The glass of the window's frame, chosen by the Rust side. The style sheet reads the two
// attributes set here; the wallpaper behind the frame is `components/Wallpaper`.
import { useEffect, useState } from "react";
import { api, type Glass } from "./api";

/** Follows the glass, and whether the window has the focus. Opaque until it is known. */
export function useGlass(): Glass {
  const [glass, setGlass] = useState<Glass>({ transparent: false, wallpaper: false, blur: 0 });
  useEffect(() => {
    const root = document.documentElement;
    const focus = () => {
      root.dataset.focused = String(document.hasFocus());
    };
    focus();
    window.addEventListener("focus", focus);
    window.addEventListener("blur", focus);
    const unlisten = api.onGlass(setGlass);
    void unlisten.then(() => api.glass()).then(setGlass, () => {});
    return () => {
      window.removeEventListener("focus", focus);
      window.removeEventListener("blur", focus);
      void unlisten.then((stop) => stop());
    };
  }, []);
  useEffect(() => {
    document.documentElement.dataset.glass = glass.transparent ? "clear" : "drawn";
  }, [glass.transparent]);
  return glass;
}
