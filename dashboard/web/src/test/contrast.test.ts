import { describe, expect, it } from "vitest";
import css from "../styles/index.css?raw";

function tokens(selector: string): Record<string, string> {
  const block = new RegExp(`(^|\\n)${selector.replace(".", "\\.")} \\{([^}]*)\\}`).exec(css)?.[2];
  if (!block) throw new Error(`no ${selector} block`);
  return Object.fromEntries([...block.matchAll(/--([\w-]+):\s*(#[0-9a-f]{6});/gi)].map((m) => [m[1]!, m[2]!]));
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
}

// [foreground, background, minimum]: 4.5 for text, 3 for UI boundaries and focus rings.
const PAIRS: [string, string, number][] = [
  ...["bg", "surface", "muted"].flatMap((bg): [string, string, number][] => [
    ["fg", bg, 4.5],
    ["fg-muted", bg, 4.5],
    ["fg-subtle", bg, 4.5],
    ["primary", bg, 4.5],
  ]),
  ["primary-fg", "primary", 4.5],
  ...["ok", "warn", "fail", "info", "unknown"].flatMap((t): [string, string, number][] => [
    [t, "bg", 4.5],
    [t, `${t}-soft`, 4.5],
    ["fg", `${t}-soft`, 4.5],
  ]),
  ["fg", "primary-soft", 4.5],
  ["primary", "primary-soft", 4.5],
  ["border-strong", "bg", 3],
  ["ring", "bg", 3],
  ...["chart-1", "chart-2", "chart-3", "chart-4"].map((c): [string, string, number] => [c, "bg", 3]),
];

describe("colour tokens meet WCAG AA", () => {
  it("computes known ratios", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 1);
  });

  describe.each([":root", ".dark"])("%s", (selector) => {
    const t = tokens(selector);
    it.each(PAIRS)("%s on %s ≥ %s", (fg, bg, min) => {
      expect(t[fg], fg).toBeDefined();
      expect(t[bg], bg).toBeDefined();
      expect(contrast(t[fg]!, t[bg]!)).toBeGreaterThanOrEqual(min);
    });
  });
});
