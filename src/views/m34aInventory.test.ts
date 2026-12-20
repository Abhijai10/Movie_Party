import { spawnSync } from "node:child_process";
import { describe, expect, it } from "vitest";

describe("M34A production inventory", () => {
  it("keeps the source index current and resolves every statically named bare desktop IPC", () => {
    const result = spawnSync(process.execPath, ["scripts/audit-production-controls.mjs", "--check"], { encoding: "utf8" });
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toContain("registered commands, 0 missing bare IPC.");
    expect(result.stdout).toContain("EXTENSION_MESSAGE");
    expect(result.stdout).toContain("PHONE_HTTP");
    expect(result.stdout).toContain("OS_CALLBACK");
  });
});
