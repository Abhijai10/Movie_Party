import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { linkRows } from "../test-ui/w1LinkMock";
const classifyPasteLink = (url: string, resume = false) => {
  const row = linkRows.find(r => r.url === url && r.intent === (resume ? "directResume" : "hostPaste"));
  if (!row) throw new Error("Missing native-generated synthetic decision");
  return row.decision;
};
const canCheckDirect = (d: ReturnType<typeof classifyPasteLink>) => d.actions.includes("checkDirect");

describe("single Paste Link route", () => {
  it.each([
    ["https://media.example/movie.mp4?sig=private", "direct"],
    ["https://media.example/m.webm#sha256=" + "a".repeat(64), "direct"],
    ["https://media.example/extensionless", "unknown"],
    ["https://media.example/screen.html", "website"],
    ["https://www.youtube.com/watch?v=abcdefghijk", "youtube"],
    ["https://youtu.be/abcdefghijk", "youtube"],
    ["https://www.netflix.com/title/42", "website"],
    ["https://www.youtube.com/playlist?list=example", "unsupported"],
    ["https://youtube.com.evil.example/watch?v=abcdefghijk", "unknown"],
    ["https://youtube.com/watch?v=abcdefghijk&v=0123456789a", "unsupported"],
    ["https://www.youtube-nocookie.com/embed/abcdefghijk", "unsupported"],
    ["https://media.example/live.m3u8", "direct"],
    ["https://media.example/vod.mpd", "unsupported"],
    ["http://media.example/movie.mp4?private=1", "unsupported"],
    ["https://user:pass@media.example/movie.mp4", "unsupported"],
    ["file:///private/clip.mp4", "unsupported"],
    ["https://private-device.local/one", "unsupported"],
  ] as const)("classifies without opening %s", (url, route) => {
    expect(classifyPasteLink(url).route).toBe(route);
  });

  it("offers direct-vs-manual explicitly only for uncertain destinations", () => {
    let choice = classifyPasteLink("https://media.example/extensionless");
    expect(canCheckDirect(choice)).toBe(true);
    expect(choice.actions.includes("createManual")).toBe(true);
    choice = classifyPasteLink("https://www.netflix.com/title/42");
    expect(canCheckDirect(choice)).toBe(false);
    expect(choice.actions.includes("createManual")).toBe(true);
    // The plain MP4 case remains an actual native fixture in the same
    // W1 unit gate. The renderer consumes actual native wire rows, never
    // inventing a JS classification for an uncaptured URL. Test every
    // captured direct source (signed MP4/WebM and plain HLS) more strictly.
    const nativeCases=readFileSync(new URL("../../src-tauri/src/providers/link_capability.rs",import.meta.url),"utf8");
    expect(nativeCases).toMatch(/"https:\/\/owned\.example\/watch\.mp4",\s*LinkKind::Direct,\s*LinkAction::CheckDirect/);
    const directRows=linkRows.filter(r=>r.intent==="hostPaste"&&r.decision.route==="direct");
    expect(directRows.some(r=>r.url.includes(".mp4?"))).toBe(true);
    expect(directRows.some(r=>r.url.includes(".webm#"))).toBe(true);
    expect(directRows.some(r=>r.url.endsWith(".m3u8"))).toBe(true);
    for (const row of directRows) expect(row.decision.actions).toEqual(["checkDirect"]);
    choice = classifyPasteLink("http://media.example/extensionless");
    expect(choice.actions.includes("createManual")).toBe(false);
  });

  it("keeps saved direct rooms direct-only and refuses explicit incompatible routes", () => {
    expect(classifyPasteLink("https://media.example/extensionless", true).route).toBe("direct");
    expect(classifyPasteLink("https://www.youtube.com/watch?v=abcdefghijk", true).route).toBe("unsupported");
    expect(classifyPasteLink("https://www.netflix.com/title/42", true).route).toBe("unsupported");
  });

  it("errors and labels never echo a URL's origin or access parameters", () => {
    const raw = "https://sensitive-project.example/movie.mp4?token=private";
    const result = JSON.stringify(classifyPasteLink(raw));
    expect(result).not.toContain("sensitive-project");
    expect(result).not.toContain("token");
    expect(result).not.toContain("?token=private");
    for (const row of linkRows) {
      expect(row.decision.title).toBeNull();
      expect(row.decision.observedControls).toEqual([]);
      expect(JSON.stringify(row.decision)).not.toContain(row.url || "nonexistent-empty-input");
    }
  });
  it("uses exact native fail-closed decisions across all input contexts", () => {
    const blocked = linkRows.filter(row => row.url === "https://cinejoy.pk/");
    expect(blocked).toHaveLength(6);
    for (const row of blocked) {
      expect(row.decision.reason).toBe("siteUnapproved");
      expect(row.decision.actions).toEqual([]);
    }
    const page = classifyPasteLink("https://media.example/watch.html");
    expect(page.actions).toEqual(["createManual"]);
    expect(page.verification).toBe("manualOnly");
    const yt = classifyPasteLink("https://youtu.be/abcdefghijk");
    expect(yt.verification).toBe("officialPlayerRequired");
    expect(yt.edition).toBe("notObserved");
    expect(linkRows).toHaveLength(44);
    const native = process.env.MP_W1_LINK_WIRE_CAPTURE;
    if (native) expect(readFileSync(new URL("../test-ui/w1-link-decisions.json", import.meta.url))).toEqual(readFileSync(native));
  });

});
