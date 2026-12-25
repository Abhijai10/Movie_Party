import { describe, expect, it, vi } from "vitest";
import { discoveryAvailability, mapAvailability, mapDiscovery, searchDiscovery, supportedOffer } from "./tmdbDiscovery";
const storage = { getItem: () => "fixture-key", setItem() {}, removeItem() {} };
const item = { kind: "tv", id: 991 } as const;
const response = (payload: unknown, status = 200) => new Response(JSON.stringify(payload), { status });
describe("Movie Party discovery metadata", () => {
  it("keeps same-name movies and TV series distinct, drops people and non-CDN posters", () => {
    expect(mapDiscovery({ results: [
      { media_type: "movie", id: 10, title: "Same name", release_date: "2011-02-01", poster_path: "/ok.jpg" },
      { media_type: "tv", id: 10, name: "Same name", first_air_date: "2019-05-01", poster_path: "//other.invalid/g.jpg" },
      { media_type: "person", id: 15, name: "Actor" },
    ] })).toEqual([
      { id: 10, kind: "movie", title: "Same name", year: "2011", poster: "https://image.tmdb.org/t/p/w342/ok.jpg" },
      { id: 10, kind: "tv", title: "Same name", year: "2019", poster: null },
    ]);
  });
  it("uses only the chosen region and preserves all five offer types", () => {
    const prime = { provider_id: 119, provider_name: "Amazon Prime Video" };
    const availability = { results: { US: { ads: [prime] }, IN: {
      link: "https://www.themoviedb.org/tv/991/watch?locale=US",
      flatrate: [prime], ads: [prime], free: [prime], rent: [prime], buy: [prime],
    } } };
    expect(mapAvailability(availability, "IN")).toMatchObject({
      region: "IN", listing: "https://www.themoviedb.org/tv/991/watch?locale=IN",
      offers: ["flatrate", "free", "ads", "rent", "buy"].map((kind) => ({ kind, adapter: "prime" })),
    });
    expect(mapAvailability(availability, "GB")?.offers).toEqual([]);
    expect(mapAvailability({ results: { IN: { link: "https://other.invalid/tv/991/watch" } } }, "IN")?.listing).toBeNull();
  });
  it("does not turn Amazon Video or channel add-ons into a Prime subscription or map wrong IDs", () => {
    expect(supportedOffer(10, "Amazon Video", "IN")).toBeNull();
    expect(supportedOffer(119, "Movie Channel Amazon Channel", "IN")).toBeNull();
    expect(supportedOffer(99999, "Netflix", "IN")).toBeNull();
    expect(supportedOffer(1796, "Netflix Standard with Ads", "IN")).toBe("netflix");
    expect(supportedOffer(122, "Disney+ Hotstar", "IN")).toBe("jiohotstar");
    expect(supportedOffer(2336, "JioHotstar", "IN")).toBe("jiohotstar");
    expect(supportedOffer(2332, "JioHotstar", "IN")).toBeNull();
    expect(supportedOffer(122, "Disney+ Hotstar", "ID")).toBeNull();
  });
  it("uses the TV endpoint, reuses fresh offers, shows labelled stale data only for this lookup, and surfaces limits", async () => {
    const fetchImpl = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(response({ results: { IN: { free: [{ provider_id: 8, provider_name: "Netflix" }] } } }))
      .mockResolvedValueOnce(response({}, 429))
      .mockResolvedValueOnce(response({}, 429));
    const deps = { storage, fetchImpl, now: () => 10 };
    expect((await discoveryAvailability(item, "IN", deps)).status).toBe("ok");
    expect(fetchImpl.mock.calls[0]?.[0]).toContain("/3/tv/991/watch/providers");
    expect((await discoveryAvailability(item, "IN", deps)).status).toBe("ok");
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect((await discoveryAvailability(item, "IN", { ...deps, now: () => 16 * 60_000 })).status).toBe("stale");
    expect((await discoveryAvailability(item, "GB", deps)).status).toBe("limited");
  });
  it("distinguishes a clean empty result from an offline or malformed catalogue", async () => {
    const fetchImpl = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(response({ results: [] }))
      .mockRejectedValueOnce(new TypeError("fixture offline"))
      .mockResolvedValueOnce(response({ results: null }));
    expect(await searchDiscovery("fixture empty catalogue", { storage, fetchImpl })).toEqual({status: "ok", data: []});
    expect(await searchDiscovery("fixture offline catalogue", { storage, fetchImpl })).toEqual({status: "offline"});
    expect(await searchDiscovery("fixture malformed catalogue", { storage, fetchImpl })).toEqual({status: "unavailable"});
  });
  it("labels saved public catalogue data stale when the explicit credential is gone", async () => {
    vi.stubEnv("VITE_TMDB_TOKEN", "");
    try {
      const fetchImpl = vi.fn<typeof fetch>().mockResolvedValue(response({ results: [] }));
      expect((await searchDiscovery("fixture cached without credential", { storage, fetchImpl, now: () => 10 })).status).toBe("ok");
      expect((await searchDiscovery("fixture cached without credential", { storage: null, fetchImpl, now: () => 11 })).status).toBe("stale");
      expect(fetchImpl).toHaveBeenCalledTimes(1);
    } finally { vi.unstubAllEnvs(); }
  });
  it("remembers only valid regions and clears a persisted selection when requested", async () => {
    const { rememberWatchRegion, readWatchRegion } = await import("./tmdbDiscovery");
    let value: string | null = null;
    const mocked = { getItem: () => value, setItem: (_key: string, next: string) => { value = next; }, removeItem: () => { value = null; } };
    rememberWatchRegion("IN", mocked);
    expect(readWatchRegion(mocked)).toBe("IN");
    rememberWatchRegion("invalid", mocked);
    expect(readWatchRegion(mocked)).toBe("IN");
    rememberWatchRegion("", mocked);
    expect(readWatchRegion(mocked)).toBe("");
  });
  it("does no work without creds or after cancellation, and aborts a superseded lookup", async () => {
    vi.stubEnv("VITE_TMDB_TOKEN", "");
    const fetchImpl = vi.fn<typeof fetch>();
    expect(await searchDiscovery("new movie", { storage: null, fetchImpl })).toEqual({ status: "missing-key" });
    expect(fetchImpl).not.toHaveBeenCalled();
    const controller = new AbortController();
    fetchImpl.mockImplementation((_url, options) => new Promise((_resolve, reject) => {
      options?.signal?.addEventListener("abort", () => { reject(Error("cancelled")); });
    }));
    const pending = searchDiscovery("cancel late fixture", { storage, fetchImpl, signal: controller.signal });
    controller.abort();
    expect(await pending).toEqual({ status: "cancelled" });
    vi.unstubAllEnvs();
  });
});

