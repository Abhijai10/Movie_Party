//! Snapshot and commands for one owned native player.
use super::*;

/// One headroom observation shared by the native poller and the periodic
/// guest status RPC. A sparse-file byte estimate is not decoder telemetry;
/// use it only when the decoder cannot expose headroom. All disk/cache work
/// happens after the caller released the room mutex.
pub(super) async fn observed_buffer_ahead_ms(
    snap: &LibPlayerSnapshot,
    cache: Option<Arc<tokio::sync::Mutex<crate::media::cache::SparseCache>>>,
    manifest: Option<MediaManifest>,
) -> u64 {
    if let Some(ms) = snap.buffered_ahead_ms {
        return ms;
    }
    match (cache, manifest, snap.duration_ms) {
        (Some(cache), Some(manifest), Some(duration_ms)) if duration_ms > 0 => {
            let offset = (snap.position_ms as u128 * manifest.file_size as u128
                / duration_ms as u128) as u64;
            let cache = cache.lock().await;
            ((cache.contiguous_bytes_from(offset) as u128 * duration_ms as u128)
                / manifest.file_size.max(1) as u128) as u64
        }
        _ => 0,
    }
}

pub(super) fn playback_view(state: &AppRuntimeState) -> playback::PlaybackView {
    let view = state
        .playback
        .view(
            state.player_snapshot.playback_rate,
            state.player_snapshot.position_ms,
            state.player_snapshot.duration_ms,
        )
        .unwrap_or_else(|| {
            use playback::contract::PlaybackLifecycle;
            let lifecycle = match state.room_state {
                RoomState::Created | RoomState::WaitingForGuest | RoomState::Lobby => {
                    PlaybackLifecycle::Idle
                }
                RoomState::Preparing | RoomState::ReadyCheck => PlaybackLifecycle::Preparing,
                RoomState::Reconnecting => PlaybackLifecycle::Disconnected,
                RoomState::Ended => PlaybackLifecycle::Ended,
                RoomState::Error => PlaybackLifecycle::Failed,
                _ => PlaybackLifecycle::Loading,
            };
            playback::PlaybackView::unattached(
                playback::adapter_for_runtime(
                    &state.provider.mode,
                    state.provider.provider_id.as_deref(),
                ),
                lifecycle,
                state
                    .media
                    .as_ref()
                    .map(|manifest| playback::MediaId::new(manifest.media_id.clone())),
                state.error.clone(),
            )
        });
    match state.generic_media.capability_set() {
        Some(capabilities)
            if state.provider.mode == "GENERIC_LINK" && state.playback.has_active_adapter() =>
        {
            view.with_observed_capabilities(capabilities)
        }
        _ => view,
    }
}

