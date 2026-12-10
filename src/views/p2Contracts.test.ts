import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cinemaDockInteractionClass } from "../components/mp/CinemaControls";
import { answerRecorded } from "../components/mp/GuestScheduleAccept";
import { reconnectLatchAfter } from "../overlays/ReconnectOverlay";
import { endPartyConfirmCopy } from "./EndPartyConfirmView";
import { canCancelSchedule, formatResumeClock, resumeBlockedCopy } from "./HomeView";
import { PROVIDER_RECHECK_LABEL } from "./SettingsView";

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
    expect(host.body).toMatch(/both participants/i);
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

describe("F10 — the provider control does not promise a logout", () => {
  it("describes the operation it actually performs", () => {
    const label = PROVIDER_RECHECK_LABEL.toLowerCase();
    // The action is a status re-check; no command clears a signed-in provider
    // profile, so the copy must not claim one.
    expect(label).not.toContain("log out");
    expect(label).not.toContain("logout");
    expect(label).not.toContain("reset");
    expect(label).toContain("re-check");
  });
});

/**
 * M9A — the primary-workflow contracts. Each pins a rule from the UX
 * refinement pass; the repo has no DOM harness, so these are source
 * contracts, the same pattern the other *Contracts tests use.
 */
describe("M9A — home organizes the four primary workflows", () => {
  const homeSource = (): string =>
    readFileSync(resolve(__dirname, "HomeView.tsx"), "utf8");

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
    expect(source).toContain("<button\n                    type=\"button\"");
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
    expect(home).toContain('data-testid={`resume-continue-${candidate.sessionId}`}');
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
