// Offline engineering evidence, not physical acceptance or release authorization.
import { createHash } from "node:crypto";
import { readFileSync, statSync } from "node:fs";
import { pathToFileURL } from "node:url";

const finite = (v) => typeof v === "number" && Number.isFinite(v) && Math.abs(v) <= 1e9;
const nonnegative = (v) => finite(v) && v >= 0;
const integer = (v) => nonnegative(v) && Number.isInteger(v);
const requireField = (condition, msg) => {
  if (!condition) throw new Error(msg);
};
const nearest = (values, p) => [...values].sort((a, b) => a - b)[Math.ceil(values.length * p) - 1];
export const checksum = (bytes) => createHash("sha256").update(bytes).digest("hex");

function validatePlan(p) {
  requireField(
    p?.format === "movie-party-drift-plan-v1" && ["local-media", "provider-sync"].includes(p.mode),
    "unknown measurement plan or mode",
  );
  requireField(
    integer(p.slots) &&
      p.slots >= 2 &&
      p.slots <= 40000 &&
      integer(p.intervalMs) &&
      p.intervalMs > 0 &&
      p.intervalMs <= 60000,
    "invalid observation schedule",
  );
  requireField(
    Array.isArray(p.transitions),
    "predeclared transition slots required (may be empty)",
  );
  const phase = Array(p.slots).fill("stable");
  let previousEnd = 0;
  for (const range of p.transitions) {
    requireField(
      Array.isArray(range) && range.length === 2 && range.every(integer),
      "invalid transition range",
    );
    const [start, end] = range;
    requireField(
      start >= previousEnd && end > start && end <= p.slots,
      "invalid or overlapping transition range",
    );
    phase.fill("transition", start, end);
    previousEnd = end;
  }
  requireField(phase.includes("stable"), "no stable sample planned");
  return phase;
}

