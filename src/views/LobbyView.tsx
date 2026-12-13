import { YoutubeSlot, YoutubePanel } from "../youtube/YoutubePanel";
import { ProviderRoomStatus } from "../providers/ProviderRoomStatus";
import { GenericMediaChooser } from "../providers/GenericMediaChooser";
import { GenericSourcePanel } from "../providers/GenericSourcePanel";
import { motion } from "framer-motion";
import { ArrowLeft, ArrowRight, Film, MessageCircle, Users, Video } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type SyntheticEvent } from "react";
import type { AppSnapshot, StoredFriend } from "../backend/appRuntime";
import { sendChatMessage, removePartyMember, setPartyUplinkBps } from "../backend/appRuntime";
import { enqueueChatBubble, emptyBubbleQueue, type ChatBubbleQueue } from "../chat/bubbleQueue";
import { InviteCard } from "../components/mp/InviteCard";
import { PartyInviteFriends } from "../components/mp/PartyInviteFriends";
import { PartyCapacityPanel } from "../components/mp/PartyCapacityPanel";
import { ParticipantRoster } from "../components/mp/ParticipantRoster";
import { ChatCompose } from "../components/mp/ChatOverlay";
import { CinemaButton } from "../components/mp/CinemaButton";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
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
  /**
   * MP-06: a failed Ready/Cinema command. Without this the button looked like it
   * had done nothing, because the failure was an unhandled rejection.
   */
  error?: string | null;
  callTileSession: CallTileSessionState;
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
  error,
  callTileSession,
  onCallTileSessionChange,
  friends = [],
}: LobbyViewProps) {
  const [draft, setDraft] = useState("");
  const [isChatOpen, setIsChatOpen] = useState(false);
  const [removingDeviceId, setRemovingDeviceId] = useState<string | null>(null);
  const [partyCommandError, setPartyCommandError] = useState<string | null>(null);
  const encodedDraftLength = useMemo(() => new TextEncoder().encode(draft).length, [draft]);
  const isDraftTooLong = encodedDraftLength > 2_000;

  // A direct link has no title of its own: the headline shows the site, not a
  // 44px wall of unbroken URL (the full address stays in the status row).
  const title =
    snapshot.media?.filename ??
    snapshot.providerContent?.selection?.title ??
    (snapshot.provider.url ? linkLabel(snapshot.provider.url) : "A Private Cinema");
  const source =
    snapshot.media != null
      ? "Local file"
      : snapshot.provider.providerId != null
        ? "Streaming provider"
        : "Direct link";
  const mediaState = snapshot.media
    ? `${snapshot.media.filename} · ${formatBytes(snapshot.media.fileSize)}`
    : snapshot.provider.url
      ? snapshot.provider.url
      : "Waiting for movie source";
  const bufferSeconds = Math.round(snapshot.buffer.guestBufferAheadMs / 1_000);
  const network = snapshot.network.connected
    ? `${snapshot.network.transport} - ${snapshot.network.path}`
    : snapshot.network.path;
  const isHost = snapshot.room.role === "HOST";
  const sharedControls = snapshot.room.sharedControls;
  const host = snapshot.participants.find((participant) => participant.role === "HOST");
  const peer = snapshot.participants.find((participant) => participant.role !== snapshot.room.role);
  const peerName = peer?.displayName ?? host?.displayName ?? "Movie partner";
  const inviteCode = snapshot.room.inviteCode ?? "••••••";
  const everyoneReady =
    snapshot.participants.length > 0 &&
    snapshot.participants.every((participant) => participant.mediaReady) &&
    (snapshot.media != null || snapshot.provider.url != null) &&
    snapshot.network.connected;

  // §35 (lobby): sent messages must be VISIBLE somewhere. The lobby's
  // compose bar has no history card, so both the sender's own words and
  // the peer's arrivals render as the same lower-third ephemeral bubbles
  // used in Cinema — the user never asks "where did my message go?".
  const [lobbyBubbles, setLobbyBubbles] = useState<ChatBubbleQueue>(emptyBubbleQueue);
  const previousLobbyChatLength = useRef(snapshot.chat.length);
  useEffect(() => {
    const nextLength = snapshot.chat.length;
    const hasNewMessage = nextLength > previousLobbyChatLength.current;
    previousLobbyChatLength.current = nextLength;
    if (!hasNewMessage) {
      return;
    }
    const lastMessage = snapshot.chat[snapshot.chat.length - 1];
    if (lastMessage != null) {
      setLobbyBubbles((current) => enqueueChatBubble(current, lastMessage, Date.now()));
    }
  }, [snapshot.chat]);

  const sendLobbyMessage = (event: SyntheticEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (draft.trim().length === 0 || isDraftTooLong) {
      return;
    }

    const sentBody = draft.trim();
    void sendChatMessage(sentBody)
      .then((next) => {
        onSnapshot(next);
        setDraft("");
        const lastMessage = next.chat[next.chat.length - 1];
        if (lastMessage != null && lastMessage.body === sentBody) {
          setLobbyBubbles((current) => enqueueChatBubble(current, lastMessage, Date.now()));
        }
      })
      .catch((error: unknown) => {
        console.error("send_chat_message failed", error);
      });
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
      className={`relative w-screen h-screen overflow-hidden ${
        snapshot.ghostMode || snapshot.privacyMode ? "social-hidden" : ""
      }`}
    >
      <SilkBackground variant="calm" />

      {error ? (
        <p
          role="alert"
          data-testid="lobby-command-error"
          className="relative z-10 px-12 pt-4 text-sm text-[#FCA5A5]"
        >
          {error}
        </p>
      ) : null}

      <header className="relative z-10 flex items-center justify-between px-12 pt-8">
        <button
          type="button"
          onClick={onBack}
          className="flex items-center gap-2 text-white/60 hover:text-white transition text-sm tracking-wider"
          data-testid="lobby-back-btn"
        >
          <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Leave lobby
        </button>
        <div className="flex items-center gap-6">
          <StatusIndicator state="sync" label="Strict sync" />
          <span className="w-px h-4 bg-white/15" />
          <span className="text-[11px] tracking-[0.28em] uppercase text-white/50">
            Cinema lobby
          </span>
        </div>
      </header>

      <main
        className={`lobby-board relative z-10 max-w-[1300px] mx-auto px-12 mt-6 h-[calc(100vh-120px)] grid grid-cols-12 gap-10 ${snapshot.providerContent ? "provider-room-lobby" : ""}`}
      >
        <motion.section
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7 }}
          className="col-span-12 lg:col-span-7 flex flex-col justify-center"
        >
          <span className="text-[11px] tracking-[0.32em] uppercase text-white/50">
            Tonight's feature
          </span>
          <h1 className="font-serif-display text-white text-[44px] xl:text-[56px] leading-[0.98] tracking-tight mt-4 max-w-3xl break-words">
            {title}
          </h1>

          <div className="mt-6 flex flex-wrap items-center gap-x-4 gap-y-2 text-white/50 text-sm">
            <div className="flex items-center gap-2">
              <Film className="w-4 h-4" strokeWidth={1.5} />
              <span className="uppercase tracking-[0.2em] text-xs">{source}</span>
            </div>
            <span className="w-1 h-1 rounded-full bg-white/25" />
            {/* UI_UX_SPEC §44: provider mode badge — lobby only, honest
                about the experimental Shared mode (never implies support). */}
            <span
              className={`text-xs px-3 py-1 rounded-full border tracking-[0.16em] uppercase ${
                snapshot.provider.mode === "PROVIDER_SHARED"
                  ? "border-amber-400/40 text-amber-200/90 bg-amber-400/10"
                  : "border-sky-400/30 text-sky-200/80 bg-sky-400/10"
              }`}
              data-testid="provider-mode-badge"
            >
              {snapshot.provider.mode === "PROVIDER_SHARED"
                ? "Shared Mode · Experimental"
                : "Sync Mode"}
            </span>
            <span className="w-1 h-1 rounded-full bg-white/25" />
            <div className="flex items-center gap-2">
              <Users className="w-4 h-4" strokeWidth={1.5} />
              <span className="uppercase tracking-[0.2em] text-xs">
                {snapshot.participants.length} seat{snapshot.participants.length === 1 ? "" : "s"}
              </span>
            </div>
          </div>

          {snapshot.youtube?.enabled ? (
            <YoutubeSlot />
          ) : (
            <div
              className="mt-10 relative rounded-2xl overflow-hidden h-[220px] w-full max-w-xl"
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
                  <p className="text-[10px] tracking-[0.32em] uppercase text-white/40 mb-2">
                    Ready to roll
                  </p>
                  <p className="font-serif-display text-white text-3xl leading-tight">
                    Dim the lights.
                  </p>
                </div>
              </div>
            </div>
          )}
          <div className="mt-6 flex flex-wrap items-center gap-x-4 gap-y-2 text-[11px] tracking-[0.2em] uppercase text-white/40">
            <span className="min-w-0 break-all">{mediaState}</span>
            <span className="w-px h-3 bg-white/15" />
            <span className="whitespace-nowrap">{bufferSeconds}s prepared</span>
            <span className="w-px h-3 bg-white/15" />
            <span className="whitespace-nowrap">{network}</span>
          </div>
        </motion.section>

        <motion.section
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7, delay: 0.15 }}
          className="col-span-12 lg:col-span-5 flex flex-col justify-center gap-6"
        >
          <div>
            <span className="text-[11px] tracking-[0.28em] uppercase text-white/50">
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
              />
              {partyCommandError ? (
                <p
                  role="alert"
                  className="mt-3 text-xs text-[#FCA5A5]"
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

          <YoutubePanel snapshot={snapshot} onSnapshot={onSnapshot} />
          {!snapshot.youtube?.enabled && (
            <ProviderRoomStatus snapshot={snapshot} onSnapshot={onSnapshot} />
          )}
          <GenericMediaChooser snapshot={snapshot} onSnapshot={onSnapshot} />
          <GenericSourcePanel snapshot={snapshot} onSnapshot={onSnapshot} isHost={isHost} />
          <InviteCard inviteCode={inviteCode} />
          {isHost ? (
            <PartyInviteFriends
              friends={friends}
              inviteCode={inviteCode}
              hostName={host?.displayName ?? null}
            />
          ) : null}

          {isHost ? (
            <div className="flex items-center justify-between rounded-2xl p-4 bg-white/[0.02] border border-white/10">
              <span className="text-[11px] tracking-[0.22em] uppercase text-white/60">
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
                      ? "bg-[#6B46C1] text-white border-[#9F7AEA]/60"
                      : "bg-white/5 text-white/70 border-white/10 hover:bg-white/10"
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
                      ? "bg-[#6B46C1] text-white border-[#9F7AEA]/60"
                      : "bg-white/5 text-white/70 border-white/10 hover:bg-white/10"
                  }`}
                  data-testid="lobby-shared-controls-btn"
                >
                  Shared
                </button>
              </div>
            </div>
          ) : null}

          <div className="lobby-ready-actions">
            <StatusIndicator
              state={everyoneReady ? "ready" : "waiting"}
              label={everyoneReady ? "Everyone ready" : "Waiting for everyone"}
            />
            <div className="lobby-ready-actions-buttons">
              <CinemaButton
                variant="ghost"
                className="lobby-ready-action"
                onClick={onCinema}
                data-testid="lobby-preview-btn"
              >
                Preview
              </CinemaButton>
              <CinemaButton
                className="lobby-ready-action"
                onClick={onReady}
                icon={ArrowRight}
                data-testid="lobby-continue-btn"
              >
                Ready check
              </CinemaButton>
            </div>
          </div>
        </motion.section>
      </main>

      <div className="lobby-social-dock" aria-label="Lobby social controls">
        <button
          type="button"
          onClick={() => {
            setIsChatOpen((current) => !current);
          }}
          className={isChatOpen ? "is-active" : ""}
          data-testid="lobby-chat-btn"
          aria-label="Toggle lobby chat"
        >
          <MessageCircle className="w-4 h-4" strokeWidth={1.7} />
          Chat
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
      </div>

      {isChatOpen ? (
        <ChatCompose
          draft={draft}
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
      <ChatBubbles
        queue={lobbyBubbles}
        movieHeightPx={0}
        subtitlesActive={false}
        onQueueChange={setLobbyBubbles}
      />

      <CallTile
        peerName={peerName}
        remoteCameraEnabled={peer?.cameraEnabled ?? false}
        remoteMicrophoneEnabled={peer?.microphoneEnabled ?? false}
        remoteConnected={peer?.connected ?? false}
        remoteStream={null}
        localStream={null}
        session={callTileSession}
        onSessionChange={onCallTileSessionChange}
        reservedBottomPx={90}
      />
    </div>
  );
}
