import { describe, expect, it } from "vitest";
import type { GenericSourceDescriptor } from "../backend/appRuntime";
import { shareableAddress } from "./genericOpening";

function descriptor(
  destination: Partial<GenericSourceDescriptor["destination"]>,
): GenericSourceDescriptor {
  return {
    version: 1,
    roomId: "room-1",
    generation: 1,
    fingerprint: "a".repeat(16),
    destination: {
      scheme: "https",
      host: "cinema.example",
      pathDigest: "b".repeat(16),
      ...destination,
    },
  } as GenericSourceDescriptor;
}

describe("the guest's view of the host's page", () => {
  it("offers the address the host was able to share", () => {
    expect(
      shareableAddress(
        descriptor({ shareable: "https://cinema.example/film/the-long-night" }),
      ),
    ).toBe("https://cinema.example/film/the-long-night");
  });

  it("offers nothing when the descriptor carries no address", () => {
    expect(shareableAddress(descriptor({}))).toBeNull();
  });

  it("treats an empty address as nothing to open", () => {
    expect(shareableAddress(descriptor({ shareable: "" }))).toBeNull();
  });

  it("has nothing to open when no source arrived at all", () => {
    expect(shareableAddress(null)).toBeNull();
  });
});
