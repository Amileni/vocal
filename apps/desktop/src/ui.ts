// Rules shared by dialogs and right-click menus. Pure functions, tested with Vitest.

/** Fields where the system's right-click menu (cut, copy, paste) stays. */
const TEXT_FIELDS = "textarea, select, input:not([type=checkbox], [type=radio], [type=range], [type=color])";

/** Everywhere else the webview would offer "Print", "Reload" and the like. */
export function nativeMenuAllowed(target: Element | null): boolean {
  return target?.closest(TEXT_FIELDS) != null;
}

type Size = { width: number; height: number };

/** Space kept between a menu and the window's edges, in pixels. */
const EDGE = 8;

/** Where a menu opened at `at` goes so that it stays inside the window. */
export function placeMenu(at: { x: number; y: number }, menu: Size, view: Size) {
  const fit = (position: number, size: number, available: number) =>
    Math.max(EDGE, Math.min(position, available - size - EDGE));
  return { left: fit(at.x, menu.width, view.width), top: fit(at.y, menu.height, view.height) };
}

/** Open dialogs and menus, the topmost last: Escape closes one at a time. */
export function createLayers() {
  const open: { close: () => void }[] = [];
  return {
    /** Adds a layer on top; the returned function removes it. */
    open(close: () => void) {
      const layer = { close };
      open.push(layer);
      return () => {
        const index = open.indexOf(layer);
        if (index >= 0) {
          open.splice(index, 1);
        }
      };
    },
    /** Closes the topmost layer; false if there is none. */
    escape(): boolean {
      const top = open.at(-1);
      top?.close();
      return top !== undefined;
    },
  };
}
