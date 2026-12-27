import test from "node:test";
import assert from "node:assert/strict";
import { analyze, checksum } from "./session-drift.mjs";
function prepare(slots = 21, transitions = [], mode = "local-media") {
  const p = Buffer.from(
    JSON.stringify({
      format: "movie-party-drift-plan-v1",
      mode,
      slots,
      intervalMs: 1000,
      transitions,
    }),
  );
  const log = {
    format: "movie-party-displayed-markers-v1",
    basis: "independent-displayed-markers-common-instant",
    planSha256: checksum(p),
    independentElapsedMs: (slots - 1) * 1000,
    observations: Array.from({ length: slots }, (_, i) => ({
      slot: i,
      atMs: i * 1000,
      hostPresentedMs: i * 1000 + 60,
      guestPresentedMs: i * 1000,
      uncertaintyMs: 0,
    })),
  };
  return { p, log, run: () => analyze(p, log) };
}
test("strict M90 vs separate M40A outcomes; nearest-rank p95 and max are independent", () => {
  const f = prepare();
  f.log.observations[0].hostPresentedMs = 700;
  let r = f.run();
  assert.equal(r.criteria.stableP95, "met-for-this-metric");
  assert.equal(r.criteria.m40aAggregateMaxInclusive700, "met-for-this-metric");
  f.log.observations[0].hostPresentedMs = 701;
  r = f.run();
  assert.equal(r.criteria.m40aAggregateMaxInclusive700, "failed");
  assert.equal(r.nonordinary.length, 1);
});
test("strict equality fails for both stable targets; M40A inclusive boundary still meets", () => {
  for (const [mode, limit] of [
    ["local-media", 100],
    ["provider-sync", 250],
  ]) {
    const f = prepare(10, [], mode);
    for (const r of f.log.observations) r.hostPresentedMs = r.guestPresentedMs + limit;
    assert.equal(f.run().criteria.stableP95, "failed");
    assert.equal(f.run().criteria.m40aAggregateP95Inclusive250, "met-for-this-metric");
  }
});
test("uncertainty that straddles threshold is unverified (not failure and not success)", () => {
  const f = prepare();
  for (const r of f.log.observations) {
    r.hostPresentedMs = r.guestPresentedMs + 98;
    r.uncertaintyMs = 3;
  }
  const x = f.run();
  assert.equal(x.criteria.stableP95, "unverified");
  assert.deepEqual(x.stable.wholeSetP95BoundsMs, { lower: 95, upper: 101 });
});
test("predeclared transition not silently removed from aggregate", () => {
  const f = prepare(10, [[3, 6]]);
  f.log.observations[3].hostPresentedMs += 1000;
  const x = f.run();
  assert.equal(x.stable.measured, 7);
  assert.equal(x.transition.measured, 3);
  assert.equal(x.criteria.stableP95, "met-for-this-metric");
  assert.equal(x.criteria.m40aAggregateMaxInclusive700, "failed");
});
test("missing, late, and unknown measurements kept by slot; no credit for sparse good points", () => {
  const f = prepare(10);
  f.log.observations.splice(2, 1);
  f.log.observations[3].atMs += 300;
  f.log.observations[5].uncertaintyMs = null;
  f.log.observations[7].guestPresentedMs = null;
  const x = f.run();
  assert.equal(x.aggregate.missing, 4);
  assert.equal(x.criteria.stableP95, "unverified");
  assert.equal(x.aggregate.wholeSetMaxBoundsMs.upper, null);
  assert.deepEqual(
    x.nonordinary.map((r) => r.quality),
    ["not-recorded", "outside-slot", "unobserved", "unobserved"],
  );
});
test("missing data does not hide already-conclusive maximum failure", () => {
  const f = prepare();
  f.log.observations.shift();
  f.log.observations[2].hostPresentedMs += 1000;
  const x = f.run();
  assert.equal(x.criteria.m40aAggregateMaxInclusive700, "failed");
});
test("actual wall elapsed is distinct from movie PTS and must cover the plan", () => {
  const f = prepare(2);
  f.log.observations[1].hostPresentedMs += 7_200_000;
  f.log.observations.pop();
  f.log.independentElapsedMs = 5;
  const x = f.run();
  assert.equal(x.durationComplete, false);
  assert.equal(x.criteria.stableP95, "unverified");
});
test("absent audio skew stays unknown and one peer is not evidence for the other", () => {
  const f = prepare(3);
  f.log.observations[1].hostAvSkewMs = -17;
  const x = f.run();
  assert.deepEqual(x.aggregate.audio.guest, { measured: 0, absMs: null });
  assert.deepEqual(x.aggregate.audio.host, { measured: 1, absMs: { p50: 17, p95: 17, max: 17 } });
});
test("wrong plan digest, selected target/decoder clocks, invalid elapsed or uncertainty rejected", () => {
  for (const change of [
    (f) => (f.log.planSha256 = "0".repeat(64)),
    (f) => (f.log.basis = "decoder"),
    (f) => (f.log.independentElapsedMs = -1),
    (f) => (f.log.observations[0].uncertaintyMs = -1),
    (f) => delete f.log.observations[1].uncertaintyMs,
  ]) {
    const f = prepare();
    change(f);
    assert.throws(f.run);
  }
});
test("overlap, arbitrary revision of phase after plan, no stable phase, out-of-order, duplicate rejected", () => {
  for (const trans of [
    [
      [1, 3],
      [2, 5],
    ],
    [[0, 3]],
    [[1, 4]],
  ])
    assert.throws(prepare(3, trans).run);
  const f = prepare(3);
  [f.log.observations[0], f.log.observations[1]] = [f.log.observations[1], f.log.observations[0]];
  assert.throws(f.run);
  const g = prepare(3);
  g.log.observations[1].slot = 0;
  assert.throws(g.run);
});
test("command distinguishes met measured criteria, incomplete evidence and invalid input", async () => {
  const { mkdtempSync, writeFileSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const path = await import("node:path");
  const { spawnSync } = await import("node:child_process");
  const { fileURLToPath } = await import("node:url");
  const dir = mkdtempSync(path.join(tmpdir(), "mp-drift-test-")),
    p = path.join(dir, "plan.json"),
    l = path.join(dir, "obs.json"),
    f = prepare(3);
  try {
    writeFileSync(p, f.p);
    const call = () => {
      writeFileSync(l, JSON.stringify(f.log));
      return spawnSync(
        process.execPath,
        [fileURLToPath(new URL("./session-drift.mjs", import.meta.url)), p, l],
        { encoding: "utf8" },
      );
    };
    let r = call();
    assert.equal(r.status, 0);
    assert.match(JSON.parse(r.stdout).scope, /no release/);
    f.log.observations.pop();
    r = call();
    assert.equal(r.status, 2);
    assert.equal(JSON.parse(r.stdout).criteria.stableP95, "unverified");
    f.log.planSha256 = "bad";
    r = call();
    assert.equal(r.status, 1);
    assert.match(r.stderr, /plan binding/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
