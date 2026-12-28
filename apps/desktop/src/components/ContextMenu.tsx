import { useLayoutEffect, useRef, type ReactNode } from "react";
import { placeMenu } from "../ui";
import { useEscape } from "./Dialog";
import { Icon, type IconName } from "./Icon";

type Props = { x: number; y: number; label: string; /** Instead of the label, at the top. */ heading?: ReactNode; onClose: () => void; children: ReactNode };

/** A menu at the pointer, kept inside the window. A click elsewhere or Escape closes it. */
export function ContextMenu({ x, y, label, heading, onClose, children }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  useEscape(onClose);
  // After every render: the content may have grown (a volume or a code was loaded).
  useLayoutEffect(() => {
    const menu = ref.current;
    if (menu) {
      const view = { width: window.innerWidth, height: window.innerHeight };
      const { left, top } = placeMenu({ x, y }, menu.getBoundingClientRect(), view);
      menu.style.left = `${left}px`;
      menu.style.top = `${top}px`;
    }
  });
  return (
    <div
      className="menu-backdrop"
      onClick={onClose}
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }}
    >
      <div className="menu" ref={ref} role="group" aria-label={label} onClick={(e) => e.stopPropagation()}>
        {heading ?? <strong>{label}</strong>}
        {children}
      </div>
    </div>
  );
}

/** One action of a menu. */
export function MenuItem(props: { icon?: IconName; danger?: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button className={props.danger ? "menu-item danger" : "menu-item"} onClick={props.onClick}>
      {props.icon ? <Icon name={props.icon} /> : <span className="menu-no-icon" />}
      {props.children}
    </button>
  );
}
