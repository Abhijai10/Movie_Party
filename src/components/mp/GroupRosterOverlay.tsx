import { errorNoteGap2Class } from "./classTokens";
import { Users, X } from "lucide-react";
import { useState } from "react";
import type { ParticipantSnapshot, PartyCapacity } from "../../backend/appRuntime";
import type { RoomCall } from "../../call/useRoomCall";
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
  call?:RoomCall;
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
  call,
  onClose,
}: GroupRosterPanelProps) {
  const guests = participants.filter((participant) => participant.role === "GUEST");

  return (
    <section
      id="group-roster-panel"
      className="pointer-events-auto w-[min(92vw,360px)] rounded-2xl border mp-border-rule mp-bg-surface p-4 shadow-[0_24px_80px_-24px_rgba(0,0,0,0.9)] backdrop-blur-xl"
      aria-label="Everyone watching"
      data-testid="group-roster-panel"
    >
      <header className="mb-3 flex items-center justify-between">
        <div>
          <p className="text-[10px] uppercase tracking-[0.28em] mp-text-muted">In the room</p>
          <p className="mt-1 text-sm mp-text-fg">
            {participants.length} {participants.length === 1 ? "seat" : "seats"}
            {guests.length > 0
              ? ` · ${String(guests.length)} guest${guests.length === 1 ? "" : "s"}`
              : ""}
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="flex h-11 w-11 items-center justify-center rounded-full mp-text-muted transition hover:mp-text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:mp-outline-focus"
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
        call={call}
      />
      {buffering.length > 0 ? (
        <p
          className="mt-3 rounded-xl border mp-border-warning mp-bg-warning-wash px-3 py-2 text-[11px] leading-relaxed mp-text-warning"
          data-testid="cinema-buffering-note"
        >
          Holding the film for {buffering.join(", ")}.
        </p>
      ) : null}

      {error ? (
        <p role="alert" className={errorNoteGap2Class} data-testid="cinema-roster-error">
          {error}
        </p>
      ) : null}

      {capacityLabel(capacity) ? (
        <p className="mt-3 border-t mp-border-rule pt-3 text-[11px] mp-text-muted">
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
  call,
}: GroupRosterOverlayProps) {
  const [open, setOpen] = useState(false);
  const watching = participants.filter((participant) => participant.connected).length;

  return (
    <div className="cinema-roster">
      <button
        type="button"
        onClick={() => {
          setOpen((current) => !current);
        }}
        className="pointer-events-auto flex min-h-[44px] items-center gap-2 rounded-full border mp-border-border mp-bg-surface px-4 text-[11px] uppercase tracking-[0.18em] mp-text-secondary backdrop-blur transition hover:mp-border-border hover:mp-text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:mp-outline-focus"
        aria-expanded={open}
        aria-controls="group-roster-panel"
        data-testid="group-roster-toggle"
      >
        <Users className="h-4 w-4" strokeWidth={1.6} aria-hidden="true" />
        {watching} watching
        {buffering.length > 0 ? (
          <span
            className="h-1.5 w-1.5 rounded-full mp-bg-warning-wash"
            aria-label={`${String(buffering.length)} buffering`}
          />
        ) : null}
      </button>

      {open ? (
        <div className="cinema-roster-popover">
        <GroupRosterPanel
          participants={participants}
          isHost={isHost}
          buffering={buffering}
          bufferingIds={bufferingIds}
          capacity={capacity}
          onRemove={onRemove}
          removingDeviceId={removingDeviceId}
          error={error}
          call={call}
          onClose={() => {
            setOpen(false);
          }}
        />
        </div>
      ) : null}
    </div>
  );
}
