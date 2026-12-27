// The glass of the window's frame: the style sheet reads the two attributes set here.
import { api, type GlassStyle } from "./api";

function setStyle(style: GlassStyle) {
  document.documentElement.dataset.glass = style;
}

/** Follows the glass applied by the Rust side, and whether the window has the focus.
 * Until it is known the frame is opaque. */
export function followGlass() {
  const root = document.documentElement;
  const focus = () => {
    root.dataset.focused = String(document.hasFocus());
  };
  focus();
  window.addEventListener("focus", focus);
  window.addEventListener("blur", focus);
  void api
    .onGlass(setStyle)
    .then(() => api.glassStyle())
    .then(setStyle)
    .catch(() => {});
}
