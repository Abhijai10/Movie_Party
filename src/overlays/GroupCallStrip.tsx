import { callCameraBadgeClass } from "../components/mp/classTokens";
import { MicOff, Video, VideoOff, WifiOff } from "lucide-react";
import { useEffect, useRef } from "react";
import type { PeerCallState } from "../call/peerMesh";

export type GroupCallMemberView = {
  deviceId: string;
  displayName: string;
  stream: MediaStream | null;
  state: PeerCallState;
  cameraEnabled: boolean;
  microphoneEnabled: boolean;
  errorCode: string | null;
  /** Measured outbound kbps for this pair, when stats have been sampled. */
  outboundKbps: number | null;
};

type GroupCallStripProps = {
  members: readonly GroupCallMemberView[];
  localStream: MediaStream | null;
  selfName: string;
  localCameraEnabled: boolean;
  localMicrophoneEnabled: boolean;
  focusedDeviceId: string | null;
  onFocus: (deviceId: string) => void;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  /** Honest capacity sentence, or null when video plainly fits. */
  capacityNote: string | null;
};

/** How many remote thumbnails fit before they fold into a count. */
const MAX_VISIBLE_TILES = 4;

function stateLabel(state: PeerCallState, errorCode: string | null): string {
  switch (state) {
    case "connected":
      return "Connected";
    case "connecting":
      return "Connecting";
    case "reconnecting":
      return "Reconnecting";
    case "failed":
      return `Call failed${errorCode ? ` (${errorCode})` : ""}`;
    case "closed":
      return "Left the call";
  }
}

function VideoSurface({
  stream,
  muted,
  label,
}: {
  stream: MediaStream | null;
  muted: boolean;
  label: string;
}) {
  const ref = useRef<HTMLVideoElement | null>(null);
  useEffect(() => {
    const element = ref.current;
    if (!element) {
      return;
    }
    // Setting srcObject is what actually plays the track; React does not do
    // it for an object URL or a MediaStream.
    element.srcObject = stream;
    return () => {
      element.srcObject = null;
    };
  }, [stream]);
  return (
    <video
      ref={ref}
      className="group-call-video"
      autoPlay
      playsInline
      muted={muted}
      aria-label={label}
    />
  );
}

/**
 * M19C: the multi-participant call overlay.
 *
 * Movie-first by construction: it is a strip of small tiles docked beside the
 * movie, never a wall that covers the film. One member at a time can be
 * promoted to the existing draggable CallTile (onFocus); the rest stay as
 * thumbnails with their real state, so "which member can I hear" is answerable
 * at a glance instead of guessed.
 */
export function GroupCallStrip({
  members,
  localStream,
  selfName,
  localCameraEnabled,
  localMicrophoneEnabled,
  focusedDeviceId,
  onFocus,
  collapsed,
  onToggleCollapsed,
  capacityNote,
}: GroupCallStripProps) {
  const visible = members.slice(0, MAX_VISIBLE_TILES);
  const hidden = members.length - visible.length;

  return (
    <section
      className="group-call-strip"
      aria-label="Group call"
      data-collapsed={collapsed ? "true" : "false"}
    >
      <header className="group-call-strip-header">
        <span className="group-call-strip-title">
          Call · {String(members.length + 1)} in the party
        </span>
        <button
          type="button"
          className="group-call-strip-toggle"
          aria-expanded={!collapsed}
          onClick={onToggleCollapsed}
        >
          {collapsed ? "Show video" : "Tuck away"}
        </button>
      </header>
      {collapsed ? null : (
        <div className="group-call-strip-tiles" role="group" aria-label="Participants in the call">
          <div className="group-call-tile group-call-tile-self">
            <VideoSurface stream={localStream} muted label={`Your camera, ${selfName}`} />
            <span className="group-call-tile-name">You</span>
            {localMicrophoneEnabled ? null : (
              <MicOff className="group-call-badge" aria-label="Your microphone is off" />
            )}
            {localCameraEnabled ? (
              <Video className={callCameraBadgeClass} aria-hidden="true" />
            ) : (
              <VideoOff
                className={callCameraBadgeClass}
                aria-label="Your camera is off"
              />
            )}
          </div>
          {visible.map((member) => {
            const focused = member.deviceId === focusedDeviceId;
            const failed = member.state === "failed";
            return (
              <button
                key={member.deviceId}
                type="button"
                className="group-call-tile"
                data-state={member.state}
                data-focused={focused ? "true" : "false"}
                aria-pressed={focused}
                onClick={() => {
                  onFocus(member.deviceId);
                }}
              >
                <VideoSurface
                  stream={member.cameraEnabled ? member.stream : null}
                  muted
                  label={`${member.displayName}'s camera`}
                />
                <span className="group-call-tile-name">{member.displayName}</span>
                <span className="group-call-tile-state">
                  {failed ? (
                    <WifiOff className="group-call-badge" aria-hidden="true" />
                  ) : null}
                  {stateLabel(member.state, member.errorCode)}
                </span>
                {member.microphoneEnabled ? null : (
                  <MicOff
                    className="group-call-badge"
                    aria-label={`${member.displayName}'s microphone is off`}
                  />
                )}
                {member.cameraEnabled ? null : (
                  <VideoOff
                    className={callCameraBadgeClass}
                    aria-label={`${member.displayName}'s camera is off`}
                  />
                )}
                {member.outboundKbps == null ? null : (
                  <span className="group-call-tile-rate" aria-hidden="true">
                    {String(member.outboundKbps)} kbps
                  </span>
                )}
              </button>
            );
          })}
          {hidden > 0 ? (
            <span className="group-call-more">+{String(hidden)} more</span>
          ) : null}
        </div>
      )}
      {capacityNote ? (
        <p className="group-call-note" role="status">
          {capacityNote}
        </p>
      ) : null}
    </section>
  );
}