describe("M32B precise catalogue resolution", () => {
  it("checks the exact episode identity before asking for the selected season's regional offers", async () => {
    const tmdb = await import("./tmdbDiscovery");
    const request = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(response({ id: 33, name: "Wrong installment", season_number: 3, episode_number: 12, show_id: 333 }))
      .mockResolvedValueOnce(response({ id: 34, name: "Exact episode", season_number: 3, episode_number: 2, show_id: 2091 }))
      .mockResolvedValueOnce(response({
        results: { IN: { link: "https://www.themoviedb.org/tv/2091-fixture/season/3/watch?locale=GB",
          rent: [{ provider_id: 192, provider_name: "YouTube" }] } },
      }));
    const series = { kind: "tv", id: 2091 } as const;
    const options = { storage, fetchImpl: request };
    expect(await tmdb.discoveryEpisode(series, 3, 2, options)).toEqual({ status: "unavailable" });
    const result = await tmdb.discoveryEpisode(series, 3, 2, options);
    expect(result).toEqual({ status: "ok", data: { kind: "episode", id: 34, seriesId: 2091, season: 3, episode: 2, title: "Exact episode" } });
    if (!("data" in result)) throw new Error("expected normalized episode");
    expect(await tmdb.discoveryAvailability(result.data, "IN", options)).toMatchObject({
      status: "ok", data: { scope: "season", region: "IN", listing: "https://www.themoviedb.org/tv/2091-fixture/season/3/watch?locale=IN",
        offers: [{ adapter: "youtube", kind: "rent" }] },
    });
    expect(request.mock.calls.map(([url]) => url)).toMatchObject([
      expect.stringContaining("/tv/2091/season/3/episode/2"),
      expect.stringContaining("/tv/2091/season/3/episode/2"),
      expect.stringContaining("/tv/2091/season/3/watch/providers"),
    ]);
  });

  it("rejects a listing for a different title, media type or season", () => {
    for (const link of [
      "https://www.themoviedb.org/tv/991/watch",
      "https://www.themoviedb.org/movie/992/watch",
      "https://www.themoviedb.org/movie/991/season/3/watch",
      "https://provider.example/movie/991/watch",
    ]) {
      expect(mapAvailability({ results: { IN: { link } } }, "IN", { kind: "movie", id: 991 })?.listing).toBeNull();
    }
    expect(mapAvailability({ results: { IN: { link: "https://www.themoviedb.org/tv/991/season/8/watch" } } }, "IN",
      { kind: "episode", id: 44, seriesId: 991, season: 3, episode: 1, title: "Exact" })?.listing).toBeNull();
  });

  it("retains distinct offer categories without promoting remembered accounts", async () => {
    const { offerKey, episodeNumber } = await import("./tmdbDiscovery");
    const offers = [
      { id: 8, name: "Netflix", kind: "flatrate", adapter: "netflix" },
      { id: 119, name: "Prime", kind: "rent", adapter: "prime" },
      { id: 119, name: "Prime", kind: "buy", adapter: "prime" },
    ] satisfies import("./tmdbDiscovery").Offer[];
    expect(offers.map(offerKey)).toEqual(["flatrate:8", "rent:119", "buy:119"]);
    expect(episodeNumber("0", true)).toBe(0);
    expect(episodeNumber("0")).toBeNull();
    expect(episodeNumber("3.5")).toBeNull();
    expect(episodeNumber("99999")).toBeNull();
  });
});

