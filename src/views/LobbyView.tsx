import { wideEyebrowClass, statusEyebrowClass, sectionEyebrowClass, backLinkClass } from "../components/mp/classTokens";
import { DirectVideoLink } from "../components/mp/DirectVideoLink";
import { idleRoomCall, type RoomCall } from "../call/useRoomCall";
import { YoutubeSlot, YoutubePanel } from "../youtube/YoutubePanel";
import { ProviderRoomStatus } from "../providers/ProviderRoomStatus";
import { GenericMediaChooser } from "../providers/GenericMediaChooser";
import { GenericSourcePanel } from "../providers/GenericSourcePanel";
import { m } from "framer-motion";
import { ArrowLeft, ArrowRight, Film, MessageCircle, Users, Video } from "lucide-react";
import { useMemo, useState, type SyntheticEvent } from "react";
import type { AppSnapshot, StoredFriend } from "../backend/appRuntime";
import { removePartyMember, setPartyUplinkBps } from "../backend/appRuntime";
import { CHAT_BODY_MAX_BYTES } from "../chat/roomChat";
import type { RoomChat } from "../chat/useRoomChat";
import { InviteCard } from "../components/mp/InviteCard";
import { PartyInviteFriends } from "../components/mp/PartyInviteFriends";
import { PartyCapacityPanel } from "../components/mp/PartyCapacityPanel";
import { ParticipantRoster } from "../components/mp/ParticipantRoster";
import { ChatCompose } from "../components/mp/ChatOverlay";
import { CinemaButton } from "../components/mp/CinemaButton";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import { ManualCompanionCue } from "../components/mp/ManualCompanionCue";
import { ManualFloatingPanelControls } from "../components/mp/ManualFloatingPanelControls";
import { CallTile } from "../overlays/CallTile";
import { ChatBubbles } from "../overlays/ChatBubbles";
import type { CallTileSessionState } from "../overlays/callTileState";

type LobbyViewProps = {
  snapshot: AppSnapshot;
  onBack: () => void;
  onReady: () => void;
  onCinema: () => void;
  onToggleSharedControls: (enabled: boolean) => void;
  onSnapshot: (snapshot: AppSnapshot) => void;
  chat: RoomChat;
  /**
   * MP-06: a failed Ready/Cinema command. Without this the button looked like it
   * had done nothing, because the failure was an unhandled rejection.
   */
  error?: string | null;
  callTileSession: CallTileSessionState;
  call?: RoomCall;
  roomModes?: React.ReactNode;
  onCallTileSessionChange: (next: CallTileSessionState) => void;
  /** Saved friends the host can prepare a room invitation for. */
  friends?: readonly StoredFriend[];
};

function formatBytes(bytes: number): string {
  if (bytes < 1_000_000) return `${String(Math.round(bytes / 1_000))} KB`;
  if (bytes < 1_000_000_000) return `${(bytes / 1_000_000).toFixed(1)} MB`;
  return `${(bytes / 1_000_000_000).toFixed(1)} GB`;
}

/** A bare link's site name, so the headline reads as a name, not a raw URL. */
function linkLabel(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "") || url;
  } catch {
    return url;
  }
}

