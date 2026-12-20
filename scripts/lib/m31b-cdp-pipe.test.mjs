import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { connectVisualPipe } from "./m31b-cdp-pipe.mjs";

function pipeFixture() {
  const input = new PassThrough();
  const output = new PassThrough();
  const written = [];
  input.setEncoding("utf8").on("data", (line) => {
    written.push(JSON.parse(line.slice(0, -1)));
  });
  const client = connectVisualPipe(input, output);
  return {
    client, written, output,
    emit: (message) => output.write(JSON.stringify(message) + "\0"),
  };
}

describe("M31B owned Chromium pipe transport", () => {
  it("resolves a large split screenshot frame without confusing adjacent page events", async () => {
    const { client, written, output } = pipeFixture();
    const page = client.session("own-page");
    const onRequest = vi.fn();
    page.on("Fetch.requestPaused", onRequest);
    const capture = page.send("Page.captureScreenshot", { format: "png" });
    expect(written).toEqual([{ id: 1, method: "Page.captureScreenshot", params: { format: "png" }, sessionId: "own-page" }]);
    const payload = "z".repeat(524_364);
    const screenshot = Buffer.from(JSON.stringify({ id: 1, result: { data: payload } }) + "\0");
    const adjacent = Buffer.from(JSON.stringify({
      method: "Fetch.requestPaused", sessionId: "own-page", params: { text: "test-π" },
    }) + "\0");
    output.write(screenshot.subarray(0, 13));
    output.write(screenshot.subarray(13, 64_000));
    output.write(screenshot.subarray(64_000, -1));
    output.write(Buffer.concat([screenshot.subarray(-1), adjacent.subarray(0, -4)]));
    output.write(adjacent.subarray(-4));
    await expect(capture).resolves.toEqual({ data: payload });
    expect(onRequest).toHaveBeenCalledExactlyOnceWith({ text: "test-π" });
    client.close();
  });

  it("does not deliver events from another CDP target to the active fixture page", () => {
    const { client, emit } = pipeFixture();
    const ownEvents = vi.fn();
    client.session("own-page").on("Page.frameNavigated", ownEvents);
    emit({ method: "Page.frameNavigated", sessionId: "different-page", params: {} });
    expect(ownEvents).not.toHaveBeenCalled();
    client.close();
  });

  it("keeps the CDP method in reported failures and rejects pending requests after close", async () => {
    const { client, emit, output } = pipeFixture();
    const fail = client.send("Browser.getVersion");
    emit({ id: 1, error: { message: "not ready" } });
    await expect(fail).rejects.toThrow("Browser.getVersion: not ready");
    const pending = client.send("Browser.close");
    const result = expect(pending).rejects.toThrow("Owned CDP pipe closed");
    output.destroy();
    await result;
  });
});
