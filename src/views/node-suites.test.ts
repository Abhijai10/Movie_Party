// node:test and Vitest use distinct registries. Keep the public test command
// complete: run every listed native Node suite with its actual test runner.
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { expect, it } from "vitest";
import files from "../../scripts/verification/node-suites.json";
const run = promisify(execFile);
it.each(files)(
  "runs native Node assertions: %s",
  async (file) => {
    const { stdout } = await run(process.execPath, ["--test", "--test-reporter=tap", file], {
      timeout: 15000,
      maxBuffer: 1024 * 1024,
    });
    expect(stdout).toMatch(/^# pass [1-9]\d*$/m);
    expect(stdout).toMatch(/^# fail 0$/m);
    expect(stdout).toMatch(/^# skipped 0$/m);
  },
  20000,
);
