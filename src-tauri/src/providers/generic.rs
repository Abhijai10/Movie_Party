//! Generic website playback (M6A).
//!
//! Subscription providers have a negotiated content identity; a generic link is
//! an ordinary web page, so the only thing Movie Party can know about it is what
//! the page itself exposes through HTML media elements. This module keeps that
//! knowledge honest:
//!
//! * [`discovery_command`] lists every media element the browser may look at —
//!   top document, same-origin frames and open shadow roots — with the facts
//!   needed to tell a movie player apart from an advert, a background track or
//!   an unrelated element.
//! * [`decide`] picks a candidate only when the choice is unambiguous; two
//!   plausible players produce [`DiscoveryOutcome::Ambiguous`] so the user
//!   chooses instead of the adapter guessing.
//! * [`capability_command`] measures what the chosen element can really do, and
//!   [`MediaCapabilities::capability_set`] projects that into the playback
//!   contract, so an unsupported seek or rate change is reported as such
//!   instead of succeeding silently.
//!
//! Every command targets one element by token ([`MEDIA_ATTRIBUTE`]). A token
//! that no longer resolves makes the command answer `null`/`false` — an explicit
//! failure the coordinator can surface — rather than falling back to "the only
//! video on the page", which is how a playback command could otherwise land on
//! an advert.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::playback::contract::{CapabilitySet, PlaybackCapability};

use super::chrome::CdpCommand;

pub const GENERIC_MEDIA_SELECTOR: &str = "video,audio";
/// Attribute the page-side scripts stamp on a discovered element so later
/// commands address that exact element.
pub const MEDIA_ATTRIBUTE: &str = "data-movieparty-media";
/// A video smaller than this (128×128 px) is a thumbnail, an advert chip or a
/// decorative background, never the movie the room is watching.
pub const MIN_VIDEO_AREA: u64 = 16_384;
/// How far ahead of the runner-up the best candidate must be before the adapter
/// stops asking the user.
pub const DECISIVE_MARGIN: i64 = 300;
/// Candidates the chooser may show at once.
pub const MAX_CANDIDATES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderPlayerState {
    Playing,
    Paused,
    Buffering,
    Ended,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GenericMediaSnapshot {
    pub duration_seconds: Option<f64>,
    pub position_seconds: f64,
    pub paused: bool,
    pub ended: bool,
    pub ready_state: u8,
    pub buffered_end_seconds: Option<f64>,
}

impl GenericMediaSnapshot {
    pub fn player_state(self) -> ProviderPlayerState {
        if self.ended {
            return ProviderPlayerState::Ended;
        }

        if self.ready_state < 3 {
            return ProviderPlayerState::Buffering;
        }

        if self.paused {
            ProviderPlayerState::Paused
        } else {
            ProviderPlayerState::Playing
        }
    }

    pub fn buffer_ahead_seconds(self) -> Option<f64> {
        self.buffered_end_seconds
            .map(|buffered_end| (buffered_end - self.position_seconds).max(0.0))
    }
}

// ── Discovery ───────────────────────────────────────────────────────────────

/// One media element as the page reported it.
///
/// The page never sends URLs: a media URL can carry session tokens and says
/// nothing the adapter needs, so only structural facts cross the boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaCandidate {
    pub token: String,
    pub kind: String,
    pub visible: bool,
    pub in_viewport: bool,
    pub area: u64,
    pub playing: bool,
    pub paused: bool,
    pub ended: bool,
    pub muted: bool,
    pub looped: bool,
    pub volume: f64,
    pub ready_state: u8,
    pub duration_finite: bool,
    pub has_source: bool,
}

impl MediaCandidate {
    pub fn is_audio(&self) -> bool {
        self.kind == "audio"
    }

    /// A short human label for the chooser, built from facts only (no page
    /// strings, which could be crafted to look like app copy).
    pub fn label(&self) -> String {
        let kind = if self.is_audio() {
            "Audio track"
        } else {
            "Video"
        };
        let size = if self.is_audio() {
            String::new()
        } else if self.area >= 1_000_000 {
            ", large".to_string()
        } else if self.area <= MIN_VIDEO_AREA {
            ", small".to_string()
        } else {
            String::new()
        };
        let state = if self.playing {
            ", playing"
        } else if self.ended {
            ", finished"
        } else if self.paused {
            ", paused"
        } else {
            ""
        };
        format!("{kind} #{}{size}{state}", self.short_token())
    }

    fn short_token(&self) -> &str {
        self.token.rsplit(':').next().unwrap_or(&self.token)
    }
}

/// Why the adapter will not pick a candidate on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CandidateExclusion {
    /// Rendered away: `display:none`, `visibility:hidden`, zero opacity or no box.
    Hidden,
    /// A box too small to be the movie.
    TooSmall,
    /// An audio element that is muted or has no volume.
    SilentAudio,
    /// Muted, looping and not playing: the shape of a background track or ad.
    BackgroundLoop,
    /// No source attached and nothing loaded yet.
    NotLoaded,
}

