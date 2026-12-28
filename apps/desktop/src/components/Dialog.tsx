import { useEffect, useEffectEvent, type ReactNode } from "react";
import { createLayers } from "../ui";
import { Icon } from "./Icon";

const layers = createLayers();

/** Escape closes the dialog or menu that opened last. */
export function useEscape(onClose: () => void) {
  const close = useEffectEvent(onClose);
  useEffect(() => layers.open(() => close()), []);
}

/** Listens for Escape once, for every dialog and menu. */
export function listenForEscape() {
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented && layers.escape()) {
      e.preventDefault();
    }
  };
  window.addEventListener("keydown", onKey);
  return () => window.removeEventListener("keydown", onKey);
}

type Props = {
  title: string;
  /** Name read by screen readers, when the title is not enough. */
  label?: string;
  className?: string;
  /** A click beside the dialog keeps it open: closing it would lose something. */
  keepOnOutsideClick?: boolean;
  /** Escape has another meaning right now. */
  ignoreEscape?: boolean;
  onClose: () => void;
  /** The buttons, in a bar that stays visible. */
  footer?: ReactNode;
  children: ReactNode;
};

/** A dialog whose title and close button stay visible while its content scrolls. */
export function Dialog(props: Props) {
  const { title, label, className, keepOnOutsideClick, ignoreEscape, onClose, footer, children } = props;
  useEscape(() => !ignoreEscape && onClose());
  return (
    <div
      className="overlay"
      role="dialog"
      aria-modal
      aria-label={label ?? title}
      // On press, not on click: selecting text and releasing outside must not close it.
      onMouseDown={(e) => {
        if (!keepOnOutsideClick && e.button === 0 && e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <div className={className ? `dialog ${className}` : "dialog"}>
        <div className="dialog-header">
          <h2>{title}</h2>
          <button
            className="dialog-close window-button close"
            aria-label="Close"
            title="Close (Esc)"
            onClick={onClose}
          >
            <Icon name="close" size={12} />
          </button>
        </div>
        <div className="dialog-body">{children}</div>
        {footer && <div className="dialog-footer">{footer}</div>}
      </div>
    </div>
  );
}