it("M41H does not hide an invalid override behind fresh cache, and ignores earlier in-flight results", async () => {
  vi.stubEnv("VITE_TMDB_TOKEN", "");
  try {
    const { setTmdbToken } = await import("./tmdbFeed");
    const data = new Map<string, string>();
    const store = { getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => { data.set(key, value); },
      removeItem: (key: string) => { data.delete(key); } };
    const fetchImpl = vi.fn<typeof fetch>().mockResolvedValueOnce(response({ results: [] }))
      .mockResolvedValueOnce(response({}, 401));
    expect((await searchDiscovery("M41H exact synthetic query", { storage: store, fetchImpl })).status).toBe("missing-key");
    expect(setTmdbToken(store, "synthetic-valid-key")).toBe(true);
    expect((await searchDiscovery("M41H exact synthetic query", { storage: store, fetchImpl })).status).toBe("ok");
    expect(setTmdbToken(store, "synthetic-invalid-override")).toBe(true);
    expect((await searchDiscovery("M41H exact synthetic query", { storage: store, fetchImpl })).status).toBe("unauthorized");
    expect(fetchImpl).toHaveBeenCalledTimes(2);
    expect(fetchImpl.mock.calls[1]?.[1]).toMatchObject({ redirect: "error", credentials: "omit" });
    let resolve!: (value: Response) => void;
    fetchImpl.mockImplementationOnce(() => new Promise((r) => { resolve = r; }));
    const pending = searchDiscovery("M41H later synthetic query", { storage: store, fetchImpl });
    expect(setTmdbToken(store, "")).toBe(true);
    resolve(response({ results: [] }));
    expect(await pending).toEqual({status:"cancelled"});
    expect((await searchDiscovery("M41H later synthetic query", { storage: store, fetchImpl })).status).toBe("missing-key");
  } finally { vi.unstubAllEnvs(); }
});
