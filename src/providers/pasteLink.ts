/** Local shape hint only. Native destination/decode checks and YouTube's
 * official preflight decide whether a source can actually play. */
export type PasteLinkRoute = "empty" | "direct" | "youtube" | "website" | "unknown" | "unsupported";
export type PasteLinkChoice = {
  route: PasteLinkRoute;
  hint: string;
  manualAvailable: boolean;
  directCandidate: boolean;
};

const choice = (route: PasteLinkRoute, hint: string, manualAvailable = false, directCandidate = false): PasteLinkChoice =>
  ({ route, hint, manualAvailable, directCandidate });
const refuse = (hint: string) => choice("unsupported", hint);
const youtube = /^(?:(?:www|m)\.)?youtube\.com$|^youtu\.be$/;
const youtubeFamily = /(^|\.)(youtube(?:-nocookie)?\.com|youtu\.be)$/;
const providerFamily = /(^|\.)(netflix|primevideo|amazon|hotstar|jiohotstar|jiocinema|disneyplus|hulu|max|hbomax|jiostar)\.com$/;

export function classifyPasteLink(raw: string, resume = false): PasteLinkChoice {
  const value = raw.trim();
  if (!value) return choice("empty", "Paste a video or website address.");
  const invalid = "Paste a valid HTTP or HTTPS address.";
  if (value.length > 8192 || Array.from(value).some((c) => c.charCodeAt(0) < 32 || c.charCodeAt(0) === 127)) return refuse(invalid);
  let url: URL;
  try { url = new URL(value); } catch { return refuse(invalid); }
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return refuse("Use HTTP or HTTPS without a username or password.");
  const host = url.hostname.toLowerCase().replace(/\.$/, "");
  const https = url.protocol === "https:";
  const path = url.pathname.toLowerCase();
  if (/(^|\.)(localhost|local|internal|lan|home\.arpa)$/.test(host)) return refuse("Use a public address, not a private device.");
  const resumeOnly = "Resume using a direct link to the same file.";
  if (youtubeFamily.test(host)) {
    const ids = url.searchParams.getAll("v");
    const [first, second, ...rest] = url.pathname.split("/").filter(Boolean);
    const id = host === "youtu.be" && !second ? first
      : url.pathname === "/watch" && ids.length === 1 ? ids[0]
      : !rest.length && first && ["embed", "shorts", "live"].includes(first) ? second : undefined;
    if (!resume && https && !url.port && value.length <= 4096 && !value.includes("\\") && youtube.test(host) && id && /^[A-Za-z0-9_-]{11}$/.test(id)) {
      return choice("youtube", "Official YouTube player. Embedding and playback must be checked before Ready.");
    }
    return refuse(resume ? resumeOnly : "Paste an individual HTTPS YouTube video, not a channel or playlist.");
  }
  if (providerFamily.test(host)) return resume || !https ? refuse(resumeOnly) :
    choice("website", "Subscription or provider page. Choose its streaming provider or manual website room.", true);
  if (path.endsWith(".m3u8") && https) return choice("direct", "Check this clear, on-demand HLS video in the native player.", false, true);
  if (/\.(m3u8?|mpd)$/.test(path)) return refuse("Use an HTTPS on-demand fMP4 playlist, MP4 or WebM. Live, protected and DASH sources are not supported.");
  if (!https && url.search) return refuse("Links with access parameters require HTTPS.");
  if (resume || /\.(mp4|webm)$/.test(path)) return choice("direct", "Check the file and timeline in the native player.", false, true);
  if (/\.(html?|php|aspx?)$/.test(path)) return https ?
    choice("website", "Looks like a website. Choose manual playback or check it as a video.", true, true) :
    refuse("Manual website rooms require HTTPS.");
  return choice("unknown", "This may be a video or website. Choose a direct check or manual playback.", https, true);
}

export const canCheckDirect = (result: PasteLinkChoice) => result.directCandidate;