impl CandidateExclusion {
    pub fn as_str(self) -> &'static str {
        match self {
            CandidateExclusion::Hidden => "hidden",
            CandidateExclusion::TooSmall => "too-small",
            CandidateExclusion::SilentAudio => "silent-audio",
            CandidateExclusion::BackgroundLoop => "background-loop",
            CandidateExclusion::NotLoaded => "not-loaded",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RankedCandidate {
    pub candidate: MediaCandidate,
    pub score: i64,
    pub exclusion: Option<CandidateExclusion>,
}

impl RankedCandidate {
    pub fn is_feasible(&self) -> bool {
        self.exclusion.is_none()
    }
}

/// The page-side report: which documents were inspected and what they held.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GenericDiscovery {
    pub documents: u32,
    pub candidates: Vec<MediaCandidate>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DiscoveryOutcome {
    /// The page exposes no media element at all (yet).
    Empty,
    /// Exactly one plausible element, or one that is decisively ahead.
    Selected { candidate: MediaCandidate },
    /// More than one plausible element and no clear winner: the user picks.
    Ambiguous { candidates: Vec<MediaCandidate> },
}

/// A token is safe to interpolate into a selector only if it is one of ours:
/// `mp:<frame path>:<base36 suffix>`. Anything else never reaches a command.
pub fn is_valid_media_token(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("mp:") else {
        return false;
    };
    let Some((path, suffix)) = rest.split_once(':') else {
        return false;
    };
    let path_ok = if path == "t" {
        true
    } else {
        !path.is_empty()
            && path.len() <= 16
            && path.split('.').all(|segment| {
                !segment.is_empty()
                    && segment.len() <= 3
                    && segment.chars().all(|c| c.is_ascii_digit())
            })
    };
    path_ok
        && (4..=16).contains(&suffix.len())
        && suffix
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// Parse the `Runtime.evaluate` value of [`discovery_command`].
pub fn parse_discovery(value: &serde_json::Value) -> Option<GenericDiscovery> {
    let object = value.as_object()?;
    let documents = object
        .get("documents")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    let candidates = object
        .get("candidates")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<MediaCandidate>(item.clone()).ok())
                .filter(|candidate| is_valid_media_token(&candidate.token))
                .collect()
        })
        .unwrap_or_default();
    Some(GenericDiscovery {
        documents,
        candidates,
    })
}

/// Score a candidate for "is this the movie?", then classify the ones the
/// adapter must never pick by itself.
pub fn rank_candidates(candidates: &[MediaCandidate]) -> Vec<RankedCandidate> {
    let mut ranked: Vec<RankedCandidate> = candidates
        .iter()
        .cloned()
        .map(|candidate| RankedCandidate {
            score: score_candidate(&candidate),
            exclusion: exclusion_for(&candidate),
            candidate,
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .is_feasible()
            .cmp(&left.is_feasible())
            .then_with(|| right.score.cmp(&left.score))
            .then_with(|| left.candidate.token.cmp(&right.candidate.token))
    });
    ranked
}

fn score_candidate(candidate: &MediaCandidate) -> i64 {
    let mut score = 0i64;
    if candidate.playing {
        score += 1_000;
    }
    if candidate.in_viewport {
        score += 200;
    }
    score += (candidate.area.min(4_000_000) / 10_000) as i64;
    if candidate.duration_finite {
        score += 150;
    }
    score += i64::from(candidate.ready_state.min(4)) * 25;
    if candidate.muted {
        score -= 150;
    }
    if candidate.is_audio() && !candidate.muted && candidate.volume > 0.0 {
        score += 50;
    }
    if candidate.ended {
        score -= 200;
    }
    score
}

fn exclusion_for(candidate: &MediaCandidate) -> Option<CandidateExclusion> {
    if candidate.muted && candidate.looped && !candidate.playing {
        return Some(CandidateExclusion::BackgroundLoop);
    }
    if candidate.is_audio() {
        if !candidate.playing && (candidate.muted || candidate.volume <= 0.0) {
            return Some(CandidateExclusion::SilentAudio);
        }
    } else {
        if !candidate.visible {
            return Some(CandidateExclusion::Hidden);
        }
        if !candidate.playing && candidate.area < MIN_VIDEO_AREA {
            return Some(CandidateExclusion::TooSmall);
        }
    }
    if !candidate.has_source && !candidate.playing && candidate.ready_state == 0 {
        return Some(CandidateExclusion::NotLoaded);
    }
    None
}

/// Decide whether the adapter may pick a media element without asking.
pub fn decide(candidates: &[MediaCandidate]) -> DiscoveryOutcome {
    let ranked = rank_candidates(candidates);
    let feasible: Vec<&RankedCandidate> = ranked.iter().filter(|item| item.is_feasible()).collect();

    match feasible.as_slice() {
        [] => DiscoveryOutcome::Empty,
        [only] => DiscoveryOutcome::Selected {
            candidate: only.candidate.clone(),
        },
        [best, second, ..] => {
            if best.score - second.score >= DECISIVE_MARGIN {
                DiscoveryOutcome::Selected {
                    candidate: best.candidate.clone(),
                }
            } else {
                DiscoveryOutcome::Ambiguous {
                    candidates: feasible
                        .into_iter()
                        .take(MAX_CANDIDATES)
                        .map(|item| item.candidate.clone())
                        .collect(),
                }
            }
        }
    }
}

// ── Capabilities ────────────────────────────────────────────────────────────

/// What the selected media element can actually do, measured on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaCapabilities {
    pub position: bool,
    pub duration_finite: bool,
    pub seekable: bool,
    pub play_pause: bool,
    pub set_rate: bool,
    pub buffered: bool,
    pub ended: bool,
    pub errors: bool,
}