/// Every native presentation command, including a readback, belongs to the
/// exact room generation and decoder handle it captured before doing work.
/// The canonical play/pause/seek adapter remains RoomPlayback.
#[derive(Clone)]
pub(super) struct NativePlayerOwner {
    pub(super) generation: u64,
    pub(super) source: Option<String>,
    pub(super) player: Option<Arc<Mutex<dyn LocalPlayer + Send + Sync>>>,
}
impl NativePlayerOwner {
    pub(super) fn capture(state: &AppRuntimeState) -> Self {
        Self {
            generation: state.session_generation,
            source: state.media.as_ref().map(|m| m.media_id.clone()),
            player: state.player.clone(),
        }
    }
    pub(super) fn owns(&self, state: &AppRuntimeState) -> bool {
        self.generation == state.session_generation
            && self.source == state.media.as_ref().map(|m| m.media_id.clone())
            && match (&self.player, &state.player) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
    fn with_player<T>(
        &self,
        operation: impl FnOnce(&mut dyn LocalPlayer) -> Result<T, String>,
    ) -> Result<T, String> {
        let player = self
            .player
            .as_ref()
            .ok_or("The local player is not running yet.")?;
        let mut guard = player
            .lock()
            .map_err(|_| "The local player is unavailable.")?;
        operation(&mut *guard)
    }
}
const STALE_PLAYER: &str = "MP-MEDIA-012 The movie changed. Reopen its playback controls.";

/// Only a real observation from the exact still-owned decoder/source can
/// survive transient contention. Weak ownership never keeps a retired decoder alive.
pub(super) struct OwnedNativeMetrics {
    generation: u64,
    source: Option<String>,
    player: std::sync::Weak<Mutex<dyn LocalPlayer + Send + Sync>>,
    height: u32,
    drops: Option<u64>,
}
impl OwnedNativeMetrics {
    fn owns(&self, owner: &NativePlayerOwner) -> bool {
        self.generation == owner.generation
            && self.source == owner.source
            && owner
                .player
                .as_ref()
                .is_some_and(|p| self.player.ptr_eq(&Arc::downgrade(p)))
    }
}
pub(super) fn record_native_metrics(
    state: &mut AppRuntimeState,
    owner: &NativePlayerOwner,
    metrics: (Option<u32>, Option<u64>),
) {
    if !owner.owns(state) {
        return;
    }
    if let (Some(height), Some(player)) = (metrics.0, &owner.player) {
        state.native_metrics = Some(OwnedNativeMetrics {
            generation: owner.generation,
            source: owner.source.clone(),
            player: Arc::downgrade(player),
            height,
            drops: metrics.1,
        });
    }
}

fn context_from_state(state: &AppRuntimeState) -> AdvancedContext {
    let playback = playback_view(state);
    AdvancedContext {
        revision: SNAPSHOT_REVISION.fetch_add(1, Ordering::Relaxed),
        quality_scope: state.quality_owner.scope_token(state),
        is_host: AppRuntime::is_host_role(state),
        adapter: playback.adapter,
        lifecycle: playback.lifecycle,
        playing: playback.lifecycle == playback::PlaybackLifecycle::Playing,
        room_state: format!("{:?}", state.room_state).to_ascii_uppercase(),
        room_id: state.credentials.as_ref().map(|c| c.room_id.clone()),
        session_generation: state.session_generation,
        media_id: state.media.as_ref().map(|m| m.media_id.clone()),
        media_fingerprint: state.media.as_ref().map(|m| m.full_hash.clone()),
        media_size: state.media.as_ref().map(|m| m.file_size),
        media_path: state
            .quality_owner
            .original
            .as_ref()
            .map(|o| o.path.to_string_lossy().into_owned())
            .or_else(|| state.local_media_path.clone()),
        source_height: None,
        provider_backed: state.provider.mode != "LOCAL_PERFECT",
        transfer_active: state.transfer.is_some(),
        goodput_bps: state.transfer.as_ref().map(|t| t.goodput_bps).unwrap_or(0),
        buffer_ahead_ms: state.transfer.as_ref().map(|t| t.buffer_ahead_ms),
        dropped_frames: None,
        actor_id: state.local_participant.id.clone(),
        original_height: state
            .quality_owner
            .original
            .as_ref()
            .map(|source| source.height),
        delivered: state.quality_owner.delivered.clone(),
        sharing: state.quality_owner.project_sharing(state),
        transcode: state.quality_owner.project_job(state),
        encoder_available: quality_owner::encoder_available(state),
        device_options: state.presentation.options(),
        device_effective: state.presentation.readback(state).0,
        subtitle_effective: state.presentation.readback(state).1,
        player_tracks: state.player_tracks.clone(),
        subtitle_style: state.presentation.style(),
        presentation_notice: state.presentation.notice(state),
    }
}

impl AppRuntime {
    /// Do not clone chat, call signals, watchlist and the entire room snapshot
    /// for native quality decisions. Capture a coherent room/source context
    /// and use only real optional native observations. Busy players are
    /// unmeasured, not fabricated, and never block the room authority.
    pub fn advanced_context(&self) -> AdvancedContext {
        let owner = NativePlayerOwner::capture(&self.lock());
        let metrics = owner
            .player
            .as_ref()
            .and_then(|p| p.try_lock().ok())
            .map(|p| (p.video_height(), p.dropped_frames()));
        let mut state = self.lock();
        if let Some(metrics) = metrics {
            record_native_metrics(&mut state, &owner, metrics);
        }
        let mut context = context_from_state(&state);
        if owner.owns(&state) && state.player_snapshot.error_message.is_none() {
            if let Some(sample) = state
                .native_metrics
                .as_ref()
                .filter(|sample| sample.owns(&owner))
            {
                context.source_height = Some(sample.height);
                context.dropped_frames = sample.drops;
            }
        }
        context.original_height = context.original_height.or(context.source_height);
        context
    }

