import { YoutubeRuntime } from "../youtube/YoutubeRuntime";
import {
  BackendCommandError,
  backToLobby,
  cancelAndBroadcastSchedule,
  clearContinueWatching,
  commandErrorMessage,
  createOwnedParty,
  completeOwnedParty,
  cancelOwnedParty,
  retryGuestMovie,
  type PartyCreationSource,
  deleteSchedule as deleteScheduleCommand,
  dismissContinueWatching,
  refreshContinueWatching,
  type ResumeView,
  type StoredFriend,
  enterCinema,
  requestPlayCountdown,
  getProviderCapabilities,
  getTailscaleReadiness,
  joinParty,
  getProviderResume,
  type ProviderResume,
  leaveParty,
  leavePartyForInvite,
  markReady,
  providerSessionErrorMessage,
  previewFriendInvite,
  openTailscaleSetup,
  onboardingBegin,
  onboardingCancel,
  onboardingCheckReachability,
  onboardingChooseMethod,
  onboardingInvitationPackage,
  onboardingOpenAdmin,
  onboardingOpenShareLink,
  onboardingPasteShareLink,
  onboardingRefresh,
  onboardingReportLinkExpired,
  onboardingSetSide,
  onboardingView as fetchOnboardingView,
  removeFriendTrust,
  tailscaleAccessMatrix,
  tailscaleOpenConsole,
  tailscaleRevocationState,
  tailscaleSharePlan,
  type AccessMatrixView,
  type DestructiveActionId,
  type RevocationView,
  type SharePlanView,
  type OnboardingView,
  setSharedControls,
  showHome,
  showJoinParty,
  showJoinPartyForInvite,
  type AppSnapshot,
  type ProviderCapability,
  type TailscaleReadiness,
  type TailscaleSetupAction,
} from "../backend/appRuntime";
import { RoomModeControls, useRoomModes } from "./mp/RoomModeControls";
import { useAppSnapshot } from "../hooks/useAppSnapshot";
import { useRoomChat } from "../chat/useRoomChat";
import { newChatMessageId } from "../chat/roomChat";
import {
  usePartyRevalidation,
  type PartyFailureEvent,
} from "../hooks/usePartyRevalidation";
import { useUpcomingSchedules } from "../hooks/useUpcomingSchedules";
import { parseMoviePartyInvite } from "../invites/deepLinks";
import { useNativeInvites } from "../invites/useNativeInvites";
import { IncomingInvitation } from "../invites/IncomingInvitation";
import { checkFriendBeforeSwitch, describeNativeInvite, InviteReviewNotice, pendingInviteNotice } from "../invites/nativeInvitePresentation";
import {
  classifyInviteLink,
  rememberPendingRoomInvite,
  routeInviteTarget,
} from "../invites/linkRouting";
import { GuestScheduleAccept } from "./mp/GuestScheduleAccept";
import { RetentionPrompt } from "./mp/RetentionPrompt";
import { CinemaView } from "../views/CinemaView";
import { DebugHud } from "./DebugHud";
import { FirstRunView } from "../views/FirstRunView";
import { ScheduleView } from "../views/ScheduleView";
import { CreatePartyView, type CreatePartyRequest } from "../views/CreatePartyView";
import { EndPartyConfirmView } from "../views/EndPartyConfirmView";
import { HomeView } from "../views/HomeView";
import { FriendsView } from "../views/FriendsView";
import { WatchlistView } from "../views/WatchlistView";
import { OnboardingWizardView } from "../views/OnboardingWizardView";
import { JoinPartyView } from "../views/JoinPartyView";
import { LobbyView } from "../views/LobbyView";
import { ReadyCheckView } from "../views/ReadyCheckView";
import { PartnerConnectView } from "../views/PartnerConnectView";
import { TailscaleSetupView } from "../views/TailscaleSetupView";
import { useRoomCall, type RoomCall } from "../call/useRoomCall";
import { RoomCallAudio } from "../call/RoomCallAudio";
import { createCallTileSessionState, type CallTileSessionState } from "../overlays/callTileState";
import { listRecentMedia, localStorageOrNull } from "../schedule/recentMedia";
import { LoadingState } from "./LoadingState";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { ErrorBoundary } from "./ErrorBoundary";
import { handleFailureEvent } from "../backend/appRuntime";
import {
  createSingleFlight,
  isTailscaleReady,
  pollIntervalMs,
} from "../backend/tailscaleOnboarding";
import { resolveAppScreen } from "./appRouting";
import { createFlowToken, evaluateSnapshotOutcome } from "../views/commandOutcome";

type LocalScreen =
  | "CREATE_PARTY"
  | "SETTINGS"
  | "SCHEDULE"
  | "FRIENDS"
  /** M9B: the shared watchlist. */
  | "WATCHLIST"
  /** M12: recommendations, shared history, statistics and episodic playlists. */
  | "DISCOVER"
  /** Batch 9: the guided friend + Tailscale wizard. */
  | "ONBOARDING"
  | "FIRST_RUN"
  | null;

/** §69: window-close-during-party state. */
type ClosePromptState = { visible: boolean; isHost: boolean };
type DevScreen = "HOME" | "CREATE" | "JOIN" | "LOBBY" | "READY" | "CINEMA" | null;
const developmentPreviewEnabled =
  import.meta.env.DEV && typeof window !== "undefined" &&
  (window.location.hostname === "localhost" || window.location.hostname === "127.0.0.1");

// These secondary screens do not belong on Home's eager module graph.
const SettingsView = lazy(() => import("../views/SettingsView").then(({ SettingsView }) => ({ default: SettingsView })));
const DiscoverView = lazy(() => import("../views/DiscoverView").then(({ DiscoverView }) => ({ default: DiscoverView })));

export function AppShell() {
  const { snapshot, setSnapshot } = useAppSnapshot();
  const [isCreating, setIsCreating] = useState(false);
  const roomCall = useRoomCall(snapshot, setSnapshot);
  return (
    <>
      <AppShellContent
        snapshot={snapshot}
        setSnapshot={setSnapshot}
        isCreating={isCreating}
        setIsCreating={setIsCreating}
        roomCall={roomCall}
      />
      <RoomCallAudio peers={roomCall.peers} />
      <YoutubeRuntime snapshot={snapshot} onSnapshot={setSnapshot} allowAutomatic={!isCreating} />
    </>
  );
}