impl MediaCapabilities {
    /// Parse the `Runtime.evaluate` value of [`capability_command`]. A missing
    /// or malformed answer is `None` — never a fabricated "supports nothing"
    /// or "supports everything".
    pub fn from_wire(value: &serde_json::Value) -> Option<Self> {
        let object = value.as_object()?;
        if !object.contains_key("token") {
            return None;
        }
        let flag = |key: &str| object.get(key).and_then(serde_json::Value::as_bool) == Some(true);
        Some(Self {
            position: flag("position"),
            duration_finite: flag("durationFinite"),
            seekable: flag("seekable"),
            play_pause: flag("playPause"),
            set_rate: flag("setRate"),
            buffered: flag("buffered"),
            ended: flag("ended"),
            errors: flag("errors"),
        })
    }

    /// Project the measurement into the playback contract.
    pub fn capability_set(&self) -> CapabilitySet {
        use PlaybackCapability as C;
        let mut capabilities = vec![C::Load, C::Unload];
        if self.play_pause {
            capabilities.push(C::Play);
            capabilities.push(C::Pause);
        }
        if self.seekable {
            capabilities.push(C::Seek);
            capabilities.push(C::ReportSeekableRanges);
        }
        if self.set_rate {
            capabilities.push(C::SetRate);
        }
        if self.position {
            capabilities.push(C::ReportPosition);
            capabilities.push(C::ReportReadiness);
        }
        if self.duration_finite {
            capabilities.push(C::ReportDuration);
        }
        if self.buffered {
            capabilities.push(C::ReportBuffer);
        }
        if self.ended {
            capabilities.push(C::ReportEndOfMedia);
        }
        if self.errors {
            capabilities.push(C::ReportErrors);
        }
        CapabilitySet::new(capabilities)
    }

    /// A capability the page did not demonstrate is an honest limitation line
    /// for the UI, not a silent fallback.
    pub fn limitation_summary(&self) -> Option<String> {
        let mut missing = Vec::new();
        if !self.seekable {
            missing.push("seeking");
        }
        if !self.set_rate {
            missing.push("playback-rate changes");
        }
        if !self.duration_finite {
            missing.push("a known duration");
        }
        if !self.buffered {
            missing.push("buffer reports");
        }
        if missing.is_empty() {
            None
        } else {
            Some(format!(
                "this page does not expose {}; synchronization falls back to position polling",
                missing.join(", ")
            ))
        }
    }
}

/// An operation a generic page may not support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericOperation {
    Play,
    Pause,
    Seek,
    SetRate,
}

/// The explicit reason an operation is unavailable, or `None` when it is.
pub fn unsupported_operation(
    capabilities: &MediaCapabilities,
    operation: GenericOperation,
) -> Option<&'static str> {
    match operation {
        GenericOperation::Play | GenericOperation::Pause if !capabilities.play_pause => {
            Some("this player cannot be controlled from Movie Party")
        }
        GenericOperation::Seek if !capabilities.seekable => {
            Some("this player does not allow seeking")
        }
        GenericOperation::SetRate if !capabilities.set_rate => {
            Some("this player does not allow playback-rate changes")
        }
        _ => None,
    }
}

// ── Live room state ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GenericMediaPhase {
    /// A discovery pass is running.
    #[default]
    Searching,
    /// One element is selected and playable.
    Ready,
    /// Several plausible elements: the user chooses.
    Ambiguous,
    /// The page exposes no media element.
    Empty,
    /// No managed browser page to ask.
    Unavailable,
}

/// What the runtime knows about the generic room's media, as the UI sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenericRoomMedia {
    pub phase: GenericMediaPhase,
    pub message: Option<String>,
    /// How many documents (top + same-origin frames) the last pass inspected.
    pub documents: u32,
    /// Plausible candidates in rank order, for the chooser.
    pub candidates: Vec<MediaCandidate>,
    pub selected: Option<String>,
    pub capabilities: Option<MediaCapabilities>,
    /// M18A: the versioned descriptor the host published for this page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::providers::generic_source::GenericSourceDescriptor>,
    /// M18A: the guest's negotiation of that descriptor against its own page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiation: Option<crate::providers::generic_source::SourceNegotiationView>,
    /// M18A: what kind of website source this browser actually plays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<crate::providers::generic_source::WebsiteSupport>,
}

impl Default for GenericRoomMedia {
    fn default() -> Self {
        Self {
            phase: GenericMediaPhase::Searching,
            message: None,
            documents: 0,
            candidates: Vec::new(),
            selected: None,
            capabilities: None,
            source: None,
            negotiation: None,
            website: None,
        }
    }
}

impl GenericRoomMedia {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Record a discovery pass and report what the adapter may do next.
    pub fn apply_discovery(&mut self, discovery: GenericDiscovery) -> DiscoveryOutcome {
        let outcome = decide(&discovery.candidates);
        self.documents = discovery.documents;
        match &outcome {
            DiscoveryOutcome::Empty => {
                self.phase = GenericMediaPhase::Empty;
                self.message = Some("No playable media found on this page.".to_string());
                self.candidates.clear();
                self.selected = None;
                self.capabilities = None;
            }
            DiscoveryOutcome::Selected { candidate } => {
                self.phase = GenericMediaPhase::Searching;
                self.message = None;
                self.candidates = vec![candidate.clone()];
            }
            DiscoveryOutcome::Ambiguous { candidates } => {
                self.phase = GenericMediaPhase::Ambiguous;
                self.message = Some(format!(
                    "Found {} players on this page. Choose the one showing the movie.",
                    candidates.len()
                ));
                self.candidates = candidates.clone();
                self.selected = None;
                self.capabilities = None;
            }
        }
        outcome
    }

