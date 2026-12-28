// What the main window shows for its width.
import { useSyncExternalStore } from "react";

export type Layout = {
  /** The channels fold behind a button: they and the chat do not fit side by side. */
  foldChannels: boolean;
  /** The large pictures of the people in the voice channel have room. */
  pictures: boolean;
};

export function layoutFor(width: number): Layout {
  return { foldChannels: width < 640, pictures: width >= 900 };
}

function subscribe(changed: () => void) {
  window.addEventListener("resize", changed);
  return () => window.removeEventListener("resize", changed);
}

export function useLayout(): Layout {
  return layoutFor(useSyncExternalStore(subscribe, () => window.innerWidth));
}
