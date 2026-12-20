import { describe, expect, it } from "vitest";

// Every color of the interface is a theme variable (decision D16): no hex, rgb() or hsl()
// color outside src/theme/, so later interface work keeps the themes complete.

// Node's file functions, typed here because the project has no Node type definitions.
type Fs = {
  readFileSync(path: URL, encoding: "utf8"): string;
  readdirSync(path: URL, options: { recursive: true }): string[];
};
const fs = (
  globalThis as unknown as { process: { getBuiltinModule(name: string): unknown } }
).process.getBuiltinModule("node:fs") as Fs;

const SRC = new URL("../", import.meta.url);
const SOURCE = /\.(ts|tsx|css)$/;
const RAW_COLOR = /#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?)\s*\(/g;

function sources(): Map<string, string> {
  const files = new Map<string, string>();
  for (const path of fs.readdirSync(SRC, { recursive: true })) {
    const normalized = path.replaceAll("\\", "/");
    if (SOURCE.test(normalized) && !normalized.startsWith("theme/")) {
      files.set(`src/${normalized}`, fs.readFileSync(new URL(normalized, SRC), "utf8"));
    }
  }
  files.set("index.html", fs.readFileSync(new URL("../index.html", SRC), "utf8"));
  return files;
}

describe("no_raw_colors_outside_theme", () => {
  it("scans the interface sources", () => {
    const files = sources();
    expect(files.get("src/styles.css")).toContain("--");
    expect(files.has("src/App.tsx")).toBe(true);
    expect([...files.keys()].some((path) => path.includes("/theme/"))).toBe(false);
  });

  it("finds no raw color", () => {
    const found = [...sources()].flatMap(([path, text]) =>
      [...text.matchAll(RAW_COLOR)].map((m) => `${path}: ${m[0]}`),
    );
    expect(found).toEqual([]);
  });
});