    /// Commit a selection once its capabilities are measured.
    pub fn selected(&mut self, candidate: MediaCandidate, capabilities: MediaCapabilities) {
        let limitation = capabilities.limitation_summary();
        self.phase = GenericMediaPhase::Ready;
        self.message = limitation;
        self.selected = Some(candidate.token.clone());
        self.candidates = vec![candidate];
        self.capabilities = Some(capabilities);
    }

    pub fn capability_set(&self) -> Option<CapabilitySet> {
        self.capabilities
            .as_ref()
            .map(MediaCapabilities::capability_set)
    }
}

// ── Page-side scripts ───────────────────────────────────────────────────────

/// Resolves a stamped element from its token, walking same-origin frames and
/// open shadow roots. Embedded in every targeted command.
const RESOLVER_JS: &str = r#"
const findMedia = (token) => {
  const parts = String(token).split(':');
  if (parts.length !== 3 || parts[0] !== 'mp') return null;
  let doc = document;
  if (parts[1] !== 't') {
    for (const index of parts[1].split('.')) {
      const frame = doc.querySelectorAll('iframe')[Number(index)];
      if (!frame) return null;
      try { doc = frame.contentDocument; } catch (error) { return null; }
      if (!doc) return null;
    }
  }
  const selector = '[data-movieparty-media="' + String(token).replace(/["\\]/g, '') + '"]';
  const search = (root, depth) => {
    if (!root || depth > 3) return null;
    const direct = root.querySelector(selector);
    if (direct) return direct;
    const walker = doc.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
    let node;
    let seen = 0;
    while ((node = walker.nextNode()) && seen < 8000) {
      seen += 1;
      if (node.shadowRoot) {
        const found = search(node.shadowRoot, depth + 1);
        if (found) return found;
      }
    }
    return null;
  };
  return search(doc, 0);
};
"#;

fn discovery_script() -> String {
    format!(
        r#"(() => {{
  const ATTR = {attribute};
  const LIMIT = {limit};
  const MIN_AREA = {min_area};
  const out = [];
  let documents = 0;
  let counter = 0;
  const nextSuffix = () => {{
    counter += 1;
    return Math.random().toString(36).slice(2, 8) + counter.toString(36);
  }};
  const collect = (doc, path, depth) => {{
    if (!doc || depth > 2 || documents >= 6 || out.length >= LIMIT) return;
    documents += 1;
    const roots = [doc];
    const frames = [];
    const walker = doc.createTreeWalker(doc, NodeFilter.SHOW_ELEMENT);
    let node;
    let seen = 0;
    while ((node = walker.nextNode()) && seen < 8000 && roots.length < 40) {{
      seen += 1;
      if (node.tagName === 'IFRAME') frames.push(node);
      if (node.shadowRoot) roots.push(node.shadowRoot);
    }}
    for (const root of roots) {{
      for (const element of root.querySelectorAll('video,audio')) {{
        if (out.length >= LIMIT) return;
        let token = element.getAttribute(ATTR) || '';
        const source = String(element.getAttribute('src') || element.currentSrc || element.src || '');
        if (!token.startsWith('mp:' + path + ':')
            || element.getAttribute(ATTR + '-src') !== source) {{
          token = 'mp:' + path + ':' + nextSuffix();
          element.setAttribute(ATTR, token);
          element.setAttribute(ATTR + '-src', source);
        }}
        const rect = element.getBoundingClientRect();
        const style = window.getComputedStyle(element);
        const area = Math.max(0, Math.round(rect.width)) * Math.max(0, Math.round(rect.height));
        const visible = style.display !== 'none' && style.visibility !== 'hidden'
          && Number(style.opacity || '1') > 0.01 && area > 0;
        const inViewport = rect.bottom > 0 && rect.right > 0
          && rect.top < (window.innerHeight || 0) && rect.left < (window.innerWidth || 0);
        const duration = Number(element.duration);
        out.push({{
          token,
          kind: element.tagName === 'AUDIO' ? 'audio' : 'video',
          visible: !!visible,
          inViewport: !!inViewport,
          area,
          playing: !element.paused && !element.ended,
          paused: !!element.paused,
          ended: !!element.ended,
          muted: !!element.muted,
          looped: !!element.loop,
          volume: Number(element.volume) || 0,
          readyState: Number(element.readyState) || 0,
          durationFinite: Number.isFinite(duration) && duration > 0,
          hasSource: !!(element.currentSrc || element.src || element.srcObject)
        }});
      }}
    }}
    for (let index = 0; index < frames.length && index < 8; index += 1) {{
      let child = null;
      try {{ child = frames[index].contentDocument; }} catch (error) {{ child = null; }}
      if (!child) continue;
      collect(child, path === 't' ? String(index) : path + '.' + String(index), depth + 1);
    }}
  }};
  collect(document, 't', 0);
  return {{ documents, candidates: out }};
}})()"#,
        attribute = serde_json::to_string(MEDIA_ATTRIBUTE).expect("attribute literal"),
        limit = MAX_CANDIDATES,
        min_area = MIN_VIDEO_AREA,
    )
}

