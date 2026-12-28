import { describe, expect, it } from "vitest";
import { nativeGatePlan, runExplicitNativeGates } from "./run-explicit-native-gates.mjs";

const good = (args) => ({
  status: 0,
  stdout: args.includes("--list")
    ? args[args.indexOf("--lib") + 1] + ": test\n\n1 test, 0 benchmarks\n"
    : "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1723 filtered out; finished in 0.03s\n",
});
describe("explicit fail-closed native test gates", () => {
  it("runs the declared Mac ignored gates independently, never merely by filtering the suite", () => {
    const calls = [];
    const completed = runExplicitNativeGates({
      platform: "darwin", mode: "staged", invoke: (args) => { calls.push(args); return good(args); },
    });
    expect(completed).toHaveLength(3);
    expect(completed[0]).toContain("m41i_owned_upgrade_crash_matrix");
    expect(completed[1]).toContain("w2_current_source_pool");
    expect(completed[2]).toContain("shared_legacy_backend");
    expect(calls).toHaveLength(6);
    for (let i = 0; i < calls.length; i += 2) {
      const [list, run] = calls.slice(i, i + 2);
      expect(list).toContain("--locked");
      expect(list).toContain("--ignored");
      expect(list).toContain("--exact");
      expect(list.at(-1)).toBe("--list");
      expect(run).toContain("--ignored");
      expect(run).toContain("--exact");
      expect(run).toContain("--test-threads=1");
      expect(run).not.toContain("--list");
      expect(run[run.indexOf("--lib") + 1]).toBe(list[list.indexOf("--lib") + 1]);
    }
  });
  it("does not run the staged decoder in runtime-independent Windows CI or claim persistent Windows acceptance", () => {
    expect(nativeGatePlan("win32", "source")).toHaveLength(1);
    const calls = [];
    const completed = runExplicitNativeGates({
      platform: "win32", mode: "staged", invoke: (args) => { calls.push(args); return good(args); },
    });
    expect(completed).toHaveLength(2);
    expect(completed[1]).toContain("w2_windows_owned_direct_link_transport_and_hls_refusal");
    expect(completed.some((name) => name.includes("w2_current_source_pool"))).toBe(false);
    expect(calls[2]).not.toContain("--ignored");
    expect(calls[3]).not.toContain("--ignored");
    expect(calls[3]).toContain("--exact");
  });
  it.each([
    ["missing exact name", {status: 0, stdout: "0 tests, 0 benchmarks"}],
    ["different name", {status: 0, stdout: "other::test: test"}],
    ["duplicate name", {status: 0, stdout: [nativeGatePlan("darwin", "source")[0].name + ": test", "other::test: test"].join("\n")}],
    ["list process failure", {status: 1, stdout: ""}],
  ])("rejects %s at list time before running anything", (_caption, result) => {
    let calls = 0;
    expect(() => runExplicitNativeGates({
      platform: "darwin", mode: "source", invoke: () => { calls++; return result; },
    })).toThrow();
    expect(calls).toBe(1);
  });
  it.each([
    ["zero matches", {status: 0, stdout: "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1724 filtered out; finished in 0.00s"}],
    ["ignored test", {status: 0, stdout: "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 1723 filtered out; finished in 0.00s"}],
    ["missing summary", {status: 0, stdout: "running test"}],
    ["duplicate summaries", {status: 0, stdout: good([]).stdout.repeat(2)}],
    ["failure exit despite pass text", {status: 101, stdout: good([]).stdout}],
    ["timeout/refusal", {status: null, signal: "SIGTERM", stdout: ""}],
  ])("rejects %s at execution, not a positive count", (_caption, result) => {
    let calls = 0;
    expect(() => runExplicitNativeGates({
      platform: "darwin", mode: "source", invoke: (args) => { calls++; return args.includes("--list") ? good(args) : result; },
    })).toThrow();
    expect(calls).toBe(2);
  });
  it("rejects unsupported platform or unknown mode before invoking cargo", () => {
    expect(() => nativeGatePlan("linux", "source")).toThrow();
    expect(() => nativeGatePlan("darwin", "bogus")).toThrow();
  });
});
