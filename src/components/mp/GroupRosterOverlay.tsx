import { Users, X } from "lucide-react";
import { useState } from "react";
import type { ParticipantSnapshot, PartyCapacity } from "../../backend/appRuntime";
import { ParticipantRoster } from "./ParticipantRoster";

type GroupRosterPanelProps = {
  participants: readonly ParticipantSnapshot[];
  isHost: boolean;
  buffering: readonly string[];
  /** The same members by device id; absent on an older snapshot. */
  bufferingIds?: readonly string[];
  capacity?: PartyCapacity | null;
  onRemove?: (deviceId: string) => void;
  removingDeviceId?: string | null;
  error?: string | null;
  onClose: () => void;
};

type GroupRosterOverlayProps = Omit<GroupRosterPanelProps, "onClose">;

function capacityLabel(capacity?: PartyCapacity | null): string | null {
  if (!capacity) {
    return null;
  }
  if (capacity.source === "measured") {
    return "Uplink measured from this party";
  }
  if (capacity.source === "hostConfigured") {
    return "Uplink set by the host";
  }
  return "Safe default until measured";
}

/** The expanded roster: who is in the room, in what state, and who may be
 *  removed. Exported so the panel can be rendered as state changes without
 *  opening the overlay by hand. */
export function GroupRosterPanel({
  participants,
  isHost,
  buffering,
  bufferingIds,
  capacity,
  onRemove,
  removingDeviceId = null,
  error = null,
  onClose,
}: GroupRosterPanelProps) {
  const guests = participants.filter((participant) => participant.role === "GUEST");

  return (
    <section
      id="group-roster-panel"
      className="pointer-events-auto w-[min(92vw,360px)] rounded-2xl border border-white/12 bg-[#0B0817]/95 p-4 shadow-[0_24px_80px_-24px_rgba(0,0,0,0.9)] backdrop-blur-xl"
      aria-label="Everyone watching"
      data-testid="group-roster-panel"
    >
      <header className="mb-3 flex items-center justify-between">
        <div>
          <p className="text-[10px] uppercase tracking-[0.28em] text-white/45">In the room</p>
          <p className="mt-1 text-sm text-white">
            {participants.length} {participants.length === 1 ? "seat" : "seats"}
            {guests.length > 0
              ? ` · ${String(guests.length)} guest${guests.length === 1 ? "" : "s"}`
              : ""}
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="flex h-11 w-11 items-center justify-center rounded-full text-white/50 transition hover:text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#C4A7FF]"
          aria-label="Close party roster"
        >
          <X className="h-4 w-4" strokeWidth={1.8} aria-hidden="true" />
        </button>
      </header>

      <ParticipantRoster
        participants={participants}
        isHost={isHost}
        buffering={buffering}
        bufferingIds={bufferingIds}
        sharedControls={false}
        onRemove={onRemove}
        removingDeviceId={removingDeviceId}
        testId="cinema-roster"
      />

      {buffering.length > 0 ? (
        <p
          className="mt-3 rounded-xl border border-amber-300/20 bg-amber-300/5 px-3 py-2 text-[11px] leading-relaxed text-amber-100/90"
          data-testid="cinema-buffering-note"
        >
          Holding the film for {buffering.join(", ")}.
        </p>
      ) : null}

      {error ? (
        <p role="alert" className="mt-2 text-xs text-[#FCA5A5]" data-testid="cinema-roster-error">
          {error}
        </p>
      ) : null}

      {capacityLabel(capacity) ? (
        <p className="mt-3 border-t border-white/10 pt-3 text-[11px] text-white/45">
          {capacityLabel(capacity)} · room fits {capacity?.guests ?? 1}
        </p>
      ) : null}
    </section>
  );
}

/** Cinema's group surface: who is watching, in what state, and who may be
 *  removed. Collapsed to one control so it never covers the film. */
export function GroupRosterOverlay({
  participants,
  isHost,
  buffering,
  bufferingIds,
  capacity,
  onRemove,
  removingDeviceId = null,
  error = null,
}: GroupRosterOverlayProps) {
  const [open, setOpen] = useState(false);
  const watching = participants.filter((participant) => participant.connected).length;

  return (
    <div className="pointer-events-none fixed top-[72px] right-6 z-40 flex flex-col items-end gap-3">
      <button
        type="button"
        onClick={() => {
          setOpen((current) => !current);
        }}
        className="pointer-events-auto flex min-h-[44px] items-center gap-2 rounded-full border border-white/15 bg-black/55 px-4 text-[11px] uppercase tracking-[0.18em] text-white/75 backdrop-blur transition hover:border-white/30 hover:text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#C4A7FF]"
        aria-expanded={open}
        aria-controls="group-roster-panel"
        data-testid="group-roster-toggle"
      >
        <Users className="h-4 w-4" strokeWidth={1.6} aria-hidden="true" />
        {watching} watching
        {buffering.length > 0 ? (
          <span
            className="h-1.5 w-1.5 rounded-full bg-amber-300"
            aria-label={`${String(buffering.length)} buffering`}
          />
        ) : null}
      </button>

      {open ? (
        <GroupRosterPanel
          participants={participants}
          isHost={isHost}
          buffering={buffering}
          bufferingIds={bufferingIds}
          capacity={capacity}
          onRemove={onRemove}
          removingDeviceId={removingDeviceId}
          error={error}
          onClose={() => {
            setOpen(false);
          }}
        />
      ) : null}
    </div>
  );
}
