#!/usr/bin/env node
// Local/hosted source and staged-runtime gates. No publication, provider
// access, user profiles or OS credentials. Native physical acceptance is separate.
import { spawnSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const upgrade = {
  name: "storage::sqlite::upgrade_rehearsal::m41i_owned_upgrade_crash_matrix",
  ignored: true,
};
const macPool = {
  name: "media::direct::persistent_range_contract::w2_current_source_pool_has_no_process_per_range_and_isolates_independent_owner",
  ignored: true,
};
const macLegacy = {
  name: "media::direct::range_transport::tests::shared_legacy_backend_preserves_owned_wire_and_cancellation_before_spawn",
  ignored: true,
};
const windowsLegacy = {
  name: "media::direct::windows_w2::w2_windows_owned_direct_link_transport_and_hls_refusal",
  ignored: false,
};

export function nativeGatePlan(platform, mode) {
  if (mode !== "source" && mode !== "staged") throw new Error("Unknown gate mode");
  if (platform === "darwin") return [upgrade, macPool, macLegacy];
  // Windows' existing decoder/CLI comparison needs the staged runtime.
  // Never claim that it proves the missing native persistent Windows client.
  if (platform === "win32") return mode === "staged" ? [upgrade, windowsLegacy] : [upgrade];
  throw new Error("Native gate requires the actual macOS or Windows platform");
}

const command = (gate) => [
  "test", "--locked", "--color", "never", "-p", "movie-party", "--lib", gate.name,
  "--", "--exact", ...(gate.ignored ? ["--ignored"] : []),
];
const lines = (output) => String(output ?? "").split(/\r?\n/).map((line) => line.trim());

function successful(result, phase, name) {
  if (result?.status !== 0 || result.error || result.signal)
    throw new Error(name + ": " + phase + " exited unsuccessfully");
  return lines(result.stdout);
}

export function runExplicitNativeGates({ platform, mode, invoke }) {
  const completed = [];
  for (const gate of nativeGatePlan(platform, mode)) {
    const base = command(gate);
    const listed = successful(invoke([...base, "--list"]), "list", gate.name);
    const tests = listed.filter((line) => /: test$|: benchmark$/.test(line));
    if (tests.length !== 1 || tests[0] !== gate.name + ": test")
      throw new Error(gate.name + ": expected exactly one named test");
    const executed = successful(
      invoke([...base, "--test-threads=1", "--nocapture"]), "execution", gate.name,
    );
    const summaries = executed.filter((line) => line.startsWith("test result:"));
    if (
      summaries.length !== 1 ||
      !/^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; \d+ filtered out; finished in [\d.]+s$/.test(summaries[0])
    ) {
      throw new Error(gate.name + ": no exact executed-test pass (zero/ignored results do not count)");
    }
    completed.push(gate.name);
  }
  return completed;
}

function invokeCargo(args) {
  console.log("Running cargo " + args.join(" "));
  const result = spawnSync("cargo", args, {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, CARGO_TERM_COLOR: "never" },
    timeout: 12 * 60 * 1000,
    maxBuffer: 16 * 1024 * 1024,
  });
  process.stdout.write(result.stdout ?? "");
  process.stderr.write(result.stderr ?? "");
  return result;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    if (process.argv.length !== 3) throw new Error("usage: run-explicit-native-gates.mjs <source|staged>");
    const mode = process.argv[2];
    const completed = runExplicitNativeGates({ platform: process.platform, mode, invoke: invokeCargo });
    console.log(JSON.stringify({ mode, platform: process.platform, passed: completed.length, completed }));
    if (process.platform === "win32") {
      if (mode === "source") console.log("STAGED ONLY: Windows legacy native decoder test requires the staged libmpv runtime.");
      console.log("OPEN: Windows persistent native transport and physical qualification are not certified by this gate.");
    }
  } catch (error) {
    console.error("HOLD:", error.message);
    process.exitCode = 1;
  }
}
