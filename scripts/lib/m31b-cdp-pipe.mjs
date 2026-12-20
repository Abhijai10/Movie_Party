// Chromium's inherited debugging pipe is NUL-delimited CDP JSON. It has no
// TCP listener, and this fixture gives the pipe only to its owned subprocess.
const maxFrameCharacters = 32 * 1024 * 1024;

export function connectVisualPipe(input, output, { timeoutMs = 15_000 } = {}) {
  let current = "";
  let stopped;
  let next = 0;
  const pending = new Map();
  const events = new Map();
  const eventKey = (method, sessionId) => (sessionId ?? "") + ":" + method;

  function stop(error) {
    if (stopped) return;
    stopped = error;
    for (const { timer, reject } of pending.values()) { clearTimeout(timer); reject(error); }
    pending.clear();
  }
  for (const stream of [input, output]) {
    stream.on("error", stop);
    stream.on("close", () => stop(new Error("Owned CDP pipe closed.")));
  }

  output.setEncoding("utf8").on("data", (chunk) => {
    if (stopped) return;
    current += chunk;
    try {
      let end;
      while ((end = current.indexOf("\0")) >= 0) {
        if (end > maxFrameCharacters) throw new Error("Owned CDP response exceeded its frame limit.");
        const msg = JSON.parse(current.slice(0, end));
        current = current.slice(end + 1);
        if (msg.method) { events.get(eventKey(msg.method, msg.sessionId))?.(msg.params); continue; }
        const entry = pending.get(msg.id);
        if (!entry) continue;
        clearTimeout(entry.timer);
        pending.delete(msg.id);
        if (msg.error) entry.reject(new Error(entry.method + ": " + msg.error.message));
        else entry.resolve(msg.result);
      }
      if (current.length > maxFrameCharacters) throw new Error("Owned CDP response exceeded its frame limit.");
    } catch (error) { stop(error); }
  });

  function send(method, params = {}, sessionId) {
    return new Promise((resolve, reject) => {
      if (stopped) { reject(stopped); return; }
      const id = ++next;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(method + " timed out"));
      }, timeoutMs);
      pending.set(id, { timer, method, resolve, reject });
      try {
        input.write(JSON.stringify({ id, method, params, sessionId }) + "\0");
      } catch (error) { stop(error); }
    });
  }

  return {
    send,
    session: (sessionId) => ({
      send: (method, params) => send(method, params, sessionId),
      on: (method, callback) => events.set(eventKey(method, sessionId), callback),
    }),
    close: () => stop(new Error("Visual fixture disposed its owned CDP pipe.")),
  };
}
