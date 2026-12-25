//! The room owns rendition consent, intent and delivered provenance. The
//! Settings panel is only a projection; neither polling nor UI lifetime grants access.
use super::*;
use crate::media::{
    quality::QualityTier,
    sharing::{
        Protection, ShareCandidate, ShareConsent, ShareOrigin, SharePolicy, SharePrivacyState,
    },
    transcode::{AvConvertEncoder, EncoderBackend},
};
use crate::playback::commands::TranscodeView;
use std::sync::atomic::AtomicU8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QualityScope {
    room: String,
    generation: u64,
    source: String,
    instance: String,
    actor: String,
    fingerprint: String,
}
impl QualityScope {
    pub(super) fn capture(s: &AppRuntimeState) -> Option<Self> {
        if !AppRuntime::is_host_role(s)
            || !AppRuntime::has_live_room(s)
            || matches!(s.room_state, RoomState::Ended | RoomState::Error)
            || s.provider.mode != "LOCAL_PERFECT"
            || s.local_media_path.is_none()
        {
            return None;
        }
        let media = s.media.as_ref()?;
        Some(Self {
            room: s.credentials.as_ref()?.room_id.clone(),
            generation: s.session_generation,
            source: media.media_id.clone(),
            instance: blake3::hash(AppRuntime::ballot_source(s)?.as_bytes())
                .to_hex()
                .to_string(),
            actor: s.local_participant.id.clone(),
            fingerprint: media.full_hash.clone(),
        })
    }
    fn consent(&self) -> ShareConsent {
        ShareConsent {
            room_id: Some(self.room.clone()),
            session_generation: self.generation,
            source_id: Some(self.instance.clone()),
            actor_id: Some(self.actor.clone()),
        }
    }
    pub(super) fn owns(&self, s: &AppRuntimeState) -> bool {
        Self::capture(s).as_ref() == Some(self)
    }
}

#[derive(Debug, Clone)]
pub(super) struct OriginalSource {
    pub(super) manifest: MediaManifest,
    pub(super) path: PathBuf,
    pub(super) height: u32,
}

#[derive(Debug, Clone)]
pub(super) struct QualityTicket {
    pub(super) scope: QualityScope,
    grant: Option<String>,
    id: String,
    pub(super) tier: QualityTier,
    height: u32,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) progress: Arc<AtomicU8>,
}
impl QualityTicket {
    pub(super) fn owns(&self, s: &AppRuntimeState) -> bool {
        !self.cancel.load(Ordering::Acquire)
            && self.scope.owns(s)
            && s.quality_owner
                .job
                .as_ref()
                .is_some_and(|job| Arc::ptr_eq(&job.cancel, &self.cancel))
            && self.grant.as_ref().is_none_or(|grant| {
                s.quality_owner
                    .active(&self.scope)
                    .is_some_and(|active| &active.grant_id == grant)
            })
    }
}

pub(crate) struct AdmittedQuality {
    ticket: QualityTicket,
    origin: OriginalSource,
}