function summary(rows) {
  const observed = rows.filter((r) => r.quality === "measured");
  const missing = rows.length - observed.length;
  const loc = (r) => Math.abs(r.hostPresentedMs - r.guestPresentedMs);
  const central = observed.map(loc);
  // For a missing observation even the sign of the error is unknown. Its
  // magnitude could be zero or arbitrarily large. Never turn it into a zero.
  const low = rows.map((r) =>
    r.quality === "measured" ? Math.max(0, loc(r) - r.uncertaintyMs) : 0,
  );
  const high = rows.map((r) => (r.quality === "measured" ? loc(r) + r.uncertaintyMs : Infinity));
  const range = (p) => {
    if (!rows.length) return null;
    const upper = nearest(high, p);
    return { lower: nearest(low, p), upper: Number.isFinite(upper) ? upper : null };
  };
  const raw = (values) =>
    values.length
      ? { p50: nearest(values, 0.5), p95: nearest(values, 0.95), max: Math.max(...values) }
      : null;
  const audio = (side) => {
    const key = side + "AvSkewMs";
    const values = observed.filter((r) => finite(r[key])).map((r) => Math.abs(r[key]));
    return { measured: values.length, absMs: raw(values) };
  };
  return {
    planned: rows.length,
    measured: observed.length,
    missing,
    measuredOnlyAbsDriftMs: raw(central),
    wholeSetP95BoundsMs: range(0.95),
    wholeSetMaxBoundsMs: range(1),
    audio: { host: audio("host"), guest: audio("guest") },
  };
}
function verdict(s, quantile, limit, inclusive, elapsedComplete) {
  const bounds = s[quantile];
  if (!bounds) return "unverified";
  const passes = (v) => (inclusive ? v <= limit : v < limit);
  if (!passes(bounds.lower)) return "failed";
  if (s.missing || !elapsedComplete || bounds.upper === null || !passes(bounds.upper))
    return "unverified";
  return "met-for-this-metric";
}
export function analyze(planBytes, log) {
  const plan = JSON.parse(planBytes.toString());
  const phase = validatePlan(plan);
  requireField(
    log?.format === "movie-party-displayed-markers-v1" && log.planSha256 === checksum(planBytes),
    "missing or mismatched plan binding",
  );
  requireField(
    log.basis === "independent-displayed-markers-common-instant",
    "player intent or decoder clock is not displayed evidence",
  );
  requireField(
    nonnegative(log.independentElapsedMs) &&
      Array.isArray(log.observations) &&
      log.observations.length <= plan.slots,
    "invalid observations or independent elapsed time",
  );
  const rows = phase.map((_, slot) => ({ slot, quality: "not-recorded" }));
  let previous = -1,
    prevTime = -1;
  for (const sample of log.observations) {
    const { slot, atMs } = sample;
    requireField(
      integer(slot) &&
        slot < plan.slots &&
        slot > previous &&
        nonnegative(atMs) &&
        atMs >= prevTime &&
        atMs <= log.independentElapsedMs,
      "duplicate, unordered, or out-of-session sample",
    );
    previous = slot;
    prevTime = atMs;
    const values = [sample.hostPresentedMs, sample.guestPresentedMs, sample.uncertaintyMs];
    requireField(
      values.every((v) => v === null || nonnegative(v)),
      "invalid picture time or uncertainty (use null when unknown)",
    );
    for (const side of ["hostAvSkewMs", "guestAvSkewMs"])
      requireField(sample[side] == null || finite(sample[side]), "invalid audio sample");
    const outside = Math.abs(atMs - slot * plan.intervalMs) > plan.intervalMs / 4;
    rows[slot] = {
      ...sample,
      quality: outside ? "outside-slot" : values.includes(null) ? "unobserved" : "measured",
    };
  }
  const durationComplete = log.independentElapsedMs >= (plan.slots - 1) * plan.intervalMs;
  const aggregate = summary(rows),
    stable = summary(rows.filter((r) => phase[r.slot] === "stable")),
    transition = summary(rows.filter((r) => phase[r.slot] === "transition"));
  const strict = plan.mode === "local-media" ? 100 : 250;
  const stableP95 = verdict(stable, "wholeSetP95BoundsMs", strict, false, durationComplete);
  const overallP95 = verdict(aggregate, "wholeSetP95BoundsMs", 250, true, durationComplete);
  const overallMax = verdict(aggregate, "wholeSetMaxBoundsMs", 700, true, durationComplete);
  const nonordinary = rows
    .filter(
      (r) =>
        r.quality !== "measured" ||
        Math.abs(r.hostPresentedMs - r.guestPresentedMs) + r.uncertaintyMs >=
          (phase[r.slot] === "stable" ? strict : 250),
    )
    .map((r) => ({
      slot: r.slot,
      phase: phase[r.slot],
      quality: r.quality,
      observedAbsDriftMs:
        r.quality === "measured" ? Math.abs(r.hostPresentedMs - r.guestPresentedMs) : null,
      uncertaintyMs: r.quality === "measured" ? r.uncertaintyMs : null,
    }));
  return {
    mode: plan.mode,
    scope: "drift evidence only; no release, physical or sustained-session acceptance",
    planSha256: log.planSha256,
    intervalMs: plan.intervalMs,
    plannedDurationMs: (plan.slots - 1) * plan.intervalMs,
    independentElapsedMs: log.independentElapsedMs,
    durationComplete,
    stable,
    transition,
    aggregate,
    criteria: {
      strictStableP95Ms: strict,
      stableP95,
      m40aAggregateP95Inclusive250: overallP95,
      m40aAggregateMaxInclusive700: overallMax,
    },
    nonordinary,
  };
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    requireField(
      process.argv.length === 4,
      "usage: node session-drift.mjs plan.json observations.json",
    );
    const read = (p) => {
      requireField(
        statSync(p).isFile() && statSync(p).size <= 16 * 1024 * 1024,
        "invalid or oversized local input",
      );
      return readFileSync(p);
    };
    const out = analyze(read(process.argv[2]), JSON.parse(read(process.argv[3])));
    console.log(JSON.stringify(out, null, 2));
    if (Object.values(out.criteria).some((v) => v === "unverified" || v === "failed"))
      process.exitCode = 2;
  } catch (e) {
    console.error(String(e.message));
    process.exitCode = 1;
  }
}