fn capability_script(token: &str) -> String {
    format!(
        r#"(() => {{
{resolver}
  const media = findMedia({token});
  if (!media) return null;
  const duration = Number(media.duration);
  let seekable = false;
  try {{
    const ranges = media.seekable;
    if (ranges && ranges.length > 0) {{
      const end = Number(ranges.end(ranges.length - 1));
      seekable = Number.isFinite(end) && end > 0;
    }}
  }} catch (error) {{ seekable = false; }}
  let setRate = false;
  try {{
    const raw = Number(media.playbackRate);
    const previous = Number.isFinite(raw) ? raw : 1;
    const probe = Math.abs(previous - 1.25) < 0.01 ? 1 : 1.25;
    media.playbackRate = probe;
    setRate = Math.abs(Number(media.playbackRate) - probe) < 0.01;
    media.playbackRate = previous;
  }} catch (error) {{ setRate = false; }}
  let buffered = false;
  try {{ buffered = !!media.buffered; }} catch (error) {{ buffered = false; }}
  let errors = false;
  try {{ errors = 'error' in media; }} catch (error) {{ errors = false; }}
  return {{
    token: {token},
    position: typeof media.currentTime === 'number',
    durationFinite: Number.isFinite(duration) && duration > 0,
    seekable,
    playPause: typeof media.play === 'function' && typeof media.pause === 'function',
    setRate,
    buffered,
    ended: typeof media.ended === 'boolean',
    errors
  }};
}})()"#,
        resolver = RESOLVER_JS,
        token = serde_json::to_string(token).expect("token literal"),
    )
}

// ── Adapter ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
pub struct GenericProviderAdapter;

impl GenericProviderAdapter {
    pub fn detect_page(&self, id: u64) -> CdpCommand {
        runtime_command(id, "Boolean(document.querySelector('video,audio'))")
    }

    pub fn identify_media(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const media = document.querySelector('video,audio'); if (!media) return null; return { title: document.title || '', duration_seconds: Number.isFinite(media.duration) ? media.duration : null }; })()",
        )
    }

    /// M18A: the facts a generic source descriptor is built from.
    ///
    /// The page's title, its canonical link and the path of the element the
    /// user selected — never the query string, which is where signed media
    /// URLs and per-session tokens live. `hlsNative` and `errorCode` feed the
    /// website/HLS support evaluation rather than the descriptor.
    pub fn source_facts(&self, id: u64, token: &str) -> CdpCommand {
        evaluate_command(
            id,
            &targeted_expression(
                token,
                "const canonical = document.querySelector('link[rel=\"canonical\"]');\n\
                 const og = document.querySelector('meta[property=\"og:url\"]');\n\
                 let mediaPath = null;\n\
                 try { mediaPath = new URL(media.currentSrc || media.src, document.baseURI).pathname; } catch (error) { mediaPath = null; }\n\
                 return {\n\
                   url: document.location.href,\n\
                   title: (document.title || '').trim(),\n\
                   canonical: (canonical && canonical.href) || (og && og.content) || null,\n\
                   mediaPath,\n\
                   durationSeconds: Number.isFinite(media.duration) ? media.duration : null,\n\
                   live: !Number.isFinite(media.duration),\n\
                   hlsNative: media.canPlayType('application/vnd.apple.mpegurl') !== '',\n\
                   errorCode: media.error ? media.error.code : null,\n\
                   readyState: media.readyState\n\
                 };",
            ),
        )
    }

    pub fn get_position(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const media = document.querySelector('video,audio'); return media ? media.currentTime : null; })()",
        )
    }

    pub fn get_player_state(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const media = document.querySelector('video,audio'); if (!media) return null; return { paused: media.paused, ended: media.ended, ready_state: media.readyState }; })()",
        )
    }

    pub fn get_buffer_state(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const media = document.querySelector('video,audio'); if (!media || media.buffered.length === 0) return null; return media.buffered.end(media.buffered.length - 1); })()",
        )
    }

    pub fn play(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(async () => { const media = document.querySelector('video,audio'); if (!media) return false; try { await media.play(); return !media.paused && !media.error; } catch { return false; } })()",
        )
    }

    pub fn pause(&self, id: u64) -> CdpCommand {
        runtime_command(
            id,
            "(() => { const media = document.querySelector('video,audio'); if (!media) return false; media.pause(); return media.paused; })()",
        )
    }

    pub fn seek(&self, id: u64, seconds: f64) -> CdpCommand {
        let target = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        runtime_command(
            id,
            &format!(
                "(() => {{ const media = document.querySelector('video,audio'); if (!media) return false; media.currentTime = {target}; return Math.abs(media.currentTime - {target}) < 0.25; }})()"
            ),
        )
    }

    pub fn set_playback_rate(&self, id: u64, rate: f64) -> CdpCommand {
        let target = if rate.is_finite() {
            rate.clamp(0.5, 2.0)
        } else {
            1.0
        };
        runtime_command(
            id,
            &format!(
                "(() => {{ const media = document.querySelector('video,audio'); if (!media) return false; media.playbackRate = {target}; return Math.abs(media.playbackRate - {target}) < 0.01; }})()"
            ),
        )
    }

    /// M6A: list every media element the browser may legitimately look at.
    pub fn discovery(&self, id: u64) -> CdpCommand {
        evaluate_command(id, &discovery_script())
    }

    /// M6A: measure what the selected element can do.
    pub fn capability_probe(&self, id: u64, token: &str) -> CdpCommand {
        if !is_valid_media_token(token) {
            return evaluate_command(id, "(() => null)()");
        }
        evaluate_command(id, &capability_script(token))
    }

    pub fn get_position_for(&self, id: u64, token: &str) -> CdpCommand {
        evaluate_command(
            id,
            &targeted_expression(token, "if (!media) return null; return media.currentTime;"),
        )
    }

    pub fn get_buffer_state_for(&self, id: u64, token: &str) -> CdpCommand {
        evaluate_command(
            id,
            &targeted_expression(
                token,
                "if (!media) return null; if (!media.buffered || media.buffered.length === 0) return null; return media.buffered.end(media.buffered.length - 1);",
            ),
        )
    }

    pub fn play_for(&self, id: u64, token: &str) -> CdpCommand {
        evaluate_command(
            id,
            &targeted_expression_async(
                token,
                "if (!media) return false; try { await media.play(); return !media.paused && !media.error; } catch { return false; }",
            ),
        )
    }

    pub fn pause_for(&self, id: u64, token: &str) -> CdpCommand {
        evaluate_command(
            id,
            &targeted_expression(
                token,
                "if (!media) return false; media.pause(); return media.paused;",
            ),
        )
    }

    pub fn seek_for(&self, id: u64, token: &str, seconds: f64) -> CdpCommand {
        let target = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        evaluate_command(
            id,
            &targeted_expression(
                token,
                &format!(
                    "if (!media) return false; media.currentTime = {target}; return Math.abs(media.currentTime - {target}) < 0.25;"
                ),
            ),
        )
    }

    pub fn set_playback_rate_for(&self, id: u64, token: &str, rate: f64) -> CdpCommand {
        let target = if rate.is_finite() {
            rate.clamp(0.5, 2.0)
        } else {
            1.0
        };
        evaluate_command(
            id,
            &targeted_expression(
                token,
                &format!(
                    "if (!media) return false; media.playbackRate = {target}; return Math.abs(media.playbackRate - {target}) < 0.01;"
                ),
            ),
        )
    }
}

