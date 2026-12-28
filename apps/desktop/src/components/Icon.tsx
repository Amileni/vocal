import type { ReactNode } from "react";

/** Line drawings of the interface, on a 24 × 24 grid. */
const DRAWINGS = {
  microphone: (
    <>
      <rect x="9" y="2" width="6" height="12" rx="3" fill="currentColor" />
      <path d="M5 11a7 7 0 0 0 14 0M12 18v4M8 22h8" />
    </>
  ),
  headphones: (
    <>
      <path d="M4 15v-3a8 8 0 0 1 16 0v3" />
      <rect x="2.5" y="13" width="5" height="8" rx="2" fill="currentColor" />
      <rect x="16.5" y="13" width="5" height="8" rx="2" fill="currentColor" />
    </>
  ),
  leave: <path d="M3 15c0-8 18-8 18 0l-1 2-4-1v-3c-3-1-5-1-8 0v3l-4 1z" fill="currentColor" />,
  settings: (
    <>
      <path d="M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.2 2.2M16.2 16.2l2.2 2.2M5.6 18.4l2.2-2.2M16.2 7.8l2.2-2.2" />
      <circle cx="12" cy="12" r="5" fill="currentColor" />
    </>
  ),
  add: <path d="M12 4v16M4 12h16" />,
  attach: (
    <path d="M19 11l-8 8a5 5 0 0 1-7-7l8-8a3.3 3.3 0 0 1 5 5l-8 8a1.6 1.6 0 0 1-2-2l7-7" />
  ),
  speaker: (
    <>
      <path d="M3 9h4l5-5v16l-5-5H3z" fill="currentColor" />
      <path d="M16 8a6 6 0 0 1 0 8M19 5a10 10 0 0 1 0 14" />
    </>
  ),
  music: (
    <>
      <ellipse cx="7" cy="18" rx="4" ry="3" fill="currentColor" />
      <path d="M11 18V4l8 3v4" />
    </>
  ),
  chat: <path d="M4 4h16v12H11l-5 4v-4H4z" fill="currentColor" />,
  screen: (
    <>
      <rect x="3" y="4" width="18" height="12" rx="1.5" fill="currentColor" />
      <path d="M12 16v4M8 20h8" />
    </>
  ),
  window: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M3 8h18" strokeWidth="4" />
    </>
  ),
  keyboard: (
    <>
      <rect x="2" y="6" width="20" height="12" rx="2" />
      <path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7 14h10" />
    </>
  ),
  about: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 11v6M12 7h.01" />
    </>
  ),
  minimize: <path d="M5 13h14" />,
  maximize: <path d="M6 6h12v12H6z" />,
  close: <path d="M6 6l12 12M18 6L6 18" />,
} satisfies Record<string, ReactNode>;

export type IconName = keyof typeof DRAWINGS;

type Props = {
  name: IconName;
  size?: number;
  /** Struck through: the microphone or the sound is off. */
  off?: boolean;
};

/** An icon in the color of the text beside it, which says the same: hidden from readers. */
export function Icon({ name, size = 16, off = false }: Props) {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      {DRAWINGS[name]}
      {off && <path d="M3 3l18 18" />}
    </svg>
  );
}
