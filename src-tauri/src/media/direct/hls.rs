//! A constrained media playlist, never an executable playlist for libavformat.
//! Resolve only clear, finite VOD; a narrow master selects one immutable rendition. Every URL stays native.
use super::*;
use std::time::{Duration, Instant};
mod audio_proof;
mod boxes;
mod index;
mod master;
use boxes::Timeline;

const MANIFEST_LIMIT: usize = 64 * 1024;
const LEGACY_PART_LIMIT: usize = 256;
const PART_LIMIT: usize = 2048;
const INDEX_WORKERS: usize = 4;
const INDEX_LIMIT: Duration = Duration::from_secs(180);
const PREFIX: usize = 16 * 1024;
const TIME_LIMIT_MS: u64 = 4 * 60 * 60 * 1000;
const OBJECT_LIMIT: u64 = 32 * 1024 * 1024;
const BAD: DirectError = DirectError::Hls;

pub(super) struct Plan {
    init: Url,
    parts: Vec<PartSpec>,
}
struct PartSpec {
    url: Url,
    micros: u64,
    ms: u64,
}
fn url_at(base: &Url, text: &str, route: Destination) -> Result<Url, DirectError> {
    if text.is_empty()
        || text.len() > 2048
        || text.contains(['#', '\\', '"'])
        || text.bytes().any(|b| b <= 32 || b == 127)
    {
        return Err(BAD);
    }
    let url = base.join(text).map_err(|_| BAD)?;
    let ok = url.scheme() == "https";
    #[cfg(test)]
    let ok = ok || (route.fixture.is_some() && url.scheme() == "http");
    #[cfg(not(test))]
    let _ = route;
    if !ok || !url.username().is_empty() || url.password().is_some() {
        return Err(DirectError::Restricted);
    }
    reject_known_pages(&url)?;
    Ok(url)
}
fn parse_duration(s: &str) -> Result<(u64, u64), DirectError> {
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || whole.len() > 3
        || frac.len() > 6
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(BAD);
    }
    let micros = whole.parse::<u64>().map_err(|_| BAD)? * 1_000_000
        + frac.parse::<u64>().unwrap_or(0) * 10_u64.pow(6 - frac.len() as u32);
    let ms = (micros + 500) / 1000;
    if !(1..=120000).contains(&ms) {
        return Err(BAD);
    }
    Ok((micros, ms))
}
fn parse(bytes: &[u8], base: &Url, route: Destination) -> Result<Plan, DirectError> {
    if bytes.len() > MANIFEST_LIMIT {
        return Err(BAD);
    }
    let mut lines = std::str::from_utf8(bytes).map_err(|_| BAD)?.lines();
    if lines.next() != Some("#EXTM3U") {
        return Err(BAD);
    }
    let (mut init, mut target, mut duration) = (None, None, None);
    let (mut vod, mut independent, mut ended, mut version, mut sequence) =
        (false, false, false, false, false);
    let mut parts = Vec::new();
    let (mut total, mut exact_total, mut count_lines) = (0, 0, 0);
    for (n, l) in lines.enumerate() {
        count_lines = n;
        if n > PART_LIMIT * 2 + 128 || l.len() > 2048 || l.chars().any(char::is_control) {
            return Err(BAD);
        }
        if l.is_empty() {
            continue;
        }
        if ended {
            return Err(BAD);
        }
        match l {
            "#EXT-X-PLAYLIST-TYPE:VOD" if !vod && parts.is_empty() => vod = true,
            "#EXT-X-INDEPENDENT-SEGMENTS" if !independent && parts.is_empty() => independent = true,
            "#EXT-X-ENDLIST" if duration.is_none() && !parts.is_empty() => ended = true,
            _ if l.starts_with("#EXT-X-TARGETDURATION:")
                && target.is_none()
                && parts.is_empty() =>
            {
                let t = l[22..].parse::<u64>().map_err(|_| BAD)?;
                if !(1..=120).contains(&t) {
                    return Err(BAD);
                }
                target = Some(t);
            }
            _ if l.starts_with("#EXT-X-VERSION:") && !version && parts.is_empty() => {
                if !(6..=10).contains(&l[15..].parse::<u32>().map_err(|_| BAD)?) {
                    return Err(BAD);
                }
                version = true;
            }
            _ if l.starts_with("#EXT-X-MEDIA-SEQUENCE:") && !sequence && parts.is_empty() => {
                l[22..].parse::<u64>().map_err(|_| BAD)?;
                sequence = true;
            }
            _ if l.starts_with("#EXT-X-MAP:")
                && init.is_none()
                && parts.is_empty()
                && duration.is_none() =>
            {
                let v = l
                    .strip_prefix("#EXT-X-MAP:URI=\"")
                    .and_then(|u| u.strip_suffix('"'))
                    .ok_or(BAD)?;
                init = Some(url_at(base, v, route)?);
            }
            _ if l.starts_with("#EXTINF:") && duration.is_none() && init.is_some() => {
                let (s, _title) = l[8..].split_once(',').ok_or(BAD)?;
                let (micros, ms) = parse_duration(s)?;
                if (ms + 500) / 1000 > target.ok_or(BAD)? {
                    return Err(BAD);
                }
                duration = Some((micros, ms));
            }
            _ if !l.starts_with('#') => {
                let (micros, ms) = duration.take().ok_or(BAD)?;
                total += ms;
                exact_total += micros;
                if parts.len() >= PART_LIMIT
                    || exact_total > TIME_LIMIT_MS * 1000 + LEGACY_PART_LIMIT as u64 * 500
                {
                    return Err(BAD);
                }
                parts.push(PartSpec {
                    url: url_at(base, l, route)?,
                    micros,
                    ms,
                });
            }
            _ if l.starts_with('#') && !l.starts_with("#EXT") => {}
            _ => return Err(BAD), // including KEY, master, byte ranges, discontinuities, and new tags
        }
    }
    if !ended
        || !vod
        || !independent
        || !version
        || (parts.len() <= LEGACY_PART_LIMIT && (count_lines > 1024 || total > TIME_LIMIT_MS))
        || (parts.len() > LEGACY_PART_LIMIT && exact_total > TIME_LIMIT_MS * 1000)
    {
        return Err(BAD);
    }
    Ok(Plan {
        init: init.ok_or(BAD)?,
        parts,
    })
}

