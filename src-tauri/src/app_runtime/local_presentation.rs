//! Device-local native presentation. No room command or peer message is emitted.
use super::*;
use crate::media::player::{PlayerTrack, PlayerTracks, TrackKind};
use crate::playback::subtitles::{SubtitleFormat, SubtitleStyle};

pub(super) type PropertyReadback = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum PictureAspect {
    #[default]
    Auto,
    Wide,
    Classic,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePlaybackOptions {
    pub volume: u8,
    pub muted: bool,
    pub subtitle_delay_ms: i32,
    pub aspect: PictureAspect,
}
impl Default for DevicePlaybackOptions {
    fn default() -> Self {
        Self {
            volume: 100,
            muted: false,
            subtitle_delay_ms: 0,
            aspect: PictureAspect::Auto,
        }
    }
}
impl DevicePlaybackOptions {
    fn valid(self) -> bool {
        self.volume <= 100 && self.subtitle_delay_ms.abs_diff(0) <= 10_000
    }
    fn properties(self) -> Vec<(String, String)> {
        vec![
            ("mute".into(), if self.muted { "yes" } else { "no" }.into()),
            (
                "sub-delay".into(),
                format!("{:.3}", self.subtitle_delay_ms as f64 / 1000.0),
            ),
            (
                "video-aspect-override".into(),
                match self.aspect {
                    PictureAspect::Auto => "-1",
                    PictureAspect::Wide => "16:9",
                    PictureAspect::Classic => "4:3",
                }
                .into(),
            ),
        ]
    }
}

#[derive(Clone, Debug)]
enum TrackChoice {
    Off,
    Embedded {
        track: PlayerTrack,
        source: Option<String>,
        sole_audio_on_same_film: bool,
    },
    External(PathBuf),
}
#[derive(Clone, Default)]
struct DesiredPresentation {
    options: Option<DevicePlaybackOptions>,
    style: Option<SubtitleStyle>,
    audio: Option<TrackChoice>,
    subtitle: Option<TrackChoice>,
    external: Vec<PathBuf>,
}
struct AppliedPresentation {
    generation: u64,
    source: Option<String>,
    player: std::sync::Weak<Mutex<dyn LocalPlayer + Send + Sync>>,
    revision: u64,
}
impl AppliedPresentation {
    fn matches(&self, s: &AppRuntimeState, revision: u64) -> bool {
        self.generation == s.session_generation
            && self.source == s.media.as_ref().map(|m| m.media_id.clone())
            && self.revision == revision
            && s.player
                .as_ref()
                .is_some_and(|p| self.player.ptr_eq(&Arc::downgrade(p)))
    }
}

#[derive(Default)]
pub(super) struct PresentationState {
    desired: DesiredPresentation,
    revision: u64,
    applied: Option<AppliedPresentation>,
    attempted_at: Option<Instant>,
    in_flight: bool,
    last_failure: Option<String>,
    failed_owner: Option<AppliedPresentation>,
    failed_attempts: u8,
    notice: Option<String>,
    effective_subtitle: Vec<(String, String)>,
    effective_device: Vec<(String, String)>,
}
impl PresentationState {
    pub(super) fn updated(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.attempted_at = None;
        self.applied = None;
        self.last_failure = None;
        self.failed_owner = None;
        self.failed_attempts = 0;
        self.notice = None;
        self.effective_device.clear();
        self.effective_subtitle.clear();
    }
    pub(super) fn new_episode(&mut self) {
        self.desired.external.clear();
        if let Some(TrackChoice::Embedded {
            sole_audio_on_same_film,
            ..
        }) = &mut self.desired.audio
        {
            *sole_audio_on_same_film = false;
        }

        if matches!(self.desired.subtitle, Some(TrackChoice::External(_))) {
            self.desired.subtitle = None;
        }
        self.updated();
    }
    pub(super) fn options(&self) -> DevicePlaybackOptions {
        self.desired.options.unwrap_or_default()
    }
    pub(super) fn style(&self) -> Option<SubtitleStyle> {
        self.desired.style
    }
    pub(super) fn readback(&self, s: &AppRuntimeState) -> (PropertyReadback, PropertyReadback) {
        if self
            .applied
            .as_ref()
            .is_some_and(|applied| applied.matches(s, self.revision))
        {
            (
                self.effective_device.clone(),
                self.effective_subtitle.clone(),
            )
        } else {
            (Vec::new(), Vec::new())
        }
    }

    pub(super) fn notice(&self, s: &AppRuntimeState) -> Option<String> {
        if self
            .applied
            .as_ref()
            .is_some_and(|a| a.matches(s, self.revision))
        {
            return self.notice.clone();
        }
        if self.failed_attempts >= 4
            && self
                .failed_owner
                .as_ref()
                .is_some_and(|a| a.matches(s, self.revision))
        {
            return Some("Local settings could not be verified by this decoder. Change the preference to retry.".into());
        }
        None
    }
    /// Commit a choice already observed by THIS decoder. The next source
    /// resolves an embedded choice by unique metadata, never an unrelated ID.
    pub(super) fn note_track(
        &mut self,
        kind: TrackKind,
        id: Option<i64>,
        tracks: &PlayerTracks,
        source: Option<String>,
        external: Option<PathBuf>,
    ) {
        let choice = match (id, external) {
            (None, _) => Some(TrackChoice::Off),
            (_, Some(path)) => Some(TrackChoice::External(path)),
            (Some(id), None) => (match kind {
                TrackKind::Audio => &tracks.audio,
                TrackKind::Subtitle => &tracks.subtitles,
            })
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .map(|track| TrackChoice::Embedded {
                track,
                source,
                sole_audio_on_same_film: kind == TrackKind::Audio && tracks.audio.len() == 1,
            }),
        };
        match kind {
            TrackKind::Audio => self.desired.audio = choice,
            TrackKind::Subtitle => self.desired.subtitle = choice,
        }
        self.updated();
    }
    pub(super) fn record_external(&mut self, path: PathBuf, select: bool) {
        if !self.desired.external.contains(&path) {
            self.desired.external.push(path.clone());
        }
        if select {
            self.desired.subtitle = Some(TrackChoice::External(path));
        }
        self.updated();
    }
    pub(super) fn can_add_external(&self, path: &Path) -> bool {
        self.desired.external.len() < 16 || self.desired.external.iter().any(|p| p == path)
    }
}

pub(super) fn external_id(player: &dyn LocalPlayer, path: &Path) -> Option<i64> {
    let count = player
        .property_text("track-list/count")?
        .parse::<usize>()
        .ok()?
        .min(256);
    let filename = path.to_str()?;
    (0..count).find_map(|n| {
        let prefix = format!("track-list/{n}");
        (player.property_text(&format!("{prefix}/type")).as_deref() == Some("sub")
            && player
                .property_text(&format!("{prefix}/external-filename"))
                .as_deref()
                == Some(filename))
        .then(|| {
            player
                .property_text(&format!("{prefix}/id"))
                .and_then(|id| id.parse().ok())
        })
        .flatten()
    })
}
pub(super) fn external_path(player: &dyn LocalPlayer, id: i64) -> Option<PathBuf> {
    let count = player
        .property_text("track-list/count")?
        .parse::<usize>()
        .ok()?
        .min(256);
    (0..count).find_map(|n| {
        let prefix = format!("track-list/{n}");
        (player.property_text(&format!("{prefix}/type")).as_deref() == Some("sub")
            && player
                .property_text(&format!("{prefix}/id"))
                .and_then(|v| v.parse::<i64>().ok())
                == Some(id))
        .then(|| {
            player
                .property_text(&format!("{prefix}/external-filename"))
                .map(PathBuf::from)
        })
        .flatten()
    })
}
fn resolve_track(
    choice: &TrackChoice,
    tracks: &[PlayerTrack],
    source: &Option<String>,
    player: &dyn LocalPlayer,
) -> Option<Option<i64>> {
    match choice {
        TrackChoice::Off => Some(None),
        TrackChoice::External(path) => external_id(player, path).map(Some),
        TrackChoice::Embedded {
            track,
            source: prior,
            sole_audio_on_same_film,
        } => {
            if source == prior && tracks.iter().any(|t| t == track) {
                return Some(Some(track.id));
            }
            if *sole_audio_on_same_film && tracks.len() == 1 && track.kind == TrackKind::Audio {
                // The same episode's verified rendition carries exactly one
                // audio track; an explicit choice of its sole original stream
                // is unambiguous. New episodes disable this fallback.
                return Some(Some(tracks[0].id));
            }
            if track.language.is_none() && track.title.is_none() {
                return None;
            }
            let matches = tracks
                .iter()
                .filter(|t| t.language == track.language && t.title == track.title)
                .collect::<Vec<_>>();
            (matches.len() == 1).then(|| Some(matches[0].id))
        }
    }
}
fn effective(
    player: &dyn LocalPlayer,
    names: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    names
        .iter()
        .map(|(name, _)| {
            player
                .property_text(name)
                .filter(|value| !value.is_empty())
                .map(|value| (name.clone(), value))
                .ok_or_else(|| format!("MP-MEDIA-012 {name} is not applied yet."))
        })
        .collect()
}
type Applied = (
    PlayerTracks,
    Vec<(String, String)>,
    Vec<(String, String)>,
    Option<String>,
);

pub(super) fn select_track_confirmed(
    player: &mut dyn LocalPlayer,
    kind: TrackKind,
    id: Option<i64>,
) -> Result<PlayerTracks, String> {
    player
        .set_properties(&crate::media::player::tracks::selection_properties(
            kind, id,
        ))
        .map_err(|e| e.to_string())?;
    // mpv updates current-tracks asynchronously after accepting the sid/aid
    // property. A requested ID is not the observed selected track.
    let deadline = Instant::now() + Duration::from_millis(750);
    loop {
        let tracks = player.tracks().map_err(|e| e.to_string())?;
        if tracks.selected(kind) == id {
            return Ok(tracks);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "MP-MEDIA-012 Local track did not settle (requested {id:?}, observed {:?}).",
                tracks.selected(kind)
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn apply_preferences(
    player: &mut dyn LocalPlayer,
    desired: &DesiredPresentation,
    source: &Option<String>,
    target_volume: f32,
) -> Result<Applied, String> {
    if !player.native_frame_proven() {
        return Err("MP-MEDIA-012 Picture not ready.".into());
    }
    for path in &desired.external {
        // A removed local caption must not prevent unrelated settings from
        // applying to this movie. Never open an invalid replacement.
        if crate::media::player::tracks::validate_external_subtitle(path).is_err() {
            continue;
        }
        if external_id(player, path).is_none() {
            player
                .add_subtitle_file(path, false)
                .map_err(|e| e.to_string())?;
        }
    }
    let tracks = player.tracks().map_err(|e| e.to_string())?;
    let mut notice = None;
    for (kind, choice, list) in [
        (TrackKind::Audio, &desired.audio, &tracks.audio),
        (TrackKind::Subtitle, &desired.subtitle, &tracks.subtitles),
    ] {
        if let Some(choice) = choice {
            let previous = tracks.selected(kind);
            if let Some(id) = resolve_track(choice, list, source, player) {
                if select_track_confirmed(player, kind, id).is_err() {
                    let _ = select_track_confirmed(player, kind, previous);
                    notice=Some("A preferred local track is unavailable on this decoder; current selection is reported.".into());
                }
            } else {
                notice=Some("A preferred local track is absent from this source; no unrelated track was selected.".into());
            }
        }
    }
    let tracks = player.tracks().map_err(|e| e.to_string())?;
    let mut device = Vec::new();
    if let Some(options) = desired.options {
        let props = options.properties();
        player
            .set_volume(target_volume)
            .map_err(|e| e.to_string())?;
        player.set_properties(&props).map_err(|e| e.to_string())?;
        device = effective(player, &props)?;
        let volume = player
            .property_text("volume")
            .ok_or("MP-MEDIA-012 Volume readback unavailable.")?;
        if volume
            .parse::<f32>()
            .ok()
            .is_none_or(|v| (v - target_volume * 100.0).abs() > 1.0)
        {
            return Err("MP-MEDIA-012 Volume did not settle.".into());
        }
        device.push(("volume".into(), volume));
    }
    let mut subtitle = Vec::new();
    if let Some(style) = desired.style {
        let format = tracks
            .selected_subtitle
            .and_then(|id| tracks.subtitles.iter().find(|t| t.id == id))
            .and_then(|t| t.codec.as_deref())
            .map(SubtitleFormat::from_codec)
            .unwrap_or(SubtitleFormat::Plain);
        let props = style.mpv_properties(format);
        player.set_properties(&props).map_err(|e| e.to_string())?;
        subtitle = effective(player, &props)?;
    }
    Ok((tracks, device, subtitle, notice))
}

impl AppRuntime {
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn presentation_diagnostic_for_test(&self) -> (Option<String>, bool, u64) {
        let s = self.lock();
        (
            s.presentation.last_failure.clone(),
            s.presentation.in_flight,
            s.presentation.revision,
        )
    }

    /// Fixed typed settings only. No arbitrary property/peer command surface.
    pub fn set_device_playback_options(
        &self,
        options: DevicePlaybackOptions,
    ) -> Result<(), String> {
        if !options.valid() {
            return Err("MP-MEDIA-012 Invalid local playback options.".into());
        }
        {
            let mut s = self.lock();
            if s.presentation.desired.options != Some(options) {
                s.presentation.desired.options = Some(options);
                s.presentation.updated();
                s.movie_base_volume = options.volume as f32 / 100.0;
                apply_movie_ducking(&mut s);
            }
        }
        self.retry_presentation_if_needed();
        Ok(())
    }
    pub fn remember_native_subtitle_style(&self, style: SubtitleStyle) {
        {
            let mut s = self.lock();
            let style = style.clamped();
            if s.presentation.desired.style != Some(style) {
                s.presentation.desired.style = Some(style);
                s.presentation.updated();
            }
        }
        self.retry_presentation_if_needed();
    }
    /// One bounded nonblocking launch per pending revision. If a first write,
    /// frame, readback or decoder lock is unavailable, retry; no success latch
    /// is written before a property read on the still-current owner.
    pub(super) fn retry_presentation_if_needed(&self) {
        let (owner, desired, revision, target_volume, direct) = {
            let mut s = self.lock();
            let owner = media_owner::NativePlayerOwner::capture(&s);
            let p = &s.presentation;
            if owner.player.is_none()
                || media_owner::playback_view(&s).adapter
                    != crate::playback::AdapterKind::NativeLibmpv
                || p.in_flight
                || (p.desired.options.is_none()
                    && p.desired.style.is_none()
                    && p.desired.audio.is_none()
                    && p.desired.subtitle.is_none()
                    && p.desired.external.is_empty())
                || p.applied
                    .as_ref()
                    .is_some_and(|a| a.matches(&s, p.revision))
                || (p.failed_attempts >= 4
                    && p.failed_owner
                        .as_ref()
                        .is_some_and(|a| a.matches(&s, p.revision)))
                || p.attempted_at
                    .is_some_and(|a| a.elapsed() < Duration::from_millis(750))
            {
                return;
            }
            let target_volume = crate::call::ducking::effective_movie_volume(
                s.movie_base_volume,
                s.call.ducking.active,
            );
            let direct = s.direct_video.is_some();
            let p = &mut s.presentation;
            p.in_flight = true;
            p.attempted_at = Some(Instant::now());
            (owner, p.desired.clone(), p.revision, target_volume, direct)
        };
        let runtime = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let observed = owner
                .player
                .as_ref()
                .and_then(|p| p.try_lock().ok())
                .and_then(|mut p| {
                    if direct && !desired.external.is_empty() {
                        // Revalidate the exact room/source/revision before
                        // reopening a local caption on a direct core. Busy
                        // state is a transient retry, not a new authority.
                        let current = runtime.inner.state.try_lock().ok()?;
                        if !owner.owns(&current)
                            || current.presentation.revision != revision
                            || current.direct_video.is_none()
                        {
                            return None;
                        }
                    }
                    Some(apply_preferences(
                        &mut *p,
                        &desired,
                        &owner.source,
                        target_volume,
                    ))
                });
            let mut s = runtime.lock();
            s.presentation.in_flight = false;
            if owner.owns(&s) && s.presentation.revision == revision {
                s.presentation.last_failure = match &observed {
                    None => Some("Decoder busy".into()),
                    Some(Err(error)) => Some(error.clone()),
                    Some(Ok(_)) => None,
                };
                if matches!(observed, Some(Err(_))) {
                    let same = s
                        .presentation
                        .failed_owner
                        .as_ref()
                        .is_some_and(|a| a.matches(&s, revision));
                    let p = &mut s.presentation;
                    p.failed_attempts = if same {
                        p.failed_attempts.saturating_add(1)
                    } else {
                        1
                    };
                    p.failed_owner = Some(AppliedPresentation {
                        generation: owner.generation,
                        source: owner.source.clone(),
                        player: Arc::downgrade(owner.player.as_ref().unwrap()),
                        revision,
                    });
                }
                if let Some(Ok((tracks, device, subtitle, notice))) = observed {
                    let p = &mut s.presentation;
                    p.applied = Some(AppliedPresentation {
                        generation: owner.generation,
                        source: owner.source.clone(),
                        player: Arc::downgrade(owner.player.as_ref().unwrap()),
                        revision,
                    });
                    p.effective_device = device;
                    p.effective_subtitle = subtitle;
                    p.notice = notice;
                    p.failed_attempts = 0;
                    p.failed_owner = None;
                    s.player_tracks = Some(tracks);
                }
            }
        });
    }
}