#[derive(Default)]
pub(super) struct QualityOwner {
    shares: SharePolicy,
    pub(super) job: Option<QualityTicket>,
    pub(super) original: Option<OriginalSource>,
    pub(super) delivered: Option<RenditionSwitch>,
    pub(super) generated: Option<PathBuf>,
    #[cfg(any(test, debug_assertions))]
    test_gate: Option<QualityTestGate>,
}
#[cfg(any(test, debug_assertions))]
struct QualityTestGate {
    phase: &'static str,
    entered: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
}
impl AppRuntime {
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn hold_quality_phase_for_test(
        &self,
        phase: &'static str,
    ) -> (Arc<AtomicBool>, Arc<AtomicBool>) {
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        self.lock().quality_owner.test_gate = Some(QualityTestGate {
            phase,
            entered: entered.clone(),
            release: release.clone(),
        });
        (entered, release)
    }
    #[cfg(any(test, debug_assertions))]
    pub(super) fn quality_test_gate(&self, phase: &str, cancel: Option<&AtomicBool>) {
        let gate = {
            let mut s = self.lock();
            if s.quality_owner
                .test_gate
                .as_ref()
                .is_some_and(|gate| gate.phase == phase)
            {
                s.quality_owner.test_gate.take()
            } else {
                None
            }
        };
        if let Some(gate) = gate {
            gate.entered.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_secs(12);
            while !gate.release.load(Ordering::Acquire)
                && !cancel.is_some_and(|c| c.load(Ordering::Acquire))
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl QualityOwner {
    fn active(&self, scope: &QualityScope) -> Option<crate::media::sharing::ShareGrant> {
        self.shares.active().filter(|grant| {
            grant.matches(&scope.consent()) && grant.fingerprint == scope.fingerprint
        })
    }
    pub(super) fn scope_token(&self, s: &AppRuntimeState) -> Option<String> {
        let scope = QualityScope::capture(s)?;
        let grant = self.active(&scope).map(|g| g.grant_id).unwrap_or_default();
        let mut hasher = blake3::Hasher::new();
        for item in [
            &scope.room,
            &scope.generation.to_string(),
            &scope.source,
            &scope.instance,
            &scope.actor,
            &scope.fingerprint,
            &grant,
        ] {
            hasher.update(&(item.len() as u64).to_le_bytes());
            hasher.update(item.as_bytes());
        }
        Some(hasher.finalize().to_hex().to_string())
    }
    fn validate_scope(&self, s: &AppRuntimeState, expected: Option<&str>) -> Result<(), String> {
        if expected.is_some() && self.scope_token(s).as_deref() == expected {
            Ok(())
        } else {
            Err(
                "MP-QUALITY-005 The current room, source or grant changed. Reopen the controls."
                    .into(),
            )
        }
    }
    pub(super) fn project_sharing(&self, s: &AppRuntimeState) -> SharePrivacyState {
        let active = QualityScope::capture(s).and_then(|scope| self.active(&scope));
        let mut history = self.shares.state().history.clone();
        for item in &mut history {
            if active
                .as_ref()
                .is_none_or(|current| current.grant_id != item.grant_id)
            {
                item.revoked = true;
            }
        }
        SharePrivacyState {
            sharing: active.is_some(),
            active,
            history,
        }
    }
    pub(super) fn project_job(&self, s: &AppRuntimeState) -> Option<TranscodeView> {
        self.job
            .as_ref()
            .filter(|job| job.owns(s))
            .map(|job| TranscodeView {
                request_id: job.id.clone(),
                tier: job.tier,
                height: job.height,
                percent: job.progress.load(Ordering::Relaxed),
            })
    }
    pub(super) fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Release);
        }
    }
    pub(super) fn retire_source(&mut self) {
        self.cancel();
        self.shares.revoke();
        self.original = None;
        self.delivered = None;
        #[cfg(any(test, debug_assertions))]
        {
            self.test_gate = None;
        }
        if let Some(path) = self.generated.take() {
            discard_generated(&path);
        }
    }
    pub(super) fn note_switch(&mut self, delivered: Option<RenditionSwitch>) {
        self.shares.revoke();
        self.delivered = delivered;
    }
}

pub(super) fn discard_generated(path: &Path) {
    let _ = std::fs::remove_file(path);
    // Each job owns one unique directory. Never remove a nonempty directory,
    // any original media, a shared cache root, or another job's file.
    if let Some(parent) = path.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

fn verify_exact_source(original: &OriginalSource, cancel: &AtomicBool) -> Result<(), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(&original.path)
        .map_err(|_| "MP-QUALITY-005 Original is missing; current source stays.")?;
    let start = file.metadata().map_err(|e| e.to_string())?;
    if start.len() != original.manifest.file_size {
        return Err("MP-ENCODE-201 Original file length changed.".into());
    }
    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut bytes = 0u64;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("MP-QUALITY-005 Superseded source verification.".into());
        }
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes = bytes.saturating_add(n as u64);
        hash.update(&buffer[..n]);
        if bytes > original.manifest.file_size {
            return Err("MP-ENCODE-201 Original changed.".into());
        }
    }
    let finish =
        std::fs::metadata(&original.path).map_err(|_| "MP-ENCODE-201 Original disappeared.")?;
    if bytes != original.manifest.file_size
        || finish.len() != start.len()
        || finish.modified().ok() != start.modified().ok()
        || URL_SAFE_NO_PAD.encode(hash.finalize().as_bytes()) != original.manifest.full_hash
    {
        return Err("MP-ENCODE-201 The exact original changed; current source stays.".into());
    }
    Ok(())
}

pub(super) fn encoder_available(s: &AppRuntimeState) -> bool {
    QualityScope::capture(s).is_some()
        && AvConvertEncoder.can_encode()
        && s.quality_owner
            .original
            .as_ref()
            .map(|o| o.path.as_path())
            .or_else(|| s.local_media_path.as_deref().map(Path::new))
            .and_then(Path::extension)
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                ["mp4", "mov", "m4v", "m4a"]
                    .iter()
                    .any(|x| e.eq_ignore_ascii_case(x))
            })
}

impl AppRuntime {
    fn stop_quality_request_locked(s: &mut AppRuntimeState) {
        s.quality_owner.cancel();
        if let Some(id) = s.rendition_offer_id.clone() {
            let media = s.served_rendition.as_ref().and_then(|handle| {
                handle
                    .lock()
                    .ok()
                    .and_then(|slot| slot.as_ref().map(|media| media.media_id.clone()))
            });
            if let Some(media) = media {
                Self::withdraw_rendition_locked(
                    s,
                    &id,
                    &media,
                    crate::playback::rendition::RENDITION_CANCELLED,
                );
            }
            s.rendition_offer_id = None;
            s.rendition_switch = None;
        }
    }

