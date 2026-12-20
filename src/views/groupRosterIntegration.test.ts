import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  removePartyMember,
  type AppSnapshot,
  type ParticipantSnapshot,
  type PartyCapacity,
} from "../backend/appRuntime";
import { GroupRosterOverlay, GroupRosterPanel } from "../components/mp/GroupRosterOverlay";
import { ParticipantRoster, removalPress } from "../components/mp/ParticipantRoster";
import type { CallTileSessionState } from "../overlays/callTileState";
import { LobbyView } from "./LobbyView";

/**
 * M19B did not have integration coverage: its six UI checks read source text.
 * These render the production components with synthetic runtime snapshots and
 * a fake IPC, so the roster is exercised as state changes — join, readiness,
 * buffering, removal, reconnect — and identity is the device id, never "the
 * first guest".
 *
 * This is not visual or multi-device acceptance: the repo's harness has no DOM
 * (`environment` is node) and no browser may be launched on this machine, so a
 * real press is not dispatched. The press contract is asserted where it can be
 * executed: `removalPress` decides which id reaches `onRemove`, and the fake IPC
 * proves what that id puts on the wire.
 */

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const HOST_ID = "dev-host";
const GUEST_B = "dev-guest-b";
const GUEST_C = "dev-guest-c";

const CAPACITY: PartyCapacity = {
  guests: 4,
  perGuestBps: 2_500_000,
  uplinkBps: 10_000_000,
  measured: true,
  source: "measured",
  measuredAgeMs: 5_000,
  seatCeiling: 6,
};

type MemberSpec = {
  id: string;
  name: string;
  role?: "HOST" | "GUEST";
  connected?: boolean;
  mediaReady?: boolean;
  bufferAheadMs?: number;
};

function member({
  id,
  name,
  role = "GUEST",
  connected = true,
  mediaReady = true,
  bufferAheadMs = 4_200,
}: MemberSpec): ParticipantSnapshot {
  return {
    id,
    displayName: name,
    role,
    connected,
    mediaReady,
    cameraEnabled: false,
    microphoneEnabled: false,
    bufferAheadMs,
  };
}

const HOST_MEMBER = member({ id: HOST_ID, name: "Ananya Rao", role: "HOST" });
const GUEST_B_MEMBER = member({ id: GUEST_B, name: "Rahul Mehta" });
const GUEST_C_MEMBER = member({
  id: GUEST_C,
  name: "Priya Nair",
  mediaReady: false,
  bufferAheadMs: 0,
});

function snapshot(
  participants: ParticipantSnapshot[],
  options: {
    role?: "HOST" | "GUEST";
    state?: string;
    buffering?: string[];
    /** When present, the snapshot is a newer one that addresses the blame
     *  list by device id; when absent it is an older name-only snapshot. */
    bufferingIds?: string[];
    screen?: string;
    capacity?: PartyCapacity | null;
  } = {},
): AppSnapshot {
  const buffering = options.buffering ?? [];
  const bufferingIds = options.bufferingIds;
  return {
    revision: 1,
    sessionGeneration: 1,
    screen: options.screen ?? "LOBBY",
    room: {
      active: true,
      roomId: "room-1",
      inviteCode: null,
      role: options.role ?? "HOST",
      state: options.state ?? "LOBBY",
      hostOnlyControls: true,
      sharedControls: false,
      strictSync: true,
      partyCapacity: options.capacity === undefined ? CAPACITY : options.capacity,
    },
    participants,
    media: null,
    transfer: null,
    buffer: {
      guestBufferAheadMs: 4_200,
      percent: 100,
      bufferingParticipant: buffering[0] ?? null,
      bufferingParticipants: buffering,
      // An older snapshot has no id list at all; the field is absent, not empty.
      ...(bufferingIds === undefined
        ? {}
        : { bufferingParticipantIds: bufferingIds }),
    },
    sync: {
      roomState: options.state ?? "LOBBY",
      strictSyncPaused: false,
      positionMs: 0,
      estimatedDriftMs: 0,
      clockCalibrated: true,
      correctionCount: 0,
      recentCorrections: [],
      pendingOperation: null,
    },
    network: {
      transport: "quic",
      path: "tailscale",
      goodputBps: 9_000_000,
      rttMs: 18,
      connected: true,
    },
    call: {
      mode: "VOICE_ONLY",
      status: "connected",
      connected: true,
      camera: {
        enabled: false,
        tier: "D",
        width: 0,
        height: 0,
        fps: 0,
        targetBitrateBps: 0,
      },
      microphone: { enabled: false },
      cameraNotice: null,
    },
    callSignals: [],
    provider: {
      mode: "LOCAL_FILE",
      providerId: null,
      url: null,
      state: "IDLE",
      readiness: "NOT_STARTED",
      manualSync: false,
    },
    chat: [],
    watchlist: [],
    reactions: [],
    ghostMode: false,
    privacyMode: false,
    lastRecovery: null,
    error: null,
    player: {
      state: "IDLE",
      positionMs: 0,
      durationMs: null,
      volume: 100,
      playbackRate: 1,
      bufferedAheadMs: null,
      errorMessage: null,
      presentation: {
        mode: "EMBEDDED_NATIVE",
        platform: "macos",
        bridge: "ipc",
        resizeManaged: true,
        ipcManaged: true,
        lifecycleManaged: true,
        message: "",
      },
    },
    playback: {
      adapter: "nativeLibmpv",
      lifecycle: "idle",
      media: null,
      positionMs: 0,
      durationMs: null,
      playbackRate: 1,
      capabilities: [],
      error: null,
      limitation: null,
    },
    pendingGuestSchedule: null,
    retentionPrompt: null,
  };
}

