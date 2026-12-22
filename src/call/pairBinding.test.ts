import { expect, it } from "vitest";
import { pairBinding } from "./pairBinding";
import type { MeshSignal } from "./peerMesh";

it("M36C requires exact room, sender, physical recipient and fresh challenge on reconnect; retired packets cannot mutate the new pair", () => {
  let uid = 0;
  const bus: { side: "a" | "b"; s: MeshSignal }[] = [],
    gotA: MeshSignal[] = [],
    gotB: MeshSignal[] = [];
  function make(side: "a" | "b", id: string) {
    return pairBinding(
      "room-A",
      id,
      () => String(++uid),
      (s) => bus.push({ side, s }),
      () => {},
      (s) => (side === "a" ? gotA : gotB).push(s),
    );
  }
  const a = make("a", "a1");
  let b = make("b", "b1");
  const flush = () => {
    let n = 0;
    while (bus.length) {
      const q = bus.shift();
      if (!q) throw Error("Missing control");
      if (++n > 100) throw Error("unexpected handshake loop");
      (q.side === "a" ? b : a).receive(q.s);
    }
  };
  a.start();
  b.start();
  flush();
  const data = (k: MeshSignal["signalType"]) => ({
    signalType: k,
    data: JSON.stringify({ kind: k }),
  });
  for (const k of ["OFFER", "ANSWER", "ICE", "RENEGOTIATE"] as const) {
    a.send(data(k));
    b.send(data(k));
  }
  const obsolete = bus.map((x) => ({ ...x }));
  flush();
  expect(gotB).toHaveLength(4);
  expect(gotA).toHaveLength(4);
  b.close();
  b = make("b", "b2");
  b.start();
  flush();
  for (const q of obsolete) (q.side === "a" ? b : a).receive(q.s);
  expect(gotA).toHaveLength(4);
  expect(gotB).toHaveLength(4);
  b.send(data("OFFER"));
  const fresh = bus[0]?.s;
  if (!fresh) throw Error("Missing offer");
  const wrong = JSON.parse(fresh.data) as { __pair: { room: string } };
  wrong.__pair.room = "other-room";
  a.receive({ ...fresh, data: JSON.stringify(wrong) });
  expect(gotA).toHaveLength(4);
  flush();
  expect(gotA).toHaveLength(5);
  a.receive(data("ICE"));
  expect(gotA).toHaveLength(5);
});