    /// Native track selection is device-local, never a distributed commit.
    /// Only publish the effective list from the exact player that was read.
    fn commit_tracks(
        &self,
        owner: &NativePlayerOwner,
        tracks: crate::media::player::PlayerTracks,
    ) -> Result<crate::media::player::PlayerTracks, String> {
        let mut state = self.lock();
        if !owner.owns(&state) {
            return Err(STALE_PLAYER.into());
        }
        state.player_tracks = Some(tracks.clone());
        Ok(tracks)
    }

    pub fn playback_tracks(&self) -> Result<crate::media::player::PlayerTracks, String> {
        let owner = NativePlayerOwner::capture(&self.lock());
        let tracks = owner.with_player(|p| p.tracks().map_err(|e| e.to_string()))?;
        self.commit_tracks(&owner, tracks)
    }

    pub fn select_playback_track(
        &self,
        kind: crate::media::player::TrackKind,
        id: Option<i64>,
    ) -> Result<crate::media::player::PlayerTracks, String> {
        let owner = NativePlayerOwner::capture(&self.lock());
        let (tracks, external) = owner.with_player(|p| {
            let tracks = p.tracks().map_err(|e| e.to_string())?;
            if !tracks.allows(kind, id) {
                return Err(format!(
                    "MP-MEDIA-010 track {id:?} is not in the current track list"
                ));
            }
            let previous = tracks.selected(kind);
            let codec = id
                .and_then(|id| {
                    match kind {
                        crate::media::player::TrackKind::Audio => &tracks.audio,
                        crate::media::player::TrackKind::Subtitle => &tracks.subtitles,
                    }
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.codec.as_deref())
                })
                .filter(|name| {
                    name.len() <= 32
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                })
                .unwrap_or("selected track");
            let tracks = match local_presentation::select_track_confirmed(p, kind, id) {
                Ok(tracks) => tracks,
                Err(_) => {
                    let restored =
                        local_presentation::select_track_confirmed(p, kind, previous).is_ok();
                    return Err(format!(
                        "MP-MEDIA-012 The decoder could not select {codec}. {}",
                        if restored {
                            "Previous track kept."
                        } else {
                            "Check the current track."
                        }
                    ));
                }
            };
            let external = if kind == crate::media::player::TrackKind::Subtitle {
                id.and_then(|id| local_presentation::external_path(p, id))
            } else {
                None
            };
            Ok((tracks, external))
        })?;
        let mut state = self.lock();
        if !owner.owns(&state) {
            return Err(STALE_PLAYER.into());
        }
        state
            .presentation
            .note_track(kind, id, &tracks, owner.source.clone(), external);
        state.player_tracks = Some(tracks.clone());
        Ok(tracks)
    }

    pub fn add_external_subtitle(
        &self,
        path: &Path,
        select: bool,
    ) -> Result<crate::media::player::PlayerTracks, String> {
        let (owner, direct) = {
            let state = self.lock();
            if !state.presentation.can_add_external(path) {
                return Err("MP-MEDIA-011 At most 16 local subtitle files per movie.".into());
            }
            (
                NativePlayerOwner::capture(&state),
                state.direct_video.is_some(),
            )
        };
        crate::media::player::tracks::validate_external_subtitle(path)
            .map_err(|e| e.to_string())?;
        if owner.player.is_none() {
            return Err("MP-MEDIA-012 start the movie before loading a subtitle file".into());
        }
        let tracks = owner.with_player(|p| {
            if direct {
                // Confirm admission after acquiring the exact native owner,
                // without ever waiting for global state under a player lock.
                // A later room transition retires this old owner and cannot
                // commit its local caption to the new player.
                let current = self.inner.state.try_lock().map_err(|_| {
                    "MP-MEDIA-012 The decoder is busy. Try the subtitle again.".to_string()
                })?;
                if !owner.owns(&current) || current.direct_video.is_none() {
                    return Err(STALE_PLAYER.into());
                }
            }
            if let Some(id) = local_presentation::external_id(p, path) {
                if select {
                    p.set_properties(&crate::media::player::tracks::selection_properties(
                        crate::media::player::TrackKind::Subtitle,
                        Some(id),
                    ))
                    .map_err(|e| e.to_string())?;
                }
            } else {
                p.add_subtitle_file(path, select)
                    .map_err(|e| e.to_string())?;
            }
            p.tracks().map_err(|e| e.to_string())
        })?;
        let mut state = self.lock();
        if !owner.owns(&state) {
            return Err(STALE_PLAYER.into());
        }
        state
            .presentation
            .record_external(path.to_path_buf(), select);
        state.player_tracks = Some(tracks.clone());
        Ok(tracks)
    }

