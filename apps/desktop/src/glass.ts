// The glass of the window's frame: the style sheet reads the two attributes set here.
import { api, type GlassMode } from "./api";

function setMode(mode: GlassMode) {
  document.documentElement.dataset.glass = mode;
}

/** Follows the glass mode chosen by the Rust side, and whether the window has the focus.
 * Until the mode is known the frame is opaque, so no unblurred desktop ever shows. */
export function followGlass() {
  const root = document.documentElement;
  const focus = () => {
    root.dataset.focused = String(document.hasFocus());
  };
  focus();
  window.addEventListener("focus", focus);
  window.addEventListener("blur", focus);
  void api
    .onGlass(setMode)
    .then(() => api.glassMode())
    .then(setMode)
    .catch(() => {});
}
