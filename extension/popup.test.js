import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

function fixture(send) {
  const nodes = new Map();
  const find = (id) => {
    if (!nodes.has(id)) nodes.set(id, {
      hidden: true, disabled: false, textContent: "", value: "", listeners: {},
      addEventListener(name, handler) { this.listeners[name] = handler; },
      replaceChildren() {},
    });
    return nodes.get(id);
  };
  vi.stubGlobal("document", { getElementById: find });
  vi.stubGlobal("browser", { runtime: { sendMessage: send }, tabs: { query: async () => [] } });
  return find;
}

beforeEach(() => { vi.resetModules(); });
afterEach(() => { vi.unstubAllGlobals(); });

describe("M34A extension popup reports actual worker outcomes", () => {
  it("shows a retryable visible error when the initial status rejects", async () => {
    const find = fixture(vi.fn().mockRejectedValue(Error("offline")));
    await import("./popup.js");
    await vi.waitFor(() => { expect(find("error").hidden).toBe(false); });
    expect(find("error-note").textContent).toContain("could not reach");
    expect(find("active").hidden).toBe(true);
  });

  it("does not present unlinked when worker unlink did not complete", async () => {
    const send = vi.fn().mockImplementation(({ type }) => {
      if (type === "DISCONNECT") return Promise.reject(Error("offline"));
      return Promise.resolve({ ok: true, phase: "READY" });
    });
    const find = fixture(send);
    await import("./popup.js");
    await vi.waitFor(() => { expect(find("ready").hidden).toBe(false); });
    await find("disconnect").listeners.click();
    expect(find("error").hidden).toBe(false);
    expect(find("needs-pairing").hidden).toBe(true);
    expect(find("disconnect").disabled).toBe(false);
  });

  it("does not announce a stale active tab if live state was unavailable", async () => {
    const send = vi.fn().mockImplementation(({ type }) => Promise.resolve(
      type === "SESSION_STATUS" ? { ok: false, guidance: "The tab is unavailable." } : { ok: true, phase: "ACTIVE" },
    ));
    const find = fixture(send);
    await import("./popup.js");
    await vi.waitFor(() => { expect(find("error").hidden).toBe(false); });
    expect(find("error-note").textContent).toBe("The tab is unavailable.");
    expect(find("active").hidden).toBe(true);
  });
});