fn runtime_command(id: u64, expression: &str) -> CdpCommand {
    let expression = expression.replace("const media = document.querySelector('video,audio');", "const candidates = [...document.querySelectorAll('video,audio')].filter(m => m.tagName === 'AUDIO' || (m.getBoundingClientRect().width > 0 && m.getBoundingClientRect().height > 0)); const media = candidates.length === 1 ? candidates[0] : null;");
    CdpCommand {
        id,
        method: "Runtime.evaluate",
        params: json!({
            "expression": expression,
            "awaitPromise": true,
            "returnByValue": true
        }),
    }
}

fn evaluate_command(id: u64, expression: &str) -> CdpCommand {
    CdpCommand {
        id,
        method: "Runtime.evaluate",
        params: json!({
            "expression": expression,
            "awaitPromise": true,
            "returnByValue": true
        }),
    }
}

/// `(() => { <resolver>; const media = findMedia("<token>"); <body> })()`.
/// An invalid token yields a command that resolves no element at all, so the
/// expression still fails closed instead of running unscoped.
fn targeted_expression(token: &str, body: &str) -> String {
    format!(
        "(() => {{\n{resolver}\n  if (!{valid}) return null;\n  const media = findMedia({token});\n  {body}\n}})()",
        resolver = RESOLVER_JS,
        valid = serde_json::to_string(&is_valid_media_token(token)).expect("bool literal"),
        token = serde_json::to_string(token).expect("token literal"),
        body = body,
    )
}

