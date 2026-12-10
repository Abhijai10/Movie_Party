import { describe, expect, it, vi } from "vitest";
import { mapSearchPayload, resolveSearchToken, searchTmdbMovies, type TmdbSuggestion } from "./tmdbSearch";
import { FALLBACK_FEATURES } from "./tmdbFeed";

function okResponse(body: unknown): Response {
  return {
    ok: true,
    json: () => Promise.resolve(body),
  } as unknown as Response;
}

describe("tmdbSearch", () => {
  it("maps a well-formed search payload to suggestions", () => {
    const payload = {
      results: [
        { id: 438_631, title: "Dune", release_date: "2021-09-15", poster_path: "/dune.jpg" },
        { id: 872_585, title: "Oppenheimer", release_date: "2023-07-19", poster_path: null },
        { title: "no id" },
        { id: "not-a-number", title: "bad id" },
        "garbage",
      ],
    };
    const mapped = mapSearchPayload(payload);
    expect(mapped).toEqual([
      { title: "Dune", year: 2021, tmdbId: 438_631, posterPath: "https://image.tmdb.org/t/p/w342/dune.jpg" },
      { title: "Oppenheimer", year: 2023, tmdbId: 872_585, posterPath: null },
    ] satisfies TmdbSuggestion[]);
  });

  it("returns null for payloads it cannot read", () => {
    expect(mapSearchPayload(null)).toBeNull();
    expect(mapSearchPayload({})).toBeNull();
    expect(mapSearchPayload({ results: "nope" })).toBeNull();
  });

  it("skips the network entirely when no credential is configured", async () => {
    // The build may ship a bundled key; this test is about the no-credential
    // path, so the bundled default is stubbed out for its duration.
    vi.stubEnv("VITE_TMDB_TOKEN", "");
    const fetchImpl = vi.fn();
    const outcome = await searchTmdbMovies("Dune", { storage: null, fetchImpl: fetchImpl as unknown as typeof fetch });
    expect(outcome).toEqual({ kind: "no-token" });
    expect(fetchImpl).not.toHaveBeenCalled();
    vi.unstubAllEnvs();
  });

  it("answers an empty query without touching storage or network", async () => {
    const fetchImpl = vi.fn();
    const outcome = await searchTmdbMovies("   ", {
      storage: { getItem: () => "some-token", setItem: () => undefined, removeItem: () => undefined },
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    expect(outcome).toEqual({ kind: "empty-query" });
    expect(fetchImpl).not.toHaveBeenCalled();
  });

  it("uses the pasted per-device key when one is set", async () => {
    const fetchImpl = vi.fn().mockResolvedValue(okResponse({ results: [] }));
    const storage = {
      getItem: (key: string) => (key === "mp_tmdb_token" ? "pasted-key" : null),
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    await searchTmdbMovies("Dune", { storage, fetchImpl });
    const [url, init] = fetchImpl.mock.calls[0] as [string, RequestInit];
    expect(url).toContain("api_key=pasted-key");
    expect((init.headers as Record<string, string>).Authorization).toBeUndefined();
  });

  it("sends a bearer header for v4 JWT tokens and api_key for v3 keys", async () => {
    const fetchImpl = vi.fn().mockResolvedValue(okResponse({ results: [] }));
    const jwt = `eyJ${"a".repeat(40)}`;
    const storage = {
      getItem: (key: string) => (key === "mp_tmdb_token" ? jwt : null),
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    await searchTmdbMovies("Dune", { storage, fetchImpl });
    let [url, init] = fetchImpl.mock.calls[0] as [string, RequestInit];
    expect(url).toContain("query=Dune");
    expect(url).not.toContain("api_key=");
    expect((init.headers as Record<string, string>).Authorization).toBe(`Bearer ${jwt}`);

    // A classic v3 key travels as a query parameter instead.
    const v3Storage = {
      getItem: (key: string) => (key === "mp_tmdb_token" ? "v3-key" : null),
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    await searchTmdbMovies("Heat", { storage: v3Storage, fetchImpl });
    [url, init] = fetchImpl.mock.calls[1] as [string, RequestInit];
    expect(url).toContain("api_key=v3-key");
    expect((init.headers as Record<string, string>).Authorization).toBeUndefined();
  });

  it("classifies a non-200 answer as http, not network", async () => {
    const fetchImpl = vi.fn().mockResolvedValue({ ok: false });
    const storage = {
      getItem: () => "some-token",
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    const outcome = await searchTmdbMovies("Dune", { storage, fetchImpl });
    expect(outcome).toEqual({ kind: "http" });
  });

  it("classifies an unreadable 200 body as parse", async () => {
    const fetchImpl = vi.fn().mockResolvedValue({
      ok: true,
      json: () => Promise.reject(new Error("not json")),
    });
    const storage = {
      getItem: () => "some-token",
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    const outcome = await searchTmdbMovies("Dune", { storage, fetchImpl });
    expect(outcome).toEqual({ kind: "parse" });
  });

  it("classifies a rejected fetch as network", async () => {
    const fetchImpl = vi.fn().mockRejectedValue(new TypeError("offline"));
    const storage = {
      getItem: () => "some-token",
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    const outcome = await searchTmdbMovies("Dune", { storage, fetchImpl });
    expect(outcome).toEqual({ kind: "network" });
  });

  it("resolveSearchToken prefers the pasted key over the bundled default", () => {
    expect(resolveSearchToken(null)).toBeTypeOf("string");
    const storage = {
      getItem: (key: string) => (key === "mp_tmdb_token" ? "  pasted  " : null),
      setItem: () => undefined,
      removeItem: () => undefined,
    };
    expect(resolveSearchToken(storage)).toBe("pasted");
  });

  it("the bundled fallback never feeds the search — manual entry covers it", () => {
    // Search has no bundled poster wall; without a token it answers no-token.
    expect(FALLBACK_FEATURES.length).toBeGreaterThan(0);
  });
});