    pub fn grant_rendition_share(&self) -> Result<(), String> {
        let mut s = self.lock();
        Self::grant_rendition_share_locked(&mut s)
    }
    pub(crate) fn grant_rendition_share_scoped(&self, scope: Option<&str>) -> Result<(), String> {
        let mut s = self.lock();
        s.quality_owner.validate_scope(&s, scope)?;
        Self::grant_rendition_share_locked(&mut s)
    }
    fn grant_rendition_share_locked(s: &mut AppRuntimeState) -> Result<(), String> {
        let scope = QualityScope::capture(s).ok_or_else(|| {
            if !Self::is_host_role(s) {
                "MP-SHARE-004 Only the host can share the room's film."
            } else {
                "MP-SHARE-003 Only a current local file can be shared with the room."
            }
        })?;
        let path = s
            .quality_owner
            .original
            .as_ref()
            .map(|o| o.path.as_path())
            .or_else(|| s.local_media_path.as_deref().map(Path::new))
            .ok_or("MP-SHARE-001 No local file.")?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("This film")
            .to_string();
        if s.quality_owner
            .job
            .as_ref()
            .is_some_and(|job| job.grant.is_some())
        {
            Self::stop_quality_request_locked(s);
        }
        s.quality_owner
            .shares
            .grant(
                ShareCandidate {
                    fingerprint: scope.fingerprint.clone(),
                    display_name: name,
                    origin: ShareOrigin::LocalFile,
                    protection: Protection::Unprotected,
                },
                crate::media::transcode::now_ms(),
                scope.consent(),
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(super) fn end_quality_consent_locked(s: &mut AppRuntimeState) {
        Self::stop_quality_request_locked(s);
        s.quality_owner.shares.revoke();
    }

    pub fn revoke_rendition_share(&self) {
        Self::revoke_rendition_share_locked(&mut self.lock());
    }
    pub(crate) fn revoke_rendition_share_scoped(&self, scope: Option<&str>) -> Result<(), String> {
        let mut s = self.lock();
        s.quality_owner.validate_scope(&s, scope)?;
        Self::revoke_rendition_share_locked(&mut s);
        Ok(())
    }
    fn revoke_rendition_share_locked(s: &mut AppRuntimeState) {
        s.quality_owner.shares.revoke();
        if s.quality_owner
            .job
            .as_ref()
            .is_some_and(|job| job.grant.is_some())
        {
            Self::stop_quality_request_locked(s);
        }
    }

    pub fn cancel_quality_request(&self) {
        Self::stop_quality_request_locked(&mut self.lock());
    }
    pub(crate) fn cancel_quality_request_scoped(
        &self,
        scope: Option<&str>,
        id: Option<&str>,
    ) -> Result<(), String> {
        let mut s = self.lock();
        s.quality_owner.validate_scope(&s, scope)?;
        if id.is_none() || s.quality_owner.job.as_ref().map(|job| job.id.as_str()) != id {
            return Err("MP-QUALITY-005 This request is no longer current.".into());
        }
        Self::stop_quality_request_locked(&mut s);
        Ok(())
    }

    fn begin_quality_request(
        &self,
        tier: QualityTier,
        height: u32,
        context: &AdvancedContext,
        expected_scope: Option<Option<&str>>,
    ) -> Result<Option<AdmittedQuality>, String> {
        let mut s = self.lock();
        if let Some(expected) = expected_scope {
            s.quality_owner.validate_scope(&s, expected)?;
        }
        // Check authority before ANY mutation, including returning to Original
        // or cancelling a currently owned job.
        let scope = QualityScope::capture(&s).ok_or(
            "MP-QUALITY-002 Only the current local-file host can change the room's rendition.",
        )?;
        if context.room_id.as_deref() != Some(scope.room.as_str())
            || context.session_generation != scope.generation
            || context.media_id.as_deref() != Some(scope.source.as_str())
            || context.actor_id != scope.actor
            || context.quality_scope != s.quality_owner.scope_token(&s)
        {
            return Err("MP-QUALITY-005 The room or source changed.".into());
        }
        let grant = if tier == QualityTier::Original {
            None
        } else {
            Some(s.quality_owner.active(&scope).ok_or(
                "MP-QUALITY-001 Confirm sharing this local film in the current room before encoding.")?.grant_id)
        };
        Self::stop_quality_request_locked(&mut s);
        if tier == QualityTier::Original && s.applied_quality_tier == QualityTier::Original {
            return Ok(None);
        }
        let original = match &s.quality_owner.original {
            Some(original) => original.clone(),
            None => OriginalSource {
                manifest: s.media.clone().ok_or("MP-QUALITY-003 No current source.")?,
                path: PathBuf::from(s.local_media_path.as_ref().ok_or("MP-QUALITY-003 No current local source.")?),
                height: context.source_height.ok_or("MP-QUALITY-003 The source dimensions are not measured yet; play it once, then choose a tier.")?,
            },
        };
        let ticket = QualityTicket {
            scope,
            grant,
            id: uuid::Uuid::now_v7().to_string(),
            tier,
            height,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(AtomicU8::new(0)),
        };
        s.quality_owner.job = Some(ticket.clone());
        Ok(Some(AdmittedQuality {
            ticket,
            origin: original,
        }))
    }

    pub(super) fn quality_request_live(&self, ticket: &QualityTicket) -> bool {
        ticket.owns(&self.lock())
    }
    pub fn finish_quality_request(&self, cancel: &Arc<AtomicBool>) {
        let mut s = self.lock();
        if s.quality_owner
            .job
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(cancel, &job.cancel))
        {
            // A completed or refused request must not leave an offer behind.
            Self::stop_quality_request_locked(&mut s);
        }
    }
}

impl AppRuntime {
    pub(crate) fn admit_quality_request(
        &self,
        tier: QualityTier,
    ) -> Result<Option<AdmittedQuality>, String> {
        let context = self.advanced_context();
        let height = if tier == QualityTier::Original {
            context.original_height.unwrap_or(0)
        } else {
            crate::media::transcode::preset_height(tier)
                .ok_or("MP-TRANSCODE-004 This encoder has no preset at that tier.")?
        };
        self.begin_quality_request(tier, height, &context, None)
    }
    pub(crate) fn admit_quality_request_scoped(
        &self,
        tier: QualityTier,
        scope: Option<&str>,
    ) -> Result<Option<AdmittedQuality>, String> {
        let context = self.advanced_context();
        let height = if tier == QualityTier::Original {
            context.original_height.unwrap_or(0)
        } else {
            crate::media::transcode::preset_height(tier)
                .ok_or("MP-TRANSCODE-004 No encoder preset.")?
        };
        self.begin_quality_request(tier, height, &context, Some(scope))
    }