fn targeted_expression_async(token: &str, body: &str) -> String {
    format!(
        "(async () => {{\n{resolver}\n  if (!{valid}) return false;\n  const media = findMedia({token});\n  {body}\n}})()",
        resolver = RESOLVER_JS,
        valid = serde_json::to_string(&is_valid_media_token(token)).expect("bool literal"),
        token = serde_json::to_string(token).expect("token literal"),
        body = body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expression(command: &CdpCommand) -> &str {
        command.params["expression"]
            .as_str()
            .expect("expression string")
    }

    fn candidate(token: &str) -> MediaCandidate {
        MediaCandidate {
            token: token.to_string(),
            kind: "video".to_string(),
            visible: true,
            in_viewport: true,
            area: 921_600,
            playing: false,
            paused: true,
            ended: false,
            muted: false,
            looped: false,
            volume: 1.0,
            ready_state: 4,
            duration_finite: true,
            has_source: true,
        }
    }

    #[test]
    fn generic_adapter_uses_only_html_media_detection() {
        let adapter = GenericProviderAdapter;
        let command = adapter.detect_page(1);
        let expression = expression(&command).to_ascii_lowercase();

        assert_eq!(command.method, "Runtime.evaluate");
        assert!(expression.contains(GENERIC_MEDIA_SELECTOR));
        assert!(!expression.contains("netflix"));
        assert!(!expression.contains("prime"));
        assert!(!expression.contains("hotstar"));
        assert!(!expression.contains("youtube"));
    }

    #[test]
    fn generic_adapter_builds_play_pause_seek_and_rate_commands() {
        let adapter = GenericProviderAdapter;

        assert!(expression(&adapter.play(1)).contains(".play()"));
        assert!(expression(&adapter.pause(2)).contains(".pause()"));
        assert!(expression(&adapter.seek(3, 42.5)).contains("currentTime = 42.5"));
        assert!(expression(&adapter.seek(4, -1.0)).contains("currentTime = 0"));
        assert!(expression(&adapter.set_playback_rate(5, 3.0)).contains("playbackRate = 2"));
    }

    #[test]
    fn snapshot_maps_player_and_buffer_state() {
        let playing = GenericMediaSnapshot {
            duration_seconds: Some(120.0),
            position_seconds: 10.0,
            paused: false,
            ended: false,
            ready_state: 4,
            buffered_end_seconds: Some(22.5),
        };

        assert_eq!(playing.player_state(), ProviderPlayerState::Playing);
        assert_eq!(playing.buffer_ahead_seconds(), Some(12.5));

        let buffering = GenericMediaSnapshot {
            ready_state: 2,
            ..playing
        };

        assert_eq!(buffering.player_state(), ProviderPlayerState::Buffering);

        let ended = GenericMediaSnapshot {
            ended: true,
            ..playing
        };

        assert_eq!(ended.player_state(), ProviderPlayerState::Ended);
    }

    #[test]
    fn discovery_script_reports_structure_only() {
        let script = discovery_script();
        assert!(script.contains("querySelectorAll('video,audio')"));
        assert!(script.contains("contentDocument"));
        assert!(script.contains("shadowRoot"));
        assert!(!script.contains("TOKEN"));
        // The page reads a source to know whether one exists; the report only
        // carries the boolean, never the URL.
        assert!(script.contains("hasSource: !!(element.currentSrc"));
        assert!(!script.contains("src: element"));
        assert!(script.contains("candidates: out"));
    }

    #[test]
    fn discovery_script_rebinds_the_token_when_the_media_source_changes() {
        let script = discovery_script();
        assert!(script.contains("element.getAttribute(ATTR + '-src') !== source"));
        assert!(script.contains("element.setAttribute(ATTR + '-src', source)"));
        // The stamped source is what the page asked to play, so a same-element
        // swap to an advert cannot keep an earlier approval alive.
        assert!(script.contains("element.getAttribute('src') || element.currentSrc"));
    }

    #[test]
    fn token_validation_rejects_anything_that_could_break_a_selector() {
        assert!(is_valid_media_token("mp:t:ab12cd"));
        assert!(is_valid_media_token("mp:0.1:zz99"));
        assert!(!is_valid_media_token("mp:t:ab12cd\"];alert(1)"));
        assert!(!is_valid_media_token("mp:t:"));
        assert!(!is_valid_media_token("mp:t:AB12"));
        assert!(!is_valid_media_token("mp::ab12"));
        assert!(!is_valid_media_token("mpx:t:ab12cd"));
        assert!(!is_valid_media_token("mp:9999:ab12cd"));
        assert!(!is_valid_media_token(""));
    }

    #[test]
    fn targeted_commands_fail_closed_for_invalid_tokens() {
        let adapter = GenericProviderAdapter;
        let command = adapter.play_for(7, "mp:t:\"'); window.pwned = true; //");
        let expression = expression(&command);
        assert!(expression.contains("if (!false)"));
        // The hostile token survives only as a JSON-escaped string literal; it
        // never appears as the raw quote-break in code position.
        assert!(!expression.contains(r#"mp:t:"'); window.pwned = true; //"#));
        assert!(expression.contains(r#"mp:t:\"'); window.pwned"#));
    }

    #[test]
    fn targeted_commands_address_the_selected_element() {
        let adapter = GenericProviderAdapter;
        let command = adapter.get_position_for(9, "mp:t:abc123");
        let expression = expression(&command);

        assert!(expression.contains("mp:t:abc123"));
        assert!(expression.contains("const media = findMedia"));
        assert!(!expression.contains("querySelector('video,audio')"));
    }

    #[test]
    fn parse_discovery_drops_candidates_with_foreign_tokens() {
        let value = json!({
            "documents": 2,
            "candidates": [
                serde_json::to_value(candidate("mp:t:abcd12")).unwrap(),
                {
                    "token": "not-ours",
                    "kind": "video",
                    "visible": true,
                    "inViewport": true,
                    "area": 100,
                    "playing": false,
                    "paused": true,
                    "ended": false,
                    "muted": false,
                    "looped": false,
                    "volume": 1.0,
                    "readyState": 0,
                    "durationFinite": false,
                    "hasSource": false
                }
            ]
        });

        let discovery = parse_discovery(&value).expect("discovery");
        assert_eq!(discovery.documents, 2);
        assert_eq!(discovery.candidates.len(), 1);
        assert_eq!(discovery.candidates[0].token, "mp:t:abcd12");
        assert!(parse_discovery(&json!(null)).is_none());
    }

    #[test]
    fn hidden_and_tiny_videos_are_never_selected() {
        let hidden = MediaCandidate {
            visible: false,
            ..candidate("mp:t:aaaa11")
        };
        let tiny = MediaCandidate {
            area: 320,
            ..candidate("mp:t:bbbb22")
        };

        assert_eq!(exclusion_for(&hidden), Some(CandidateExclusion::Hidden));
        assert_eq!(exclusion_for(&tiny), Some(CandidateExclusion::TooSmall));
        assert_eq!(decide(&[hidden, tiny]), DiscoveryOutcome::Empty);
    }

    #[test]
    fn background_loop_audio_is_not_treated_as_the_movie() {
        let background = MediaCandidate {
            kind: "audio".to_string(),
            visible: false,
            area: 0,
            muted: true,
            looped: true,
            volume: 0.0,
            playing: false,
            ..candidate("mp:t:cccc33")
        };

        assert_eq!(
            exclusion_for(&background),
            Some(CandidateExclusion::BackgroundLoop)
        );
    }

    #[test]
    fn one_plausible_player_is_selected_automatically() {
        let only = candidate("mp:t:abcd12");
        assert_eq!(
            decide(std::slice::from_ref(&only)),
            DiscoveryOutcome::Selected { candidate: only }
        );
    }

    #[test]
    fn a_playing_player_wins_over_a_paused_decoy() {
        let movie = MediaCandidate {
            playing: true,
            paused: false,
            ..candidate("mp:t:movie1")
        };
        let decoy = MediaCandidate {
            area: 400_000,
            playing: false,
            ..candidate("mp:t:decoy1")
        };

        assert_eq!(
            decide(&[decoy, movie.clone()]),
            DiscoveryOutcome::Selected { candidate: movie }
        );
    }

    #[test]
    fn two_equal_players_are_ambiguous_and_ask_the_user() {
        let first = candidate("mp:t:first1");
        let second = MediaCandidate {
            area: 912_600,
            ..candidate("mp:t:second")
        };

        match decide(&[first, second]) {
            DiscoveryOutcome::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn ranking_puts_feasible_candidates_first() {
        let movie = candidate("mp:t:movie1");
        let hidden = MediaCandidate {
            visible: false,
            ..candidate("mp:t:hidden")
        };

        let ranked = rank_candidates(&[hidden, movie.clone()]);
        assert_eq!(ranked[0].candidate, movie);
        assert!(ranked[0].exclusion.is_none());
        assert_eq!(ranked[1].exclusion, Some(CandidateExclusion::Hidden));
    }

    #[test]
    fn capability_report_maps_only_measured_facts() {
        let measured = MediaCapabilities::from_wire(&json!({
            "token": "mp:t:abcd12",
            "position": true,
            "durationFinite": false,
            "seekable": true,
            "playPause": true,
            "setRate": false,
            "buffered": true,
            "ended": true,
            "errors": true
        }))
        .expect("capabilities");

        let set = measured.capability_set();
        assert!(set.supports(PlaybackCapability::Seek));
        assert!(set.supports(PlaybackCapability::ReportSeekableRanges));
        assert!(!set.supports(PlaybackCapability::SetRate));
        assert!(!set.supports(PlaybackCapability::ReportDuration));
        assert!(set.supports(PlaybackCapability::ReportEndOfMedia));

        assert_eq!(
            unsupported_operation(&measured, GenericOperation::SetRate),
            Some("this player does not allow playback-rate changes")
        );
        assert!(unsupported_operation(&measured, GenericOperation::Seek).is_none());

        let limitation = measured.limitation_summary().expect("limitation");
        assert!(limitation.contains("playback-rate changes"));
        assert!(limitation.contains("a known duration"));
    }

    #[test]
    fn an_unanswered_capability_probe_is_none_not_a_guess() {
        assert!(MediaCapabilities::from_wire(&json!(null)).is_none());
        assert!(MediaCapabilities::from_wire(&json!({ "position": true })).is_none());
    }

    #[test]
    fn discovery_phases_follow_the_outcome() {
        let mut media = GenericRoomMedia::default();
        assert_eq!(media.phase, GenericMediaPhase::Searching);

        let empty = media.apply_discovery(GenericDiscovery::default());
        assert_eq!(empty, DiscoveryOutcome::Empty);
        assert_eq!(media.phase, GenericMediaPhase::Empty);
        assert!(media.message.is_some());

        let one = candidate("mp:t:abcd12");
        let outcome = media.apply_discovery(GenericDiscovery {
            documents: 1,
            candidates: vec![one.clone()],
        });
        assert!(matches!(outcome, DiscoveryOutcome::Selected { .. }));
        assert_eq!(media.phase, GenericMediaPhase::Searching);

        media.selected(
            one,
            MediaCapabilities {
                position: true,
                play_pause: true,
                seekable: true,
                ..Default::default()
            },
        );
        assert_eq!(media.phase, GenericMediaPhase::Ready);
        assert_eq!(media.selected.as_deref(), Some("mp:t:abcd12"));
        assert!(media.capability_set().is_some());
    }

    #[test]
    fn candidate_labels_carry_no_page_text() {
        let movie = MediaCandidate {
            playing: true,
            ..candidate("mp:t:zz99aa")
        };
        let label = movie.label();
        assert!(label.contains("Video"));
        assert!(label.contains("playing"));
        assert!(label.contains("zz99aa"));
    }
}
