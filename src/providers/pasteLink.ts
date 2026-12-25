/** Local shape hint only. Native destination/decode checks and YouTube's
 * official preflight decide whether a source can actually play. */
export type PasteLinkRoute = "empty" | "direct" | "youtube" | "website" | "unknown" | "unsupported";
export type PasteLinkChoice = {
  route: PasteLinkRoute;
  hint: string;
  manualAvailable: boolean;
  directCandidate: boolean;
};

export const exactCost = "120s limit; 4 GiB at 10 Mbps ~57 min.";
const choice = (route: PasteLinkRoute, hint: string, manualAvailable = false, directCandidate = false): PasteLinkChoice =>
  ({ route, hint, manualAvailable, directCandidate });
const refuse = (hint: string) => choice("unsupported", hint);
const youtube = /^(?:(?:www|m)\.)?youtube\.com$|^youtu\.be$/;
const youtubeFamily = /(^|\.)(youtube(?:-nocookie)?\.com|youtu\.be)$/;
const providerFamily = /(^|\.)(netflix|primevideo|amazon|hotstar|jiohotstar|jiocinema|disneyplus|hulu|max|hbomax|jiostar)\.com$/;

export function classifyPasteLink(raw: string, resume = false): PasteLinkChoice {
  const value = raw.trim();
  if (!value) return choice("empty", "Video/website address.");
  const invalid = "Valid HTTP(S) link needed.";
  if (value.length > 8192 || Array.from(value).some(c => c.charCodeAt(0) < 32 || c.charCodeAt(0) === 127)) return refuse(invalid);
  let url: URL;
  try { url = new URL(value); } catch { return refuse(invalid); }
  const https = url.protocol === "https:";
  if ((!https && url.protocol !== "http:") || url.username || url.password) return refuse("HTTP(S), no username/password.");
  const host = url.hostname.toLowerCase().replace(/\.$/, "");
  const path = url.pathname.toLowerCase();
  if (/(^|\.)(localhost|local|internal|lan|home\.arpa)$/.test(host)) return refuse("Public address, not private.");
  const resumeOnly = "Resume: same-file direct link.";
  if (youtubeFamily.test(host)) {
    const ids = url.searchParams.getAll("v");
    const [first, second, ...rest] = url.pathname.split("/").filter(Boolean);
    const id = host === "youtu.be" && !second ? first
      : url.pathname === "/watch" && ids.length === 1 ? ids[0]
      : !rest.length && first && ["embed", "shorts", "live"].includes(first) ? second : undefined;
    if (!resume && https && !url.port && value.length <= 4096 && !value.includes("\\") && youtube.test(host) && id && /^[A-Za-z0-9_-]{11}$/.test(id)) {
      return choice("youtube", "Official YouTube: check embed/playback before Ready.");
    }
    return refuse(resume ? resumeOnly : "HTTPS YouTube video; no playlist/channel.");
  }
  if (providerFamily.test(host)) return resume || !https ? refuse(resumeOnly) :
    choice("website", "Provider page: provider/manual room.", true);
  if (path.endsWith(".m3u8") && https) return choice("direct", "Clear HLS: both Mac + mpv, ≤256 fragments (25m36s at 6s). Sampled, no SHA-256.", false, true);
  if (/\.(m3u8?|mpd)$/.test(path)) return refuse("HTTPS VOD fMP4/MP4/WebM only; no live/protected/DASH.");
  if (!https && url.search) return refuse("Access parameters need HTTPS.");
  if (resume || /\.(mp4|webm)$/.test(path)) return choice("direct", "Native file/timeline check.", false, true);
  const website = /\.(html?|php|aspx?)$/.test(path);
  if (website && !https) return refuse("Manual website rooms: HTTPS only.");
  return choice(website ? "website" : "unknown", (website ? "Likely website" : "Video or website")+": direct check or manual playback.", https, true);
}

export const canCheckDirect = (result: PasteLinkChoice) => result.directCandidate;