const CALL_TILE: CallTileSessionState = {
  position: { x: 1_036, y: 24 },
  isMinimized: false,
  isHidden: false,
  sizePx: 220,
  heightPx: 68,
};

const noop = (): void => undefined;

function renderLobby(snapshotValue: AppSnapshot): string {
  return renderToStaticMarkup(
    createElement(LobbyView, {
      snapshot: snapshotValue,
      chat: { queue: { bubbles: [], version: 0 }, unread: false, delivery: null, submit: () => false, retry: noop, prune: noop, markRead: noop },
      onBack: noop,
      onReady: noop,
      onCinema: noop,
      onToggleSharedControls: noop,
      onSnapshot: noop,
      callTileSession: CALL_TILE,
      onCallTileSessionChange: noop,
    }),
  );
}

/** The markup each roster row owns: from its own device id to the next row. */
function rowsById(html: string): Map<string, string> {
  const rows = new Map<string, string>();
  for (const part of html.split('data-device-id="').slice(1)) {
    const end = part.indexOf('"');
    rows.set(part.slice(0, end), part);
  }
  return rows;
}

function removeButtons(html: string): string[] {
  return html.match(/data-testid="remove-participant-[^"]+"/g) ?? [];
}

beforeEach(() => {
  vi.mocked(invoke).mockReset();
});

describe("lobby composition", () => {
  it("places actual host readiness before social controls and renders a non-floating call tile", () => {
    const html = renderLobby(snapshot([HOST_MEMBER, GUEST_B_MEMBER]));
    const ready = html.indexOf('data-testid="lobby-continue-btn"');
    const social = html.indexOf('aria-label="Lobby chat and call"');
    expect(ready).toBeGreaterThan(-1);
    expect(social).toBeGreaterThan(ready);
    expect(html).toContain("camera-card--inline");
    expect(html).not.toContain('aria-label="Resize camera card"');
    expect(html).toContain("Connection details");
  });
});

