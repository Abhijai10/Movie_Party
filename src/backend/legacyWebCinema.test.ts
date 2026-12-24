import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync("src-tauri/src/lib.rs", "utf8");

function handler(name: string): string {
  const start = source.indexOf("fn " + name + "(");
  expect(start).toBeGreaterThan(0);
  const end = source.indexOf("#[tauri::command]", start + 3);
  return source.slice(start, end < 0 ? undefined : end);
}

describe("legacy generic web IPC product boundary", () => {
  it("keeps the old invocation as a stable unsupported receipt without a browser or runtime mutation", () => {
    for (const name of [
      "launch_generic_link",
      "approve_generic_source",
      "open_generic_source_locally",
    ]) {
      const body = handler(name);
      expect(body).toContain("MP-WEB-007");
      expect(body).not.toMatch(/ChromeOperations|ManagedChrome|WebviewWindow|runtime\.|launch_managed_chrome|find_chrome|prepare_managed_profile/);
    }
  });
  it("retains the current guarded direct and explicit manual routes", () => {
    expect(handler("supply_direct_video")).toContain("runtime.supply_direct_video(url)");
    expect(handler("open_manual_website")).toMatch(/window\.label\(\)[\s\S]*?\.open_manual_website\(/);
    expect(handler("create_owned_party")).toContain("runtime.create_owned_youtube");
  });
});