function AppShellContent({
  snapshot,
  setSnapshot,
  isCreating,
  setIsCreating,
  roomCall,
}: {
  snapshot: AppSnapshot | null;
  setSnapshot: (next: AppSnapshot) => boolean;
  isCreating: boolean;
  setIsCreating: (next: boolean) => void;
  roomCall: RoomCall;
}) {
  const [localScreen, setLocalScreen] = useState<LocalScreen>(null);
  const [openPhoneSettings, setOpenPhoneSettings] = useState(false);
  // M19A: a watchlist entry the user tapped "Schedule" on, carried into the
  // schedule form. Cleared by every other way into that screen.
  const [schedulePrefill, setSchedulePrefill] = useState<{
    ref: string;
    label: string;
  } | null>(null);
  /** MP-068: the live schedule being edited on the schedule screen. */
  const [editingScheduleId, setEditingScheduleId] = useState<string | null>(null);
  const [isJoining, setIsJoining] = useState(false);
  const [createError, setCreateError] = useState<string | null>(null);
  // M9A: the home starter that opened this screen preselects the source, so
  // "Watch a local movie" lands with Local already chosen (null = no default).
  const [createSourceDefault, setCreateSourceDefault] = useState<"local" | "stream" | "link" | null>(null);
  const [directResumeId, setDirectResumeId] = useState<string | null>(null);
  const [providerResume, setProviderResume] = useState<ProviderResume | null>(null);
  const [joinError, setJoinError] = useState<string | null>(null);
  const [joinFailureCode, setJoinFailureCode] = useState<string | null>(null);
  /**
   * A fire-and-forget command that failed. Surfaced so a failed operation is
   * never a silent no-op — the screens that can trigger one render this.
   */
  const [commandError, setCommandError] = useState<string | null>(null);
  /** MP-05: identifies the user's current create/join intent. */
  const createFlow = useRef(createFlowToken());
  const activeCreate = useRef<string | null>(null);
  const joinFlow = useRef(createFlowToken());
  const [providerCapabilities, setProviderCapabilities] = useState<ProviderCapability[]>([]);
  const [pendingInvite, setPendingInvite] = useState("");
  const [devScreen, setDevScreen] = useState<DevScreen>(null);
  const [tailscaleReadiness, setTailscaleReadiness] = useState<TailscaleReadiness | null>(null);
  const [isRefreshingConnectivity, setIsRefreshingConnectivity] = useState(false);
  const [setupOpenError, setSetupOpenError] = useState<string | null>(null);
  const refreshConnectivityOnce = useRef(createSingleFlight());
  const [callTileSession, setCallTileSession] = useState<CallTileSessionState>(() =>
    createCallTileSessionState(),
  );
  // ── state ──────────────────────────────────────────────────
  /** Saved friends (Add Friend surface) — refreshed by FriendsPanel. */
  const [friends, setFriends] = useState<StoredFriend[]>([]);
  /**
   * Batch 9: the wizard's own reading. Held here rather than in the view so a
   * refresh, a stage action and the poll all write one source of truth, and so
   * the raw pasted Tailscale link never has to live in React state at all.
   */
  const [wizard, setWizard] = useState<OnboardingView | null>(null);
  const [wizardBusy, setWizardBusy] = useState<string | null>(null);
  const [wizardError, setWizardError] = useState<string | null>(null);
  /**
   * Batch 10: the access surface's own reading. The matrix is static data from
   * the Rust module; the plan and the revocation observation are per-session.
   */
  const [accessMatrix, setAccessMatrix] = useState<AccessMatrixView | null>(null);
  const [sharePlanView, setSharePlanView] = useState<SharePlanView | null>(null);
  const [revocation, setRevocation] = useState<RevocationView | null>(null);
  const [accessBusy, setAccessBusy] = useState<string | null>(null);
  const [accessError, setAccessError] = useState<string | null>(null);
  /** A friend invite that arrived via deep link — accepted by FriendsView. */
  const [pendingFriendInvite, setPendingFriendInvite] = useState<string | null>(null);
  const [firstRunDone, setFirstRunDone] = useState<boolean>(() => {
    try {
      return localStorage.getItem("mp_first_run_complete") === "1";
    } catch {
      return true; // storage unavailable → never block the app
    }
  });
  const [closePrompt, setClosePrompt] = useState<ClosePromptState>({
    visible: false,
    isHost: false,
  });
  /** Seconds since mount without a snapshot — drives the honest boot
   *  escalation when the runtime is unresponsive. */
  const [secondsWaiting, setSecondsWaiting] = useState(0);
  useEffect(() => {
    if (snapshot) return;
    const timer = window.setInterval(() => {
      setSecondsWaiting((value) => value + 1);
    }, 1_000);
    return () => {
      window.clearInterval(timer);
    };
  }, [snapshot]);
  /** §56: schedule ids the guest already answered (accepted or declined)
   *  — the banner never re-prompts for the same schedule. */
  const [answeredSchedules, setAnsweredSchedules] = useState<Set<string>>(new Set());
  /** M2B: the sync diagnostics panel must work in packaged test builds too,
   *  where no dev-preview query string exists — Alt+D toggles it (persisted),
   *  and ?debug still forces it in the dev preview. */
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(() => {
    if (typeof window === "undefined") return false;
    try {
      if (window.localStorage.getItem("mp.diagnostics") === "1") return true;
    } catch {
      // storage unavailable — fall back to the dev-preview query flag
    }
    return (
      developmentPreviewEnabled &&
      new URLSearchParams(window.location.search).has("debug")
    );
  });
  useEffect(() => {
    const handleDiagnosticsKey = (event: KeyboardEvent) => {
      if (!event.altKey || event.key.toLowerCase() !== "d") return;
      event.preventDefault();
      setDiagnosticsOpen((open) => {
        try {
          window.localStorage.setItem("mp.diagnostics", open ? "0" : "1");
        } catch {
          // storage unavailable — the toggle still works for this session
        }
        return !open;
      });
    };
    window.addEventListener("keydown", handleDiagnosticsKey);
    return () => {
      window.removeEventListener("keydown", handleDiagnosticsKey);
    };
  }, []);
  const debugHudEnabled = diagnosticsOpen;

  useEffect(() => {
    if (!developmentPreviewEnabled) return;
    const handlePreviewKey = (event: KeyboardEvent) => {
      if (!event.altKey || event.key < "1" || event.key > "6") return;
      const screens: Exclude<DevScreen, null>[] = [
        "HOME",
        "CREATE",
        "JOIN",
        "LOBBY",
        "READY",
        "CINEMA",
      ];
      setDevScreen(screens[Number(event.key) - 1] ?? null);
    };
    window.addEventListener("keydown", handlePreviewKey);
    return () => {
      window.removeEventListener("keydown", handlePreviewKey);
    };
  }, []);

  /**
   * Applies a CONFIRMED snapshot.
   *
   * Takes a non-null snapshot deliberately. This used to be
   * `if (next) setSnapshot(next)`, and that silent no-op was half of the
   * null-as-success bug: a failed command resolved to `null`, nothing was
   * applied, and the caller carried on as though it had worked. Failures now
   * reject, so there is nothing here to mistake for success.
   */
  const applySnapshot = useCallback(
    (next: AppSnapshot) => setSnapshot(next),
    [setSnapshot],
  );
  const chat = useRoomChat(snapshot, applySnapshot);

  /**
   * The single path for fire-and-forget snapshot commands: apply the confirmed
   * result, or make the failure visible. Every `void someCommand()` in this
   * shell routes through here, so none of them can fail silently.
   */
  const runSnapshotCommand = useCallback(
    (command: () => Promise<AppSnapshot>, fallbackMessage: string) => {
      void command()
        .then((next) => {
          // Ignore stale IPC completions, including their notice side effects.
          if (applySnapshot(next)) setCommandError(null);
        })
        .catch((error: unknown) => {
          const outcome = evaluateSnapshotOutcome(null, error, fallbackMessage);
          if (!outcome.ok) {
            setCommandError(outcome.message);
          }
        });
    },
    [applySnapshot],
  );

  /**
   * MP-02: runs a command that must SUCCEED before the UI moves on. The
   * follow-up runs only on a confirmed result; a failure is surfaced and the
   * navigation never happens.
   */
  const runConfirmedCommand = useCallback(
    (command: () => Promise<AppSnapshot>, followUp: () => void, fallbackMessage: string) => {
      void command()
        .then((result) => {
          const outcome = evaluateSnapshotOutcome(result, null, fallbackMessage);
          if (!outcome.ok) {
            setCommandError(outcome.message);
            return;
          }
          if (applySnapshot(outcome.snapshot)) followUp();
        })
        .catch((error: unknown) => {
          const outcome = evaluateSnapshotOutcome(null, error, fallbackMessage);
          if (!outcome.ok) {
            setCommandError(outcome.message);
          }
        });
    },
    [applySnapshot],
  );

  /**
   * MP-05: the user is changing where they want to be, so any in-flight
   * create/join attempt is abandoned — its late result must not drag them back.
   */
  const cancelCreate = useCallback(() => {
    createFlow.current.invalidate();
    const previous = activeCreate.current;
    activeCreate.current = null;
    setIsCreating(false);
    if (previous) void cancelOwnedParty(previous).catch(() => undefined);
  }, [setIsCreating]);

  const runOwnedCreate = useCallback(async (request: PartyCreationSource): Promise<boolean> => {
    cancelCreate();
    const id = newChatMessageId().replaceAll("-", "");
    activeCreate.current = id;
    setCreateError(null);
    setIsCreating(true);
    const current = () => activeCreate.current === id;
    try {
      const prepared = await createOwnedParty(id, request);
      if (!current()) return false;
      if (prepared.error || prepared.screen !== "LOBBY") {
        throw new Error(prepared.error ?? "Room unavailable.");
      }
      const accepted = await completeOwnedParty(id);
      if (!current()) return false;
      applySnapshot(accepted);
      setLocalScreen(null);
      return true;
    } catch (error) {
      if (current()) setCreateError(createRoomErrorMessage(error));
      void cancelOwnedParty(id).catch(() => undefined);
      return false;
    } finally {
      if (current()) {
        activeCreate.current = null;
        setIsCreating(false);
      }
    }
  }, [applySnapshot, cancelCreate, setIsCreating]);

  const abandonFlows = useCallback(() => {
    cancelCreate();
    joinFlow.current.invalidate();
  }, [cancelCreate]);

  const nativeInvites = useNativeInvites();

  const openJoinWithInvite = async (rawInvite: string) => {
    abandonFlows();
    const route = routeInviteTarget(classifyInviteLink(rawInvite));
    if (route.screen === "JOIN") {
      // Keep the native queue intact if navigation fails.
      if (!applySnapshot(await showJoinPartyForInvite())) {
        throw new Error("The room changed while opening this invitation.");
      }
      setCallTileSession(createCallTileSessionState());
      rememberPendingRoomInvite(route.remember);
    }
    setDevScreen(null);
    setLocalScreen(route.screen === "FRIENDS" ? "FRIENDS" : null);
    setPendingInvite(route.roomInvite);
    setJoinError(route.error);
    setJoinFailureCode(null);
    setPendingFriendInvite(route.friendInvite);
  };

  useEffect(() => {
    void getProviderCapabilities().then(setProviderCapabilities);
  }, []);

  // (§10/§11): First Run shows until the user continues once.
  useEffect(() => {
    if (!firstRunDone) {
      setLocalScreen("FIRST_RUN");
    }
  }, [firstRunDone]);

  // (§53)/(§57): upcoming schedules, their media titles and preload progress
  // moved into one hook (M3C) — they always move together.
  const isHomeVisible =
    snapshot?.screen === "HOME" && localScreen === null && devScreen === null;
  const { upcoming, upcomingState, preloadProgress, mediaName, refreshUpcoming } = useUpcomingSchedules({
    homeVisible: isHomeVisible,
    media: snapshot?.media ?? null,
    transfer: snapshot?.transfer ?? null,
  });

  // M9B: interrupted parties. The backend records them when the room closes;
  // this only reads them back (and hides ones the user removed).
  const [resumeCandidates, setResumeCandidates] = useState<ResumeView[]>([]);
  const [resumingSessionId, setResumingSessionId] = useState<string | null>(null);
  useEffect(() => {
    if (!isHomeVisible) return;
    let cancelled = false;
    void refreshContinueWatching()
      .then((views) => {
        if (!cancelled) setResumeCandidates(views);
      })
      .catch(() => {
        // An empty shelf is the honest fallback: nothing to offer.
        if (!cancelled) setResumeCandidates([]);
      });
    return () => {
      cancelled = true;
    };
  }, [isHomeVisible]);

  const resumeCandidate = useCallback(
    (candidate: ResumeView) => {
      if (!candidate.canResume || resumingSessionId) return;
      if (candidate.sourceKind === "directVideo") {
        setCreateError(null);
        setDevScreen(null);
        setProviderResume(null);
        setDirectResumeId(candidate.sessionId);
        setCreateSourceDefault("link");
        setLocalScreen("CREATE_PARTY");
        return;
      }
      setResumingSessionId(candidate.sessionId);
      if (["provider", "companion", "youtube"].includes(candidate.sourceKind)) {
        const intent = createFlow.current.begin();
        void getProviderResume(candidate.sessionId).then((saved) => {
          if (!createFlow.current.isCurrent(intent)) return;
          setCommandError(null);
          setCreateError(null);
          setDevScreen(null);
          setCreateSourceDefault("stream");
          setDirectResumeId(null);
          setProviderResume(saved);
          setLocalScreen("CREATE_PARTY");
        }).catch((cause: unknown) => {
          if (!createFlow.current.isCurrent(intent)) return;
          const outcome = evaluateSnapshotOutcome(null, cause, "Saved title unavailable.");
          if (!outcome.ok) setCommandError(outcome.message);
        }).finally(() => {
          setResumingSessionId((current) => current === candidate.sessionId ? null : current);
        });
        return;
      }
      const source: PartyCreationSource | null = candidate.sourceKind === "localFile"
        ? { source: "localResume", sessionId: candidate.sessionId }
        : candidate.sourceKind === "website" || candidate.sourceKind === "link"
          ? { source: "manualWebsite" } : null;
      if (!source) {
        setCommandError("No saved source.");
        setResumingSessionId(null);
        return;
      }
      setProviderResume(null);
      setDirectResumeId(null);
      setCreateSourceDefault("local");
      setLocalScreen("CREATE_PARTY");
      void runOwnedCreate(source).finally(() => {
        setResumingSessionId((current) => current === candidate.sessionId ? null : current);
      });
    },
    [resumingSessionId, runOwnedCreate],
  );

  const dismissResumeCandidate = useCallback((sessionId: string) => {
    setResumeCandidates((current) => current.filter((item) => item.sessionId !== sessionId));
    void dismissContinueWatching(sessionId).catch(() => {
      // Re-adding the card on the next refresh is the worst case.
    });
  }, []);

  const clearResumeCandidates = useCallback(() => {
    setResumeCandidates([]);
    void clearContinueWatching().catch(() => {
      // Re-adding the cards on the next refresh is the worst case.
    });
  }, []);

  // §69: window-close-during-party prompt. In a party, closing asks first —
  // Leave vs End-For-Everyone (host) vs just Leave (guest). The Tauri
  // window can't be intercepted from the renderer, so this fires on the
  // app's own close affordances; the OS-level close is handled by the
  // backend's graceful teardown (earlier call work).
  useEffect(() => {
    const inParty =
      snapshot?.screen === "CINEMA" ||
      snapshot?.screen === "LOBBY" ||
      snapshot?.screen === "READY_CHECK";
    if (inParty && !closePrompt.visible) {
      const beforeUnload = (event: BeforeUnloadEvent) => {
        event.preventDefault();
      };
      window.addEventListener("beforeunload", beforeUnload);
      return () => {
        window.removeEventListener("beforeunload", beforeUnload);
      };
    }
    return undefined;
  }, [snapshot?.screen, closePrompt.visible]);

  // ── sleep/wake + network-change revalidation hooks ────
  // SLEEP_WAKE: the OS hiding the window (lid close, sleep) followed by a
  // visible return after a real gap means clocks/buffers/devices must be
  // revalidated — the modeled plan pauses playback for both and rechecks
  // (§14: never risk desync on stale state). M3C: the listeners moved to
  // usePartyRevalidation; this computes the in-party gate and the single
  // revalidation callback the two effects share.
  const inParty =
    snapshot?.screen === "CINEMA" ||
    snapshot?.screen === "LOBBY" ||
    snapshot?.screen === "READY_CHECK";
  const revalidateParty = useCallback(
    (event: PartyFailureEvent, message: string) => {
      runSnapshotCommand(() => handleFailureEvent(event), message);
    },
    [runSnapshotCommand],
  );
  usePartyRevalidation(inParty, revalidateParty);

  const requestLeaveOrEnd = useCallback(() => {
    const isHost = snapshot?.room.role === "HOST";
    setClosePrompt({ visible: true, isHost });
  }, [snapshot?.room.role]);

  const completeFirstRun = useCallback(() => {
    try {
      localStorage.setItem("mp_first_run_complete", "1");
    } catch {
      /* storage unavailable — the session flag still clears */
    }
    setFirstRunDone(true);
    setLocalScreen(null);
  }, []);

  const refreshConnectivity = useCallback(async () => {
    await refreshConnectivityOnce.current(async () => {
      setIsRefreshingConnectivity(true);
      try {
        setTailscaleReadiness(await getTailscaleReadiness());
      } finally {
        setIsRefreshingConnectivity(false);
      }
    });
  }, []);

  const openSetup = useCallback((action: TailscaleSetupAction) => {
    void openTailscaleSetup(action).then((message) => {
      setSetupOpenError(message);
    });
  }, []);

  useEffect(() => {
    void refreshConnectivity();
  }, [refreshConnectivity]);

  const tailscaleReady = tailscaleReadiness !== null && isTailscaleReady(tailscaleReadiness.state);

  useEffect(() => {
    // Poll connectivity continuously. A slower cadence while READY keeps the
    // setup gate truthful for READY → STOPPED transitions without hammering
    // the backend; a fast cadence while not READY lets the app unlock the
    // moment Tailscale becomes usable.
    const interval = setInterval(() => {
      void refreshConnectivity();
    }, pollIntervalMs(tailscaleReady));
    return () => {
      clearInterval(interval);
    };
  }, [tailscaleReady, refreshConnectivity]);

  const goHome = () => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setLocalScreen(null);
    setCreateError(null);
    setJoinError(null);
    setJoinFailureCode(null);
    setPendingInvite("");
    setPendingFriendInvite(null);
    setCallTileSession(createCallTileSessionState());
    runSnapshotCommand(showHome, "Movie Party could not return to the home screen.");
  };

  const goCreateParty = (source?: "local" | "stream") => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setCreateError(null);
    setCallTileSession(createCallTileSessionState());
    setCreateSourceDefault(source ?? null);
    setProviderResume(null);
    setDirectResumeId(null);
    setLocalScreen("CREATE_PARTY");
  };

  // navigation helpers.
  const goSettings = (phone = false) => {
    setOpenPhoneSettings(phone);
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setLocalScreen("SETTINGS");
  };

  const goSchedule = (prefill: { ref: string; label: string } | null = null) => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setSchedulePrefill(prefill);
    setEditingScheduleId(null);
    setLocalScreen("SCHEDULE");
  };

  const goFriends = () => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setLocalScreen("FRIENDS");
  };

  const goWatchlist = () => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setLocalScreen("WATCHLIST");
  };

  const goDiscover = () => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setLocalScreen("DISCOVER");
  };

  /** One in-flight wizard action at a time; any failure stays readable. */
  const runWizard = useCallback(async (action: string, call: () => Promise<OnboardingView>) => {
    setWizardBusy(action);
    setWizardError(null);
    try {
      setWizard(await call());
    } catch (error) {
      setWizardError(commandErrorMessage(error, "The wizard could not complete this step."));
    } finally {
      setWizardBusy(null);
    }
  }, []);

  const pasteWizardLink = useCallback(async (link: string) => {
    setWizardBusy("paste");
    setWizardError(null);
    try {
      // The backend keeps the link in memory only; the shell never stores it.
      await onboardingPasteShareLink(link);
      setWizard(await fetchOnboardingView());
    } catch (error) {
      setWizardError(commandErrorMessage(error, "The wizard could not complete this step."));
    } finally {
      setWizardBusy(null);
    }
  }, []);

  const copyWizardPackage = useCallback(async () => {
    setWizardBusy("package");
    setWizardError(null);
    try {
      const pkg = await onboardingInvitationPackage();
      // A rejection here (no clipboard permission in the webview) lands in the
      // same catch as every other wizard failure, with readable copy.
      await navigator.clipboard.writeText(pkg.text);
    } catch (error) {
      setWizardError(commandErrorMessage(error, "The wizard could not complete this step."));
    } finally {
      setWizardBusy(null);
    }
  }, []);

  const loadAccessMatrix = useCallback(async () => {
    try {
      setAccessMatrix(await tailscaleAccessMatrix());
    } catch (error) {
      setAccessError(commandErrorMessage(error, "Couldn't read what Movie Party may do in Tailscale."));
    }
  }, []);

  const planShare = useCallback(async (recipient: string, lifetimeDays: number) => {
    setAccessBusy("plan");
    setAccessError(null);
    try {
      setSharePlanView(await tailscaleSharePlan(recipient, lifetimeDays));
    } catch (error) {
      setSharePlanView(null);
      setAccessError(commandErrorMessage(error, "That plan couldn't be prepared."));
    } finally {
      setAccessBusy(null);
    }
  }, []);

  const checkRevocation = useCallback(async () => {
    if (!wizard) return;
    setAccessBusy("revocation");
    setAccessError(null);
    try {
      setRevocation(await tailscaleRevocationState(wizard.peerKey));
    } catch (error) {
      setAccessError(commandErrorMessage(error, "Couldn't read the share state."));
    } finally {
      setAccessBusy(null);
    }
  }, [wizard]);

  const openAccessConsole = useCallback(async (action: DestructiveActionId) => {
    setAccessError(null);
    try {
      // Opening Tailscale's own page is the whole action; Movie Party performs
      // no write and does not claim one afterwards.
      await tailscaleOpenConsole(action);
    } catch (error) {
      setAccessError(commandErrorMessage(error, "Tailscale's page couldn't be opened."));
    }
  }, []);

  const removeFriendLocally = useCallback(async () => {
    if (!wizard) return;
    setAccessError(null);
    try {
      await removeFriendTrust(wizard.peerKey);
      await runWizard("refresh", fetchOnboardingView);
    } catch (error) {
      setAccessError(commandErrorMessage(error, "The friend couldn't be removed."));
    }
  }, [wizard, runWizard]);

  const goOnboarding = () => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setLocalScreen("ONBOARDING");
    setSharePlanView(null);
    setRevocation(null);
    setAccessError(null);
    void runWizard("refresh", fetchOnboardingView);
    void loadAccessMatrix();
  };

  /**
   * F39: cancel a pending schedule. The backend command already existed and
   * was registered, but nothing in the UI could reach it — so "Cancelled" was
   * a persisted state no user action could produce. Refreshing afterwards
   * drops the cancelled row from Upcoming, so reopening the app cannot
   * resurrect it.
   */
  const [scheduleNotice, setScheduleNotice] = useState("");
  const [scheduleActionBusy, setScheduleActionBusy] = useState(false);
  const scheduleAction = useRef(false);
  const runScheduleAction = useCallback(async (scheduleId: string, kind: "delete" | "cancel") => {
    if (scheduleAction.current) return;
    scheduleAction.current = true;
    setScheduleNotice("");
    setScheduleActionBusy(true);
    try {
      const mutate = kind === "delete" ? deleteScheduleCommand : cancelAndBroadcastSchedule;
      if (await mutate(scheduleId)) {
        await refreshUpcoming();
      } else {
        setScheduleNotice(`Could not ${kind} that screening. Try again.`);
      }
    } finally {
      scheduleAction.current = false;
      setScheduleActionBusy(false);
    }
  }, [refreshUpcoming]);

  // MP-068: edit opens the schedule form in edit mode for that id.
  const editSchedule = useCallback((scheduleId: string) => {
    abandonFlows();
    setCommandError(null);
    setDevScreen(null);
    setSchedulePrefill(null);
    setEditingScheduleId(scheduleId);
    setLocalScreen("SCHEDULE");
  }, [abandonFlows]);

  // Media naming for Upcoming cards — the snapshot's live media when it
  // matches, else a stored cache entry name, else the honest raw id.
  // §56: the guest's pending schedule accept — shown until answered.
  const pendingGuestSchedule =
    snapshot?.pendingGuestSchedule != null &&
    !answeredSchedules.has(snapshot.pendingGuestSchedule.scheduleId)
      ? snapshot.pendingGuestSchedule
      : null;

  // §52: the post-party retention question (guest with transferred media).
  const retentionPrompt = snapshot?.retentionPrompt ?? null;

  const mediaNameFor = (mediaId: string): string => {
    if (snapshot?.media?.mediaId === mediaId) {
      return snapshot.media.filename;
    }
    // Self-contained schedules may reference a picked file path — show
    // its readable remembered name instead of the raw path.
    const recent = listRecentMedia(localStorageOrNull());
    const hit = recent.find((entry) => entry.path === mediaId);
    if (hit != null) return hit.name;
    return mediaName(mediaId);
  };

  const createParty = (request: CreatePartyRequest): Promise<boolean> => {
    if (request.source === "manualWebsite" || request.source === "youtube") return runOwnedCreate(request);
    const source = request.source === "local" ? request.mediaPath?.trim() : request.url.trim();
    if (!source || (request.source === "provider" && request.mode !== "PROVIDER_SYNC")) {
      setCreateError(!source ? "Choose a movie or link." : "Provider capture is not supported.");
      return Promise.resolve(false);
    }
    return runOwnedCreate(request.source === "local" ? { source: "local", mediaPath: source }
      : request.source === "link" ? { source: "link", url: source, resumeId: request.resumeId }
      : { source: "provider", providerId: request.providerId, url: source, selectionKey: request.selectionKey, resumeId: request.resumeId });
  };



  const goJoinParty = () => {
    setDevScreen(null);
    setLocalScreen(null);
    setJoinError(null);
    setJoinFailureCode(null);
    setPendingInvite("");
    setCallTileSession(createCallTileSessionState());
    runSnapshotCommand(showJoinParty, "Movie Party could not open the join screen.");
  };

  const submitJoin = async (inviteCode: string): Promise<boolean> => {
    const parsed = parseMoviePartyInvite(inviteCode);
    if (!parsed.ok) {
      setJoinError(parsed.message);
      setJoinFailureCode(null);
      return false;
    }

    setPendingInvite(parsed.invite);
    setJoinError(null);
    setJoinFailureCode(null);
    setIsJoining(true);
    // MP-05: same ownership rule as createParty — a result that arrives after
    // the user has moved on must not move them back.
    const token = joinFlow.current.begin();
    try {
      const next = await joinParty(parsed.invite);
      if (!joinFlow.current.isCurrent(token)) return false;
      if (next.screen !== "LOBBY") {
        applySnapshot(next);
        setJoinError(next.error ?? "Movie Party could not join that invite.");
        return false;
      }

      applySnapshot(next);
      return true;
    } catch (error) {
      if (!joinFlow.current.isCurrent(token)) return false;
      setJoinFailureCode(error instanceof BackendCommandError ? error.code : null);
      setJoinError(joinFailureMessage(error));
      return false;
    } finally {
      setIsJoining(false);
    }
  };

  const goReadyCheck = () => {
    runSnapshotCommand(markReady, "Movie Party could not mark this device ready.");
  };

  const goCinema = () => {
    runSnapshotCommand(enterCinema, "Movie Party could not enter the cinema.");
  };

  const handleToggleSharedControls = (enabled: boolean) => {
    runSnapshotCommand(
      () => setSharedControls(enabled),
      "Movie Party could not change who can control playback.",
    );
  };

  /**
   * MP-02: navigate Home only once the backend has CONFIRMED the party ended.
   *
   * This used to be `void leaveParty().then((ended) => { applySnapshot(ended);
   * void showHome().then(applySnapshot); })`. `leaveParty` resolved to `null` on
   * failure while `applySnapshot(null)` was a silent no-op, so a FAILED leave
   * still navigated Home: the user landed on the home screen with the room
   * possibly still live, and nothing anywhere said the leave had failed.
   */
  const confirmEndParty = () => {
    setCommandError(null);
    runConfirmedCommand(
      leaveParty,
      () => {
        runSnapshotCommand(showHome, "Movie Party could not return to the home screen.");
      },
      "Movie Party could not end the party.",
    );
  };

  /**
   * F55: the routing decision lives in `resolveAppScreen`, a pure function
   * with its own tests. The branches below keep their original order and
   * bodies — only the conditions read from the resolved screen — so this is a
   * behaviour-preserving extraction, not a rewrite of the shell.
   */
  const appScreen = resolveAppScreen({
    hasSnapshot: snapshot != null,
    secondsWaiting,
    hasTailscaleReadiness: tailscaleReadiness != null,
    tailscaleReady,
    joinFailureCode,
    localScreen,
    devScreen,
    closePromptVisible: closePrompt.visible,
    backendScreen: snapshot?.screen ?? "",
  });

  const modes = useRoomModes(snapshot, setSnapshot, roomCall.suspend);
  const roomModes = modes.active ? <RoomModeControls modes={modes} /> : null;
  const queuedInvite = nativeInvites.next;
  const showNewInvite = queuedInvite !== undefined && firstRunDone && tailscaleReady
    && snapshot !== null && retentionPrompt === null
    && appScreen !== "JOIN_PARTY" && appScreen !== "PARTNER_CONNECT" && appScreen !== "FRIENDS"
    && appScreen !== "END_PARTY_CONFIRM" && appScreen !== "CLOSE_PROMPT"
    && !isCreating && !isJoining;
  const currentRoom = snapshot && snapshot.room.roomId !== null && snapshot.room.active === true
    ? { id: snapshot.room.roomId, generation: snapshot.sessionGeneration, isHost: snapshot.room.role === "HOST" }
    : null;
  const localDeviceId = snapshot?.participants[0]?.id;
  const review = showNewInvite ? describeNativeInvite(queuedInvite.url, currentRoom, localDeviceId) : null;
  const inviteNotice = pendingInviteNotice(queuedInvite !== undefined, firstRunDone, tailscaleReady);

  return (
    <>
      {renderScreen()}
      {modes.active && (modes.ghost || modes.privacy) &&
        appScreen !== "LOBBY" && appScreen !== "READY_CHECK" && appScreen !== "CINEMA" &&
        <div className="room-mode-cinema"><RoomModeControls modes={modes} /></div>}
      {queuedInvite && review ? (
        <IncomingInvitation
          key={queuedInvite.id}
          title={review.title}
          description={review.description}
          openLabel={review.openLabel}
          onDismiss={() => nativeInvites.acknowledge(queuedInvite.id)}
          onOpen={async () => {
            // The link may have expired while the review dialog was open.
            const fresh = describeNativeInvite(queuedInvite.url, currentRoom, localDeviceId);
            if (fresh.openLabel === null) throw new InviteReviewNotice(fresh.description);
            if (currentRoom) {
              // Preview can reject expiry, self links, or a locally known
              // revocation without leaving the current party. Remote
              // revocation still needs the issuer's normal signed decision.
              if (fresh.route.screen === "FRIENDS") {
                await checkFriendBeforeSwitch(fresh.route.friendInvite, previewFriendInvite);
              }
              const ended = await leavePartyForInvite(currentRoom.id, currentRoom.generation);
              applySnapshot(ended);
              // Keep the new link queued until the previous party's file
              // retention decision has been answered.
              if (ended.retentionPrompt) return;
            }
            await openJoinWithInvite(queuedInvite.url);
            await nativeInvites.acknowledge(queuedInvite.id);
          }}
        />
      ) : null}
    </>
  );

  function renderScreen() {
  if (!snapshot) {
    // Boot escalation: honest copy instead of an eternal spinner. The
    // runtime normally answers in well under a second; anything past
    // 8 s is a real fault the user should know about, not sit through.
    return appScreen === "BOOT_SLOW" ? (
      <LoadingState
        title="Movie Party is taking longer than usual"
        message="The local runtime has not responded yet. If this screen stays for more than a minute, restart the app."
      />
    ) : (
      <LoadingState title="Starting Movie Party" message="Connecting to the local app runtime." />
    );
  }

  if (!tailscaleReadiness) {
    return (
      <LoadingState
        title="Checking private connection"
        message="Verifying Tailscale on this device."
      />
    );
  }

  if (appScreen === "TAILSCALE_SETUP") {
    return (
      <TailscaleSetupView
        inviteNotice={inviteNotice}
        readiness={tailscaleReadiness}
        isRefreshing={isRefreshingConnectivity}
        openError={setupOpenError}
        onRefresh={() => {
          setSetupOpenError(null);
          void refreshConnectivity();
        }}
        onOpenSetup={openSetup}
      />
    );
  }

  if (appScreen === "PARTNER_CONNECT") {
    return (
      <PartnerConnectView
        isRetrying={isJoining}
        onRetry={() => {
          if (pendingInvite) {
            void submitJoin(pendingInvite);
          }
        }}
        onOpenHelp={() => {
          void openTailscaleSetup("PARTNER_HELP");
        }}
        // Escape hatch (F4): reuse the canonical home path, which clears the
        // join error, the MP-NET-TS-005 failure code and the pending invite —
        // so leaving here cannot leave stale join state behind. Retrying
        // still goes through the backend, so this never bypasses the
        // Tailscale onboarding the join requires.
        onCancel={goHome}
      />
    );
  }

  if (appScreen === "HOME")
    return (
      <>
        <HomeView
          onCreate={goCreateParty}
          onJoin={goJoinParty}
          upcoming={upcoming}
          preloadProgress={preloadProgress}
          mediaNameById={mediaNameFor}
          onOpenSettings={() => { goSettings(); }}
          onOpenPhone={() => { goSettings(true); }}
          onOpenSchedule={() => {
            goSchedule();
          }}
          onOpenFriends={goFriends}
          onOpenWatchlist={goWatchlist}
          onOpenDiscover={goDiscover}
          onCancelSchedule={(id) => { void runScheduleAction(id, "cancel"); }}
          upcomingState={upcomingState}
          onRefreshUpcoming={() => { void refreshUpcoming(); }}
          scheduleNotice={scheduleNotice}
          commandError={commandError}
          scheduleActionBusy={scheduleActionBusy}
          onEditSchedule={editSchedule}
          onDeleteSchedule={(id) => { void runScheduleAction(id, "delete"); }}
          resumeCandidates={resumeCandidates}
          resumingSessionId={resumingSessionId}
          onResume={resumeCandidate}
          onDismissResume={dismissResumeCandidate}
          onClearResume={clearResumeCandidates}
        />
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );

  // (§10/§11): First Run — one-time welcome + truthful checks.
  if (appScreen === "FIRST_RUN") {
    return <FirstRunView inviteNotice={inviteNotice} onContinue={completeFirstRun} />;
  }

  // (§55–§62): Settings — always reachable from the shell.
  if (appScreen === "SETTINGS") {
    return (
      <>
        <ErrorBoundary onBack={goHome}>
          <Suspense fallback={<LoadingState title="Opening settings" message="Loading your settings." />}>
            <SettingsView snapshot={snapshot} onBack={goHome} onSnapshot={applySnapshot} showPhone={openPhoneSettings} />
          </Suspense>
        </ErrorBoundary>
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );
  }

  // (§18/§19): Schedule form.
  if (appScreen === "SCHEDULE") {
    return (
      <>
        <ScheduleView
          snapshot={snapshot}
          onBack={() => {
            setSchedulePrefill(null);
            setEditingScheduleId(null);
            goHome();
          }}
          onScheduled={() => {
            setSchedulePrefill(null);
            setEditingScheduleId(null);
            setLocalScreen(null);
            void refreshUpcoming();
          }}
          friends={friends}
          initialMedia={schedulePrefill}
          editing={
            editingScheduleId
              ? (upcoming.find((schedule) => schedule.scheduleId === editingScheduleId) ?? null)
              : null
          }
        />
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );
  }

  // Friends — the invite-link surface (share a QR, friends land here).
  if (appScreen === "FRIENDS") {
    return (
      <>
        <FriendsView
          onBack={goHome}
          onOpenOnboarding={goOnboarding}
          friends={friends}
          onFriendsChanged={setFriends}
          pendingInvite={pendingFriendInvite}
          onPendingInviteConsumed={() => {
            setPendingFriendInvite(null);
          }}
          readiness={tailscaleReadiness}
          onRecheckNetwork={() => {
            void refreshConnectivity();
          }}
        />
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );
  }

  // M12: Discover — recommendations, shared history, statistics, playlists.
  if (appScreen === "DISCOVER") {
    return (
      <>
        <ErrorBoundary onBack={goHome}>
          <Suspense fallback={<LoadingState title="Opening Discover" message="Loading recommendations." />}>
            <DiscoverView onBack={goHome} />
          </Suspense>
        </ErrorBoundary>
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );
  }

  // M9B: the shared watchlist — propose movies for future movie nights.
  if (appScreen === "WATCHLIST") {
    return (
      <>
        <WatchlistView
          onBack={goHome}
          onSchedule={(entry) => {
            // M19A: carry the entry the user tapped into the schedule form.
            // Only a local media id is a usable movie reference; an online
            // entry has none, so it opens the form unprefilled as before.
            goSchedule(
              entry.mediaId ? { ref: entry.mediaId, label: entry.title } : null,
            );
          }}
        />
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );
  }

  // Batch 9: the guided friend + Tailscale wizard.
  if (appScreen === "ONBOARDING") {
    return (
      <>
        <OnboardingWizardView
          view={wizard}
          friends={friends}
          busy={wizardBusy}
          error={wizardError}
          onBack={goHome}
          onStart={(peerKey, side) => {
            void runWizard("start", () => onboardingBegin(peerKey, side));
          }}
          onSetSide={(side) => {
            void runWizard("side", () => onboardingSetSide(side));
          }}
          onChooseMethod={(method) => {
            void runWizard("method", () => onboardingChooseMethod(method));
          }}
          onOpenAdmin={() => {
            void runWizard("admin", onboardingOpenAdmin);
          }}
          onPasteShareLink={(link) => {
            void pasteWizardLink(link);
          }}
          onOpenShareLink={() => {
            void runWizard("openLink", async () => {
              await onboardingOpenShareLink();
              return fetchOnboardingView();
            });
          }}
          onRefresh={() => {
            void runWizard("refresh", onboardingRefresh);
          }}
          onCheckReachability={() => {
            void runWizard("reachability", onboardingCheckReachability);
          }}
          onReportLinkExpired={() => {
            void runWizard("expired", onboardingReportLinkExpired);
          }}
          onCopyPackage={() => {
            void copyWizardPackage();
          }}
          access={{
            matrix: accessMatrix,
            plan: sharePlanView,
            revocation,
            busy: accessBusy,
            error: accessError,
            onPlan: (recipient, lifetimeDays) => {
              void planShare(recipient, lifetimeDays);
            },
            onOpenConsole: (action) => {
              void openAccessConsole(action);
            },
            onCheckRevocation: () => {
              void checkRevocation();
            },
            onRemoveFriend: () => {
              void removeFriendLocally();
            },
          }}
          onFinish={() => {
            // Leaving the wizard forgets the session, and with it any pasted link.
            void onboardingCancel().catch(() => undefined);
            setWizard(null);
            goHome();
          }}
        />
        {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      </>
    );
  }

  // §69: window-close-during-party — host decides End-For-Everyone vs Leave.
  if (appScreen === "CLOSE_PROMPT") {
    return (
      <EndPartyConfirmView
        // F6: the role was already tracked here but never passed through, so a
        // guest was shown the host-only "End for everyone" wording.
        isHost={closePrompt.isHost}
        onCancel={() => {
          setClosePrompt({ visible: false, isHost: false });
        }}
        onConfirm={() => {
          setClosePrompt({ visible: false, isHost: false });
          void leaveParty().then((next) => {
            applySnapshot(next);
          });
        }}
      />
    );
  }

  if (appScreen === "CREATE_PARTY") {
    return (
      <CreatePartyView
        isCreating={isCreating}
        error={createError ?? snapshot.error}
        initialSource={createSourceDefault ?? undefined}
        providerResume={providerResume}
        directResumeId={directResumeId}
        providerCapabilities={providerCapabilities}
        onBack={goHome}
        onCreateParty={createParty}
      />
    );
  }

  if (appScreen === "JOIN_PARTY") {
    return (
      <JoinPartyView
        isJoining={isJoining}
        error={joinError ?? snapshot.error}
        initialInvite={pendingInvite}
        onBack={goHome}
        onJoin={submitJoin}
      />
    );
  }

  const movieRetry = snapshot.room.role === "GUEST" && /^MP-RENDITION-00[178]\b/.test(snapshot.error ?? "")
    ? <aside className="media-recovery-banner" role="alert">
        <span>{commandError ?? snapshot.error}</span>
        <button type="button" className="mp-input" onClick={() => {
          runSnapshotCommand(retryGuestMovie, "Movie recovery failed.");
        }}>Retry movie</button>
      </aside> : null;

  if (appScreen === "LOBBY") {
    return (
      <>
        <LobbyView
          key={snapshot.sessionGeneration}
          snapshot={snapshot}
          chat={chat}
          onBack={goHome}
          onReady={goReadyCheck}
          onCinema={goCinema}
          onToggleSharedControls={handleToggleSharedControls}
          onSnapshot={applySnapshot}
          error={commandError}
          call={roomCall}
          roomModes={roomModes}
          callTileSession={callTileSession}
          onCallTileSessionChange={setCallTileSession}
          friends={friends}
        />
        {movieRetry}
        {pendingGuestSchedule != null ? (
          <GuestScheduleAccept
            scheduleId={pendingGuestSchedule.scheduleId}
            scheduledStartUtcMs={pendingGuestSchedule.scheduledStartUtcMs}
            onAnswered={() => {
              setAnsweredSchedules((current) => {
                const next = new Set(current);
                next.add(pendingGuestSchedule.scheduleId);
                return next;
              });
            }}
          />
        ) : null}
      </>
    );
  }

  if (appScreen === "READY_CHECK") {
    return (
      <>
      <ReadyCheckView
        snapshot={snapshot}
        onRetryReady={goReadyCheck}
        onRequestCountdown={() => {
          runSnapshotCommand(
            requestPlayCountdown,
            "Movie Party could not start the countdown. Try again.",
          );
        }}
        onStarted={goCinema}
        onBack={() => {
          runSnapshotCommand(backToLobby, "Movie Party could not return to the lobby.");
        }}
        error={commandError}
        call={roomCall}
        roomModes={roomModes}
        callTileSession={callTileSession}
        onCallTileSessionChange={setCallTileSession}
      />
      {movieRetry}
      </>
    );
  }

  if (appScreen === "CINEMA") {
    return (
      <>
      <CinemaView
        key={snapshot.sessionGeneration}
        snapshot={snapshot}
        chat={chat}
        onSnapshot={setSnapshot}
        onLeave={requestLeaveOrEnd}
        call={roomCall}
        roomModes={modes.active ? <RoomModeControls modes={modes} fullscreen /> : null}
        callTileSession={callTileSession}
        onCallTileSessionChange={setCallTileSession}
      />
      {movieRetry}
      </>
    );
  }

  if (appScreen === "END_PARTY_CONFIRM") {
    return (
      <EndPartyConfirmView
        isHost={snapshot.room.role === "HOST"}
        onCancel={goCinema}
        onConfirm={confirmEndParty}
        error={commandError}
      />
    );
  }

  // §52: the retention question renders over the post-party HOME screen —
  // it is the one modal that legitimately interrupts because the party is
  // over and the cache decision is owed. (devScreen HOME is handled above.)
  return (
    <>
      <HomeView
        onCreate={goCreateParty}
        onJoin={goJoinParty}
        upcoming={upcoming}
        preloadProgress={preloadProgress}
        mediaNameById={mediaNameFor}
        onOpenSettings={() => { goSettings(); }}
        onOpenPhone={() => { goSettings(true); }}
        onOpenSchedule={() => {
          goSchedule();
        }}
        onOpenFriends={goFriends}
        onOpenWatchlist={goWatchlist}
        onOpenDiscover={goDiscover}
        onCancelSchedule={(id) => { void runScheduleAction(id, "cancel"); }}
        upcomingState={upcomingState}
        onRefreshUpcoming={() => { void refreshUpcoming(); }}
        scheduleNotice={scheduleNotice}
        commandError={commandError}
        scheduleActionBusy={scheduleActionBusy}
        onEditSchedule={editSchedule}
        onDeleteSchedule={(id) => { void runScheduleAction(id, "delete"); }}
        resumeCandidates={resumeCandidates}
        resumingSessionId={resumingSessionId}
        onResume={resumeCandidate}
        onDismissResume={dismissResumeCandidate}
        onClearResume={clearResumeCandidates}
      />
      {debugHudEnabled ? <DebugHud snapshot={snapshot} /> : null}
      {retentionPrompt != null ? (
        <RetentionPrompt
          mediaId={retentionPrompt.mediaId}
          filename={retentionPrompt.filename}
          onDecided={() => {
            runSnapshotCommand(showHome, "Movie Party could not return to the home screen.");
          }}
        />
      ) : null}
    </>
  );
  }
}

