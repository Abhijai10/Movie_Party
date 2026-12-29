import { afterEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  BackendCommandError, manualProviderHandoff, manualProviderConnection, updateAndBroadcastSchedule, deleteSchedule,
  getProviderCapabilities, inviteQrSvg, retentionSaveAs,
  createLocalParty,
  createOwnedParty,
  completeOwnedParty,
  cancelOwnedParty,
  retryGuestMovie,
  createPreparedProviderParty,
  getProviderResume,
  openProviderBrowser,
  launchProvider,
  resetProviderSession,
  providerSessionErrorMessage,
} from "./appRuntime";

import { prepareProviderContent } from "../providers/contentChooser";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

afterEach(() => vi.restoreAllMocks());

describe("provider room command boundary", () => {
  it("preserves nullable/empty legacy IPC outcomes, including omitted argument bags", async () => {
    const failed = new Error("local fixture failure");
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    vi.mocked(invoke).mockClear().mockRejectedValueOnce(failed).mockRejectedValueOnce(failed).mockRejectedValueOnce(failed);
    expect(await getProviderCapabilities()).toEqual([]);
    expect(await inviteQrSvg("synthetic-link")).toBeNull();
    expect(await retentionSaveAs("fixture-title", "fixture-folder")).toBeNull();
    expect(vi.mocked(invoke).mock.calls).toEqual([["get_provider_capabilities"],
      ["invite_qr_svg", { inviteUrl: "synthetic-link" }], ["retention_save_as", { mediaId: "fixture-title", destination: "fixture-folder" }]]);
    expect(log.mock.calls).toEqual(["get_provider_capabilities", "invite_qr_svg", "retention_save_as"].map(c => [c + " failed", failed]));
  });
  it("does not present subscription-service refusal as a missing sign-in", () => {
    for (const detail of ["MP-PROVIDER-004 BROWSER_ONLY", "MP-PROVIDER-004 This provider plays in your browser only."]) {
      const message = providerSessionErrorMessage(new BackendCommandError("launch_provider", detail));
      expect(message).toContain("manual website room");
      expect(message).not.toMatch(/sign.in|sync mode|diagnostic/i);
    }
    const unready = providerSessionErrorMessage(new BackendCommandError("launch_provider", "MP-PROVIDER-004 player not ready"));
    expect(unready).toContain("only if asked");
    expect(unready).not.toContain("Finish signing in");
  });
  it("returns the explicit local handoff receipt without inferring provider or room state", async () => {
    const request = { kind: "saved", session: "local-row" } as const;
    const back = { kind: "return", ticket: "local-opaque" } as const;
    vi.mocked(invoke).mockClear().mockResolvedValueOnce("local-opaque").mockResolvedValueOnce(null)
      .mockRejectedValueOnce(new Error("changed"));
    expect(await manualProviderHandoff(request)).toBe("local-opaque");
    expect(await manualProviderHandoff(back)).toBeNull();
    await expect(manualProviderHandoff(back)).rejects.toThrow("changed");
    expect(vi.mocked(invoke).mock.calls).toEqual([request, back, back].map(step => ["manual_provider_handoff", { step }]));
  });
  it("uses typed local website status, exact cancel/return and never claims account or title readiness", async () => {
    const pending = {phase:"websiteSessionUnverified",accountStatus:"unverified",titleReady:false,ticket:"owned-ticket",remainingMs:23};
    const cancelled = {phase:"cancelled",accountStatus:"unavailable",titleReady:false,ticket:null,remainingMs:null};
    const confirmed = {phase:"manualReturnConfirmed",accountStatus:"unverified",titleReady:false,ticket:null,remainingMs:null};
    const begin = {kind:"saved",session:"owned-row"} as const, status={kind:"status",ticket:"owned-ticket"} as const, cancel={kind:"cancel",ticket:"owned-ticket"} as const, back={kind:"return",ticket:"owned-ticket"} as const;
    vi.mocked(invoke).mockClear().mockResolvedValueOnce(pending).mockResolvedValueOnce(pending).mockResolvedValueOnce(cancelled).mockResolvedValueOnce(confirmed);
    expect(await manualProviderConnection(begin)).toEqual(pending);
    expect(await manualProviderConnection(status)).toEqual(pending);
    expect(await manualProviderConnection(cancel)).toEqual(cancelled);
    expect(await manualProviderConnection(back)).toEqual(confirmed);
    expect(vi.mocked(invoke).mock.calls).toEqual([begin,status,cancel,back].map(step=>["manual_provider_connection",{step}]));
    // A status/focus read cannot manufacture a successful continuation.
    for (const wrong of [confirmed,{...pending,ticket:"other"},{...pending,titleReady:true},{...pending,accountStatus:"verified"},{...pending,providerUrl:"private"},{...pending,remainingMs:600001}]) {
      vi.mocked(invoke).mockResolvedValueOnce(wrong);
      await expect(manualProviderConnection(status)).rejects.toThrow(/Invalid local website/);
    }
  });
  it("keeps the exact schedule mutation IPC arguments, success, and error behavior", async () => {
    const input = { scheduleId: "sched", mediaId: "new-title", scheduledStartUtcMs: 111, plannedPreloadUtcMs: 22 };
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    vi.mocked(invoke).mockClear().mockResolvedValueOnce(null).mockResolvedValueOnce(null)
      .mockRejectedValueOnce("not authorized").mockRejectedValueOnce("not authorized");
    expect(await updateAndBroadcastSchedule(input)).toBe(true);
    expect(await deleteSchedule(input.scheduleId)).toBe(true);
    expect(await updateAndBroadcastSchedule(input)).toBe(false);
    expect(await deleteSchedule(input.scheduleId)).toBe(false);
    expect(vi.mocked(invoke).mock.calls).toEqual([["update_and_broadcast_schedule", input],
      ["delete_schedule", { scheduleId: "sched" }], ["update_and_broadcast_schedule", input], ["delete_schedule", { scheduleId: "sched" }]]);
    expect(log).toHaveBeenCalledTimes(2);
  });

  it("keeps discovery search, exact resume and observed preparation on provider-specific IPC", async () => {
    const url = "https://www.netflix.com/watch/80181170?ep=80181172";
    const saved = { sessionId: "fixture-resume", providerId: "netflix", url, title: "Fixture Show",
      positionMs: 70_000, durationMs: 900_000 };
    vi.mocked(invoke).mockClear()
      .mockResolvedValueOnce({})
      .mockResolvedValueOnce(saved)
      .mockResolvedValueOnce({})
      .mockResolvedValueOnce({ contentReady: true })
      .mockResolvedValueOnce({ screen: "LOBBY" });

    await openProviderBrowser("netflix", { title: "Fixture Show" });
    expect(await getProviderResume(saved.sessionId)).toEqual(saved);
    await openProviderBrowser(saved.providerId, { directUrl: saved.url });
    await prepareProviderContent(saved.providerId, "fixture-tab", "observed-key", saved.sessionId);
    await createPreparedProviderParty(saved.providerId, saved.url, "observed-key", saved.sessionId);

    expect(vi.mocked(invoke).mock.calls).toEqual([
      ["open_provider_browser", { providerId: "netflix", title: "Fixture Show" }],
      ["provider_resume_candidate", { sessionId: saved.sessionId }],
      ["open_provider_browser", { providerId: "netflix", directUrl: url }],
      ["prepare_provider_content", {
        providerId: "netflix", targetId: "fixture-tab", selectionKey: "observed-key", resumeId: saved.sessionId,
      }],
      ["create_prepared_provider_party", {
        providerId: "netflix", url, selectionKey: "observed-key", resumeId: saved.sessionId,
      }],
    ]);
  });
  it("carries content confirmation into the backend attachment gate", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ screen: "LOBBY" });
    await launchProvider(
      "youtube",
      "https://www.youtube.com/watch?v=abcdefghijk",
      "PROVIDER_SYNC",
      "observed-key",
    );
    expect(invoke).toHaveBeenLastCalledWith("launch_provider", {
      providerId: "youtube",
      url: "https://www.youtube.com/watch?v=abcdefghijk",
      mode: "PROVIDER_SYNC",
      selectionKey: "observed-key",
    });
  });
  it.each([
    "MP-PROVIDER-001",
    "MP-PROVIDER-003",
    "MP-PROVIDER-005",
    "MP-PROVIDER-006",
    "MP-PROVIDER-007",
  ])("surfaces actionable profile recovery for %s without raw paths", (code) => {
    const message = providerSessionErrorMessage(
      new BackendCommandError("open_provider_browser", `${code} /private/sensitive/path`),
    );
    expect(message).toBeTruthy();
    expect(message).not.toContain("/private/sensitive/path");
  });
  it("does not imply confirmation when requesting a reset", async () => {
    vi.mocked(invoke).mockRejectedValueOnce("MP-PROVIDER-007 confirmation required");
    vi.spyOn(console, "error").mockImplementation(() => {});
    await expect(resetProviderSession("youtube", false)).rejects.toMatchObject({
      code: "MP-PROVIDER-007",
    });
    expect(invoke).toHaveBeenLastCalledWith("reset_provider_session", {
      providerId: "youtube",
      confirmed: false,
    });
  });

  it("sends the explicitly confirmed reset to the selected provider only", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ screen: "SETTINGS" });
    await resetProviderSession("netflix", true);
    expect(invoke).toHaveBeenLastCalledWith("reset_provider_session", {
      providerId: "netflix",
      confirmed: true,
    });
  });
  it("carries the signed-in browser preservation flag into room creation", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ screen: "LOBBY" });
    await createLocalParty(null, true);
    expect(invoke).toHaveBeenLastCalledWith("create_local_party", {
      mediaPath: null,
      keepProviderSession: true,
    });
  });

  it("threads the same owned request through creation, receipt, and cancellation", async () => {
    const requestId = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const request = { source: "link" as const, url: "https://example.invalid/authorized-fixture" };
    vi.mocked(invoke).mockClear().mockResolvedValue({});
    await createOwnedParty(requestId, request);
    await completeOwnedParty(requestId);
    await cancelOwnedParty(requestId);
    await retryGuestMovie();
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ["create_owned_party", { requestId, request }],
      ["complete_owned_party", { requestId }],
      ["cancel_owned_party", { requestId }],
      ["retry_guest_canonical_media", {}],
    ]);
  });

  it("keeps browser preservation opt-in for ordinary local rooms", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ screen: "LOBBY" });
    await createLocalParty("/movies/film.mkv");
    expect(invoke).toHaveBeenLastCalledWith("create_local_party", {
      mediaPath: "/movies/film.mkv",
      keepProviderSession: false,
    });
  });

  it("rejects a failed provider attachment with its actionable code", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    vi.mocked(invoke).mockRejectedValueOnce("MP-PROVIDER-004 sign in before creating the room");
    const result = launchProvider("youtube", "https://www.youtube.com/", "PROVIDER_SYNC");
    await expect(result).rejects.toBeInstanceOf(BackendCommandError);
    await expect(result).rejects.toMatchObject({
      command: "launch_provider",
      code: "MP-PROVIDER-004",
    });
  });
});
