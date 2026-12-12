import { beforeEach, describe, expect, it, vi } from "vitest";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

const { approveGenericSource, openGenericSourceLocally } = await import(
  "./appRuntime"
);

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue({});
});

describe("the guest's opening commands", () => {
  it("carries which address the guest agreed to open", async () => {
    await approveGenericSource(4, "shared");
    expect(invoke).toHaveBeenCalledWith("approve_generic_source", {
      generation: 4,
      intent: "shared",
    });

    invoke.mockClear();
    await approveGenericSource(4, "local");
    expect(invoke).toHaveBeenCalledWith("approve_generic_source", {
      generation: 4,
      intent: "local",
    });
  });

  it("sends a locally supplied address only to the local command", async () => {
    await openGenericSourceLocally("http://192.168.1.20:8080/movies/heat");
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("open_generic_source_locally", {
      url: "http://192.168.1.20:8080/movies/heat",
    });
    expect(
      invoke.mock.calls.some(
        ([command]) => command === "approve_generic_source",
      ),
    ).toBe(false);
  });
});
