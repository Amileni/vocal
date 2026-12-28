/** Setting "Short transitions", read by `styles/base.css`, which also turns them off when the
 * system asks for reduced motion. */
export function applyTransitions(on: boolean, root: HTMLElement = document.documentElement) {
  root.dataset.transitions = on ? "on" : "off";
}