struct Part {
    url: Url,
    tag: String,
    physical_len: u64,
    skip: u64,
    start: u64,
    inspected: Vec<u8>,
}
pub(super) struct Source {
    header: Vec<u8>,
    parts: Vec<Part>,
    pub duration_ms: u64,
    pub version: u16,
    /// Exact validated native video-clock start of the last fragment. Local
    /// decoder recovery only; never changes peer identity or readiness.
    pub tail_start_ticks: u64,
    pub video_scale: u32,
    // Already validated single avc1 init geometry; local decoder only.
    pub video_dimensions: (u32, u32),
    master_audio: Option<audio_proof::MasterAudio>,
}
// All HLS indexing requests, including redirects and concurrent checks,
// share the per-origin active request bound. Entries exist only while owned
// requests are active (two probes × four sessions, plus the current player).
static ACTIVE_ORIGINS: Mutex<Vec<(url::Origin, usize)>> = Mutex::new(Vec::new());
struct OriginPermit(url::Origin);
impl OriginPermit {
    fn acquire(url: &Url, c: &AtomicBool, deadline: Option<Instant>) -> Result<Self, DirectError> {
        let key = url.origin();
        let until = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(7));
        loop {
            if c.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            if Instant::now() >= until {
                return Err(if deadline.is_some() {
                    DirectError::PlaylistIndexTimeout
                } else {
                    DirectError::Connection
                });
            }
            {
                let mut active = ACTIVE_ORIGINS.lock().map_err(|_| DirectError::Connection)?;
                match active.iter_mut().find(|(k, _)| k == &key) {
                    Some((_, n)) if *n < INDEX_WORKERS => {
                        *n += 1;
                        return Ok(Self(key));
                    }
                    None => {
                        active.push((key.clone(), 1));
                        return Ok(Self(key));
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for OriginPermit {
    fn drop(&mut self) {
        let mut active = ACTIVE_ORIGINS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(i) = active.iter().position(|(key, _)| key == &self.0) {
            active[i].1 -= 1;
            if active[i].1 == 0 {
                active.swap_remove(i);
            }
        }
    }
}
fn index_error(error: DirectError) -> DirectError {
    if error == DirectError::VerificationTimeout {
        DirectError::PlaylistIndexTimeout
    } else {
        error
    }
}

fn activate(session: &mut RangeSession, url: Url, c: &AtomicBool) -> Result<(), DirectError> {
    let pin = session
        .destination
        .pin_cancellable(url, c, session.deadline)?;
    session.adopt_pin(pin, false)?;
    session.needs_refresh = false;
    Ok(())
}
fn first(
    session: &mut RangeSession,
    mut url: Url,
    n: usize,
    c: &AtomicBool,
    deadline: Instant,
    origin: Option<&url::Origin>,
) -> Result<(RangeResponse, u64), DirectError> {
    for hop in 0..=REDIRECTS {
        if let Some(origin) = origin {
            master::same_origin(&url, origin)?;
        }
        if Instant::now() >= deadline {
            return Err(DirectError::PlaylistIndexTimeout);
        }
        let _permit = OriginPermit::acquire(&url, c, Some(deadline))?;
        activate(session, url, c).map_err(index_error)?;
        if Instant::now() >= deadline {
            return Err(DirectError::PlaylistIndexTimeout);
        }
        let r = session
            .request(0, n as u64 - 1, None, c)
            .map_err(index_error)?;
        if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            if hop == REDIRECTS {
                return Err(DirectError::Restricted);
            }
            url = url_at(
                &session.target.url,
                r.location.as_deref().ok_or(BAD)?,
                session.destination,
            )?;
            continue;
        }
        normalize_status(&r)?;
        let len = raw_range_total(&r, 0, n as u64 - 1)?;
        return Ok((r, len));
    }
    Err(BAD)
}
impl Source {
    #[cfg(feature = "mpv")]
    pub(super) fn master_audio_rate(&self) -> Option<u32> {
        self.master_audio.as_ref().map(|a| a.config.rate)
    }
    #[cfg(feature = "mpv")]
    pub(super) fn master_runtime_path(&self) -> Result<Option<std::path::PathBuf>, DirectError> {
        self.master_audio
            .as_ref()
            .map(|a| a.runtime.verified_mpv_path())
            .transpose()
    }
    #[cfg(feature = "mpv")]
    pub(super) fn verify_master_runtime_symbol(
        &self,
        symbol: *const std::ffi::c_void,
    ) -> Result<(), DirectError> {
        if let Some(a) = &self.master_audio {
            a.runtime.matches_mpv_symbol(symbol)?;
        }
        Ok(())
    }
    #[cfg(feature = "mpv")]
    pub(super) fn master_cached_sample(
        &self,
        cache: &RangeCache,
    ) -> Result<Option<Vec<u8>>, DirectError> {
        if let Some(a) = &self.master_audio {
            Ok(Some(
                a.cached_sample(self.parts.first().ok_or(BAD)?, cache)?,
            ))
        } else {
            Ok(None)
        }
    }
    #[cfg(feature = "mpv")]
    pub(super) fn prove_master_sample(
        &self,
        raw: &[u8],
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), DirectError> {
        let a = self.master_audio.as_ref().ok_or(BAD)?;
        a.runtime.prove(a.config, raw, cancel, deadline)
    }
    pub(super) fn load(
        s: RangeSession,
        r: RangeResponse,
        c: &AtomicBool,
        report: &mut impl FnMut(ExactProgress),
    ) -> Result<Arc<DirectMedia>, DirectError> {
        index::load(s, r, c, report)
    }
    /// Never turn a single tiny decoder read into synchronous downloads of hundreds of fragments.
    pub(super) fn bounds(&self, offset: u64) -> Result<(u64, u64), DirectError> {
        if offset < self.header.len() as u64 {
            return Ok((0, self.header.len() as u64 - 1));
        }
        let i = self
            .parts
            .partition_point(|p| p.start <= offset)
            .checked_sub(1)
            .ok_or(BAD)?;
        let p = &self.parts[i];
        let start = p.start + (offset - p.start) / BLOCK * BLOCK;
        Ok((
            start,
            (start + BLOCK - 1).min(p.start + p.physical_len - p.skip - 1),
        ))
    }
    pub(super) fn block(
        &self,
        s: &mut RangeSession,
        start: u64,
        end: u64,
        c: &AtomicBool,
    ) -> Result<Vec<u8>, DirectError> {
        if start == 0 && end + 1 == self.header.len() as u64 {
            return Ok(self.header.clone());
        }
        let idx = self
            .parts
            .partition_point(|p| p.start <= start)
            .checked_sub(1)
            .ok_or(BAD)?;
        let p = &self.parts[idx];
        let a = start - p.start + p.skip;
        let b = a + (end - start);
        if b >= p.physical_len {
            return Err(BAD);
        }
        let _permit = OriginPermit::acquire(&p.url, c, s.deadline)?;
        activate(s, p.url.clone(), c)?;
        let r = s.request(a, b, Some(&p.tag), c)?;
        if r.status == 412 || matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            return Err(DirectError::Changed);
        }
        normalize_status(&r)?;
        if raw_range_total(&r, a, b)? != p.physical_len || r.etag.as_ref() != Some(&p.tag) {
            return Err(DirectError::Changed);
        }
        if a == p.skip && !r.bytes.starts_with(&p.inspected) {
            return Err(DirectError::Changed);
        }
        Ok(r.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LIST: &str = include_str!("../../../tests/fixtures/hls-clear/clip.m3u8");
    const INIT: &[u8] = include_bytes!("../../../tests/fixtures/hls-clear/init.mp4");
    const PART: &[u8] = include_bytes!("../../../tests/fixtures/hls-clear/part-0.m4s");
    const SECOND: &[u8] = include_bytes!("../../../tests/fixtures/hls-clear/part-1.m4s");
    #[cfg(target_os = "macos")]
    #[test]
    fn m41e_hls_rejects_accumulated_audio_drift_and_nonzero_start() {
        use crate::media::direct::fixtures::Origin;
        let o = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
        let started = Instant::now();
        let rejected = DirectMedia::probe(&o.url("/long-drift/clip.m3u8"), o.route()).err();
        eprintln!(
            "M41E drift verdict={rejected:?} calls={} elapsed={}ms predicted drift={}ms",
            o.calls(),
            started.elapsed().as_millis(),
            256_000u64 - 256 * 43u64 * 1024 * 1000 / 44100
        );
        assert_eq!(
            rejected,
            Some(DirectError::Hls),
            "out-of-bounds cumulative AAC clock must fail before Ready"
        );
        let before = o.calls();
        assert_eq!(
            DirectMedia::probe(&o.url("/long-nonzero/clip.m3u8"), o.route()).err(),
            Some(DirectError::Hls)
        );
        assert!(o.calls() - before <= 3);
    }
    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn m41e_hls_256_fractional_muxed_fragments_boundary_terminal_and_late_failure() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
        struct TerminalRing;
        impl Drop for TerminalRing {
            fn drop(&mut self) {
                MpvPlayer::w2_dump_ring_for_test();
            }
        }
        MpvPlayer::w2_begin_ring_for_test();
        let _terminal_ring = TerminalRing;
        let origin = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
        let start = Instant::now();
        let media =
            DirectMedia::probe(&origin.url("/long-good/clip.m3u8"), origin.route()).unwrap();
        let admission = start.elapsed().as_millis();
        assert_eq!(origin.calls(), 258);
        assert!(admission < 12_500);
        let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
        p.set_volume(0.0).unwrap();
        p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
            .unwrap();
        let duration = p.duration().unwrap();
        assert!(media.timeline_matches(duration), "timeline {duration}");
        assert_eq!(p.video_height(), Some(240));
        assert_eq!(p.tracks().unwrap().audio.len(), 1);
        let mut seek = Vec::new();
        for pos in [998, 127_787, 250_110, duration - 300] {
            let t = Instant::now();
            p.verify_direct_seek(pos).unwrap();
            let observed = p.snapshot().position_ms;
            assert!(
                observed.abs_diff(pos) <= 150,
                "target {pos}, actual {observed}"
            );
            seek.push((pos, observed, t.elapsed().as_millis()));
        }
        p.verify_direct_seek(251_950).unwrap();
        p.play().unwrap();
        let time = Instant::now();
        let mut frames = 0;
        while time.elapsed() < Duration::from_millis(700) {
            frames += usize::from(p.render_next_frame().is_some());
            assert_ne!(p.snapshot().state, PlayerState::Error);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(frames > 4);
        assert_eq!(
            p.property_text("audio-params/samplerate").as_deref(),
            Some("44100")
        );
        let pos = p.snapshot().position_ms;
        assert!(
            (252_350..=253_150).contains(&pos),
            "actual decoder clock {pos}"
        );
        assert_eq!(
            media.read(media.length(), &mut [0; 1], &AtomicBool::new(false)),
            Ok(0)
        );
        p.close();
        eprintln!("M41E HLS 256 fractional admission {admission}ms real duration {duration}ms seek {seek:?}, video 240p AAC 44100Hz frames={frames} clock={pos}, calls={} drift structural max={}ms",
            origin.calls(), ((256*600u64*1000/601) as i64-(256*43u64*1024*1000/44100) as i64).abs());
        drop(p);
        drop(media);
        // A late object becomes unavailable only after its validated prefix.
        // The actual decoder byte reader must refuse, without returning a
        // partially good block or preserving a stale readiness lease.
        let late = DirectMedia::probe(&origin.url("/long-late/clip.m3u8"), origin.route()).unwrap();
        let mut sentinel = [0x55; 32];
        assert_eq!(
            late.read(late.length() - 32, &mut sentinel, &AtomicBool::new(false)),
            Err(DirectError::Changed)
        );
        assert_eq!(sentinel, [0x55; 32]);
        assert_eq!(
            late.read(0, &mut sentinel, &AtomicBool::new(false)),
            Err(DirectError::Changed)
        );
    }
    // This test-only causal comparison records actual outcomes; the original
    // legacy gate above still requires successful seek and remains unchanged.
    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn w2_legacy_fractional_seek_causal_same_owner_triple() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
        let mut identity = None;
        for (label, fresh, preroll) in [
            ("ordinary", false, false),
            ("explicit-owned-reopen", true, false),
            ("native-demux-preroll", false, true),
        ] {
            let origin = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
            let media =
                DirectMedia::probe(&origin.url("/long-good/clip.m3u8"), origin.route()).unwrap();
            assert_eq!(origin.calls(), 258);
            let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
            p.w2_set_synthetic_frame_trace_label(label);
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
                .unwrap();
            let duration = p.duration().unwrap();
            let actual_identity = media.identity(duration);
            assert_eq!(actual_identity.version, 5);
            if let Some(previous) = identity.as_ref() {
                assert_eq!(previous, &actual_identity);
            } else {
                identity = Some(actual_identity.clone());
            }
            let callbacks = p.w2_callback_counts_for_test().unwrap();
            let generation = p.native_decoder_generation_for_test();
            let before_entry = p.w2_playlist_entry_for_test().unwrap();
            assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
            // The previous diagnostic actually failed at 127787; retain
            // the proven prior 998ms as the shared starting observation.
            p.verify_direct_seek(998).unwrap();
            assert!(p.native_frame_proven());
            assert!(p.snapshot().position_ms.abs_diff(998) <= 150);
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            let previous = p.snapshot().position_ms;
            let paths_before = p.hls_seek_paths_for_test();
            eprintln!("W2 legacy causal {label} identity={actual_identity:?} previous={previous} actualBefore={:?} cacheBefore={:?} pathsBefore={paths_before:?} callbackBefore={:?} entryBefore={before_entry}",p.property_text("time-pos"),p.hls_cache_ranges_for_test(),callbacks.snapshot());

            let target = 127_787;
            let began = Instant::now();
            let outcome = if fresh {
                p.w2_legacy_fractional_explicit_reopen_for_test(&media, target)
                    .unwrap();
                assert_eq!(p.snapshot().state, PlayerState::Seeking);
                assert_eq!(p.snapshot().position_ms, previous);
                assert!(!p.native_frame_proven());
                let deadline = began + Duration::from_secs(5);
                let mut success = false;
                while Instant::now() < deadline {
                    if p.render_next_frame().is_some() && p.native_frame_proven() {
                        let snap = p.snapshot();
                        if snap.state != PlayerState::Seeking
                            && snap.position_ms.abs_diff(target) <= 150
                            && p.property_text("pause").as_deref() == Some("yes")
                            && p.property_text("seeking").as_deref() == Some("no")
                        {
                            success = true;
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                if success {
                    Ok(())
                } else {
                    Err(DirectError::NotSeekable)
                }
            } else if preroll {
                p.w2_legacy_fractional_offset_seek_for_test(&media, target)
                    .unwrap()
            } else {
                p.verify_direct_seek(target)
            };
            let phase = p.w2_legacy_fractional_terminal_probe_for_test();
            eprintln!("W2 legacy causal {label} target={target} result={outcome:?} elapsedMs={} actualProof={} snapshot={:?}/{} terminal={phase:?} callbacks={:?} requests={}",began.elapsed().as_millis(),p.native_frame_proven(),p.snapshot().state,p.snapshot().position_ms,callbacks.snapshot(),origin.calls());
            if outcome.is_ok() {
                assert!(p.native_frame_proven());
                assert!(p.snapshot().position_ms.abs_diff(target) <= 150);
                assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
                assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
                if fresh {
                    assert!(p.w2_playlist_entry_for_test().unwrap() > before_entry);
                } else {
                    assert_eq!(p.w2_playlist_entry_for_test(), Some(before_entry));
                }
            } else {
                assert_eq!(outcome, Err(DirectError::NotSeekable));
                assert!(!p.native_frame_proven());
                assert_eq!(p.snapshot().position_ms, previous);
            }
            assert_eq!(p.native_decoder_generation_for_test(), generation);
            assert_eq!(callbacks.snapshot().3, 1);
            let expected_opens = if fresh { 2 } else { 1 };
            p.close();
            assert_eq!(callbacks.snapshot(), (expected_opens, expected_opens, 0, 1));
            eprintln!("W2 legacy causal {label} teardown={:?}; diagnostic observations only, not ordinary seek acceptance",callbacks.snapshot());
        }
    }

    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn w2_legacy_fractional_actual_query_order_cause() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer};
        let origin = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
        let media =
            DirectMedia::probe(&origin.url("/long-good/clip.m3u8"), origin.route()).unwrap();
        assert_eq!(origin.calls(), 258);
        let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
        p.w2_set_synthetic_frame_trace_label("legacy-existing-query-order");
        p.set_volume(0.0).unwrap();
        p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
            .unwrap();
        let duration = p.duration().unwrap();
        let identity = media.identity(duration);
        assert_eq!(identity.version, 5);
        assert_eq!(
            identity.fingerprint,
            "2bff8a4bc2ec557461e490c648443fcd8c166931e5723a7d2e7e8430471f1e0e"
        );
        let callbacks = p.w2_callback_counts_for_test().unwrap();
        let generation = p.native_decoder_generation_for_test();
        p.verify_direct_seek(998).unwrap();
        assert!(p.native_frame_proven());
        assert!(p.snapshot().position_ms.abs_diff(998) <= 150);
        let prior = p.snapshot().position_ms;
        eprintln!("W2 legacy query order exact source {identity:?} previous={prior} pathsBefore={:?} priorRanges={:?}",p.hls_seek_paths_for_test(),p.hls_cache_ranges_for_test());
        let started = Instant::now();
        let result = p.verify_direct_seek(127_787);
        let terminal = p.w2_legacy_fractional_terminal_probe_for_test();
        eprintln!("W2 legacy query order requested=127787 result={result:?} elapsedMs={} proof={} snapshot={:?}/{} terminal={terminal:?}",started.elapsed().as_millis(),p.native_frame_proven(),p.snapshot().state,p.snapshot().position_ms);
        if result.is_ok() {
            assert!(p.native_frame_proven());
            assert!(p.snapshot().position_ms.abs_diff(127_787) <= 150);
        } else {
            assert_eq!(result, Err(DirectError::NotSeekable));
            assert!(!p.native_frame_proven());
            assert_eq!(p.snapshot().position_ms, prior);
        }
        assert_eq!(p.native_decoder_generation_for_test(), generation);
        p.close();
        assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
        eprintln!("W2 legacy query order causal observation only; no ordinary seek acceptance");
    }

    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn w2_legacy_fractional_per_owner_decoder_framedrop_pair() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer};
        struct ArmRing(&'static str);
        impl Drop for ArmRing {
            fn drop(&mut self) {
                eprintln!("W2 framedrop causal terminal arm={}", self.0);
                MpvPlayer::w2_dump_ring_for_test();
            }
        }
        MpvPlayer::w2_begin_ring_for_test();
        let mut identity = None;
        for (label, disable) in [("normal", false), ("native-hr-seek-framedrop-no", true)] {
            let _terminal = ArmRing(label);
            let origin = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
            let media =
                DirectMedia::probe(&origin.url("/long-good/clip.m3u8"), origin.route()).unwrap();
            assert_eq!(origin.calls(), 258);
            let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
                .unwrap();
            let actual_identity = media.identity(p.duration().unwrap());
            assert_eq!(actual_identity.version, 5);
            assert_eq!(
                actual_identity.fingerprint,
                "2bff8a4bc2ec557461e490c648443fcd8c166931e5723a7d2e7e8430471f1e0e"
            );
            if let Some(old) = identity.as_ref() {
                assert_eq!(old, &actual_identity)
            } else {
                identity = Some(actual_identity.clone())
            }
            let callbacks = p.w2_callback_counts_for_test().unwrap();
            let generation = p.native_decoder_generation_for_test();
            assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
            p.verify_direct_seek(998).unwrap();
            assert!(p.native_frame_proven());
            assert!(p.snapshot().position_ms.abs_diff(998) <= 150);
            let previous = p.snapshot().position_ms;
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            let before_decoder_drops = p.property_text("decoder-frame-drop-count");
            let before_vo_drops = p.property_text("frame-drop-count");
            let before_option = p.property_text("options/hr-seek-framedrop");
            assert_eq!(before_option.as_deref(), Some("yes"));
            let started = Instant::now();
            let result = if disable {
                p.w2_legacy_fractional_no_framedrop_seek_for_test(&media, 127_787)
                    .unwrap()
            } else {
                p.w2_verify_without_cache_correction_for_test(127_787)
            };
            let terminal = p.w2_legacy_fractional_terminal_probe_for_test();
            // No terminal synchronous option/clock query while any output
            // is still queued, even in an unsuccessful diagnostic arm.
            assert!(p.w2_terminal_no_queued_output_for_test());
            let elapsed = started.elapsed().as_millis();
            let proof = p.native_frame_proven();
            let snapshot = p.snapshot();
            if result.is_ok() {
                assert!(proof && snapshot.position_ms.abs_diff(127_787) <= 150);
                assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
                assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
            } else {
                assert_eq!(result, Err(DirectError::NotSeekable));
                assert!(!proof);
                assert_eq!(snapshot.position_ms, previous);
            }
            assert_eq!(p.property_text("options/hr-seek-framedrop"), before_option);
            assert_eq!(p.native_decoder_generation_for_test(), generation);
            p.close();
            assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
            eprintln!("W2 framedrop causal arm={label} identity={actual_identity:?} previous={previous} target=127787 outcome={result:?} elapsedMs={elapsed} proof={proof} observed={:?}/{} beforeDecoderDrops={before_decoder_drops:?} beforeVoDrops={before_vo_drops:?} terminal={terminal:?} restored={before_option:?} callbacks={:?}; diagnostic only",snapshot.state,snapshot.position_ms,callbacks.snapshot());
        }
    }

    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn w2_legacy_fractional_actual_same_cache_correction_pair() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer};
        struct ArmRing(&'static str);
        impl Drop for ArmRing {
            fn drop(&mut self) {
                eprintln!("W2 same-cache causal terminal arm={}", self.0);
                MpvPlayer::w2_dump_ring_for_test();
            }
        }
        MpvPlayer::w2_begin_ring_for_test();
        let mut identity = None;
        for (label, correct) in [("normal", false), ("one-same-cache-exact", true)] {
            let _terminal = ArmRing(label);
            let origin = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
            let media =
                DirectMedia::probe(&origin.url("/long-good/clip.m3u8"), origin.route()).unwrap();
            assert_eq!(origin.calls(), 258);
            let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
                .unwrap();
            let actual_identity = media.identity(p.duration().unwrap());
            assert_eq!(actual_identity.version, 5);
            assert_eq!(
                actual_identity.fingerprint,
                "2bff8a4bc2ec557461e490c648443fcd8c166931e5723a7d2e7e8430471f1e0e"
            );
            if let Some(old) = identity.as_ref() {
                assert_eq!(old, &actual_identity);
            } else {
                identity = Some(actual_identity.clone());
            }
            let callbacks = p.w2_callback_counts_for_test().unwrap();
            let generation = p.native_decoder_generation_for_test();
            assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
            p.verify_direct_seek(998).unwrap();
            assert!(p.native_frame_proven());
            assert!(p.snapshot().position_ms.abs_diff(998) <= 150);
            let previous = p.snapshot().position_ms;
            assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
            let before_decoder_drops = p.property_text("decoder-frame-drop-count");
            let before_vo_drops = p.property_text("frame-drop-count");
            let before_option = p.property_text("options/hr-seek-framedrop");
            assert_eq!(before_option.as_deref(), Some("yes"));
            let started = Instant::now();
            let (result, receipt) = if correct {
                let (outcome, receipt) = p
                    .w2_same_cache_correction_for_test(&media, 127_787)
                    .unwrap();
                (outcome, Some(receipt))
            } else {
                (p.w2_verify_without_cache_correction_for_test(127_787), None)
            };
            let elapsed = started.elapsed().as_millis();
            let terminal = p.w2_legacy_fractional_terminal_probe_for_test();
            assert!(p.w2_terminal_no_queued_output_for_test());
            let proof = p.native_frame_proven();
            let snapshot = p.snapshot();
            if let Some(r) = receipt.as_ref() {
                if r.command_result.is_some() {
                    assert!(r.considered);
                    assert!(r.observed.unwrap().abs_diff(127_787) > 150);
                    assert_eq!(
                        r.after_epoch.unwrap(),
                        r.before_epoch.unwrap().wrapping_add(1)
                    );
                    assert!(r.ranges.as_ref().is_some_and(|ranges| !ranges.is_empty()));
                }
                if r.command_result.is_some_and(|code| code >= 0) && result.is_ok() {
                    assert!(elapsed <= 5000, "correction exceeded original deadline");
                }
            }
            if result.is_ok() {
                assert!(proof && snapshot.position_ms.abs_diff(127_787) <= 150);
                assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
                assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
            } else {
                assert_eq!(result, Err(DirectError::NotSeekable));
                assert!(!proof);
                assert_eq!(snapshot.position_ms, previous);
            }
            assert_eq!(p.property_text("options/hr-seek-framedrop"), before_option);
            assert_eq!(p.native_decoder_generation_for_test(), generation);
            // The existing exact owner remains the sole active decoder.
            assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
            p.close();
            assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
            eprintln!("W2 same-cache causal arm={label} identity={actual_identity:?} previous={previous} target=127787 outcome={result:?} elapsedMs={elapsed} proof={proof} observed={:?}/{} beforeDecoderDrops={before_decoder_drops:?} beforeVoDrops={before_vo_drops:?} correction={receipt:?} terminal={terminal:?} callback={:?}; diagnostic only", snapshot.state, snapshot.position_ms, callbacks.snapshot());
        }
    }

    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn w2_legacy_same_cache_actual_varied_boundaries_directions_noop_stop() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
        struct ArmRing(&'static str);
        impl Drop for ArmRing {
            fn drop(&mut self) {
                eprintln!("W2 varied terminal arm={}", self.0);
                MpvPlayer::w2_dump_ring_for_test();
            }
        }

        // Three genuinely independent owned legacy streams; two actual
        // boundary-adjacent times, an interior forward seek, a backward
        // seek to the former failure. No provider URLs or new media paths.
        let trials: [(&str, &[u64]); 3] = [
            ("boundary-before", &[127_786]),
            ("boundary-after", &[127_788]),
            ("forward-interior-backward-boundary", &[250_110, 127_787]),
        ];
        MpvPlayer::w2_begin_ring_for_test();
        let mut failures = Vec::new();
        let mut executed = 0usize;
        let mut noops = 0usize;
        let mut fresh_ops = 0u64;
        let mut ordinary_same_cache = 0usize;
        for (label, targets) in trials {
            let _terminal = ArmRing(label);
            let origin = Origin::with_reuse(Vec::new(), r#""owned-long""#, false, true);
            let media =
                DirectMedia::probe(&origin.url("/long-good/clip.m3u8"), origin.route()).unwrap();
            assert_eq!(origin.calls(), 258);
            let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
            p.set_volume(0.0).unwrap();
            p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
                .unwrap();
            let identity = media.identity(p.duration().unwrap());
            assert_eq!(identity.version, 5);
            assert_eq!(
                identity.fingerprint,
                "2bff8a4bc2ec557461e490c648443fcd8c166931e5723a7d2e7e8430471f1e0e"
            );
            let generation = p.native_decoder_generation_for_test();
            let callbacks = p.w2_callback_counts_for_test().unwrap();
            assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
            p.verify_direct_seek(998).unwrap();
            assert!(p.native_frame_proven() && p.snapshot().position_ms.abs_diff(998) <= 150);

            for &target in targets {
                let prior = p.snapshot().position_ms;
                let before = p.w2_varied_operation_counts_for_test();
                let started = Instant::now();
                let (result, r) = p.w2_same_cache_correction_for_test(&media, target).unwrap();
                let elapsed = started.elapsed().as_millis();
                let after = p.w2_varied_operation_counts_for_test();
                let terminal = p.w2_legacy_fractional_terminal_probe_for_test();
                assert!(p.w2_terminal_no_queued_output_for_test());
                let snapshot = p.snapshot();
                let proof = p.native_frame_proven();
                let issued = r.command_result.is_some_and(|c| c >= 0);
                let cached_delta = after.1 - before.1;
                let fresh_delta = after.2 - before.2;
                fresh_ops += fresh_delta;
                // Exact current ordinary command plus at most one cache
                // correction. At most one original fresh/drop-buffers path;
                // correction must not increase it, and must not Play.
                assert_eq!(cached_delta + fresh_delta, 1 + u64::from(issued));
                assert!(fresh_delta <= 1);
                assert_eq!(after.3, before.3);
                if let Some(code) = r.command_result {
                    assert!(r.considered && r.observed.unwrap().abs_diff(target) > 150);
                    assert_eq!(
                        r.after_epoch.unwrap(),
                        r.before_epoch.unwrap().wrapping_add(1)
                    );
                    let actual = r.observed.unwrap() as f64 / 1000.0;
                    let requested = target as f64 / 1000.0;
                    let ranges = r.ranges.as_ref().unwrap();
                    // Independent range witness, not the helper's verdict.
                    assert_eq!(
                        ranges
                            .iter()
                            .filter(|(a, b)| {
                                *a <= requested
                                    && requested <= *b
                                    && *a <= actual
                                    && actual + 0.001 <= *b
                            })
                            .count(),
                        1
                    );
                    assert_eq!(after.0, before.0.wrapping_add(2));
                    assert_eq!(code >= 0, r.reason == "native cache seek submitted once");
                    if issued {
                        assert!(cached_delta >= 1);
                    }
                } else {
                    assert_eq!(after.0, before.0.wrapping_add(1));
                }
                executed += 1;
                eprintln!("W2 varied seek arm={label} from={prior} target={target} result={result:?} elapsedMs={elapsed} proof={proof} observed={:?}/{} correction={r:?} counters={before:?}->{after:?} terminal={terminal:?}", snapshot.state, snapshot.position_ms);
                assert_eq!(p.native_decoder_generation_for_test(), generation);
                assert_eq!(callbacks.snapshot(), (1, 0, 1, 1));
                if result.is_ok() {
                    assert!(proof && snapshot.position_ms.abs_diff(target) <= 150);
                    assert_eq!(snapshot.state, PlayerState::Paused);
                    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
                    assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
                    if issued {
                        assert!(elapsed <= 5000);
                    }
                    // Actual exactly-current request on the same native
                    // owner after every accepted target. It is a NO-OP.
                    let confirmed = snapshot.position_ms;
                    let (noop, no_r) = p
                        .w2_same_cache_correction_for_test(&media, confirmed)
                        .unwrap();
                    assert!(noop.is_ok() && p.native_frame_proven());
                    assert!(!no_r.considered && no_r.command_result.is_none());
                    assert_eq!(p.w2_varied_operation_counts_for_test(), after);
                    assert_eq!(p.snapshot().position_ms, confirmed);
                    noops += 1;
                    eprintln!(
                        "W2 varied exact-noop arm={label} at={confirmed} countersUnchanged=true"
                    );
                } else {
                    assert_eq!(result, Err(DirectError::NotSeekable));
                    assert!(!proof);
                    assert_eq!(snapshot.position_ms, prior);
                    failures.push((label, target));
                    // Do not use an unproven position for the next seek.
                    break;
                }
            }

            if label == "boundary-before" && p.native_frame_proven() {
                let actual = p.snapshot().position_ms;
                let target = actual + 60;
                let ranges = p.hls_cache_ranges_for_test().unwrap();
                let containing: Vec<_> = ranges
                    .iter()
                    .filter(|(a, b)| *a <= actual as f64 / 1000.0 && (target as f64 / 1000.0) <= *b)
                    .collect();
                assert_eq!(containing.len(), 1);
                let before = p.w2_varied_operation_counts_for_test();
                let (result, receipt) =
                    p.w2_same_cache_correction_for_test(&media, target).unwrap();
                let after = p.w2_varied_operation_counts_for_test();
                assert!(result.is_ok() && p.native_frame_proven());
                assert!(!receipt.considered && receipt.command_result.is_none());
                assert_eq!(after, (before.0 + 1, before.1 + 1, before.2, before.3));
                assert!(p.snapshot().position_ms.abs_diff(target) <= 150);
                assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
                assert_eq!(p.property_text("seeking").as_deref(), Some("no"));
                ordinary_same_cache += 1;
                eprintln!("W2 varied ordinary-cache target={target} observed={} correction=false counters={before:?}->{after:?}", p.snapshot().position_ms);
            }
            p.close();
            let stopped = p.w2_varied_operation_counts_for_test();
            assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
            assert!(!p.native_frame_proven());
            assert!(p.verify_direct_seek(127_787).is_err());
            assert_eq!(p.w2_varied_operation_counts_for_test(), stopped);
            assert_eq!(callbacks.snapshot(), (1, 1, 0, 1));
            eprintln!("W2 varied stopped arm={label} correctionOrSeekOrPlayAfterStop=false");
        }
        eprintln!("W2 varied summary executed={executed} noops={noops} actualFreshPaths={fresh_ops} failures={failures:?}");
        assert_eq!(executed, 4, "a supported setup or target was not proven");
        assert!(failures.is_empty());
        assert_eq!(noops, 4);
        assert!(fresh_ops > 0);
        assert_eq!(ordinary_same_cache, 1);
    }

    #[test]
    fn hls_profile_never_promotes_unknown_or_unbounded_manifests() {
        let base = Url::parse("https://video.example/media/vod.m3u8").unwrap();
        let ok = |s: &str| parse(s.as_bytes(), &base, Destination::default()).is_ok();
        assert!(ok(LIST));
        for tag in [
            "#EXT-X-KEY:METHOD=AES-128,URI=key",
            "#EXT-X-SESSION-KEY:METHOD=NONE",
            "#EXT-X-STREAM-INF:BANDWIDTH=1000",
            "#EXT-X-BYTERANGE:8@0",
            "#EXT-X-DISCONTINUITY",
            "#EXT-X-GAP",
            "#EXT-X-PART:DURATION=1",
            "#EXT-X-SKIP:SKIPPED-SEGMENTS=2",
            "#EXT-X-MAP:URI=\"other.mp4\"",
        ] {
            assert!(
                !ok(&LIST.replace("#EXTINF:1.000,", &format!("{tag}\n#EXTINF:1.000,"))),
                "{tag}"
            )
        }
        for gone in [
            "#EXT-X-ENDLIST",
            "#EXT-X-INDEPENDENT-SEGMENTS",
            "#EXT-X-PLAYLIST-TYPE:VOD",
            "#EXT-X-VERSION:7",
        ] {
            assert!(!ok(&LIST.replace(gone, "")))
        }
        for u in [
            "http://video.example/part.m4s",
            "https://user:p@video.example/part.m4s",
            "file:///movie",
            "a#hash",
            "data:text/plain,part",
            "bad path",
        ] {
            assert!(!ok(&LIST.replace("part-1.m4s", u)), "{u}")
        }
        assert!(!ok(&LIST.replace("#EXTINF:1.000,", "#EXTINF:9.000,")));
        assert!(!ok(&LIST.replace(
            "#EXT-X-ENDLIST",
            &"#EXTINF:1.000,\npart.m4s\n".repeat(257)
        )));
        assert!(!ok(&"#EXTM3U\n".repeat(10_000)));
    }
    #[test]
    fn hls_requires_real_independent_contiguous_fragment_timeline() {
        let run =
            |p: &[u8], len: u64, ms: u64| Timeline::from_init(INIT).unwrap().segment(p, len, ms);
        assert!(run(PART, PART.len() as u64, 1000).is_ok());
        assert!(run(&PART[..32], PART.len() as u64, 1000).is_err());
        assert!(run(PART, PART.len() as u64 - 1, 1000).is_err());
        assert!(run(PART, PART.len() as u64, 500).is_err());
        assert!(run(SECOND, SECOND.len() as u64, 1000).is_err());
        let mut sequence = Timeline::from_init(INIT).unwrap();
        sequence.segment(PART, PART.len() as u64, 1000).unwrap();
        sequence.segment(SECOND, SECOND.len() as u64, 1000).unwrap();
        assert!(sequence.segment(PART, PART.len() as u64, 1000).is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn hls_lease_revalidates_objects_and_preserves_boundaries_and_sticky_failure() {
        use crate::media::direct::fixtures::Origin;
        let manifest = LIST
            .replace("init.mp4", "another-init")
            .replace("part-0.m4s", "changed-part");
        let origin = Origin::start(manifest.into_bytes(), r#""ours""#, false);
        let media = DirectMedia::probe(&origin.url("/again.m3u8"), origin.route()).unwrap();
        let cancel = AtomicBool::new(false);
        let mut buf = vec![0; 64 * 1024];
        let header = media.read(0, &mut buf, &cancel).unwrap();
        assert!(buf[..header].windows(4).any(|b| b == b"sidx"));
        let calls = origin.calls();
        assert_eq!(
            media.read(header as u64, &mut buf, &cancel),
            Err(DirectError::Changed)
        );
        assert_eq!(origin.calls(), calls + 1);
        assert_eq!(media.read(0, &mut buf, &cancel), Err(DirectError::Changed));
        assert_eq!(origin.calls(), calls + 1);
        let bad = Origin::start(
            LIST.replace("init.mp4", "http://127.0.0.1:1/unrelated")
                .into_bytes(),
            r#""ours""#,
            false,
        );
        assert_eq!(
            DirectMedia::probe(&bad.url("/again.m3u8"), bad.route()).err(),
            Some(DirectError::Restricted)
        );
        assert_eq!(bad.calls(), 1);
        let mislabeled = Origin::start(LIST.as_bytes().to_vec(), r#""ours""#, false);
        assert_eq!(
            DirectMedia::probe(&mislabeled.url("/wrong-claimed-page"), mislabeled.route()).err(),
            Some(DirectError::Website)
        );
        let mut changed = PART.to_vec();
        changed[100] ^= 1;
        let same_tag = Origin::with_reuse(changed, r#""unchanged-tag""#, false, true);
        let sealed = DirectMedia::probe(&same_tag.url("/same-tag.m3u8"), same_tag.route()).unwrap();
        let head = sealed.read(0, &mut buf, &cancel).unwrap();
        assert_eq!(
            sealed.read(head as u64, &mut buf, &cancel),
            Err(DirectError::Changed)
        );
        let good = Origin::start(Vec::new(), r#""ours""#, false);
        assert_eq!(
            DirectMedia::probe(
                &format!("{}#sha256={}", good.url("/clip.m3u8"), "0".repeat(64)),
                good.route()
            )
            .err(),
            Some(DirectError::PlaylistDigest)
        );
        let full = DirectMedia::probe(&good.url("/clip.m3u8"), good.route()).unwrap();
        let n = full.length();
        let before = good.calls();
        let mut pos = 0;
        let mut chunks = Vec::new();
        while pos < n {
            let k = full.read(pos, &mut buf, &cancel).unwrap();
            assert!(k > 0);
            pos += k as u64;
            chunks.push(k);
        }
        assert_eq!(chunks.len(), 7);
        assert_eq!(chunks[1], PART.len());
        assert_eq!(
            good.calls() - before,
            6,
            "one request per fragment, zero network for init/index"
        );
        assert_eq!(full.read(n - 1, &mut buf, &cancel), Ok(1));
        assert_eq!(full.read(n, &mut buf, &cancel), Ok(0));
    }
    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn hls_muxed_fixture_preserves_video_and_existing_aac_through_seek() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer};
        let o = Origin::with_reuse(Vec::new(), r#""muxed""#, false, true);
        let m = DirectMedia::probe(&o.url("/av/clip.m3u8"), o.route())
            .expect("muxed init, trun spans, AAC clock and H264 clock validated");
        let mut player = MpvPlayer::prepare_direct(m.clone()).expect("real muxed player");
        player.set_volume(0.0).unwrap();
        // The test process has no system audio device. Use libmpv's real AAC
        // decoder and null output device; do not confuse a metadata track
        // with a producing decoder, or change production audio configuration.
        player
            .set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
            .unwrap();
        assert!(m.timeline_matches(player.duration().unwrap()));
        assert_eq!(player.video_height(), Some(240));
        assert_eq!(player.tracks().unwrap().audio.len(), 1);
        player.verify_direct_seek(1750).unwrap();
        player.play().unwrap();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(600) {
            player.render_next_frame();
            std::thread::sleep(Duration::from_millis(18));
        }
        let pos = player.snapshot().position_ms;
        assert!(pos > 2100 && pos < 2600, "decoded clock {pos}");
        let sample_rate = player.property_text("audio-params/samplerate");
        assert_eq!(sample_rate.as_deref(), Some("44100"));
        eprintln!("HLS real muxed AVC/AAC 44.1kHz; 1750ms seek -> decoded clock {pos}ms, output volume zero");
    }
    #[cfg(all(feature = "mpv", target_os = "macos"))]
    #[test]
    fn hls_verified_native_decode_cross_fragment_and_random_seek() {
        use crate::media::direct::fixtures::Origin;
        use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
        let origin = Origin::with_reuse(Vec::new(), r#""authorized-local""#, false, true);
        let time = Instant::now();
        let media = DirectMedia::probe(&origin.url("/clip.m3u8"), origin.route())
            .expect("strict clear HLS");
        let preflight = time.elapsed().as_millis();
        assert_eq!(origin.calls(), 8);
        assert_eq!(media.identity(6000).version, DIRECT_HLS_VERSION);
        // Calculated independently from the original accepted v5 hash domain
        // and exact checked-in six-fragment bytes, not the new implementation.
        assert_eq!(
            media.identity(6000).fingerprint,
            "6a4600b2708ce75d735b4a6799c0a982059a7fdcf5c256011e2556875384a235"
        );
        assert!(!media.identity(6000).is_exact());
        let mut player =
            MpvPlayer::prepare_direct(media.clone()).expect("real offscreen H264 decoded frame");
        let startup = time.elapsed().as_millis();
        assert_eq!(player.video_height(), Some(240));
        assert_eq!(
            player.property_text("path").as_deref(),
            Some("moviepartydirect://movie")
        );
        assert!(media.timeline_matches(player.duration().unwrap()));
        let mut seek_ms = Vec::new();
        for pos in [4800, 1800, 3800, 100] {
            let t = Instant::now();
            player.verify_direct_seek(pos).unwrap();
            assert!(player.snapshot().position_ms.abs_diff(pos) <= 150);
            seek_ms.push(t.elapsed().as_millis());
        }
        player.set_volume(0.0).unwrap();
        player.play().unwrap();
        let run = Instant::now();
        let mut frames = 0;
        let mut samples = Vec::new();
        while run.elapsed() < Duration::from_millis(2800) {
            frames += usize::from(player.render_next_frame().is_some());
            let snap = player.snapshot();
            assert_ne!(snap.state, PlayerState::Error);
            samples.push(snap.position_ms);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(frames > 12, "frames={frames}");
        assert!(
            samples.iter().any(|&x| (900..1150).contains(&x))
                && samples.iter().any(|&x| (1900..2150).contains(&x))
        );
        assert_eq!(
            media.read(media.length(), &mut [0; 1], &AtomicBool::new(false)),
            Ok(0)
        );
        assert_eq!(
            media.read(0, &mut [0; 1], &AtomicBool::new(true)),
            Err(DirectError::Superseded)
        );
        eprintln!("HLS native synthetic 320x240 6x1s: preflight={preflight}ms exactly 8 requests; first-frame={startup}ms; four confirmed random seek ms={seek_ms:?}; rendered frames={frames}, final pos={:?}, HTTP requests={}, TCP sockets={}, bytes virtual={}",samples.last(),origin.calls(),origin.connections(),media.length());
    }
}

#[cfg(all(test, feature = "mpv", target_os = "macos"))]
pub(crate) mod w2_fixture;