describe("group roster: state as the snapshot changes", () => {
  it("shows each guest joining under its own device id", () => {
    const hostAlone = rowsById(
      renderToStaticMarkup(
        createElement(ParticipantRoster, {
          participants: [HOST_MEMBER],
          isHost: true,
          onRemove: noop,
          testId: "lobby-roster",
        }),
      ),
    );
    expect([...hostAlone.keys()]).toEqual([HOST_ID]);

    const oneGuest = rowsById(
      renderToStaticMarkup(
        createElement(ParticipantRoster, {
          participants: [HOST_MEMBER, GUEST_B_MEMBER],
          isHost: true,
          onRemove: noop,
          testId: "lobby-roster",
        }),
      ),
    );
    expect([...oneGuest.keys()]).toEqual([HOST_ID, GUEST_B]);

    const bothGuests = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    const rows = rowsById(bothGuests);
    expect([...rows.keys()]).toEqual([HOST_ID, GUEST_B, GUEST_C]);
    // The second guest is not folded into the first: each row names its own id.
    expect(rows.get(GUEST_C)).toContain(GUEST_C);
    expect(rows.get(GUEST_C)).not.toContain(GUEST_B);
    expect(rows.get(GUEST_B)).not.toContain(GUEST_C);
  });

  it("reports readiness per device id, then buffering for one member only", () => {
    const rows = rowsById(
      renderToStaticMarkup(
        createElement(ParticipantRoster, {
          participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
          isHost: true,
          buffering: ["Priya Nair"],
          onRemove: noop,
          testId: "lobby-roster",
        }),
      ),
    );

    expect(rows.get(GUEST_B)).toContain("Ready · 4s buffer");
    expect(rows.get(GUEST_B)).not.toContain("Buffering");
    expect(rows.get(GUEST_C)).toContain("Buffering");
    // The host is never described as buffering by a guest's stall.
    expect(rows.get(HOST_ID)).toContain("Ready · 4s buffer");

    const emptyBuffering = rowsById(
      renderToStaticMarkup(
        createElement(ParticipantRoster, {
          participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
          isHost: true,
          buffering: [],
          onRemove: noop,
          testId: "lobby-roster",
        }),
      ),
    );
    expect(emptyBuffering.get(GUEST_B)).toContain("Ready · 4s buffer");
    expect(emptyBuffering.get(GUEST_C)).toContain("Getting ready");
  });

  it("drops exactly the removed member and keeps the rest of the party", () => {
    const before = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    expect([...rowsById(before).keys()]).toEqual([HOST_ID, GUEST_B, GUEST_C]);

    const afterRemoval = snapshot([HOST_MEMBER, GUEST_B_MEMBER]);
    const after = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: afterRemoval.participants,
        isHost: true,
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    const rows = rowsById(after);
    expect([...rows.keys()]).toEqual([HOST_ID, GUEST_B]);
    expect(after).not.toContain("Priya Nair");
    // The remaining guest keeps its own identity and state.
    expect(rows.get(GUEST_B)).toContain("Rahul Mehta");
    expect(rows.get(GUEST_B)).toContain("Ready · 4s buffer");
    expect(rows.get(HOST_ID)).toContain("Ananya Rao");
  });

  it("marks a disconnected member offline and then connected again", () => {
    const gone = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [
          HOST_MEMBER,
          GUEST_B_MEMBER,
          member({ id: GUEST_C, name: "Priya Nair", connected: false, mediaReady: false }),
        ],
        isHost: true,
        buffering: [],
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    expect(rowsById(gone).get(GUEST_C)).toContain("Offline");

    const back = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        buffering: [],
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    expect(rowsById(back).get(GUEST_C)).toContain("Getting ready");
    expect(rowsById(back).get(GUEST_C)).not.toContain("Offline");
  });

  it("keeps the two-person party as it was", () => {
    const html = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER],
        isHost: true,
        buffering: [],
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    expect([...rowsById(html).keys()]).toEqual([HOST_ID, GUEST_B]);
    expect(removeButtons(html)).toEqual([`data-testid="remove-participant-${GUEST_B}"`]);
  });
});

describe("group roster: host-only removal", () => {
  it("offers the host a Remove action per guest and never for itself", () => {
    const asHost = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    expect(removeButtons(asHost).sort()).toEqual([
      `data-testid="remove-participant-${GUEST_B}"`,
      `data-testid="remove-participant-${GUEST_C}"`,
    ]);
    expect(asHost).not.toContain(`remove-participant-${HOST_ID}"`);
  });

  it("gives a guest no host-only removal action on the same roster", () => {
    const participants = [GUEST_C_MEMBER, HOST_MEMBER, GUEST_B_MEMBER];
    const withHandler = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants,
        isHost: false,
        onRemove: noop,
        testId: "lobby-roster",
      }),
    );
    expect(removeButtons(withHandler)).toEqual([]);

    const noHandler = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants,
        isHost: true,
        testId: "lobby-roster",
      }),
    );
    expect(removeButtons(noHandler)).toEqual([]);
  });

  it("disables only the row that is being removed", () => {
    const html = renderToStaticMarkup(
      createElement(ParticipantRoster, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        onRemove: noop,
        removingDeviceId: GUEST_C,
        testId: "lobby-roster",
      }),
    );
    const rows = rowsById(html);
    expect(rows.get(GUEST_C)).toContain('disabled=""');
    expect(rows.get(GUEST_B)).not.toContain('disabled=""');
  });

  it("hands only the pressed row's device id to onRemove", () => {
    // First press arms its own row and removes nobody.
    expect(removalPress(null, GUEST_B)).toEqual({ armed: GUEST_B });
    // Arming a different member never removes the one already armed.
    expect(removalPress(GUEST_B, GUEST_C)).toEqual({ armed: GUEST_C });
    expect("remove" in removalPress(GUEST_B, GUEST_C)).toBe(false);
    // Confirming hands back exactly the row that was armed.
    expect(removalPress(GUEST_C, GUEST_C)).toEqual({ remove: GUEST_C });
    expect(removalPress(GUEST_B, GUEST_B)).toEqual({ remove: GUEST_B });
  });
});