function createRoomErrorMessage(error: unknown): string {
  const fallback = "Movie Party could not create the room.";
  const providerMessage = providerSessionErrorMessage(error);
  if (providerMessage) return providerMessage;
  if (error instanceof BackendCommandError) {
    if (error.code.startsWith("MP-DIRECT-")) return commandErrorMessage(error, fallback);
    if (error.code === "MP-NET-TS-001")
      return "Install Tailscale before creating a private cinema.";
    if (error.code === "MP-NET-TS-002")
      return "Sign in to Tailscale before creating a private cinema.";
    if (error.code === "MP-NET-TS-003")
      return "Tailscale is not running on this device. Open the Tailscale app and start it.";
    if (error.code === "MP-NET-TS-004")
      return "Tailscale is connected but has no private address Movie Party can use. Check its network.";
    if (error.code === "MP-NET-TS-006")
      return "Tailscale is off. Open the Tailscale app and turn it on.";
    // Provider-flow failures. These were previously shown as the raw backend
    // string (or the generic fallback), which told the user nothing actionable.
    if (error.code === "MP-PROVIDER-002")
      return "That page does not belong to the selected provider. Open the provider again, sign in, then create the party.";
    if (error.code === "MP-PROVIDER-003")
      return "Open the provider browser first, then create the party.";
    if (error.code === "MP-PROVIDER-004")
      return "Finish signing in and open the movie in the provider window before creating the party.";
    if (error.code === "MP-CAPTURE-001")
      return "Provider Shared is experimental and unavailable. Use Provider Sync mode.";
  }
  if (!developmentPreviewEnabled) {
    return fallback;
  }

  return commandErrorMessage(error, fallback);
}

function joinFailureMessage(error: unknown): string {
  if (error instanceof BackendCommandError) {
    if (error.message.includes("DIRECT_VIDEO_UPDATE_REQUIRED")) return "Update Movie Party to join this video link room.";
    if (error.code === "MP-ROOM-001") {
      return "That invite is invalid, expired, or incomplete. Ask the host to copy a fresh invite.";
    }
    if (error.code === "MP-ROOM-018") {
      return "You cannot join a party from your own invitation.";
    }
    if (error.code.startsWith("MP-NET-")) {
      if (error.code === "MP-NET-TS-005") {
        // M9A: this is the one failure that IS the Tailscale setup step —
        // the join flow routes on it — so the words lead and the code stays
        // in parentheses for the guided setup to match on.
        return "We couldn't reach your friend yet — their device isn't connected to your Tailscale network. (MP-NET-TS-005)";
      }
      return "Movie Party could not reach the host. Check that both devices are online and connected to Tailscale.";
    }
    return "Movie Party could not join that room right now.";
  }

  return "Movie Party could not join that invite.";
}
