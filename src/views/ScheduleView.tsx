import { DesktopPageHeader } from "../components/mp/DesktopPageHeader";
import { pillChoiceBaseClass, mutedHelpClass, scheduleSelectClass, insetPanelClass, stackedPanelClass, pageTitleClass, scheduleMetadataClass, inactiveChoiceClass, selectedInfoChoiceClass } from "../components/mp/classTokens";
import { useEffect, useMemo, useState } from "react";
import { m } from "framer-motion";
import { CalendarClock, FolderOpen, TriangleAlert } from "lucide-react";
import { CinemaButton } from "../components/mp/CinemaButton";
import {
  candidateOnlineFor,
  createAndBroadcastSchedule,
  deleteSchedule as deleteScheduleCommand,
  friendStatusFor,
  pickMediaFile,
  tailnetPeers,
  updateAndBroadcastSchedule,
  type AppSnapshot,
  type StoredFriend,
  type StoredSchedule,
  type TailnetPeersView,
} from "../backend/appRuntime";
import { listRecentMedia, localStorageOrNull, rememberMedia, type RecentMedia } from "../schedule/recentMedia";
import type { CallMode } from "../call/webrtc";
import { localTimeChoices } from "../schedule/localTime";

/**
 * UI_UX_SPEC §18 + §19 — the Schedule screen.
 *
 * SELF-CONTAINED (v0.9.4): DATE, TIME, MOVIE and FRIEND are all chosen
 * right here. The movie is picked from this screen (a local file — the
 * file picker or one of your recent picks) or, when a party is already
 * prepared, its already-chosen movie. Scheduling no longer depends on
 * first creating a party in Create Party; Create Party remains the
 * immediate-party surface only.
 *
 * Fields: date/time, media, guest, call mode. For local media it shows
 * the estimated transfer + the recommended preload start, allows moving
 * preload EARLIER only (§18: "Allow user to move preload earlier. Do
 * not allow moving it later than estimated safe point without warning")
 * — moving later than the safe point shows the explicit warning and
 * still refuses the unsafe value.
 * §19: if the guest is currently offline the schedule still saves, with
 * the honest offline notice.
 *
 * Guests are picked from saved friends (the Friends page) — the schedule
 * targets the verified friend by default and falls back to the connected
 * participant or a manual id.
 */
type ScheduleViewProps = {
  snapshot: AppSnapshot;
  onBack: () => void;
  onScheduled: () => void;
  /** Saved friends (Friends page) for the guest picker. */
  friends: StoredFriend[];
  /**
   * M19A: the shared-watchlist entry the user chose to schedule. The tap named
   * this movie, so it wins over the active party's media — but a file the user
   * picks on this screen still wins over both.
   */
  initialMedia?: { ref: string; label: string } | null;
  /**
   * MP-068: an existing live schedule being edited. The form prefills from
   * it and submits through `update_and_broadcast_schedule`, and a Delete
   * action tombstones the schedule on every participant.
   */
  editing?: StoredSchedule | null;
};

const scheduleChoice=(selected:boolean,truncate=false)=>(truncate?"max-w-full truncate ":"")+pillChoiceBaseClass+(selected?selectedInfoChoiceClass:inactiveChoiceClass);
const CALL_MODES: Array<{ id: CallMode; label: string }> = [
  { id: "VIDEO_VOICE", label: "Video + Voice" },
  { id: "VOICE_ONLY", label: "Voice only" },
  { id: "OFF", label: "Off" },
];

/** §18 transfer estimate from measured goodput — bits-correct, 1.4× safety. */
export function transferEstimateFrom(input: {
  remainingBytes: number;
  goodputBps: number;
}): { minutes: number | null; goodputKnown: boolean } | null {
  if (input.remainingBytes === 0) return { minutes: 0, goodputKnown: true };
  if (input.goodputBps <= 0) return { minutes: null, goodputKnown: false };
  const transferSeconds = (input.remainingBytes * 8) / input.goodputBps;
  return { minutes: (transferSeconds * 1.4) / 60, goodputKnown: true };
}

/** §18: the planned preload can only move EARLIER than the recommended
 * safe point — a negative adjustment clamps back to the recommendation
 * (never later, §18). */
