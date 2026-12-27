import type { ReactElement } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TitleBar } from "./components/TitleBar";

const target = vi.hoisted(() => ({
  minimize: vi.fn(),
  toggleMaximize: vi.fn(),
  close: vi.fn(),
}));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => target }));

type Props = { children?: unknown; onClick?: () => void; "aria-label"?: string };

/** The buttons of a rendered tree, by accessible name. */
function buttons(node: unknown, found = new Map<string, () => void>()) {
  if (Array.isArray(node)) {
    node.forEach((child) => buttons(child, found));
  } else if (node && typeof node === "object" && "props" in node) {
    const { props, type } = node as ReactElement<Props>;
    if (type === "button") {
      found.set(props["aria-label"] ?? "", props.onClick ?? (() => {}));
    }
    buttons(props.children, found);
  }
  return found;
}

describe("title bar", () => {
  beforeEach(() => vi.clearAllMocks());

  it.each([
    ["Minimize", "minimize"],
    ["Maximize or restore", "toggleMaximize"],
    ["Close", "close"],
  ] as const)("%s calls the window", (name, action) => {
    const found = buttons(TitleBar());
    expect(found.size).toBe(3);
    found.get(name)?.();
    for (const [key, call] of Object.entries(target)) {
      expect(call, key).toHaveBeenCalledTimes(key === action ? 1 : 0);
    }
  });
});
