import type { MeshSignal } from "./peerMesh";

type Header = {
  room: string;
  source: string;
  recipient?: string;
  phase: "hello" | "probe" | "echo" | "data";
  nonce?: string;
};
type Wire = Record<string, unknown> & { __pair?: Header };
const token = (v: unknown): v is string => typeof v === "string" && v.length > 0 && v.length <= 160;

/** This ownership handshake is carried by the existing authenticated room transport.
 * A HELLO only prompts an echo challenge; it can never rebind a live connection.
 * A new epoch has to answer a fresh challenge addressed to this physical pair. */
export function pairBinding(
  room: string,
  local: string,
  nonce: () => string,
  send: (signal: MeshSignal) => void,
  onBound: () => void,
  apply: (signal: MeshSignal) => void,
) {
  let remote = "",
    closed = false;
  const pending = new Map<string, string>(),
    waiting = new Map<string, MeshSignal[]>(),
    retired = new Set<string>();
  const control = (phase: Header["phase"], recipient?: string, challenge?: string) => {
    send({
      signalType: "RENEGOTIATE",
      data: JSON.stringify({ __pair: { room, source: local, recipient, phase, nonce: challenge } }),
    });
  };
  const challenge = (source: string) => {
    if (source === remote || pending.has(source)) return;
    if (pending.size >= 8) {
      const oldest = pending.keys().next().value;
      if (oldest) {
        pending.delete(oldest);
        waiting.delete(oldest);
      }
    }
    const n = nonce();
    pending.set(source, n);
    control("probe", source, n);
  };
  return {
    start() {
      if (!closed) control("hello");
    },
    resync() {
      if (closed) return;
      // A retained-history gap may have swallowed the only discovery packet.
      // Re-probe existing challenges rather than accumulating more leases.
      control("hello");
      for (const [dst, n] of pending) control("probe", dst, n);
    },
    send(signal: MeshSignal) {
      if (closed || !remote) return;
      const payload = JSON.parse(signal.data) as Wire;
      send({
        ...signal,
        data: JSON.stringify({
          ...payload,
          __pair: { room, source: local, recipient: remote, phase: "data" },
        }),
      });
    },
    receive(signal: MeshSignal) {
      if (closed) return;
      let parsed: unknown;
      try {
        parsed = JSON.parse(signal.data);
      } catch {
        return;
      }
      if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return;
      const value = parsed as Wire;
      const h = value.__pair;
      if (!h || h.room !== room || !token(h.source) || h.source === local || retired.has(h.source))
        return;
      if (h.phase === "hello" && signal.signalType === "RENEGOTIATE" && h.recipient === undefined) {
        challenge(h.source);
        return;
      }
      if (h.recipient !== local) return;
      if (h.phase === "data") {
        delete value.__pair;
        const bare = { ...signal, data: JSON.stringify(value) };
        if (remote === h.source) apply(bare);
        else if (pending.has(h.source)) {
          const queue = waiting.get(h.source) ?? [];
          if (queue.length < 32) queue.push(bare);
          waiting.set(h.source, queue);
        }
        return;
      }
      if (signal.signalType !== "RENEGOTIATE" || !token(h.nonce)) return;
      if (h.phase === "probe") {
        control("echo", h.source, h.nonce);
        challenge(h.source);
        return;
      }
      if (h.phase !== "echo" || pending.get(h.source) !== h.nonce) return;
      if (remote) {
        retired.add(remote);
        if (retired.size > 32) {
          const old = retired.values().next().value;
          if (old) retired.delete(old);
        }
      }
      remote = h.source;
      const delayed = waiting.get(remote) ?? [];
      pending.clear();
      waiting.clear();
      onBound();
      delayed.forEach(apply);
    },
    close() {
      closed = true;
      pending.clear();
      waiting.clear();
      retired.clear();
      remote = "";
    },
  };
}
