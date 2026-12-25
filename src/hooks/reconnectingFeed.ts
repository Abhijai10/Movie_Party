/** One bounded native subscription/read lifecycle. A generation which disposes
 * during registration cannot leave a listener alongside its replacement. */
export function createReconnectingFeed<T>() {
  let registration = Promise.resolve();
  return function start(
    read: () => Promise<T>,
    listen: (value: (value: T) => void, refresh: () => void) => Promise<() => void>,
    apply: (value: T) => void,
    health: (degraded: boolean) => void = () => {},
  ) {
    const state = { alive: true, connected: false, reconciled: false, requested: false };
    const alive = () => state.alive;
    let listeningAttempt = 0, readAttempt = 0, reading = false;
    let stop: (() => void) | undefined;
    let retryListener: ReturnType<typeof setTimeout> | undefined;
    let retryRead: ReturnType<typeof setTimeout> | undefined;
    const delay = (attempt: number) => Math.min(5000, 250 * 2 ** Math.min(attempt, 5));
    const status = () => { health(!state.connected || !state.reconciled); };
    const refresh = async () => {
      if (!alive()) return;
      clearTimeout(retryRead);
      if (reading) { state.requested = true; return; }
      reading = true;
      const afterSubscription = state.connected;
      let ok = false;
      try {
        const value = await read();
        if (alive()) {
          apply(value);
          state.reconciled = afterSubscription;
          ok = true;
          readAttempt = 0;
          status();
        }
      } catch {
        if (alive()) { state.reconciled = false; status(); }
      } finally {
        reading = false;
        if (!alive()) return;
        if (state.requested) {
          state.requested = false;
          void refresh();
        } else if (!ok || !state.connected) {
          retryRead = setTimeout(() => { void refresh(); }, ok ? 1000 : delay(readAttempt++));
        }
      }
    };
    const subscribe = () => {
      registration = registration.then(async () => {
        if (!alive()) return;
        try {
          const dispose = await listen(
            (value) => { if (alive()) apply(value); },
            () => { if (alive()) void refresh(); },
          );
          if (!alive()) { dispose(); return; }
          stop = dispose;
          state.connected = true;
          // A read predating successful subscription cannot reconcile the gap.
          state.reconciled = false;
          status();
          void refresh();
        } catch {
          if (alive()) {
            state.connected = false;
            status();
            retryListener = setTimeout(subscribe, delay(listeningAttempt++));
          }
        }
      });
    };
    status();
    // A rejected or slow listener must not prevent the first read and vice versa.
    void refresh();
    subscribe();
    return () => {
      state.alive = false;
      stop?.();
      clearTimeout(retryListener);
      clearTimeout(retryRead);
    };
  };
}
