import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const view = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

describe("P1 direct video UI wiring", () => {
  it("checks and creates a native link room only after an action, without presenting an unchecked link as ready", () => {
    const create = view("./CreatePartyView.tsx");
    const shell = view("../components/AppShell.tsx");
    expect(create).toContain("Paste video link");
    expect(create).toContain("Checking video…");
    expect(create).toContain('onCreateParty({ source: "link", url: activeSource, resumeId:');
    expect(create).not.toContain("play in Chromium");
    expect(shell).toContain('request.source === "link" ? { source: "link", url: source, resumeId: request.resumeId }');
  });

  it("uses a new locally typed link for a saved video rather than retaining or automatically opening a URL", () => {
    const shell = view("../components/AppShell.tsx");
    const create = view("./CreatePartyView.tsx");
    expect(shell).toContain('setDirectResumeId(candidate.sourceKind === "directVideo" ? candidate.sessionId : null)');
    expect(shell).toContain('setCreateSourceDefault("link")');
    expect(create).toContain("Paste a fresh link for the same video.");
  });

  it("blocks preview and readiness until the local player matched; the same cinema owns controls and privacy", () => {
    const lobby = view("./LobbyView.tsx");
    const ready = view("./ReadyCheckView.tsx");
    const cinema = view("./CinemaView.tsx");
    expect(lobby).toContain("DirectVideoLink room={snapshot.directVideo ?? undefined}");
    expect(lobby.match(/disabled=\{snapshot.directVideo\?\.ready === false\}/g)).toHaveLength(2);
    expect(ready).toContain("snapshot.directVideo?.ready === true");
    expect(cinema).toContain("snapshot.media?.mediaId ?? snapshot.directVideo?.mediaId");
    expect(cinema).toContain("snapshot.directVideo && !isPrivacyMode");
    expect(cinema).toContain("percent={snapshot.directVideo ? undefined : snapshot.buffer.percent}");
  });
});