describe("cinema roster panel", () => {
  it("names the buffering member and carries no roster state across members", () => {
    const html = renderToStaticMarkup(
      createElement(GroupRosterPanel, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        buffering: ["Priya Nair"],
        capacity: CAPACITY,
        onRemove: noop,
        onClose: noop,
      }),
    );
    expect(html).toContain("3 seats · 2 guests");
    expect(html).toContain("Holding the film for Priya Nair.");
    expect(html).toContain("Uplink measured from this party · room fits 4");
    expect(rowsById(html).get(GUEST_B)).toContain("Ready · 4s buffer");
    expect(rowsById(html).get(GUEST_C)).toContain("Buffering");
  });

  it("shows a failed removal without dropping the member", () => {
    const html = renderToStaticMarkup(
      createElement(GroupRosterPanel, {
        participants: [HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER],
        isHost: true,
        buffering: [],
        onRemove: noop,
        error: "That member could not be removed.",
        onClose: noop,
      }),
    );
    expect(html).toContain("That member could not be removed.");
    expect([...rowsById(html).keys()]).toEqual([HOST_ID, GUEST_B, GUEST_C]);
  });

  it("collapses to one control that counts who is actually connected", () => {
    const html = renderToStaticMarkup(
      createElement(GroupRosterOverlay, {
        participants: [
          HOST_MEMBER,
          GUEST_B_MEMBER,
          member({ id: GUEST_C, name: "Priya Nair", connected: false }),
        ],
        isHost: true,
        buffering: ["Rahul Mehta"],
      }),
    );
    expect(html).toContain('data-testid="group-roster-toggle"');
    expect(html).toContain("2 watching");
    expect(html).toContain('aria-label="1 buffering"');
    // Collapsed means the roster itself does not cover the film.
    expect(html).not.toContain('data-testid="group-roster-panel"');
  });
});

describe("lobby screen (production view), synthetic snapshot + fake IPC", () => {
  it("renders the host's three-seat party with one Remove per guest", () => {
    const html = renderLobby(snapshot([HOST_MEMBER, GUEST_B_MEMBER, GUEST_C_MEMBER]));
    const rows = rowsById(html);
    expect([...rows.keys()]).toEqual([HOST_ID, GUEST_B, GUEST_C]);
    expect(removeButtons(html).sort()).toEqual([
      `data-testid="remove-participant-${GUEST_B}"`,
      `data-testid="remove-participant-${GUEST_C}"`,
    ]);
    expect(rows.get(GUEST_C)).toContain("Priya Nair");
  });

  it("renders the guest's view of the same room with no Remove action", () => {
    const html = renderLobby(
      snapshot([GUEST_C_MEMBER, HOST_MEMBER, GUEST_B_MEMBER], {
        role: "GUEST",
        state: "ROOM_JOINED",
      }),
    );
    expect([...rowsById(html).keys()]).toEqual([GUEST_C, HOST_ID, GUEST_B]);
    expect(removeButtons(html)).toEqual([]);
  });

  it("sends remove_party_member with exactly the intended device id", async () => {
    const afterRemoval = snapshot([HOST_MEMBER, GUEST_C_MEMBER]);
    vi.mocked(invoke).mockResolvedValueOnce(afterRemoval);

    const applied = await removePartyMember(GUEST_B);

    expect(vi.mocked(invoke)).toHaveBeenCalledTimes(1);
    const [command, args] = vi.mocked(invoke).mock.calls[0] ?? [];
    expect(command).toBe("remove_party_member");
    expect(args).toEqual({ deviceId: GUEST_B });
    // No other member, and no display name, travels on the wire.
    expect(JSON.stringify(args)).not.toContain(GUEST_C);
    expect(JSON.stringify(args)).not.toContain("Priya");
    expect(applied).toBe(afterRemoval);

    const html = renderLobby(applied);
    const rows = rowsById(html);
    expect([...rows.keys()]).toEqual([HOST_ID, GUEST_C]);
    expect(html).not.toContain("Rahul Mehta");
    expect(removeButtons(html)).toEqual([`data-testid="remove-participant-${GUEST_C}"`]);
  });
});