    /// The request owns the room and grant before slow filesystem/encoder work.
    pub fn prepare_rendition(
        &self,
        tier: QualityTier,
        justification: crate::media::quality::SwitchJustification,
    ) -> Result<PreparedRendition, String> {
        let admission = self
            .admit_quality_request(tier)?
            .ok_or("MP-QUALITY-005 No rendition requested.")?;
        self.prepare_admitted_rendition(admission, justification)
    }

    fn prepare_admitted_rendition(
        &self,
        admission: AdmittedQuality,
        justification: crate::media::quality::SwitchJustification,
    ) -> Result<PreparedRendition, String> {
        use crate::media::{
            encode::EncodeRequest,
            transcode::{TranscodeConsent, TranscodePlanner, TranscodeSource},
        };
        let AdmittedQuality { ticket, origin } = admission;
        let tier = ticket.tier;
        let height = ticket.height;
        let result = (|| {
            if !encoder_available(&self.lock()) {
                return Err("MP-TRANSCODE-004 This computer or file has no supported local encoder; the current quality stays.".into());
            }
            verify_exact_source(&origin, &ticket.cancel)?;
            let current_fingerprint = crate::media::manifest::quick_fingerprint(&origin.path)
                .map_err(|e| format!("MP-ENCODE-201 {e}"))?;
            if current_fingerprint != origin.manifest.quick_fingerprint {
                return Err(
                    "MP-ENCODE-201 The selected original file changed; choose it again.".into(),
                );
            }
            let duration = self.lock().player_snapshot.duration_ms.unwrap_or(0);
            if duration > 0 {
                let estimate = tier
                    .planning_bitrate_bps()
                    .saturating_mul(duration)
                    .saturating_div(8_000);
                let mut state = self.lock();
                if !ticket.owns(&state) {
                    return Err("MP-QUALITY-005 Superseded.".into());
                }
                Self::check_rendition_benefit_locked(
                    &mut state,
                    tier,
                    justification,
                    estimate,
                    duration,
                )?;
            } else if justification == crate::media::quality::SwitchJustification::BandwidthSaving {
                return Err("MP-QUALITY-118 The source duration is not measured.".into());
            }
            let scratch = self
                .cache_dir_for(&origin.manifest.media_id)?
                .join("renditions")
                .join(uuid::Uuid::now_v7().to_string());
            let mut planner = TranscodePlanner::new();
            planner.grant_consent(TranscodeConsent::grant(
                origin.manifest.full_hash.clone(),
                tier,
                crate::media::transcode::now_ms(),
            ));
            let source = TranscodeSource::LocalFile {
                path: origin.path.clone(),
                fingerprint: origin.manifest.full_hash.clone(),
            };
            let encoder = AvConvertEncoder;
            let plan = planner
                .plan(&source, tier, origin.height, &encoder, &scratch)
                .map_err(|e| e.to_string())?;
            let command = planner
                .encode_command(&plan, &encoder)
                .map_err(|e| e.to_string())?;
            if !self.quality_request_live(&ticket) {
                return Err("MP-QUALITY-005 The rendition request was superseded.".into());
            }
            Ok(PreparedRendition {
                media_id: ticket.scope.source.clone(),
                tier,
                height,
                source_height: origin.height,
                ticket: ticket.clone(),
                origin: origin.clone(),
                request: EncodeRequest {
                    source: origin.path.clone(),
                    output: plan.output,
                    program: command.program,
                    arguments: command.arguments,
                    expected_quick_fingerprint: current_fingerprint,
                    source_height: origin.height,
                    expected_height: height,
                    timeout: Duration::from_secs(30 * 60),
                    min_free_bytes: Some(
                        origin
                            .manifest
                            .file_size
                            .saturating_add(crate::media::encode::QUOTA_HEADROOM_BYTES),
                    ),
                },
            })
        })();
        if result.is_err() {
            self.finish_quality_request(&ticket.cancel);
        }
        result
    }