export function preloadEarliestOnly(recommendedUtcMs: number, bufferMinutes: number): number {
  if (!Number.isFinite(bufferMinutes) || bufferMinutes <= 0) return recommendedUtcMs;
  return recommendedUtcMs - bufferMinutes * 60_000;
}

/**
 * An edit keeps the original planned lead unless the user deliberately
 * changes the earlier-only slider. A fresh estimate may require an even
 * earlier preload; never let an old or explicitly adjusted lead go later
 * than that recommendation.
 */
export function plannedPreloadWithIntent(
  recommendedUtcMs: number,
  scheduledStartUtcMs: number,
  previous: Pick<StoredSchedule, "scheduledStartUtcMs" | "plannedPreloadUtcMs"> | null,
  explicitEarlierMinutes: number | null,
): number {
  if (!previous || explicitEarlierMinutes !== null) {
    return preloadEarliestOnly(recommendedUtcMs, explicitEarlierMinutes ?? 0);
  }
  const leadMs = previous.scheduledStartUtcMs - previous.plannedPreloadUtcMs;
  const retained = scheduledStartUtcMs - leadMs;
  return Number.isFinite(leadMs) && leadMs >= 0 && Number.isFinite(retained)
    ? Math.min(recommendedUtcMs, retained)
    : recommendedUtcMs;
}

function formatTimeLabel(utcMs: number): string {
  return new Date(utcMs).toLocaleString(undefined, {
    weekday: "short",
    hour: "numeric",
    minute: "2-digit",
  });
}

function formatMinutes(minutes: number): string {
  if (!Number.isFinite(minutes) || minutes <= 0) return "—";
  if (minutes < 60) return `${String(Math.round(minutes))} min`;
  const hours = Math.floor(minutes / 60);
  const rest = Math.round(minutes % 60);
  return rest > 0 ? `${String(hours)} h ${String(rest)} min` : `${String(hours)} h`;
}

