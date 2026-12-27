# Themes

The desktop application has three built-in themes: "Glass, dark" (the default), "Glass, light"
and "High contrast", which has no gloss and nothing see-through. In **Settings → Appearance** you can pick one, change one or two accent colors
(their hover and pressed shades and the text color on them are derived), or open
**Customize all colors…** to set every color, with a live preview.

## Sharing a theme

**Export…** gives the theme as JSON, to copy or save as a file. **Import…** takes a file or
pasted text. An imported theme is checked before anything changes; on any error nothing is
applied and the message names the first faulty key.

```json
{
  "format": "vocal-theme",
  "version": 1,
  "name": "My theme",
  "base": "dark",
  "colors": {
    "accent": "#ff8800",
    "chat-bg": "#101010cc"
  }
}
```

- At most 64 KiB; `format` must be `vocal-theme` and `version` 1.
- `base`: `dark`, `light` or `highContrast`. A color left out takes the base theme's value.
  A file made by version 0.3.0 has no `glass` colors: it keeps its own colors and takes the
  base's for the glass.
- `name`: optional text, 64 characters at most.
- `colors`: only the names below, each `#rrggbb` or `#rrggbbaa`. Any other key is refused.

A theme holds colors only: no fonts, images or CSS, so a shared file cannot load or run
anything. A pair of colors that is hard to read (contrast under 4.5:1) gives a warning, not a
refusal. The theme is saved in `settings.json` and checked again when the application starts;
if it is invalid, the base theme applies and a notice says so.

## Colors

Each color is the CSS variable `--<name>`. `gloss-top` and `gloss-bottom` are translucent
layers painted over buttons, selections and accents, so these stay glossy in any color; the
contrast of the text is checked over both. The ring around the control in use (`field-focus`)
is checked at 3:1.

| Name | Group | Used for |
| --- | --- | --- |
| `bg-app` | background | Window |
| `bg-surface` | background | Panels and header |
| `bg-raised` | background | Dialogs and menus |
| `bg-input` | background | Input fields |
| `bg-hover` | background | Row under the pointer |
| `border` | background | Borders |
| `border-strong` | background | Input borders |
| `overlay` | background | Behind dialogs |
| `shadow` | background | Menu shadow |
| `text` | text | Main text |
| `text-muted` | text | Secondary text |
| `link` | text | Links |
| `text-on-accent` | text | Text on the accent |
| `text-on-accent-2` | text | Text on the second accent |
| `accent` | accent | Accent |
| `accent-hover` | accent | Accent under the pointer |
| `accent-pressed` | accent | Accent pressed |
| `accent-2` | accent | Second accent (toggled buttons) |
| `accent-2-hover` | accent | Second accent under the pointer |
| `accent-2-pressed` | accent | Second accent pressed |
| `speaking` | status | Speaking |
| `speaking-ring` | status | Speaking halo |
| `idle` | status | Not speaking |
| `warning` | status | Warning |
| `warning-bg` | status | Notice background |
| `warning-border` | status | Notice border |
| `danger` | status | Error and threshold |
| `info-bg` | status | Update banner background |
| `info-border` | status | Update banner border |
| `meter-bg` | status | Level meter |
| `meter-fill` | status | Level meter fill |
| `chat-bg` | chat | Chat background |
| `chat-text` | chat | Message text |
| `chat-muted` | chat | Times and markers |
| `chat-hover` | chat | Message under the pointer |
| `chat-mention-bg` | chat | Message that mentions you |
| `chat-link` | chat | Links in messages |
| `chat-code-bg` | chat | Code in messages |
| `chat-unread` | chat | Unread count |
| `frame` | glass | Window frame |
| `frame-shine` | glass | Reflections on the frame |
| `frame-edge` | glass | Edge of the frame |
| `text-glow` | glass | Glow behind the text on the frame |
| `button` | glass | Buttons |
| `gloss-top` | glass | Gloss, upper half |
| `gloss-bottom` | glass | Gloss, lower half |
| `selection` | glass | Selection, button under the pointer |
| `selection-border` | glass | Border of a selection |
| `picture-frame` | glass | Frame of pictures |
| `field-focus` | glass | Glow of the field in use |
| `close-button` | glass | Window close button |