    pub(crate) fn run_admitted_quality_request(
        &self,
        admission: Option<AdmittedQuality>,
        justification: crate::media::quality::SwitchJustification,
    ) -> Result<(), String> {
        let Some(admission) = admission else {
            return Ok(());
        };
        if admission.ticket.tier == QualityTier::Original {
            self.restore_admitted_original(admission)?;
            return Ok(());
        }
        let prepared = self.prepare_admitted_rendition(admission, justification)?;
        let cancel = prepared.cancel_token();
        let progress = prepared.progress_token();
        let result = (|| {
            let run = crate::media::encode::EncodeRun::start(&prepared.request, cancel.clone())
                .map_err(|e| e.to_string())?;
            let encoded = run
                .wait(|percent| progress.store(percent, Ordering::Relaxed))
                .map_err(|e| e.to_string())?;
            self.apply_rendition_checked(&prepared, &encoded, Some(justification))?;
            Ok(())
        })();
        if result.is_err() {
            if self.lock().quality_owner.generated.as_ref() != Some(&prepared.request.output) {
                discard_generated(&prepared.request.output);
            }
            self.finish_quality_request(&cancel);
        }
        result
    }

    pub fn apply_rendition(
        &self,
        prepared: &PreparedRendition,
        encoded: &crate::media::encode::EncodedMedia,
    ) -> Result<RenditionSwitch, String> {
        self.apply_rendition_checked(prepared, encoded, None)
    }

    pub fn apply_rendition_checked(
        &self,
        prepared: &PreparedRendition,
        encoded: &crate::media::encode::EncodedMedia,
        justification: Option<crate::media::quality::SwitchJustification>,
    ) -> Result<RenditionSwitch, String> {
        let result = (|| {
            if encoded.path != prepared.request.output
                || !self.quality_request_live(&prepared.ticket)
            {
                return Err("MP-QUALITY-005 This rendition request is no longer current.".into());
            }
            verify_exact_source(&prepared.origin, &prepared.ticket.cancel)?;
            let manifest = build_manifest(&encoded.path)
                .map_err(|e| format!("MP-QUALITY-005 The rendition could not be read back: {e}"))?;
            if manifest.media_id == prepared.media_id || manifest.file_size != encoded.size_bytes {
                return Err(
                    "MP-QUALITY-005 The rendition did not match the encoded candidate.".into(),
                );
            }
            if let Some(justification) = justification {
                // Only this exact live intent can record benefit or rejection.
                let mut state = self.lock();
                if !prepared.ticket.owns(&state) {
                    return Err("MP-QUALITY-005 Superseded.".into());
                }
                Self::check_rendition_benefit_locked(
                    &mut state,
                    prepared.tier,
                    justification,
                    manifest.file_size,
                    encoded.duration_ms,
                )?;
            }
            self.commit_quality_source(&prepared.ticket, &prepared.origin, &manifest, encoded, true)
        })();
        if result.is_err() && encoded.path == prepared.request.output {
            // Never delete an original or a candidate already published.
            let active = self.lock().quality_owner.generated.as_ref() == Some(&encoded.path);
            if !active {
                discard_generated(&encoded.path);
            }
        }
        self.finish_quality_request(&prepared.ticket.cancel);
        result
    }

    /// Returning to Original is a new owned room-wide switch, NOT a dropdown
    /// mutation. It never requires new sharing consent for the original base file.
    pub fn restore_original_quality(&self) -> Result<Option<RenditionSwitch>, String> {
        let Some(admission) = self.admit_quality_request(QualityTier::Original)? else {
            return Ok(None);
        };
        self.restore_admitted_original(admission).map(Some)
    }

    fn restore_admitted_original(
        &self,
        admission: AdmittedQuality,
    ) -> Result<RenditionSwitch, String> {
        let AdmittedQuality {
            ticket,
            origin: original,
        } = admission;
        let result = (|| {
            verify_exact_source(&original, &ticket.cancel)?;
            let manifest = original.manifest.clone();
            let probe =
                crate::media::encode::probe_media_cancellable(&original.path, &ticket.cancel)
                    .map_err(|e| format!("MP-QUALITY-005 Original cannot be opened: {e}"))?;
            if probe.height != original.height {
                return Err("MP-QUALITY-005 Original dimensions changed.".into());
            }
            let encoded = crate::media::encode::EncodedMedia {
                path: original.path.clone(),
                size_bytes: manifest.file_size,
                duration_ms: probe.duration_ms,
                width: probe.width,
                height: probe.height,
                audio_tracks: probe.audio_tracks,
                subtitle_tracks: probe.subtitle_tracks,
                encoder: "original".into(),
            };
            self.commit_quality_source(&ticket, &original, &manifest, &encoded, false)
        })();
        self.finish_quality_request(&ticket.cancel);
        result
    }