/** "Connection verified 2 h ago" style relative label. */
function summarizeFriendWhen(friend: StoredFriend): string {
  if (friend.lastVerifiedAtMs == null) return "";
  const deltaMs = Date.now() - friend.lastVerifiedAtMs;
  const minutes = Math.round(deltaMs / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${String(minutes)} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${String(hours)} h ago`;
  return `${String(Math.round(hours / 24))} d ago`;
}

export function ScheduleView({
  snapshot,
  onBack,
  onScheduled,
  friends,
  initialMedia = null,
  editing = null,
}: ScheduleViewProps) {
  const activeMedia = snapshot.media;
  const guest = snapshot.participants.find(p=>p.id!==snapshot.participants[0]?.id);
  const roomId = snapshot.room.roomId ?? "";

  const [dateValue, setDateValue] = useState(() =>
    editing
      ? (() => {
          const d = new Date(editing.scheduledStartUtcMs);
          const pad = (n: number) => String(n).padStart(2, "0");
          return `${String(d.getFullYear())}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
        })()
      : "",
  );
  const [timeValue, setTimeValue] = useState(() =>
    editing
      ? (() => {
          const d = new Date(editing.scheduledStartUtcMs);
          return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
        })()
      : "",
  );
  const [chosenInstant,setChosenInstant] = useState<number|null>(editing?.scheduledStartUtcMs ?? null);
  const [callMode, setCallMode] = useState<CallMode>("VIDEO_VOICE");
  // null means untouched; retain a saved lead until an explicit slider adjustment.
  const [preloadMinutesEarly, setPreloadMinutesEarly] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  /** Guest selection: a saved friend's peer key, or "connected" (the live
   * participant), or "manual" (type a device id). */
  const [guestChoice, setGuestChoice] = useState<string>(guest?"connected":"manual");
  const [manualGuestId, setManualGuestId] = useState("");
  /** Self-contained movie selection: the active party's movie, a recent
   * pick, or a freshly picked local file (no Create Party step needed). */
  const [recent, setRecent] = useState<RecentMedia[]>(() => listRecentMedia(localStorageOrNull()));
  const [pickedPath, setPickedPath] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  /**
   * Live tailnet reading (F22) so a joined friend's status reflects whether
   * the app can actually observe them, instead of a hard-coded "unknown".
   */
  const [peers, setPeers] = useState<TailnetPeersView | null>(null);

  useEffect(() => {
    let cancelled = false;
    void tailnetPeers()
      .then((view) => {
        if (!cancelled) setPeers(view);
      })
      .catch(() => {
        if (!cancelled) setPeers(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const timeChoices = useMemo(()=>localTimeChoices(dateValue,timeValue),[dateValue,timeValue]);
  const scheduledUtcMs = timeChoices.length === 1 ? (timeChoices[0]??null) : chosenInstant !== null && timeChoices.includes(chosenInstant) ? chosenInstant : null;

  /**
   * The chosen movie reference: the file the user explicitly picked, else the
   * active party's media, else nothing.
   *
   * F37: an explicit pick wins. The active party's media used to take
   * precedence unconditionally, so "Change movie" set a new path and then
   * submitted the OLD movie — the choice was silently discarded with no
   * feedback at all.
   */
  const movieSource: { ref: string; label: string; fromActiveParty: boolean } | null =
    pickedPath != null
      ? {
          ref: pickedPath,
          label: recent.find((entry) => entry.path === pickedPath)?.name ?? pickedPath,
          fromActiveParty: false,
        }
      : initialMedia != null
        ? { ref: initialMedia.ref, label: initialMedia.label, fromActiveParty: false }
        : editing != null
          ? { ref: editing.mediaId, label: editing.mediaId, fromActiveParty: false }
          : activeMedia != null
            ? { ref: activeMedia.mediaId, label: activeMedia.filename, fromActiveParty: true }
            : null;
  const movieRef = movieSource?.ref ?? "";
  const movieLabel = movieSource?.label ?? "";

  const chooseFile = () => {
    if (picking) return;
    setPicking(true);
    void pickMediaFile()
      .then((path) => {
        if (path != null) {
          setRecent(rememberMedia(localStorageOrNull(), path));
          setPickedPath(path);
        }
      })
      .finally(() => {
        setPicking(false);
      });
  };

  /**
   * §18 estimated transfer: remaining bytes at the measured goodput with
   * the same 1.4 safety the backend's canonical
   * scheduling::calculate_preload_start applies (bits-correct).
   * Computed for display when the active media is known; the backend
   * recomputes authoritatively on create.
   */
  const transferEstimate = useMemo(() => {
    if (!activeMedia || movieRef!==activeMedia.mediaId) return null;
    return transferEstimateFrom({
      remainingBytes: Math.max(
        activeMedia.fileSize - (snapshot.transfer?.bytesAvailable ?? 0),
        0,
      ),
      goodputBps: snapshot.network.goodputBps || 0,
    });
  }, [activeMedia,movieRef, snapshot.network.goodputBps, snapshot.transfer]);

  const recommendedPreloadUtcMs = useMemo(() => {
    if (scheduledUtcMs == null) return null;
    // §18 default: transfer estimate when known, else the fixed 15-min
    // preparation margin (the backend recomputes with real goodput).
    const transferMinutes = transferEstimate?.minutes ?? 0;
    return scheduledUtcMs - (transferMinutes + 15) * 60_000;
  }, [scheduledUtcMs, transferEstimate]);

  // §18: preload can move EARLIER only. The slider adds buffer minutes on
  // top of the recommended start; it cannot shave the safe point.
  const plannedPreloadUtcMs =
    recommendedPreloadUtcMs != null && scheduledUtcMs != null
      ? plannedPreloadWithIntent(recommendedPreloadUtcMs, scheduledUtcMs, editing, preloadMinutesEarly)
      : editing?.plannedPreloadUtcMs ?? null;
  const visiblePreloadBuffer = recommendedPreloadUtcMs !== null && plannedPreloadUtcMs !== null
    ? Math.max(0, Math.round((recommendedPreloadUtcMs - plannedPreloadUtcMs) / 60_000))
    : 0;
  const retainedPreloadNote = editing && preloadMinutesEarly === null &&
    plannedPreloadUtcMs !== null && recommendedPreloadUtcMs !== null &&
    plannedPreloadUtcMs < recommendedPreloadUtcMs ? (
      <p className={scheduleMetadataClass} data-testid="schedule-retained-preload">
        <CalendarClock className="w-4 h-4 mp-text-muted" strokeWidth={1.6} />
        Saved earlier preload retained: {formatTimeLabel(plannedPreloadUtcMs)}
      </p>
    ) : null;

  const guestOnline = guest?.connected ?? false;
  const guestName = guest?.displayName ?? "your partner";
  /** The chosen saved friend (when the guest picker targets one). */
  const selectedFriend = friends.find((f) => f.peerKey === guestChoice);
  /** guestDeviceId submitted with the schedule. */
  const guestDeviceId =
    guestChoice === "connected" || guestChoice === "manual"
      ? guest?.id ?? ""
      : (selectedFriend?.peerKey ?? "");

  const scheduleNow = () => {
    if (scheduledUtcMs == null) {
      setError("Pick a date and time for the movie.");
      return;
    }
    if (scheduledUtcMs <= Date.now()) {
      setError("Choose a future screening time.");
      return;
    }
    if (plannedPreloadUtcMs == null) {
      setError("Pick a date and time for the movie.");
      return;
    }
    if (!movieRef) {
      setError("Pick the movie for this screening (or create the party first).");
      return;
    }
    if (!editing && guestChoice === "manual" && manualGuestId.trim().length === 0) {
      setError("Enter the guest's device id, or pick a friend.");
      return;
    }
    const resolvedGuestDeviceId =
      guestChoice === "manual" ? manualGuestId.trim() : guestDeviceId;
    if (!editing&&!resolvedGuestDeviceId) { setError("Choose a verified guest or enter their device id."); return; }
    setError(null);
    setSubmitting(true);
    void (async () => {
      if (editing) {
        // MP-068: host edit — same stable id, current revision broadcast.
        const updated = await updateAndBroadcastSchedule({
          scheduleId: editing.scheduleId,
          mediaId: movieRef,
          scheduledStartUtcMs: scheduledUtcMs,
          plannedPreloadUtcMs: plannedPreloadUtcMs,
        });
        setSubmitting(false);
        if (updated) {
          onScheduled();
        } else {
          setError("Movie Party could not save the change. The schedule may have been cancelled.");
        }
        return;
      }
      const scheduleId = await createAndBroadcastSchedule({
        // A schedule made outside a party uses a stable local placeholder
        // room id — the party created at show time owns the real room.
        roomId: roomId || `local-${String(Date.now())}`,
        mediaId: movieRef,
        scheduledStartUtcMs: scheduledUtcMs,
        plannedPreloadUtcMs: plannedPreloadUtcMs,
        guestDeviceId: resolvedGuestDeviceId,
        callMode: callMode,
      });
      setSubmitting(false);
      if (scheduleId) {
        // notification permission is requested NOW — the user
        // just expressed intent to be reminded (§11: no premature prompts).
        // A denial never blocks the schedule; reminders just can't toast.
        if (typeof Notification !== "undefined" && Notification.permission === "default") {
          try {
            await Notification.requestPermission();
          } catch {
            /* permission API unavailable — the schedule is still saved */
          }
        }
        onScheduled();
      } else {
        setError("Movie Party could not save the schedule. Try again.");
      }
    })();
  };

  return (
    <div className="relative w-full min-h-screen" data-testid="schedule-screen">
      <DesktopPageHeader onBack={onBack} testId="schedule-back-btn"/>

      <main className="relative z-10 max-w-4xl w-full mx-auto px-12 mt-8 pb-20">
        <m.section
          initial={{ opacity: 0, y: 14 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.5 }}
        >
          <h1 className={pageTitleClass}>
            {editing ? "Edit the screening" : "Schedule the movie"}
          </h1>
          <p className="mt-3 text-sm mp-text-muted">
            {editing
              ? "Change the movie or time — your guest must accept the revised plan."
              : "Pick a time — Movie Party preloads the movie so the night starts perfectly in sync."}
          </p>

          <div className="mt-10 schedule-form-grid" data-testid="schedule-form">
            <div className={insetPanelClass}>
              <div className="grid grid-cols-2 gap-5">
                {([{type:"date",label:"Date",value:dateValue,set:setDateValue},{type:"time",label:"Time",value:timeValue,set:setTimeValue}]).map(({type,label,value,set})=>
                  <label key={type} className="block">
                    <span className={scheduleEyebrowClass}>{label}</span>
                    <input type={type} value={value} onChange={event=>{setChosenInstant(null);set(event.target.value);}}
                      style={{colorScheme:"dark"}} className={scheduleSelectClass} data-testid={`schedule-${type}-input`}/>
                  </label>
                )}

              </div>
              {dateValue && timeValue && timeChoices.length===0 && <p role="alert" className={mutedHelpClass}>This local time does not exist. Choose another time.</p>}
              {timeChoices.length>1 && <label className="block mt-3">
                <span className={scheduleEyebrowClass}>This time occurs twice — choose the timezone offset</span>
                <select aria-label="Repeated local time" className={scheduleSelectClass} value={chosenInstant??""} onChange={e=>{setChosenInstant(e.target.value?Number(e.target.value):null);}}>
                  <option value="">Choose time</option>
                  {timeChoices.map(ms=><option key={ms} value={ms}>{new Date(ms).toLocaleTimeString(undefined,{hour:"numeric",minute:"2-digit",timeZoneName:"short"})}</option>)}
                </select>
              </label>}
            </div>

            {/* SELF-CONTAINED MOVIE PICKER — date, time, movie and friend
                are all chosen on this screen. */}
            <div className="rounded-2xl border mp-border-rule mp-bg-wash p-5 space-y-4">
              <div>
                <span className={scheduleEyebrowClass}>Movie</span>
                {movieSource ? (
                  <div className="mt-2.5 flex items-center justify-between gap-3 flex-wrap">
                    <p className="text-sm mp-text-fg" data-testid="schedule-movie-name">
                      {movieLabel}
                      {movieSource.fromActiveParty ? (
                        <span className="mp-text-muted"> · already prepared for tonight</span>
                      ) : null}
                    </p>
                    <button
                      type="button"
                      onClick={chooseFile}
                      disabled={picking}
                      className="px-4 py-2 rounded-full text-[11px] tracking-[0.12em] uppercase border mp-border-border mp-text-secondary hover:mp-text-fg transition disabled:opacity-40"
                      data-testid="schedule-movie-change-btn"
                    >
                      {picking ? "Choosing…" : movieRef ? "Change movie" : "Choose local file"}
                    </button>
                  </div>
                ) : (
                  <div className="mt-2.5 space-y-3" data-testid="schedule-movie-empty">
                    <CinemaButton
                      variant="neutral"
                      icon={FolderOpen}
                      iconPos="left"
                      onClick={chooseFile}
                      disabled={picking}
                      className="w-full"
                      data-testid="schedule-pick-movie-btn"
                    >
                      {picking ? "Choosing…" : "Choose movie file"}
                    </CinemaButton>
                    {recent.length > 0 ? (
                      <div className="flex flex-wrap gap-2.5" data-testid="schedule-recent-movies">
                        {recent.map((entry) => (
                          <button
                            key={entry.path}
                            type="button"
                            aria-pressed={pickedPath === entry.path}
                            onClick={() => {
                              setPickedPath(entry.path);
                            }}
                            title={entry.path}
                            className={scheduleChoice(pickedPath === entry.path,true)}
                            data-testid={`schedule-recent-${entry.name}`}
                          >
                            {entry.name}
                          </button>
                        ))}
                      </div>
                    ) : null}
                    <p className={mutedHelpClass}>
                      Or create the party first in Create Party — its chosen movie appears here
                      automatically. Picking a movie here never starts a party.
                    </p>
                  </div>
                )}
              </div>
              {movieRef && movieSource && !movieSource.fromActiveParty ? (
                <p className={mutedHelpClass} data-testid="schedule-movie-note">
                  Saved as a plan for this time — Movie Party asks for the file again if it moves.
                  Preload starts when both devices are online at the scheduled time.
                </p>
              ) : null}
            </div>

            <div className="rounded-2xl border mp-border-rule mp-bg-wash p-5 space-y-6">
              <div>
                <span className={scheduleEyebrowClass}>Guest</span>
              {editing ? <p className="mt-2 text-sm mp-text-fg">The original invited guest stays the same.</p> : friends.length > 0 ? (
                <div className="mt-2.5 flex flex-wrap gap-2.5" data-testid="schedule-guest-picker">
                  {friends.map((friend) => {
                    const status = friendStatusFor(friend, candidateOnlineFor(friend, peers));
                    const chosen = guestChoice === friend.peerKey;
                    return (
                      <button
                        key={friend.peerKey}
                        type="button"
                        onClick={() => {
                          setGuestChoice(friend.peerKey);
                        }}
                        aria-pressed={chosen}
                        title={
                          status === "MOVIE_PARTY_VERIFIED"
                            ? `Connection verified · ${friend.lastPath ?? ""} · ${String(friend.lastLatencyMs ?? "?")} ms`
                            : status === "ONLINE"
                              ? "Online — not verified yet"
                              : status === "TAILSCALE_PENDING"
                                ? "Invite accepted — their device hasn't joined the network yet"
                                : "Offline"
                        }
                        className={scheduleChoice(chosen)}
                        data-testid={`schedule-guest-${friend.displayName}`}
                      >
                        {friend.displayName}
                        {status === "MOVIE_PARTY_VERIFIED" ? " ✓" : ""}
                      </button>
                    );
                  })}
                  {guest ? (
                    <button
                      type="button"
                      onClick={() => {
                        setGuestChoice("connected");
                      }}
                      aria-pressed={guestChoice === "connected"}
                      className={scheduleChoice(guestChoice === "connected")}
                      data-testid="schedule-guest-connected"
                    >
                      {guestName} (connected)
                    </button>
                  ) : null}
                  <button
                    type="button"
                    onClick={() => {
                      setGuestChoice("manual");
                    }}
                    aria-pressed={guestChoice === "manual"}
                    className={scheduleChoice(guestChoice === "manual")}
                    data-testid="schedule-guest-manual"
                  >
                    Someone else
                  </button>
                </div>
              ) : (
                <p className="mt-2 text-sm mp-text-fg" data-testid="schedule-guest-name">
                  {guestName}
                  {guest ? "" : " — add a friend on the Friends page to schedule directly"}
                </p>
              )}
              {!editing && guestChoice === "manual" ? (
                <input
                  value={manualGuestId}
                  onChange={(event) => {
                    setManualGuestId(event.target.value);
                  }}
                  placeholder="Guest device id"
                  style={{ colorScheme: "dark" }}
                  className="mt-2.5 w-full mp-bg-surface border mp-border-border rounded-lg px-3.5 py-2.5 text-sm mp-text-fg placeholder:mp-text-muted focus:outline-none focus:mp-border-info font-mono-mp"
                  data-testid="schedule-guest-manual-input"
                />
              ) : null}
              {!editing && guestChoice !== "manual" && guestChoice !== "connected" && selectedFriend ? (
                <p className="mt-2 text-xs mp-text-muted">
                  {selectedFriend.lastVerifiedAtMs != null
                    ? `Connection verified ${summarizeFriendWhen(selectedFriend)}`
                    : "Not verified yet — use Connect on the Friends panel to test the tunnel first."}
                </p>
              ) : null}
              </div>
            </div>

            <fieldset className={insetPanelClass}>
              <legend className={scheduleEyebrowClass}>
                Call mode
              </legend>
              {editing ? <p className={mutedHelpClass}>The original call preference is retained.</p> : <div className="mt-3 flex flex-wrap gap-2.5">
                {CALL_MODES.map((mode) => (
                  <button
                    key={mode.id}
                    type="button"
                    onClick={() => {
                      setCallMode(mode.id);
                    }}
                    aria-pressed={callMode === mode.id}
                    className={scheduleChoice(callMode === mode.id)}
                  >
                    {mode.label}
                  </button>
                ))}
              </div>}
            </fieldset>

            {activeMedia && transferEstimate ? (
              <div
                className={stackedPanelClass}
                data-testid="schedule-estimate"
              >
                <p className="text-sm mp-text-fg">
                  {transferEstimate.minutes != null && transferEstimate.goodputKnown ? (
                    <>
                      Estimated transfer:{" "}
                      <span className="mp-text-fg">{formatMinutes(transferEstimate.minutes)}</span>
                    </>
                  ) : (
                    "Transfer estimate: will be measured when both devices are online"
                  )}
                </p>
                {recommendedPreloadUtcMs != null ? (
                  <p className={scheduleMetadataClass}>
                    <CalendarClock className="w-4 h-4 mp-text-muted" strokeWidth={1.6} />
                    Recommended preload start: {formatTimeLabel(recommendedPreloadUtcMs)}
                  </p>
                ) : null}
                {retainedPreloadNote}
                <label className="block pt-1">
                  <span className="text-xs mp-text-muted">
                    Move preload earlier (safety buffer): {visiblePreloadBuffer} min
                  </span>
                  <input
                    type="range"
                    min={0}
                    max={180}
                    step={15}
                    value={Math.min(180, visiblePreloadBuffer)}
                    onChange={(event) => {
                      setPreloadMinutesEarly(Number(event.target.value));
                    }}
                    className="mt-2 w-full accent-sky-400"
                  />
                </label>
                <p className="text-xs mp-text-muted">
                  §18: preload can only move earlier than the recommended safe point — never later.
                </p>
              </div>
            ) : (
              <div
                className={stackedPanelClass}
                data-testid="schedule-estimate"
              >
                <p className="text-sm mp-text-fg">
                  Transfer estimate: measured when both devices are online.
                </p>
                {recommendedPreloadUtcMs != null ? (
                  <p className={scheduleMetadataClass}>
                    <CalendarClock className="w-4 h-4 mp-text-muted" strokeWidth={1.6} />
                    Preload begins 15 minutes before show time at the latest.
                  </p>
                ) : null}
                {retainedPreloadNote}
              </div>
            )}

            <div className="rounded-2xl border mp-border-rule mp-bg-wash p-5 flex flex-wrap items-center gap-4 schedule-span-2">
              <CinemaButton
                onClick={scheduleNow}
                disabled={submitting || scheduledUtcMs == null}
                data-testid="schedule-create-btn"
              >
                {submitting ? "Saving…" : editing ? "Save changes" : "Save Schedule"}
              </CinemaButton>
              {editing ? (
                <CinemaButton
                  variant="neutral"
                  onClick={() => {
                    setConfirmingDelete(true);
                  }}
                  disabled={submitting}
                  data-testid="schedule-delete-btn"
                >
                  Delete schedule
                </CinemaButton>
              ) : null}
              <p className="text-xs mp-text-muted">
                Your friend gets a reminder — even if they're offline right now.
              </p>
            </div>

            {scheduledUtcMs != null ? (
              <p className="text-sm mp-text-secondary schedule-span-2">
                Scheduled movie:{" "}
                <span className="mp-text-fg">{formatTimeLabel(scheduledUtcMs)}</span>
              </p>
            ) : null}

            {confirmingDelete && editing ? (
              <div
                className="rounded-xl border mp-border-danger mp-bg-danger-wash p-4 schedule-span-2"
                data-testid="schedule-delete-confirm"
                role="alertdialog"
                aria-label="Delete this schedule?"
              >
                <p className="text-sm mp-text-danger">
                  Delete this screening? Your friend's copy is removed too, and a late update
                  cannot bring it back.
                </p>
                <div className="mt-3 flex gap-3">
                  <CinemaButton
                    variant="neutral"
                    onClick={() => {
                      setError(null);
                      void deleteScheduleCommand(editing.scheduleId).then((deleted) => {
                        setConfirmingDelete(false);
                        if (deleted) {
                          onScheduled();
                        } else {
                          setError(
                            "Movie Party could not delete this screening. It may already be finished.",
                          );
                        }
                      });
                    }}
                    disabled={submitting}
                    data-testid="schedule-delete-confirm-btn"
                  >
                    Delete
                  </CinemaButton>
                  <CinemaButton
                    variant="ghost"
                    onClick={() => {
                      setConfirmingDelete(false);
                    }}
                    data-testid="schedule-delete-cancel-btn"
                  >
                    Keep it
                  </CinemaButton>
                </div>
              </div>
            ) : null}

            {!guestOnline ? (
              <div
                className="rounded-xl border mp-border-warning mp-bg-warning-wash p-4 schedule-span-2"
                data-testid="schedule-offline-warning"
                role="status"
              >
                <p className="text-sm mp-text-warning flex items-start gap-2">
                  <TriangleAlert
                    className="w-4 h-4 shrink-0 mt-0.5 mp-text-warning"
                    strokeWidth={1.7}
                  />
                  <span>
                    {guestName} is offline. The schedule will still be saved. Movie Party will
                    begin transfer when both devices are online, and their local reminder will
                    appear if their device is running. (§19)
                  </span>
                </p>
              </div>
            ) : null}

            {error ? (
              <p className="text-sm mp-text-danger schedule-span-2" data-testid="schedule-error" role="alert">
                {error}
              </p>
            ) : null}
          </div>
        </m.section>
      </main>
    </div>
  );
}

const scheduleEyebrowClass = "text-xs tracking-[0.18em] uppercase mp-text-muted";
