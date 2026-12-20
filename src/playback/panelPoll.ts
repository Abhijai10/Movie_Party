/** Only one read may be in flight; a dismissed panel never consumes its reply. */
export function startPanelPoll<T>(
  read: () => Promise<T>,
  accept: (value: T) => void,
  markFailure: () => void,
  clock: Pick<Window, "setInterval" | "clearInterval"> = window,
): () => void {
  let closed = false;
  let reading = false;
  const timer = clock.setInterval(() => {
    if (reading) return;
    reading = true;
    void read().then((value) => {
      if (!closed) accept(value);
    }).catch(() => {
      if (!closed) markFailure();
    }).finally(() => { reading = false; });
  }, 1_000);
  return () => {
    closed = true;
    clock.clearInterval(timer);
  };
}
