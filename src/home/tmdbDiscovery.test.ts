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
