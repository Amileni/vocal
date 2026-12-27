// The interface's colors (decision D16). Each one is the CSS variable `--<name>`; styles use
// only these variables, and only this folder holds color values.

export type ColorGroup = "background" | "text" | "accent" | "status" | "chat" | "glass";

export const GROUPS: { id: ColorGroup; label: string }[] = [
  { id: "background", label: "Background" },
  { id: "text", label: "Text" },
  { id: "accent", label: "Accent" },
  { id: "status", label: "Status" },
  { id: "chat", label: "Chat" },
  { id: "glass", label: "Glass" },
];

export const COLORS = [
  { name: "bg-app", group: "background", label: "Window" },
  { name: "bg-surface", group: "background", label: "Panels and header" },
  { name: "bg-raised", group: "background", label: "Dialogs and menus" },
  { name: "bg-input", group: "background", label: "Input fields" },
  { name: "bg-hover", group: "background", label: "Row under the pointer" },
  { name: "border", group: "background", label: "Borders" },
  { name: "border-strong", group: "background", label: "Input borders" },
  { name: "overlay", group: "background", label: "Behind dialogs" },
  { name: "shadow", group: "background", label: "Menu shadow" },
  { name: "text", group: "text", label: "Main text" },
  { name: "text-muted", group: "text", label: "Secondary text" },
  { name: "link", group: "text", label: "Links" },
  { name: "text-on-accent", group: "text", label: "Text on the accent" },
  { name: "text-on-accent-2", group: "text", label: "Text on the second accent" },
  { name: "accent", group: "accent", label: "Accent" },
  { name: "accent-hover", group: "accent", label: "Accent under the pointer" },
  { name: "accent-pressed", group: "accent", label: "Accent pressed" },
  { name: "accent-2", group: "accent", label: "Second accent (toggled buttons)" },
  { name: "accent-2-hover", group: "accent", label: "Second accent under the pointer" },
  { name: "accent-2-pressed", group: "accent", label: "Second accent pressed" },
  { name: "speaking", group: "status", label: "Speaking" },
  { name: "speaking-ring", group: "status", label: "Speaking halo" },
  { name: "idle", group: "status", label: "Not speaking" },
  { name: "warning", group: "status", label: "Warning" },
  { name: "warning-bg", group: "status", label: "Notice background" },
  { name: "warning-border", group: "status", label: "Notice border" },
  { name: "danger", group: "status", label: "Error and threshold" },
  { name: "info-bg", group: "status", label: "Update banner background" },
  { name: "info-border", group: "status", label: "Update banner border" },
  { name: "meter-bg", group: "status", label: "Level meter" },
  { name: "meter-fill", group: "status", label: "Level meter fill" },
  { name: "chat-bg", group: "chat", label: "Chat background" },
  { name: "chat-text", group: "chat", label: "Message text" },
  { name: "chat-muted", group: "chat", label: "Times and markers" },
  { name: "chat-hover", group: "chat", label: "Message under the pointer" },
  { name: "chat-mention-bg", group: "chat", label: "Message that mentions you" },
  { name: "chat-link", group: "chat", label: "Links in messages" },
  { name: "chat-code-bg", group: "chat", label: "Code in messages" },
  { name: "chat-unread", group: "chat", label: "Unread count" },
  { name: "frame", group: "glass", label: "Window frame" },
  { name: "frame-shine", group: "glass", label: "Reflections on the frame" },
  { name: "frame-edge", group: "glass", label: "Edge of the frame" },
  { name: "text-glow", group: "glass", label: "Glow behind the text on the frame" },
  { name: "button", group: "glass", label: "Buttons" },
  { name: "gloss-top", group: "glass", label: "Gloss, upper half" },
  { name: "gloss-bottom", group: "glass", label: "Gloss, lower half" },
  { name: "selection", group: "glass", label: "Selection, button under the pointer" },
  { name: "selection-border", group: "glass", label: "Border of a selection" },
  { name: "picture-frame", group: "glass", label: "Frame of pictures" },
  { name: "field-focus", group: "glass", label: "Glow of the field in use" },
  { name: "close-button", group: "glass", label: "Window close button" },
] as const satisfies readonly { name: string; group: ColorGroup; label: string }[];

export type ColorName = (typeof COLORS)[number]["name"];
export type Palette = Record<ColorName, string>;

export const COLOR_NAMES: readonly ColorName[] = COLORS.map((c) => c.name);

export function isColorName(name: string): name is ColorName {
  return (COLOR_NAMES as readonly string[]).includes(name);
}

export const BASE_NAMES = ["dark", "light", "highContrast"] as const;
export type BaseName = (typeof BASE_NAMES)[number];
export const BASE_LABELS: Record<BaseName, string> = {
  dark: "Glass, dark",
  light: "Glass, light",
  highContrast: "High contrast",
};

export function isBaseName(name: unknown): name is BaseName {
  return typeof name === "string" && (BASE_NAMES as readonly string[]).includes(name);
}
