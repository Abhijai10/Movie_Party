import type { PlayerEvent } from "./types";

/** One native observation may be in flight; retain the freshest reading and the
 * one still-authoritative command's terminal report. A superseded ticket is
 * settled by the coordinator, never by a late reading. Failed deliveries are
 * retried from a later heartbeat, not an unbounded promise chain. */
export function observationPump(
  deliver: (event: PlayerEvent) => Promise<void>,
  currentSerial: () => number | null,
) {
  let active = false,
    stopped = false;
  let sample: PlayerEvent | null = null,
    terminal: PlayerEvent | null = null;
  const next = () => {
    if (terminal && terminal.result?.serial !== currentSerial()) terminal = null;
    if (terminal && (!sample || terminal.seq <= sample.seq)) {
      const result = terminal;
      terminal = null;
      return result;
    }
    const result = sample;
    sample = null;
    return result;
  };
  const isStopped = () => stopped;
  async function drain() {
    if (active || stopped) return;
    active = true;
    try {
      while (!isStopped()) {
        const event = next();
        if (!event) break;
        try {
          await deliver(event);
        } catch {
          /* Still-current results recur on heartbeat or replay. */
        }
      }
    } finally {
      active = false;
    }
  }
  return {
    add(event: PlayerEvent) {
      if (stopped) return;
      if (event.result && event.result.serial === currentSerial()) {
        // Keep the first terminal observation with its own measured position;
        // a later heartbeat containing the same result must not rewrite it.
        if (!terminal || terminal.result?.serial !== event.result.serial) terminal = event;
        else sample = event;
      } else sample = event;
      void drain();
    },
    clear() {
      stopped = true;
      sample = null;
      terminal = null;
    },
    pending: () => Number(active) + Number(sample !== null) + Number(terminal !== null),
  };
}