export function LobbyView({
  snapshot,
  onBack,
  onReady,
  onCinema,
  onToggleSharedControls,
  onSnapshot,
  chat,
  error,
  callTileSession,
  call = idleRoomCall,
  roomModes,
  onCallTileSessionChange,
  friends = [],
}: LobbyViewProps) {
  const [draft, setDraft] = useState("");
  const [isChatOpen, setIsChatOpen] = useState(false);
  const [removingDeviceId, setRemovingDeviceId] = useState<string | null>(null);
  const [partyCommandError, setPartyCommandError] = useState<string | null>(null);
  const encodedDraftLength = useMemo(() => new TextEncoder().encode(draft).length, [draft]);
  const isDraftTooLong = encodedDraftLength > CHAT_BODY_MAX_BYTES;
  const hideChat = snapshot.ghostMode || snapshot.privacyMode;
  const manual = snapshot.provider.mode === "MANUAL_WEBSITE";
  const manualScope = manual && snapshot.room.active && snapshot.room.roomId ? `${String(snapshot.sessionGeneration)}:${snapshot.room.roomId}` : "";
  const [compactRoom, setCompactRoom] = useState<string | null>(null);
  const [floatingRoom, setFloatingRoom] = useState<string | null>(null);
  const compactCompanion = !!manualScope && (compactRoom === manualScope || (!hideChat && floatingRoom === manualScope));

  // A direct link has no title of its own: the headline shows the site, not a
  // 44px wall of unbroken URL (address details are opt-in below).
  const title = manual ? "Website room" :
    (snapshot.privacyMode && snapshot.directVideo ? "Video link" : snapshot.directVideo?.title) ??
    snapshot.media?.filename ??
    snapshot.providerContent?.selection?.title ??
    (snapshot.provider.url ? linkLabel(snapshot.provider.url) : "A Private Cinema");
  const source =
    manual ? "External browser" : snapshot.directVideo ? "Video link" : snapshot.media != null
      ? "Local file"
      : snapshot.provider.providerId != null
        ? "Streaming provider"
        : snapshot.provider.url ? "Direct link" : "No source selected";
  const bufferSeconds = Math.round(snapshot.buffer.guestBufferAheadMs / 1_000);
  const isHost = snapshot.room.role === "HOST";
  const sharedControls = snapshot.room.sharedControls;
  const host = snapshot.participants.find((participant) => participant.role === "HOST");
  const peer = snapshot.participants.find((participant) => participant.role !== snapshot.room.role);
  const peerName = peer?.displayName ?? host?.displayName ?? "Movie partner";
  const roomPeer = call.peers.find((entry) => entry.deviceId === peer?.id);
  const inviteCode = snapshot.room.inviteCode ?? "••••••";
  const everyoneReady =
    snapshot.participants.length > 0 &&
    snapshot.participants.every((participant) => participant.mediaReady) &&
    (snapshot.media != null || snapshot.provider.url != null || snapshot.directVideo?.ready === true) &&
    snapshot.network.connected;

  const sendLobbyMessage = (event: SyntheticEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (chat.submit(draft)) setDraft("");
  };

  // M19B: host-only removal through the runtime command. The snapshot is the
  // source of truth; a refusal (for example a member already gone) surfaces
  // here instead of looking like the click did nothing.
  const handleRemoveMember = (deviceId: string) => {
    setPartyCommandError(null);
    setRemovingDeviceId(deviceId);
    void removePartyMember(deviceId)
      .then((next) => {
        onSnapshot(next);
      })
      .catch((removeError: unknown) => {
        console.error("remove_party_member failed", removeError);
        setPartyCommandError(
          removeError instanceof Error ? removeError.message : "That person could not be removed.",
        );
      })
      .finally(() => {
        setRemovingDeviceId(null);
      });
  };

  const handleSetUplink = async (bitsPerSecond: number | null) => {
    setPartyCommandError(null);
    try {
      const next = await setPartyUplinkBps(bitsPerSecond);
      onSnapshot(next);
    } catch (uplinkError) {
      console.error("set_party_uplink_bps failed", uplinkError);
      throw uplinkError instanceof Error
        ? uplinkError
        : new Error("The uplink setting could not be saved.");
    }
  };

  return (
    <div
      className={`lobby-screen mp-screen-scroll ${compactCompanion ? "manual-companion-compact" : ""} ${
        snapshot.ghostMode || snapshot.privacyMode ? "social-hidden" : ""
      }`}
    >
      <SilkBackground variant="calm" />

      {error ? (
        <p
          role="alert"
          data-testid="lobby-command-error"
          className="lobby-command-error relative z-10 pt-4 text-sm mp-text-danger"
        >
          {error}
        </p>
      ) : null}

      <header className="lobby-header relative z-10 flex flex-wrap items-center justify-between pt-8">
        <button
          type="button"
          onClick={onBack}
          className={backLinkClass}
          data-testid="lobby-back-btn"
        >
          <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Leave lobby
        </button>
        <div className="flex flex-wrap items-center gap-3">
          <StatusIndicator state={manual ? "idle" : "sync"} label={manual ? "Manual playback" : "Strict sync"} />
          {manualScope && <CinemaButton size="settings" variant="ghost" aria-pressed={compactCompanion} disabled={!hideChat && floatingRoom === manualScope}
            onClick={() => { setCompactRoom(compactCompanion ? null : manualScope); }}>
            {compactCompanion ? "Full room" : "Compact companion"}
          </CinemaButton>}
          {roomModes}
        </div>
        {!hideChat && manualScope && snapshot.room.roomId && (
          <ManualFloatingPanelControls key={manualScope} generation={snapshot.sessionGeneration}
            roomId={snapshot.room.roomId} onFloatingChange={floating => { setFloatingRoom(floating ? manualScope : null); }} />
        )}
      </header>

      <main
        className="lobby-board relative z-10"
      >
        <m.section
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7 }}
          className="lobby-feature flex min-w-0 flex-col"
        >
          {!manual && <span className={wideEyebrowClass}>Tonight's feature</span>}
          <h1 className="font-serif-display mp-text-fg text-[44px] xl:text-[56px] leading-[0.98] tracking-tight mt-4 max-w-3xl break-words">
            {title}
          </h1>

          <div className="mt-6 flex flex-wrap items-center gap-x-4 gap-y-2 mp-text-muted text-sm">
            <div className="flex items-center gap-2">
              <Film className="w-4 h-4" strokeWidth={1.5} />
              <span className="uppercase tracking-[0.2em] text-xs">{source}</span>
            </div>
            <span className="w-1 h-1 rounded-full mp-bg-rule" />
            {/* UI_UX_SPEC §44: provider mode badge — lobby only, honest
                about the experimental Shared mode (never implies support). */}
            <span
              className={`text-xs px-3 py-1 rounded-full border tracking-[0.16em] uppercase ${
                snapshot.provider.mode === "PROVIDER_SHARED"
                  ? "mp-border-warning mp-text-warning mp-bg-warning-wash"
                  : "mp-border-info mp-text-info mp-bg-info-wash"
              }`}
              data-testid="provider-mode-badge"
            >
              {snapshot.provider.mode === "PROVIDER_SHARED"
                ? "Shared Mode · Experimental"
                : manual ? "Manual playback" : "Sync Mode"}
            </span>
            <span className="w-1 h-1 rounded-full mp-bg-rule" />
            <div className="flex items-center gap-2">
              <Users className="w-4 h-4" strokeWidth={1.5} />
              <span className="uppercase tracking-[0.2em] text-xs">
                {snapshot.participants.length} seat{snapshot.participants.length === 1 ? "" : "s"}
              </span>
            </div>
          </div>

          {!manual && snapshot.youtube && <YoutubePanel snapshot={snapshot} onSnapshot={onSnapshot} lobbyActions={{
            onOpenCinema: onCinema,
            onReady,
          }} />}
          {manual ? (
            <div className="manual-companion-summary">
              <p className="mp-text-secondary">External companion mode. Your movie stays in your own browser. Movie Party provides the room, chat and call, not automatic playback synchronization.</p>
              {!hideChat && manualScope && <ManualCompanionCue key={manualScope} />}
            </div>
          ) : snapshot.youtube?.enabled ? (
            <YoutubeSlot />
          ) : (
            <div
              className="lobby-still mp-film-art relative rounded-2xl overflow-hidden w-full max-w-xl"
              style={{
                background: "linear-gradient(135deg, #1A0F2E 0%, #0A0616 100%)",
                border: "1px solid rgba(159,122,234,0.15)",
              }}
            >
              <div
                className="absolute inset-0"
                style={{
                  background:
                    "radial-gradient(ellipse at 30% 40%, rgba(159,122,234,0.25) 0%, transparent 60%), radial-gradient(ellipse at 80% 70%, rgba(107,70,193,0.2) 0%, transparent 60%)",
                }}
              />
              <div className="relative h-full flex items-end p-6">
                <div>
                  <p className="text-[10px] tracking-[0.32em] uppercase mp-text-muted mb-2">
                    Ready to roll
                  </p>
                  <p className="font-serif-display mp-text-fg text-3xl leading-tight">
                    Dim the lights.
                  </p>
                </div>
              </div>
            </div>
          )}
          <div className="lobby-media-meta">
            {!manual && snapshot.media && <span>{formatBytes(snapshot.media.fileSize)}</span>}
            {!manual && <span>{bufferSeconds}s prepared</span>}
            <span>{snapshot.network.connected ? "Private connection ready" : "Connection not ready"}</span>
          </div>
          <details className="lobby-connection-details">
            <summary>Connection details</summary>
            <dl>
              <div><dt>Transport</dt><dd>{snapshot.network.transport}</dd></div>
              <div><dt>Route</dt><dd>{snapshot.network.path}</dd></div>
              {!manual && !snapshot.privacyMode && snapshot.provider.url && <div><dt>Source address</dt><dd>{snapshot.provider.url}</dd></div>}
            </dl>
          </details>
        </m.section>

        <m.section
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7, delay: 0.15 }}
          className="lobby-controls flex min-w-0 flex-col gap-6"
        >
          <div>
            <span className={sectionEyebrowClass}>
              People in room
            </span>
            <div className="mt-4">
              <ParticipantRoster
                participants={snapshot.participants}
                isHost={isHost}
                buffering={snapshot.buffer.bufferingParticipants ?? []}
                bufferingIds={snapshot.buffer.bufferingParticipantIds}
                sharedControls={sharedControls}
                onRemove={isHost ? handleRemoveMember : undefined}
                removingDeviceId={removingDeviceId}
                testId="lobby-roster"
                call={!snapshot.ghostMode&&!snapshot.privacyMode?call:undefined}
              />

              {partyCommandError ? (
                <p
                  role="alert"
                  className="mt-3 text-xs mp-text-danger"
                  data-testid="lobby-party-error"
                >
                  {partyCommandError}
                </p>
              ) : null}
            </div>
          </div>

          <PartyCapacityPanel
            capacity={snapshot.room.partyCapacity}
            isHost={isHost}
            onSetUplink={isHost ? handleSetUplink : undefined}
          />

          {!snapshot.privacyMode && (manual || snapshot.directVideo?.ready === false) &&
            <DirectVideoLink sessionGeneration={snapshot.sessionGeneration} room={manual ? undefined : snapshot.directVideo ?? undefined} onSnapshot={onSnapshot} />}
          {!manual && !snapshot.youtube?.enabled && (
            <ProviderRoomStatus snapshot={snapshot} onSnapshot={onSnapshot} />
          )}
          {!manual && <GenericMediaChooser snapshot={snapshot} onSnapshot={onSnapshot} />}
          {!manual && <GenericSourcePanel snapshot={snapshot} onSnapshot={onSnapshot} isHost={isHost} />}
          <InviteCard inviteCode={inviteCode} />
          {isHost ? (
            <PartyInviteFriends
              friends={friends}
              inviteCode={inviteCode}
              hostName={host?.displayName ?? null}
            />
          ) : null}

          {isHost && !manual ? (
            <div className="flex items-center justify-between rounded-2xl p-4 mp-bg-wash border mp-border-rule">
              <span className={statusEyebrowClass}>
                Controls
              </span>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  aria-pressed={!sharedControls}
                  onClick={() => {
                    onToggleSharedControls(false);
                  }}
                  className={`px-4 py-2 rounded-full text-[11px] tracking-widest uppercase border transition ${
                    !sharedControls
                      ? "mp-bg-action mp-text-on-accent mp-border-accent"
                      : "mp-bg-wash mp-text-secondary mp-border-rule hover:mp-bg-hover"
                  }`}
                  data-testid="lobby-host-only-btn"
                >
                  Host Only
                </button>
                <button
                  type="button"
                  aria-pressed={sharedControls}
                  onClick={() => {
                    onToggleSharedControls(true);
                  }}
                  className={`px-4 py-2 rounded-full text-[11px] tracking-widest uppercase border transition ${
                    sharedControls
                      ? "mp-bg-action mp-text-on-accent mp-border-accent"
                      : "mp-bg-wash mp-text-secondary mp-border-rule hover:mp-bg-hover"
                  }`}
                  data-testid="lobby-shared-controls-btn"
                >
                  Shared
                </button>
              </div>
            </div>
          ) : null}

          {!manual && (!snapshot.youtube || snapshot.youtube.managedFallback) && <div className="lobby-ready-actions">
            <StatusIndicator
              state={everyoneReady ? "ready" : "waiting"}
              label={everyoneReady ? "Everyone ready" : "Waiting for everyone"}
            />
            <div className="lobby-ready-actions-buttons">
              <CinemaButton
                variant="ghost"
                className="lobby-ready-action"
                onClick={onCinema}
                disabled={snapshot.directVideo?.ready === false}
                data-testid="lobby-preview-btn"
              >
                Preview
              </CinemaButton>
              <CinemaButton
                className="lobby-ready-action"
                onClick={onReady}
                disabled={snapshot.directVideo?.ready === false}
                icon={ArrowRight}
                data-testid="lobby-continue-btn"
              >
                Ready check
              </CinemaButton>
            </div>
          </div>}
          <section className="lobby-social" aria-label="Lobby chat and call" hidden={hideChat}>
            <div className="lobby-social-dock" aria-label="Lobby social controls" hidden={hideChat}>
              <button
                type="button"
                onClick={() => {
                  if (!isChatOpen) chat.markRead();
                  setIsChatOpen((current) => !current);
                }}
                className={isChatOpen ? "is-active" : ""}
                data-testid="lobby-chat-btn"
                aria-label="Toggle lobby chat"
              >
                <MessageCircle className="w-4 h-4" strokeWidth={1.7} />
                {chat.unread && !isChatOpen ? "Chat •" : "Chat"}
              </button>
              <button
                type="button"
                onClick={() => {
                  onCallTileSessionChange({ ...callTileSession, isHidden: false });
                }}
                data-testid="lobby-call-btn"
                aria-label="Show lobby call"
              >
                <Video className="w-4 h-4" strokeWidth={1.7} />
                Call
              </button>
              <button type="button" disabled={!call.available} onClick={() => { call.toggle("audio"); }}
                aria-pressed={call.mic} aria-busy={call.pendingMic}>
                {call.pendingMic ? "Starting microphone…" : call.mic ? "Mute microphone" : "Start voice"}
              </button>
              <button type="button" disabled={!call.available || snapshot.call.mode !== "VIDEO_VOICE"}
                onClick={() => { call.toggle("video"); }} aria-pressed={call.camera} aria-busy={call.pendingCamera}>
                {call.pendingCamera ? "Starting camera…" : call.camera ? "Camera off" : "Camera on"}
              </button>
            </div>
            {!call.available && <p className="mp-text-secondary">Call controls are available when another member joins.</p>}
            {call.notice && <p role="status">{call.notice}</p>}

            {isChatOpen && !hideChat ? (
              <ChatCompose
                draft={draft}
                delivery={chat.delivery}
                onRetry={chat.retry}
                isDraftTooLong={isDraftTooLong}
                onDraftChange={setDraft}
                onSubmit={sendLobbyMessage}
                onClose={() => {
                  setIsChatOpen(false);
                }}
              />
            ) : null}

            {/* §35 (lobby): ephemeral lower-third bubbles — sent and received
                messages both surface here; the movie stays dominant. */}
            {!hideChat ? (
              <ChatBubbles
                queue={chat.queue}
                movieHeightPx={0}
                subtitlesActive={false}
                onPrune={chat.prune}
              />
            ) : null}

            {!hideChat && <CallTile
              peerName={peerName}
              remoteConnected={roomPeer?.state === "connected"}
              remoteStream={roomPeer?.stream ?? null}
              localStream={call.localStream}
              callMode={snapshot.call.mode}
              session={callTileSession}
              onSessionChange={onCallTileSessionChange}
              placement="inline"
            />}
          </section>
        </m.section>
      </main>
    </div>
  );
}
