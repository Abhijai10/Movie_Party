import { expect, it } from "vitest";
import { observationPump } from "./observationPump";
import type { PlayerEvent } from "./types";
const e = (seq: number, tid?: number) =>
  ({
    seq,
    player: {},
    result:
      tid === undefined ? null : { serial: tid, command_id: "test-command", outcome: "APPLIED" },
  }) as PlayerEvent;
it("M36C bounds 1000 observations during delayed IPC, preserves the exact terminal and releases queued work", async () => {
  let resolve = () => {};
  const first = new Promise<void>((r) => {
    resolve = r;
  });
  const got: PlayerEvent[] = [];
  const pump = observationPump(
    async (x) => {
      got.push(x);
      if (x.seq === 1) await first;
    },
    () => 2,
  );
  pump.add(e(1));
  for (let i = 2; i <= 1000; i++) {
    pump.add(e(i, i === 88 ? 2 : undefined));
    expect(pump.pending()).toBeLessThanOrEqual(3);
  }
  resolve();
  await new Promise((r) => setTimeout(r, 0));
  expect(got.map((x) => x.seq)).toEqual([1, 88, 1000]);
  expect(got[1]?.result?.command_id).toBe("test-command");
  pump.clear();
  pump.add(e(1001));
  expect(got).toHaveLength(3);
});
