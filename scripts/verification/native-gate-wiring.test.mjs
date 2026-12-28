import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const workflow = (name) => readFileSync(new URL("../../.github/workflows/" + name, import.meta.url), "utf8")
  .split(/\r?\n/).filter((line) => !line.trimStart().startsWith("#")).join("\n");

it("requires explicit native gates before both immutable staged packages", () => {
  const rc = workflow("rc-build.yml");
  const windows = rc.slice(rc.indexOf("\n  windows:"), rc.indexOf("\n  macos:"));
  const macos = rc.slice(rc.indexOf("\n  macos:"));
  for (const [job, build] of [[windows, "Exact x64 NSIS build"], [macos, "Exact ARM64 portable app"]]) {
    const gate = job.indexOf("node scripts/verification/run-explicit-native-gates.mjs staged");
    expect(gate).toBeGreaterThan(-1);
    expect(gate).toBeLessThan(job.indexOf(build));
  }
});

it("requires the runtime-independent explicit native gates in the manual CI matrix", () => {
  const ci = workflow("ci.yml");
  expect(ci).toMatch(/^[ \t]*run: node \.\.\/scripts\/verification\/run-explicit-native-gates\.mjs source$/m);
});
