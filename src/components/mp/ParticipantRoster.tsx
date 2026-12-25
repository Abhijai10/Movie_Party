import { CallListeningControls } from "../../call/RoomCallAudio";
import type { RoomCall } from "../../call/useRoomCall";
import { participantStatusClass } from "./classTokens";
import { localPhotoImage, storedPhoto } from "./LocalProfilePhoto";
import { Check, Crown, Loader2, ShieldCheck, WifiOff } from "lucide-react";
import { useState } from "react";
import type { ParticipantSnapshot } from "../../backend/appRuntime";

type RosterVariant = "list" | "row";

type ParticipantRosterProps = {
  participants: readonly ParticipantSnapshot[];
  isHost: boolean;
  /** Display names currently short of buffer (snapshot.buffer.bufferingParticipants). */
  buffering?: readonly string[];
  /** The same members by device id (snapshot.buffer.bufferingParticipantIds);
   *  absent on an older snapshot, when only names are available. */
  bufferingIds?: readonly string[];
  /** Guests may drive playback when shared controls are on. */
  sharedControls?: boolean;
  /** Host-only member removal; absent means the surface is read-only. */
  onRemove?: (deviceId: string) => void;
  removingDeviceId?: string | null;
  variant?: RosterVariant;
  testId?: string;
  call?:RoomCall;
};

function initialsOf(name: string): string {
  const initials = name
    .split(/\s+/)
    .filter(Boolean)
    .map((part) => part[0])
    .join("")
    .slice(0, 2)
    .toUpperCase();
  return initials || "?";
}

/** One member's honest state, shared by the lobby list and the cinema overlay. */
function memberState(
  participant: ParticipantSnapshot,
  isBuffering: boolean,
): { label: string; tone: "ready" | "waiting" | "offline" } {
  if (!participant.connected) {
    return { label: "Offline", tone: "offline" };
  }
  if (isBuffering) {
    return { label: "Buffering", tone: "waiting" };
  }
  if (!participant.mediaReady) {
    return { label: "Getting ready", tone: "waiting" };
  }
  const bufferSeconds = Math.floor(participant.bufferAheadMs / 1_000);
  return {
    label: bufferSeconds > 0 ? `Ready · ${String(bufferSeconds)}s buffer` : "Ready",
    tone: "ready",
  };
}

/** One row of the roster, derived only from the snapshot. Exported so the
 *  group states are testable without a DOM: identity is the device id. */
export type RosterRow = {
  id: string;
  name: string;
  role: string;
  isYou: boolean;
  label: string;
  tone: "ready" | "waiting" | "offline";
  canControl: boolean;
  /** "participant-host" | "participant-self" | "participant-guest" */
  testId: string;
};

export function rosterRows(
  participants: readonly ParticipantSnapshot[],
  bufferingNames: Iterable<string>,
  sharedControls: boolean,
  bufferingIds?: readonly string[],
): RosterRow[] {
  // Newer snapshots address the blame list by device id, which is the only
  // identity that tells two members with the same display name apart. An
  // older snapshot carries names only; a name shared by two members marks
  // neither of them rather than guessing which one is short of buffer.
  const ids = bufferingIds ? new Set(bufferingIds) : null;
  const nameCounts = new Map<string, number>();
  for (const participant of participants) {
    nameCounts.set(
      participant.displayName,
      (nameCounts.get(participant.displayName) ?? 0) + 1,
    );
  }
  const names = new Set(
    ids
      ? []
      : [...bufferingNames].filter((name) => nameCounts.get(name) === 1),
  );
  // The snapshot's local participant is always first; identity is the device
  // id, never "the first guest".
  const selfId = participants[0]?.id;
  return participants.map((participant) => {
    const you = participant.id === selfId;
    const isBuffering = ids
      ? ids.has(participant.id)
      : names.has(participant.displayName);
    const state = memberState(participant, isBuffering);
    return {
      id: participant.id,
      name: participant.displayName,
      role: participant.role,
      isYou: you,
      label: state.label,
      tone: state.tone,
      canControl: participant.role === "HOST" || sharedControls,
      testId:
        participant.role === "HOST"
          ? "participant-host"
          : you
            ? "participant-self"
            : "participant-guest",
    };
  });
}

/**
 * The two-press removal guard, pure so the device id that reaches `onRemove` is
 * testable without a DOM. A press arms its own row; only a second press on the
 * row that is armed hands that row's id to `onRemove` — never another member's.
 */
export function removalPress(
  confirmingId: string | null,
  rowId: string,
): { armed: string } | { remove: string } {
  return confirmingId === rowId ? { remove: rowId } : { armed: rowId };
}

function StateDot({ tone }: { tone: "ready" | "waiting" | "offline" }) {
  const color =
    tone === "ready" ? "mp-bg-success" : tone === "waiting" ? "mp-bg-warning-wash" : "mp-bg-rule";
  return <span aria-hidden="true" className={`h-2 w-2 shrink-0 rounded-full ${color}`} />;
}

