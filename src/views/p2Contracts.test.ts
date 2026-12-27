import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cinemaDockInteractionClass } from "../components/mp/CinemaControls";
import { answerRecorded } from "../components/mp/GuestScheduleAccept";
import { reconnectLatchAfter } from "../overlays/ReconnectOverlay";
import { endPartyConfirmCopy } from "./EndPartyConfirmView";
import { canCancelSchedule, formatResumeClock, resumeBlockedCopy } from "./HomeView";
import { rosterRows } from "../components/mp/ParticipantRoster";
import { limitingLine, provenanceLine } from "../components/mp/PartyCapacityPanel";
import type { ParticipantSnapshot, PartyCapacity } from "../backend/appRuntime";

/**
 * Contracts behind the v0.9.8 P2 remediation. Each of these encodes a rule the
 * code previously broke, so a regression fails here rather than in the UI.
 */

describe("F5 — cinema dock interactivity follows visibility", () => {
  it("is interactive only while visible", () => {
    expect(cinemaDockInteractionClass(true)).toBe("pointer-events-auto");
    expect(cinemaDockInteractionClass(false)).toBe("pointer-events-none");
  });

  it("never leaves a hidden dock clickable", () => {
    // The dock hides with opacity alone, which does not stop hit-testing.
    expect(cinemaDockInteractionClass(false)).not.toContain("auto");
  });
});

describe("F6 — leave/end confirmation wording matches the role", () => {
  it("tells a host the movie stops for both", () => {
    const host = endPartyConfirmCopy(true);
    expect(host.title).toMatch(/everyone/i);
    // M19B: a room may seat more than two, so the old "both participants"
    // claim was false for group parties.
    expect(host.body).toMatch(/everyone in the party/i);
    expect(host.body).not.toMatch(/both participants/i);
    expect(host.confirmLabel).toBe("End Party");
  });

  it("never shows a guest the host-only wording", () => {
    const guest = endPartyConfirmCopy(false);
    expect(guest.title).not.toMatch(/everyone/i);
    expect(guest.body).not.toMatch(/both participants/i);
    expect(guest.body).toMatch(/leave/i);
    expect(guest.confirmLabel).toBe("Leave Party");
  });
});

describe("F7 — the reconnect dismissal latch is per episode", () => {
  it("holds while the room is still reconnecting", () => {
    expect(reconnectLatchAfter("RECONNECTING", true)).toBe(true);
    expect(reconnectLatchAfter("RECONNECTING", false)).toBe(false);
  });

  it("clears once the room leaves RECONNECTING, so the next episode shows", () => {
    for (const state of ["PLAYING", "PAUSED", "LOBBY", "ENDED"]) {
      expect(reconnectLatchAfter(state, true)).toBe(false);
    }
  });

  it("models the full cycle: dismiss → recover → disconnect again", () => {
    let latch = false;
    latch = reconnectLatchAfter("RECONNECTING", latch); // episode 1 begins
    expect(latch).toBe(false); // overlay visible
    latch = true; // user pressed Keep Waiting
    latch = reconnectLatchAfter("RECONNECTING", latch);
    expect(latch).toBe(true); // still dismissed within the same episode
    latch = reconnectLatchAfter("PLAYING", latch); // connection restored
    expect(latch).toBe(false);
    latch = reconnectLatchAfter("RECONNECTING", latch); // episode 2 begins
    expect(latch).toBe(false); // overlay visible again — the old bug
  });
});

describe("F38 — the guest schedule prompt only dismisses on a recorded answer", () => {
  it("dismisses when the backend answered", () => {
    expect(answerRecorded({ screen: "LOBBY" })).toBe(true);
  });

  it("stays open when the call failed", () => {
    // invokeSnapshot resolves to null on failure.
    expect(answerRecorded(null)).toBe(false);
    expect(answerRecorded(undefined)).toBe(false);
  });
});

describe("F39 — a schedule is cancellable only while something remains to cancel", () => {
  it("allows cancelling a pending schedule", () => {
    for (const status of ["Planned", "WaitingForPeer", "WaitingForGuest", "Transferring"]) {
      expect(canCancelSchedule(status)).toBe(true);
    }
  });

  it("refuses once it is already cancelled or finished", () => {
    expect(canCancelSchedule("Cancelled")).toBe(false);
    expect(canCancelSchedule("Completed")).toBe(false);
  });
});