    /// Explicit synthetic local integration only: the automation worker
    /// has no CoreAudio sink. Never alter the shipping driver's defaults.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn use_null_audio_sink_for_test(&self) -> Result<(), String> {
        if !crate::network::tailscale::dev_loopback_enabled() {
            return Err("Synthetic loopback test required".into());
        }
        let owner = NativePlayerOwner::capture(&self.lock());
        owner.with_player(|p| {
            p.set_properties(&[("ao".into(), "null".into())])
                .map_err(|e| e.to_string())?;
            if p.property_text("ao").as_deref() != Some("null") {
                return Err("Test null output could not be set.".into());
            }
            Ok(())
        })?;
        let mut state = self.lock();
        if !owner.owns(&state) {
            return Err(STALE_PLAYER.into());
        }
        state.presentation.updated();
        drop(state);
        self.retry_presentation_if_needed();
        Ok(())
    }

    pub fn apply_player_properties(&self, properties: &[(String, String)]) -> Result<(), String> {
        let owner = NativePlayerOwner::capture(&self.lock());
        owner.with_player(|p| p.set_properties(properties).map_err(|e| e.to_string()))?;
        if !owner.owns(&self.lock()) {
            return Err(STALE_PLAYER.into());
        }
        Ok(())
    }

    pub fn apply_player_properties_verified(
        &self,
        properties: &[(String, String)],
    ) -> Result<Vec<(String, String)>, String> {
        let owner = NativePlayerOwner::capture(&self.lock());
        let effective = owner.with_player(|p| {
            p.set_properties(properties).map_err(|e| e.to_string())?;
            Ok(properties
                .iter()
                .map(|(name, _)| (name.clone(), p.property_text(name).unwrap_or_default()))
                .collect())
        })?;
        if !owner.owns(&self.lock()) {
            return Err(STALE_PLAYER.into());
        }
        Ok(effective)
    }

    /// One sample is taken using one source owner; a late read cannot enter
    /// a replacement source's adaptive-quality ring.
    pub(super) fn quality_reading_owned(&self) -> Option<(NativePlayerOwner, LiveQualityReading)> {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let start = START.get_or_init(Instant::now);
        let owner = NativePlayerOwner::capture(&self.lock());
        let drops = {
            let player = owner.player.as_ref()?.try_lock().ok()?;
            player.video_height()?;
            player.dropped_frames()
        };
        let cpu = crate::media::quality::process_cpu_percent();
        let state = self.lock();
        if !owner.owns(&state) {
            return None;
        }
        let reading = LiveQualityReading {
            delivered_bitrate_bps: movie_bitrate_estimate_bps(&state),
            available_goodput_bps: state.transfer.as_ref().map(|t| t.goodput_bps).unwrap_or(0),
            decode_cpu_percent: cpu,
            cumulative_dropped_frames: drops,
            buffered_ahead_ms: state
                .transfer
                .as_ref()
                .map(|t| t.buffer_ahead_ms)
                .unwrap_or(0),
            drift_ms: state.last_estimated_drift_ms,
            at_ms: start.elapsed().as_millis() as u64,
        };
        Some((owner, reading))
    }
}