export function ParticipantRoster({
  participants,
  isHost,
  buffering = [],
  bufferingIds,
  sharedControls = false,
  onRemove,
  removingDeviceId = null,
  variant = "list",
  testId,
  call,
}: ParticipantRosterProps) {
  const [confirmingId, setConfirmingId] = useState<string | null>(null);
  const [photo] = useState(storedPhoto);
  const rows = rosterRows(participants, buffering, sharedControls, bufferingIds);

  return (
    <>
    <div
      className={
        variant === "row"
          ? "flex flex-wrap items-start justify-center gap-x-10 gap-y-6"
          : "space-y-3"
      }
      data-testid={testId}
      aria-label="People in this party"
    >
      {rows.map((row) => {
        const you = row.isYou;
        const canRemove = isHost && !you && onRemove != null;
        const confirming = confirmingId === row.id;

        if (variant === "row") {
          return (
            <div
              key={row.id}
              className="flex w-24 flex-col items-center gap-3"
              data-testid={row.testId}
              data-device-id={row.id}
            >
              <div
                className="relative flex h-20 w-20 items-center justify-center rounded-full font-serif-display text-2xl mp-text-fg"
                style={{
                  background: "linear-gradient(135deg, #4A2B85, #201142)",
                  border: "1px solid rgba(159,122,234,0.4)",
                  boxShadow:
                    row.tone === "ready"
                      ? "0 10px 40px -10px rgba(107,70,193,0.6), 0 0 0 6px rgba(52,211,153,0.08)"
                      : "0 10px 40px -10px rgba(107,70,193,0.6)",
                }}
              >
                {you && photo ? localPhotoImage(photo) : initialsOf(row.name)}
                <span
                  className="absolute -bottom-1 -right-1 flex h-4 w-4 items-center justify-center rounded-full border-2 mp-border-canvas"
                  style={{
                    background:
                      row.tone === "ready"
                        ? "#34D399"
                        : row.tone === "waiting"
                          ? "#FCD34D"
                          : "rgba(255,255,255,0.25)",
                  }}
                  aria-hidden="true"
                />
              </div>
              <div className="text-center">
                <p className="text-sm mp-text-fg">
                  {row.name}
                  {you ? <span className="ml-1 mp-text-muted">· You</span> : null}
                </p>
                <p className="mt-1 text-[10px] uppercase tracking-[0.28em] mp-text-muted">
                  {row.role === "HOST" ? "Host" : "Guest"}
                </p>
                <p
                  className={`mt-1 text-[10px] tracking-[0.14em] ${
                    row.tone === "offline"
                      ? "mp-text-muted"
                      : row.tone === "waiting"
                        ? "mp-text-warning"
                        : "mp-text-success"
                  }`}
                  data-testid={you ? "roster-self-state" : `roster-state-${row.id}`}
                >
                  {row.label}
                </p>
              </div>
            </div>
          );
        }

        return (
          <div
            key={row.id}
            className="mp-participant-row flex items-center gap-4 rounded-2xl border mp-border-rule mp-bg-wash p-4"
            data-testid={row.testId}
            data-device-id={row.id}
          >
            <div className="relative flex h-11 w-11 shrink-0 items-center justify-center rounded-full mp-bg-accent-wash font-serif-display text-base mp-text-fg">
              {you && photo ? localPhotoImage(photo) : initialsOf(row.name)}
              <span className="absolute -right-0.5 -bottom-0.5">
                <StateDot tone={row.tone} />
              </span>
            </div>

            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <p className="mp-participant-name text-sm mp-text-fg" title={row.name}>{row.name}</p>
                {you ? (
                  <span className="rounded-full border mp-border-border px-2 py-0.5 text-[10px] uppercase tracking-[0.16em] mp-text-secondary">
                    You
                  </span>
                ) : null}
                {row.role === "HOST" ? (
                  <Crown
                    className="h-3.5 w-3.5 mp-text-accent"
                    strokeWidth={1.8}
                    aria-label="Host"
                  />
                ) : null}
              </div>
              <p
                className={`mt-1 flex flex-wrap items-center gap-1.5 text-[11px] tracking-[0.14em] ${
                  row.tone === "offline"
                    ? "mp-text-muted"
                    : row.tone === "waiting"
                      ? "mp-text-warning"
                      : "mp-text-success"
                }`}
                data-testid={`roster-state-${row.id}`}
              >
                <span className={participantStatusClass}>
                {row.tone === "offline" ? (
                  <WifiOff className="h-3 w-3" strokeWidth={1.8} aria-hidden="true" />
                ) : (
                  <StateDot tone={row.tone} />
                )}
                {row.label}
                </span>
                {row.canControl ? (
                  <>
                    <span className="mx-1 mp-text-muted">·</span>
                    <span className={participantStatusClass}>
                    <ShieldCheck
                      className="h-3 w-3 mp-text-muted"
                      strokeWidth={1.8}
                      aria-hidden="true"
                    />
                    <span className="mp-text-muted">Can control playback</span>
                    </span>
                  </>
                ) : null}
              </p>
            </div>

            {canRemove ? (
              <button
                type="button"
                onClick={() => {
                  const press = removalPress(confirmingId, row.id);
                  if ("armed" in press) {
                    setConfirmingId(press.armed);
                    return;
                  }
                  setConfirmingId(null);
                  onRemove(press.remove);
                }}
                disabled={removingDeviceId === row.id}
                className={`min-h-[44px] shrink-0 rounded-full border px-3 text-[10px] uppercase tracking-[0.18em] transition focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:mp-outline-focus ${
                  confirming
                    ? "mp-border-danger mp-bg-danger-wash mp-text-danger hover:mp-bg-danger-wash"
                    : "mp-border-border mp-text-secondary hover:mp-border-border hover:mp-text-fg"
                } disabled:cursor-wait disabled:opacity-50`}
                aria-label={
                  confirming
                    ? `Confirm removal of ${row.name}`
                    : `Remove ${row.name} from the party`
                }
                data-testid={`remove-participant-${row.id}`}
              >
                {removingDeviceId === row.id ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                ) : confirming ? (
                  <span className="inline-flex items-center gap-1">
                    <Check className="h-3.5 w-3.5" aria-hidden="true" /> Confirm
                  </span>
                ) : (
                  "Remove"
                )}
              </button>
            ) : null}
          </div>
        );
      })}
    </div>
    {call&&<CallListeningControls listening={call.listening} peers={call.peers} names={participants}/>}
    </>
  );
}
