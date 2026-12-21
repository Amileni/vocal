// The built-in themes. Shades derived from the accents (hover, pressed, text on accent) are
// computed by `model.ts`, so they are not listed here.
import type { BaseName, ColorName } from "./variables";

export type DerivedName =
  | "accent-hover"
  | "accent-pressed"
  | "text-on-accent"
  | "accent-2-hover"
  | "accent-2-pressed"
  | "text-on-accent-2";

export type BasePalette = Record<Exclude<ColorName, DerivedName>, string>;

const dark: BasePalette = {
  "bg-app": "#1e1f24",
  "bg-surface": "#26272e",
  "bg-raised": "#2c2d35",
  "bg-input": "#17181c",
  "bg-hover": "#363842",
  border: "#3a3c46",
  "border-strong": "#50535f",
  overlay: "#00000080",
  shadow: "#00000066",
  text: "#e6e7ec",
  "text-muted": "#a3a6b3",
  link: "#a5b4fc",
  accent: "#4f46e5",
  "accent-2": "#f59e0b",
  speaking: "#22c55e",
  "speaking-ring": "#22c55e55",
  idle: "#5b5e6b",
  warning: "#f59e0b",
  "warning-bg": "#3a2e12",
  "warning-border": "#a16207",
  danger: "#f87171",
  "info-bg": "#262a45",
  "info-border": "#4f46e5",
  "meter-bg": "#3a3c46",
  "meter-fill": "#7c808e",
  "chat-bg": "#1e1f24",
  "chat-text": "#e6e7ec",
  "chat-muted": "#a3a6b3",
  "chat-hover": "#26272e",
  "chat-mention-bg": "#4f46e533",
  "chat-link": "#a5b4fc",
  "chat-code-bg": "#2b2d35",
  "chat-unread": "#f87171",
};

const light: BasePalette = {
  "bg-app": "#f4f6fb",
  "bg-surface": "#ffffff",
  "bg-raised": "#ffffff",
  "bg-input": "#ffffff",
  "bg-hover": "#eef0f7",
  border: "#dde1ee",
  "border-strong": "#c7cbe0",
  overlay: "#0000004d",
  shadow: "#00000026",
  text: "#1d2433",
  "text-muted": "#5b6472",
  link: "#4338ca",
  accent: "#4f46e5",
  "accent-2": "#fde68a",
  speaking: "#15803d",
  "speaking-ring": "#bbf7d0",
  idle: "#d1d5db",
  warning: "#b45309",
  "warning-bg": "#fff4e5",
  "warning-border": "#f5c26b",
  danger: "#b91c1c",
  "info-bg": "#eef2ff",
  "info-border": "#c7d2fe",
  "meter-bg": "#e5e7eb",
  "meter-fill": "#9ca3af",
  "chat-bg": "#ffffff",
  "chat-text": "#1d2433",
  "chat-muted": "#5b6472",
  "chat-hover": "#f4f6fb",
  "chat-mention-bg": "#fef3c7",
  "chat-link": "#4338ca",
  "chat-code-bg": "#eef0f7",
  "chat-unread": "#c81e1e",
};

const highContrast: BasePalette = {
  "bg-app": "#000000",
  "bg-surface": "#000000",
  "bg-raised": "#0a0a0a",
  "bg-input": "#000000",
  "bg-hover": "#1f1f1f",
  border: "#ffffff",
  "border-strong": "#ffffff",
  overlay: "#000000cc",
  shadow: "#00000000",
  text: "#ffffff",
  "text-muted": "#e0e0e0",
  link: "#ffff00",
  accent: "#ffff00",
  "accent-2": "#00ffff",
  speaking: "#00ff00",
  "speaking-ring": "#00ff00",
  idle: "#808080",
  warning: "#ffb000",
  "warning-bg": "#000000",
  "warning-border": "#ffb000",
  danger: "#ff6b6b",
  "info-bg": "#000000",
  "info-border": "#ffffff",
  "meter-bg": "#333333",
  "meter-fill": "#ffffff",
  "chat-bg": "#000000",
  "chat-text": "#ffffff",
  "chat-muted": "#e0e0e0",
  "chat-hover": "#1f1f1f",
  "chat-mention-bg": "#333300",
  "chat-link": "#ffff00",
  "chat-code-bg": "#1f1f1f",
  "chat-unread": "#ff6b6b",
};

export const BASES: Record<BaseName, BasePalette> = { dark, light, highContrast };
