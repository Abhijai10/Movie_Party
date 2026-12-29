import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { manualCompanionWindow, type ManualPanelResult } from "../../backend/appRuntime";
import { CinemaButton } from "./CinemaButton";
import { newChatMessageId } from "../../chat/roomChat";

type Retired = { lease: string; status: ManualPanelResult };
type Attempt = { lease: string; active: boolean };

export function ManualFloatingPanelControls({ generation, roomId, onFloatingChange }: {
  generation: number;
  roomId: string;
  onFloatingChange: (floating: boolean) => void;
}) {
  const attempt = useRef<Attempt | null>(null);
  const callback = useRef(onFloatingChange);
  callback.current = onFloatingChange;
  const [status, setStatus] = useState<ManualPanelResult>("docked");
  const [pending, setPending] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<unknown>("manual_companion_window_retired", ({ payload: raw }) => {
      const current = attempt.current;
      if (disposed || !current || typeof raw !== "object" || raw === null) return;
      const payload = raw as Partial<Retired>;
      if (current.lease !== payload.lease) return;
      if (payload.status !== "docked" && payload.status !== "restoreNeeded") return;
      setStatus(payload.status);
      setPending(false);
      if (payload.status === "docked") {
        current.active = false;
        attempt.current = null;
        callback.current(false);
        setNotice("Panel docked when the native room/window state changed.");
      } else {
        setNotice("Movie Party could not fully restore its window. Retry docking or use the normal window controls.");
      }
    }).then((off) => { if (disposed) off(); else unlisten = off; }).catch(() => {
      // Native ownership also retires without event listeners; local cleanup
      // is exact and the renderer never claims a missing acknowledgement.
    });
    return () => {
      disposed = true;
      unlisten?.();
      const current = attempt.current;
      if (current) {
        current.active = false;
        attempt.current = null;
        callback.current(false);
        void manualCompanionWindow({ kind: "dock", lease: current.lease }).catch(() => {});
      }
    };
  }, [generation, roomId]);

  const floatPanel = () => {
    if (attempt.current) return;
    const current: Attempt = { lease: newChatMessageId(), active: true };
    attempt.current = current;
    setPending(true);
    setNotice(null);
    void manualCompanionWindow({ kind: "float", lease: current.lease, generation, roomId }).then((next) => {
      // A late open cannot survive unmount/room replacement or a native
      // retirement; dock it by that exact old token, never the new room.
      if (!current.active || attempt.current !== current) {
        if (next === "floating" || next === "restoreNeeded")
          void manualCompanionWindow({ kind: "dock", lease: current.lease }).catch(() => {});
        return;
      }
      setStatus(next);
      if (next === "floating") callback.current(true);
      else if (next === "restoreNeeded") {
        setNotice("Window restore is incomplete. Retry docking first.");
      } else {
        attempt.current = null;
        callback.current(false);
        setNotice("Floating is unavailable in this window or screen mode. Keep the docked companion instead.");
      }
    }).catch(() => {
      if (!current.active || attempt.current !== current) return;
      setStatus("restoreNeeded");
      setNotice("Window status is unknown. Retry docking before floating again.");
    }).finally(() => {
      if (current.active && (attempt.current === current || attempt.current === null)) setPending(false);
    });
  };

  const dockPanel = () => {
    const current = attempt.current;
    if (!current) return;
    setPending(true);
    setNotice(null);
    void manualCompanionWindow({ kind: "dock", lease: current.lease }).then((next) => {
      if (!current.active || attempt.current !== current) return;
      setStatus(next === "docked" ? "docked" : "restoreNeeded");
      if (next === "docked") {
        attempt.current = null;
        callback.current(false);
      } else setNotice("Movie Party could not fully restore the window. Retry docking.");
    }).catch(() => {
      if (current.active && attempt.current === current) {
        setStatus("restoreNeeded");
        setNotice("Window status is unknown. Retry docking.");
      }
    }).finally(() => {
      if (current.active && (attempt.current === current || attempt.current === null)) setPending(false);
    });
  };

  const needsDock = status === "floating" || status === "restoreNeeded";
  return <div className="manual-panel-controls">
    <CinemaButton size="settings" variant="ghost" disabled={pending}
      aria-pressed={status === "floating"} onClick={needsDock ? dockPanel : floatPanel}>
      {pending ? "Changing window…" : status === "restoreNeeded" ? "Retry docking" : needsDock ? "Dock window" : "Float companion"}
    </CinemaButton>
    {status === "floating" && <p className="mp-text-secondary">Move Movie Party beside the browser controls. Dock it before full-screen viewing.</p>}
    {notice && <p role="status" className="mp-text-secondary">{notice}</p>}
  </div>;
}