    fn commit_quality_source(
        &self,
        ticket: &QualityTicket,
        original: &OriginalSource,
        manifest: &MediaManifest,
        encoded: &crate::media::encode::EncodedMedia,
        generated: bool,
    ) -> Result<RenditionSwitch, String> {
        // Stage a paused offscreen native decoder outside the room mutex; a
        // revoke or newer quality request can cancel even during finalization.
        let (position, was_playing) = {
            let s = self.lock();
            if !ticket.owns(&s) {
                return Err("MP-QUALITY-005 Superseded.".into());
            }
            (
                s.player_snapshot.position_ms,
                s.room_state == RoomState::Playing,
            )
        };
        #[cfg(feature = "mpv")]
        let mut staged = MpvPlayer::new();
        #[cfg(not(feature = "mpv"))]
        let mut staged = crate::media::player::LibMpvPlayer::new();
        staged.open(&encoded.path).map_err(|e| e.to_string())?;
        staged.set_remembered_position(position);
        staged
            .prepare_native_decoder(&ticket.cancel)
            .map_err(|e| format!("MP-QUALITY-005 Replacement preflight: {e}"))?;
        if !staged.native_frame_proven()
            || staged.video_height() != Some(encoded.height)
            || staged.duration().is_none()
        {
            return Err(
                "MP-QUALITY-005 Replacement picture or dimensions could not be verified.".into(),
            );
        }
        let seats = {
            let s = self.lock();
            if !ticket.owns(&s) {
                return Err("MP-QUALITY-005 Superseded.".into());
            }
            Self::quality_seats(&s)
        };
        let guests = seats.keys().cloned().collect::<Vec<_>>();
        let announcement = crate::playback::rendition::RenditionAnnouncement {
            switch_id: format!("switch-{}", uuid::Uuid::now_v7()),
            media_id: manifest.media_id.clone(),
            source_media_id: ticket.scope.source.clone(),
            height: encoded.height,
            duration_ms: encoded.duration_ms,
            position_ms: position,
            was_playing,
            room_generation: ticket.scope.generation,
        };
        let path = encoded.path.to_string_lossy().into_owned();
        let room_wide = !guests.is_empty();
        self.prepare_room_rendition_cancellable(
            announcement.clone(),
            manifest,
            &path,
            guests,
            crate::playback::rendition::DEFAULT_PREPARE_TIMEOUT_MS,
            Some(&ticket.cancel),
        )?;
        #[cfg(any(test, debug_assertions))]
        self.quality_test_gate("final", Some(&ticket.cancel));
        let switched = RenditionSwitch {
            tier: ticket.tier,
            media_id: manifest.media_id.clone(),
            height: encoded.height,
            duration_ms: encoded.duration_ms,
            encoder: encoded.encoder.clone(),
        };
        let (resume, retired, old_generated) = {
            let mut s = self.lock();
            if !ticket.owns(&s)
                || Self::quality_seats(&s)
                    .iter()
                    .any(|(id, seat)| seats.get(id) != Some(seat))
                || (room_wide && s.rendition_offer_id.as_deref() != Some(&announcement.switch_id))
            {
                Self::withdraw_rendition_locked(
                    &mut s,
                    &announcement.switch_id,
                    &manifest.media_id,
                    if ticket.cancel.load(Ordering::Acquire) {
                        crate::playback::rendition::RENDITION_CANCELLED
                    } else {
                        crate::playback::rendition::FAILURE_PREPARE_REJECTED
                    },
                );
                return Err(
                    "MP-QUALITY-005 Room, source, consent or request changed before commit.".into(),
                );
            }
            let latest_position = s.player_snapshot.position_ms;
            let resume = s.room_state == RoomState::Playing;
            if let Some(surface) = s.native_surface_handle {
                if let Err(e) = staged.attach_native_surface(surface) {
                    Self::withdraw_rendition_locked(
                        &mut s,
                        &announcement.switch_id,
                        &manifest.media_id,
                        crate::playback::rendition::FAILURE_PREPARE_REJECTED,
                    );
                    return Err(format!(
                        "MP-QUALITY-005 Playback surface refused replacement: {e}"
                    ));
                }
            }
            // Adopt one verified decoder and publish only at this authority boundary.
            let retired = s.player.take();
            s.playback.detach();
            s.player_snapshot = PlayerSnapshot::from_player(&staged);
            s.player_tracks = None;
            s.native_metrics = None;
            let player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> = Arc::new(Mutex::new(staged));
            s.player = Some(player.clone());
            s.playback.install_native(player);
            if let Some(handle) = s.served_media.as_ref() {
                *handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
            }
            s.media = Some(manifest.clone());
            s.local_media_path = Some(path);
            s.quality_owner.original = generated.then(|| original.clone());
            let old_generated = std::mem::replace(
                &mut s.quality_owner.generated,
                generated.then(|| encoded.path.clone()),
            );
            s.quality_owner
                .note_switch(generated.then(|| switched.clone()));
            s.sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .commit_seek(latest_position, resume);
            s.room_state = if resume {
                RoomState::ReadyCheck
            } else {
                RoomState::Paused
            };
            Self::restore_local_playhead_locked(&mut s, latest_position, false, None);
            if let Some(handle) = s.served_rendition.as_ref() {
                let mut slot = handle.lock().unwrap_or_else(|e| e.into_inner());
                if slot
                    .as_ref()
                    .is_some_and(|offer| offer.media_id == manifest.media_id)
                {
                    *slot = None;
                }
            }
            s.rendition_offer_id = None;
            Self::arm_rendition_commit_locked(
                &mut s,
                &announcement.switch_id,
                &manifest.media_id,
                latest_position,
                resume,
            );
            if room_wide {
                Self::send_host_event(
                    &mut s,
                    QuicServerEvent::RenditionCommit {
                        switch_id: announcement.switch_id.clone(),
                        media_id: manifest.media_id.clone(),
                        position_ms: latest_position,
                        was_playing: resume,
                    },
                );
            }
            Self::note_rendition_tier_applied_locked(&mut s, ticket.tier);
            s.quality_samples.clear();
            s.last_quality_sample_at = None;
            sync_room_snapshot(&mut s);
            (resume, retired, old_generated)
        };
        if let Some(player) = retired {
            player.lock().unwrap_or_else(|e| e.into_inner()).close();
        }
        if let Some(path) = old_generated.filter(|p| p != &encoded.path) {
            discard_generated(&path);
        }
        self.spawn_player_event_loop();
        self.spawn_player_render_loop();
        if room_wide {
            self.spawn_commit_retries(announcement.switch_id.clone());
        }
        if resume {
            self.host_play_after_rendition(Some((
                announcement.room_generation,
                &announcement.switch_id,
            )));
        }
        Ok(switched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::manifest::QuickFingerprint;

    fn synthetic_room() -> AppRuntime {
        let runtime = AppRuntime::new_without_emitter();
        {
            let mut s = runtime.lock();
            let c = RoomCredentials::new_for_tests();
            s.invite = Some(room::MoviePartyInvite {
                v: room::INVITE_VERSION_V1,
                protocol_major: crate::PROTOCOL_MAJOR,
                protocol_minor: crate::PROTOCOL_MINOR,
                room_id: c.room_id.clone(),
                join_secret: c.join_secret.clone(),
                host_device_id: s.local_participant.id.clone(),
                host_ip: "127.0.0.1".into(),
                host_port: 1,
                server_certificate_fingerprint: "fixture".into(),
                expires_at_ms: i64::MAX,
            });
            s.credentials = Some(c);
            s.room_state = RoomState::Paused;
            s.screen = "CINEMA".into();
            s.provider.mode = "LOCAL_PERFECT".into();
            s.media = Some(MediaManifest {
                media_id: "source-a".into(),
                filename: "owned.mp4".into(),
                file_size: 10,
                container: Some("mp4".into()),
                full_hash: "same-fingerprint".into(),
                quick_fingerprint: QuickFingerprint {
                    file_size: 10,
                    first_hash: "a".into(),
                    last_hash: "b".into(),
                },
                chunk_size: crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES,
                chunk_count: 1,
            });
            s.local_media_path = Some("/fixture/owned.mp4".into());
            s.session_generation = 7;
        }
        runtime
    }
    fn unit_admit(runtime: &AppRuntime) -> Result<AdmittedQuality, String> {
        let mut ctx = runtime.advanced_context();
        // A deterministic scope/intent test only; the separate real native
        // integration establishes actual decoded height and encoder support.
        ctx.source_height = Some(720);
        runtime
            .begin_quality_request(QualityTier::P480, 480, &ctx, None)?
            .ok_or("fixture did not admit".into())
    }
    #[test]
    fn m41d_current_grant_is_exact_actor_room_and_source_and_guest_cannot_mutate() {
        let r = synthetic_room();
        r.grant_rendition_share().unwrap();
        let a = unit_admit(&r).unwrap();
        {
            let mut s = r.lock();
            s.local_participant.role = "Guest".into();
        }
        assert!(!r.advanced_context().sharing.sharing);
        assert!(r.restore_original_quality().is_err());
        assert!(
            !a.ticket.cancel.load(Ordering::Acquire),
            "guest refusal has no effect"
        );
        {
            let mut s = r.lock();
            s.local_participant.role = "Host".into();
            s.local_participant.id = "new-actor".into();
        }
        assert!(!a.ticket.owns(&r.lock()));
        assert!(unit_admit(&r).is_err());
        {
            let mut s = r.lock();
            s.local_participant.id = a.ticket.scope.actor.clone();
            s.media.as_mut().unwrap().media_id = "source-b".into();
        }
        assert!(
            !r.advanced_context().sharing.sharing,
            "same fingerprint is not same source"
        );
        assert!(unit_admit(&r).is_err());
        assert!(!a.ticket.owns(&r.lock()));
        r.grant_rendition_share().unwrap();
        assert!(a.ticket.cancel.load(Ordering::Acquire));
        let b = unit_admit(&r).unwrap();
        r.lock().credentials = Some(RoomCredentials::generate());
        assert!(!b.ticket.owns(&r.lock()));
        assert!(unit_admit(&r).is_err());
    }
    #[test]
    fn m41d_late_finish_revocation_and_room_retirement_cancel_only_owned_request() {
        let r = synthetic_room();
        r.grant_rendition_share().unwrap();
        let a = unit_admit(&r).unwrap();
        r.grant_rendition_share().unwrap();
        let b = unit_admit(&r).unwrap();
        assert!(a.ticket.cancel.load(Ordering::Acquire));
        r.finish_quality_request(&a.ticket.cancel);
        assert!(b.ticket.owns(&r.lock()));
        assert!(r.advanced_context().transcode.is_some());
        r.revoke_rendition_share();
        assert!(b.ticket.cancel.load(Ordering::Acquire));
        assert!(r.advanced_context().transcode.is_none());
        r.grant_rendition_share().unwrap();
        let c = unit_admit(&r).unwrap();
        bump_session_generation(&mut r.lock());
        assert!(c.ticket.cancel.load(Ordering::Acquire));
        assert!(!r.advanced_context().sharing.sharing);
        assert!(r.advanced_context().transcode.is_none());
    }
    #[test]
    fn m41d_same_file_new_source_instance_rejects_the_previous_grant() {
        let r = synthetic_room();
        r.grant_rendition_share().unwrap();
        let earlier = r.advanced_context();
        let ticket = unit_admit(&r).unwrap().ticket;
        {
            let mut s = r.lock();
            s.last_rendition_commit = Some(RenditionCommitRecord {
                switch_id: "same-file-new-source-instance".into(),
                media_id: s.media.as_ref().unwrap().media_id.clone(),
                position_ms: 0,
                was_playing: false,
                resume_requested: false,
                pending: Default::default(),
            });
        }
        let current = r.advanced_context();
        assert_eq!(earlier.media_id, current.media_id);
        assert_ne!(earlier.quality_scope, current.quality_scope);
        assert!(!current.sharing.sharing);
        assert!(!ticket.owns(&r.lock()));
        assert!(r
            .grant_rendition_share_scoped(earlier.quality_scope.as_deref())
            .is_err());
        assert!(unit_admit(&r).is_err());
    }

    #[test]
    fn m41d_stale_desktop_tap_and_wrong_job_have_zero_effect() {
        let r = synthetic_room();
        let ungranted = r.advanced_context().quality_scope.unwrap();
        r.grant_rendition_share_scoped(Some(&ungranted)).unwrap();
        let scoped = r.advanced_context().quality_scope.unwrap();
        assert_ne!(scoped, ungranted);
        let ticket = unit_admit(&r).unwrap().ticket;
        assert!(r.revoke_rendition_share_scoped(Some(&ungranted)).is_err());
        assert!(r
            .cancel_quality_request_scoped(Some(&scoped), Some("old-job"))
            .is_err());
        assert!(r
            .admit_quality_request_scoped(QualityTier::Original, Some(&ungranted))
            .is_err());
        assert!(ticket.owns(&r.lock()));
        r.cancel_quality_request_scoped(Some(&scoped), Some(&ticket.id))
            .unwrap();
        assert!(ticket.cancel.load(Ordering::Acquire));
    }
    #[test]
    fn m41d_middle_mutation_matches_sample_but_exact_source_refuses() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = std::env::temp_dir().join(format!("m41d-exact-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("movie.mp4");
        std::fs::write(&path, vec![0u8; 9 * 1024 * 1024]).unwrap();
        let original = OriginalSource {
            manifest: build_manifest(&path).unwrap(),
            path: path.clone(),
            height: 720,
        };
        verify_exact_source(&original, &AtomicBool::new(false)).unwrap();
        let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.seek(SeekFrom::Start(4 * 1024 * 1024 + 16)).unwrap();
        f.write_all(&[1]).unwrap();
        drop(f);
        assert_eq!(
            crate::media::manifest::quick_fingerprint(&path).unwrap(),
            original.manifest.quick_fingerprint
        );
        assert!(verify_exact_source(&original, &AtomicBool::new(false)).is_err());
        assert!(verify_exact_source(&original, &AtomicBool::new(true)).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn m41d_capability_is_not_preference_or_provider_support() {
        let r = synthetic_room();
        assert_eq!(
            r.advanced_context().encoder_available,
            AvConvertEncoder.can_encode()
        );
        r.lock().local_media_path = Some("/fixture/unsupported.mkv".into());
        assert!(!r.advanced_context().encoder_available);
        r.lock().provider.mode = "PROVIDER_SYNC".into();
        assert!(!r.advanced_context().encoder_available);
        assert!(r.grant_rendition_share().is_err());
    }
}