describe("F10 — provider settings do not promise sign-in or logout", () => {
  it("describes and performs only the explicit website handoff", () => {
    const settings = readFileSync(resolve(__dirname, "SettingsView.tsx"), "utf8");
    expect(settings).toContain("No accounts are linked.");
    expect(settings).toContain("Open official site");
    expect(settings).toContain("await openOfficialProviderSite(id)");
    expect(settings).not.toMatch(/checkProviderStatus|I signed in on this browser/);
    expect(settings).toContain("Only Movie Party’s separate browser profile will be cleared.");
    expect(settings).toContain("resetProviderSession(id, true)");
    expect(settings).toContain("Confirm clear");
  });
});

/**
 * M9A — the primary-workflow contracts. Each pins a rule from the UX
 * refinement pass; the repo has no DOM harness, so these are source
 * contracts, the same pattern the other *Contracts tests use.
 */
describe("M9A — home organizes the four primary workflows", () => {
  const homeSource = (): string => readFileSync(resolve(__dirname, "HomeView.tsx"), "utf8");

  it("exposes all four starters with stable test ids", () => {
    const source = homeSource();
    // The starters come from one mapped array, so the ids appear as its
    // testId values and flow into data-testid at render time.
    expect(source).toContain('"home-create-party-btn"');
    expect(source).toContain('"home-watch-online-btn"');
    expect(source).toContain('"home-join-party-btn"');
    expect(source).toContain('"home-invite-friend-btn"');
  });

  it("renders the starters as real buttons in a labelled group, not divs", () => {
    const source = homeSource();
    // The list is one labelled section; each option is a native <button>.
    expect(source).toContain('aria-labelledby="home-start-heading"');
    expect(source).not.toContain("home-start-option`");
    const optionButtons = source.match(/className=\{`home-start-option/g) ?? [];
    expect(optionButtons.length).toBe(1);
    expect(source).toContain('<button\n                    type="button"');
  });

  it("hands the chosen source to the create screen instead of re-asking", () => {
    const source = homeSource();
    expect(source).toContain('onCreate("local")');
    expect(source).toContain('onCreate("stream")');
  });
});

describe("M9A — create screen honours the starter's source", () => {
  const shellSource = (): string =>
    readFileSync(resolve(__dirname, "../components/AppShell.tsx"), "utf8");
  const createSource = (): string =>
    readFileSync(resolve(__dirname, "CreatePartyView.tsx"), "utf8");

  it("the shell passes the preselected source down", () => {
    expect(shellSource()).toContain("initialSource={createSourceDefault ?? undefined}");
  });

  it("a pinned source folds the chooser into a summary with a way back", () => {
    const source = createSource();
    expect(source).toContain('data-testid="create-source-summary"');
    expect(source).toContain('data-testid="create-change-source-btn"');
  });

  it("the local file picker is a real button, keyboard-reachable", () => {
    const source = createSource();
    // The old click-only <div> is gone; the pick affordance is a <button>.
    expect(source).toContain('data-testid="upload-pick-btn"');
    const pick = source.indexOf('data-testid="upload-pick-btn"');
    const openTag = source.lastIndexOf("<button", pick);
    expect(openTag).toBeGreaterThan(-1);
  });
});

describe("M9A — dialogs manage focus (WCAG 2.2)", () => {
  it("EndPartyConfirmView traps focus and returns it on close", () => {
    const source = readFileSync(resolve(__dirname, "EndPartyConfirmView.tsx"), "utf8");
    expect(source).toContain("useDialogFocus(dialogRef, { onEscape: onCancel })");
  });

  it("RetentionPrompt keeps Tab inside even though it has no cancel path", () => {
    const source = readFileSync(resolve(__dirname, "../components/mp/RetentionPrompt.tsx"), "utf8");
    expect(source).toContain("useDialogFocus(dialogRef)");
  });

  it("useDialogFocus restores focus to the opener on unmount", () => {
    const source = readFileSync(resolve(__dirname, "../components/useDialogFocus.ts"), "utf8");
    expect(source).toContain("previouslyFocused.focus()");
  });
});
describe("M9B — Home offers interrupted parties to continue", () => {
  it("declares and renders exactly the props the shell passes", () => {
    const home = readFileSync(resolve(__dirname, "HomeView.tsx"), "utf8");
    // The shell passes these; an undeclared prop used to fail the type check
    // and a declared-but-unused one silently offered nothing.
    for (const prop of [
      "resumeCandidates",
      "resumingSessionId",
      "onResume",
      "onDismissResume",
      "onClearResume",
    ]) {
      expect(home).toContain(`${prop}?`);
    }
    expect(home).toContain('data-testid="home-resume"');
    expect(home).toContain("data-testid={`resume-continue-${candidate.sessionId}`}");
  });

  it("formats the recorded position compactly and honestly", () => {
    expect(formatResumeClock(0)).toBe("0:00");
    expect(formatResumeClock(65_000)).toBe("1:05");
    expect(formatResumeClock(3_725_000)).toBe("1:02:05");
  });

  it("explains every blocked reason the recorder can produce", () => {
    for (const blocked of ["mediaMissing", "privateLink", "unknownSource", "finished"] as const) {
      expect(resumeBlockedCopy(blocked)).not.toContain("can't be reopened here");
    }
    expect(resumeBlockedCopy("mediaMissing")).toMatch(/no longer on this device/);
    // An unrecognised reason must not invent a cause.
    expect(resumeBlockedCopy(null)).toMatch(/can't be reopened/);
  });
});

describe("M19B — the party roster is every seated device", () => {
  const member = (
    id: string,
    displayName: string,
    role: string,
    overrides: Partial<ParticipantSnapshot> = {},
  ): ParticipantSnapshot => ({
    id,
    displayName,
    role,
    connected: true,
    mediaReady: false,
    cameraEnabled: false,
    microphoneEnabled: false,
    bufferAheadMs: 0,
    ...overrides,
  });

  const threeSeats = () => [
    member("host-device", "Ava", "HOST", { mediaReady: true, bufferAheadMs: 8_000 }),
    member("device-b", "Bo", "GUEST", { mediaReady: true, bufferAheadMs: 7_000 }),
    member("device-c", "Cy", "GUEST"),
  ];

  it("derives one row per device, not a fixed host/guest pair", () => {
    const rows = rosterRows(threeSeats(), [], true);
    expect(rows.map((row) => row.id)).toEqual(["host-device", "device-b", "device-c"]);
    expect(rows[0]).toMatchObject({ role: "HOST", isYou: true, label: "Ready · 8s buffer" });
    expect(rows[1]).toMatchObject({ role: "GUEST", isYou: false, label: "Ready · 7s buffer" });
    expect(rows[2]).toMatchObject({ role: "GUEST", label: "Getting ready" });
  });

  it("updates the same row as the runtime reports a member's state", () => {
    const before = rosterRows(threeSeats(), [], false);
    expect(before[2]?.tone).toBe("waiting");

    const ready = threeSeats().map((entry) =>
      entry.id === "device-c" ? { ...entry, mediaReady: true, bufferAheadMs: 6_000 } : entry,
    );
    expect(rosterRows(ready, [], false)[2]?.label).toBe("Ready · 6s buffer");

    // A stall is named for the member who is short of buffer.
    const bufferingRows = rosterRows(ready, ["Cy"], false);
    expect(bufferingRows[2]).toMatchObject({ tone: "waiting", label: "Buffering" });

    // Leaving is a connection state, not a removal of the row from the model.
    const gone = threeSeats().map((entry) =>
      entry.id === "device-b" ? { ...entry, connected: false, mediaReady: false } : entry,
    );
    expect(rosterRows(gone, [], false)[1]).toMatchObject({ tone: "offline", label: "Offline" });
  });

  it("leaves the two-person party exactly as it was", () => {
    const rows = rosterRows(
      [
        member("host-device", "Ava", "HOST", { mediaReady: true }),
        member("device-b", "Bo", "GUEST", { mediaReady: true }),
      ],
      [],
      false,
    );
    expect(rows).toHaveLength(2);
    expect(rows.map((row) => row.testId)).toEqual(["participant-host", "participant-guest"]);
    expect(rows[1]?.canControl).toBe(false);
  });

  it("never calls a default or host-typed uplink measured", () => {
    const base: PartyCapacity = {
      guests: 2,
      perGuestBps: 5_064_000,
      uplinkBps: 8_000_000,
      measured: false,
      source: "conservativeDefault",
      measuredAgeMs: null,
      seatCeiling: 5,
    };
    expect(provenanceLine(base)).toMatch(/safe default/i);
    expect(provenanceLine(base)).not.toMatch(/measured from/i);

    const typed = { ...base, source: "hostConfigured" as const, uplinkBps: 20_000_000 };
    expect(provenanceLine(typed)).toMatch(/your uplink setting/i);

    const observed = {
      ...base,
      source: "measured" as const,
      uplinkBps: 24_000_000,
      measured: true,
      measuredAgeMs: 30_000,
    };
    expect(provenanceLine(observed)).toMatch(/measured from this party/i);
    expect(provenanceLine(observed)).toMatch(/min ago|moments ago/i);

    const stale = { ...observed, measuredAgeMs: 10 * 60_000 };
    expect(provenanceLine(stale)).toMatch(/10 min ago/);
  });

  it("names whether the uplink or the seat ceiling is the limit", () => {
    const uplinkBound: PartyCapacity = {
      guests: 2,
      perGuestBps: 5_064_000,
      uplinkBps: 8_000_000,
      measured: false,
      source: "conservativeDefault",
      measuredAgeMs: null,
      seatCeiling: 5,
    };
    expect(limitingLine(uplinkBound)).toMatch(/your uplink is the limit/i);
    expect(limitingLine({ ...uplinkBound, guests: 5 })).toMatch(/caps a private party at 5/i);
  });

  it("wires every group surface and IPC binding to the snapshot roster", () => {
    const read = (path: string) => readFileSync(resolve(__dirname, "..", path), "utf8");
    const lobby = read("views/LobbyView.tsx");
    const ready = read("views/ReadyCheckView.tsx");
    const cinema = read("views/CinemaView.tsx");
    for (const surface of [lobby, ready]) {
      expect(surface).toContain("<ParticipantRoster");
      expect(surface).toContain("snapshot.participants");
      expect(surface).not.toMatch(/const guest = snapshot\.participants\.find/);
    }
    // Cinema mounts the overlay, which renders the same roster.
    expect(cinema).toContain("<GroupRosterOverlay");
    expect(cinema).toContain("participants={snapshot.participants}");
    expect(lobby).toContain("<PartyCapacityPanel");
    expect(lobby).toContain("removePartyMember");
    expect(lobby).toContain("setPartyUplinkBps");

    const backend = read("backend/appRuntime.ts");
    expect(backend).toContain('invokeSnapshot("remove_party_member"');
    expect(backend).toContain('invokeSnapshot("set_party_uplink_bps"');
  });
});

/**
 * MP-068 — a scheduled screening is editable and deletable without leaving
 * Home. The backend refuses edits on a finished id and tombstones deletes, so
 * these contracts pin the whole path: the command exists, Home offers both
 * actions, Edit actually opens the schedule screen, and the form saves through
 * the real command rather than a create.
 */
describe("MP-068 — schedule edit, media replacement and deletion are real", () => {
  const read = (path: string) => readFileSync(resolve(__dirname, "..", path), "utf8");

  it("binds both commands in the frontend backend layer", () => {
    const backend = read("backend/appRuntime.ts");
    expect(backend).toContain('invokeChecked("update_and_broadcast_schedule"');
    expect(backend).toContain('invokeChecked("delete_schedule"');
    expect(backend).toMatch(/export async function deleteSchedule/);
  });

  it("offers edit and delete on an upcoming row and nothing on a finished one", () => {
    const home = read("views/HomeView.tsx");
    expect(home).toContain('label:"Edit",action:onEditSchedule');
    expect(home).toContain('label:"Delete",action:onDeleteSchedule');
    expect(home).toContain("action(schedule.scheduleId)");
    // Both affordances sit inside the same cancellable guard as Cancel, so a
    // finished screening offers nothing to change.
    const guardIndex = home.indexOf("canCancelSchedule(schedule.status)");
    expect(guardIndex).toBeGreaterThan(-1);
    expect(home.indexOf('label:"Edit",action:onEditSchedule')).toBeGreaterThan(guardIndex);
    expect(home.indexOf('label:"Delete",action:onDeleteSchedule')).toBeGreaterThan(guardIndex);
    expect(home).toContain("schedule.guestDeviceId!==localDeviceId");
  });

  it("navigates to the schedule screen when Edit is chosen", () => {
    const shell = read("components/AppShell.tsx");
    const editBody = shell.slice(
      shell.indexOf("const editSchedule = useCallback"),
      shell.indexOf("const editSchedule = useCallback") + 600,
    );
    expect(editBody).toContain('setLocalScreen("SCHEDULE")');
    expect(editBody).toContain("setEditingScheduleId(scheduleId)");
  });

  it("saves an edit through update, and deletes through delete", () => {
    const view = read("views/ScheduleView.tsx");
    expect(view).toContain("updateAndBroadcastSchedule({");
    expect(view).toContain("deleteScheduleCommand(editing.scheduleId)");
    expect(view).toContain("updateAndBroadcastSchedule({");
  });
});
