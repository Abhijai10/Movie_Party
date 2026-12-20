import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const styles = readFileSync(new URL("../styles.css", import.meta.url), "utf8");
const dark = styles.match(/:root\s*\{\s*--mp-font-body:[^}]+\}/)?.[0] ?? "";
const light = styles.match(/:root\[data-theme="light"\]\s*\{[^}]+\}/)?.[0] ?? "";
const hex = (styles: string, role: string): string => {
  const result = styles.match(new RegExp("--mp-" + role + ": (#[\\da-f]{6});"))?.[1];
  if (!result) throw new Error("Missing numerical color token: " + role);
  return result;
};
const luminance = (color: string) => {
  const parts = color.slice(1).match(/../g) ?? [];
  return parts.map(part => Number.parseInt(part, 16) / 255)
    .map(channel => channel <= .04045 ? channel / 12.92 : ((channel + .055) / 1.055) ** 2.4)
    .reduce((sum, channel, index) => sum + channel * ([.2126, .7152, .0722][index] ?? 0), 0);
};
const contrast = (fg: string, bg: string) => {
  const values = [luminance(fg), luminance(bg)];
  return (Math.max(...values) + .05) / (Math.min(...values) + .05);
};
describe.each([["Dark", dark], ["Light", light]])("%s representative contrast", (_name, theme) => {
  it.each([
    ["text", "bg", 4.5], ["text-2", "surface", 4.5], ["text-3", "wash", 4.5],
    ["accent", "accent-wash", 4.5], ["on-accent", "primary", 4.5],
    ["on-accent", "primary-hover", 4.5], ["danger", "danger-wash", 4.5],
    ["warning", "warning-wash", 4.5], ["success", "success-wash", 4.5],
    ["info", "info-wash", 4.5], ["focus", "surface", 3],
  ])("%s against %s is at least %d:1", (fg, bg, minimum) => {
    expect(contrast(hex(theme, fg), hex(theme, bg))).toBeGreaterThanOrEqual(minimum);
  });
});