describe("buffering status follows the device id, not a shared name", () => {
  const SAM_A = "phone-a";
  const SAM_B = "phone-b";
  const SAM_A_STALLING = member({
    id: SAM_A,
    name: "Sam",
    bufferAheadMs: 400,
  });
  const SAM_B_READY = member({
    id: SAM_B,
    name: "Sam",
    bufferAheadMs: 9_000,
  });

  it("marks only the same-named guest that is short, then clears on recovery", () => {
    const stalled = rowsById(
      renderLobby(
        snapshot([HOST_MEMBER, SAM_A_STALLING, SAM_B_READY], {
          state: "READY_CHECK",
          // The backend names the member as well, but the name is shared; only
          // the id can say which of the two Sams is short of buffer.
          buffering: ["Sam"],
          bufferingIds: [SAM_A],
        }),
      ),
    );
    expect(stalled.get(SAM_A)).toContain("Buffering");
    expect(stalled.get(SAM_B)).not.toContain("Buffering");
    expect(stalled.get(SAM_B)).toContain("Ready · 9s buffer");

    const recovered = rowsById(
      renderLobby(
        snapshot(
          [
            HOST_MEMBER,
            member({ id: SAM_A, name: "Sam", bufferAheadMs: 6_400 }),
            SAM_B_READY,
          ],
          {
            state: "READY_CHECK",
            buffering: [],
            bufferingIds: [],
          },
        ),
      ),
    );
    expect(recovered.get(SAM_A)).not.toContain("Buffering");
    expect(recovered.get(SAM_A)).toContain("Ready · 6s buffer");
    expect(recovered.get(SAM_B)).not.toContain("Buffering");
  });

  it("does not guess from an older name-only snapshot when a name is shared", () => {
    const rows = rowsById(
      renderLobby(
        snapshot([HOST_MEMBER, SAM_A_STALLING, SAM_B_READY], {
          state: "READY_CHECK",
          buffering: ["Sam"],
        }),
      ),
    );
    expect(rows.get(SAM_A)).not.toContain("Buffering");
    expect(rows.get(SAM_B)).not.toContain("Buffering");
    expect(rows.get(SAM_A)).toContain("Ready");
  });

  it("still marks a unique name on an older snapshot", () => {
    const rows = rowsById(
      renderLobby(
        snapshot([HOST_MEMBER, GUEST_B_MEMBER], {
          state: "READY_CHECK",
          buffering: ["Rahul Mehta"],
        }),
      ),
    );
    expect(rows.get(GUEST_B)).toContain("Buffering");
  });

  it("keeps the ordinary two-person case applying the id it is handed", () => {
    const rows = rowsById(
      renderLobby(
        snapshot([HOST_MEMBER, GUEST_B_MEMBER], {
          state: "READY_CHECK",
          buffering: ["Rahul Mehta"],
          bufferingIds: [GUEST_B],
        }),
      ),
    );
    expect(rows.get(GUEST_B)).toContain("Buffering");
    expect(rows.get(HOST_ID)).not.toContain("Buffering");
  });

  it("carries the id list into the cinema roster panel", () => {
    const html = renderToStaticMarkup(
      createElement(GroupRosterPanel, {
        participants: [SAM_A_STALLING, SAM_B_READY],
        isHost: true,
        buffering: ["Sam"],
        bufferingIds: [SAM_A],
        capacity: null,
        onRemove: noop,
        onClose: noop,
      }),
    );
    const rows = rowsById(html);
    expect(rows.get(SAM_A)).toContain("Buffering");
    expect(rows.get(SAM_B)).not.toContain("Buffering");
  });
});
