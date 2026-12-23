import { describe, expect, it } from "vitest";
import { canCheckDirect, classifyPasteLink } from "./pasteLink";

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
    ["https://media.example/live.m3u8", "unsupported"],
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
    expect(choice.manualAvailable).toBe(true);
    choice = classifyPasteLink("https://www.netflix.com/title/42");
    expect(canCheckDirect(choice)).toBe(false);
    expect(choice.manualAvailable).toBe(true);
    choice = classifyPasteLink("https://media.example/movie.mp4");
    expect(choice.manualAvailable).toBe(false);
    choice = classifyPasteLink("http://media.example/extensionless");
    expect(choice.manualAvailable).toBe(false);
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
    expect(result).not.toContain("private");
  });
});
