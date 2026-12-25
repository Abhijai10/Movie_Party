//! A constrained media playlist, never an executable playlist for libavformat.
//! Resolve only clear, finite, single-rendition VOD. Every URL stays native.
use super::*;
use std::time::{Duration, Instant};
mod boxes;
use boxes::Timeline;

const MANIFEST_LIMIT: usize = 64 * 1024;
const PART_LIMIT: usize = 256;
const PREFIX: usize = 16 * 1024;
const TIME_LIMIT_MS: u64 = 4 * 60 * 60 * 1000;
const OBJECT_LIMIT: u64 = 32 * 1024 * 1024;
const BAD: DirectError = DirectError::Hls;

pub(super) struct Plan {
    init: Url,
    parts: Vec<(Url, u64)>,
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
fn millis(s: &str) -> Result<u64, DirectError> {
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
    let ms = whole.parse::<u64>().map_err(|_| BAD)? * 1000
        + (frac.parse::<u64>().unwrap_or(0) * 10_u64.pow(6 - frac.len() as u32) + 500) / 1000;
    if !(1..=120000).contains(&ms) {
        return Err(BAD);
    }
    Ok(ms)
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
    let mut total = 0;
    for (n, l) in lines.enumerate() {
        if n > 1024 || l.len() > 2048 || l.chars().any(char::is_control) {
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
                let ms = millis(s)?;
                if (ms + 500) / 1000 > target.ok_or(BAD)? {
                    return Err(BAD);
                }
                duration = Some(ms);
            }
            _ if !l.starts_with('#') => {
                let ms = duration.take().ok_or(BAD)?;
                total += ms;
                if parts.len() >= PART_LIMIT || total > TIME_LIMIT_MS {
                    return Err(BAD);
                }
                parts.push((url_at(base, l, route)?, ms));
            }
            _ if l.starts_with('#') && !l.starts_with("#EXT") => {}
            _ => return Err(BAD), // including KEY, master, byte ranges, discontinuities, and new tags
        }
    }
    if !ended || !vod || !independent || !version {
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
) -> Result<(RangeResponse, u64), DirectError> {
    for hop in 0..=REDIRECTS {
        if Instant::now() >= deadline {
            return Err(DirectError::VerificationTimeout);
        }
        activate(session, url, c)?;
        if Instant::now() >= deadline {
            return Err(DirectError::VerificationTimeout);
        }
        let r = session.request(0, n as u64 - 1, None, c)?;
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
        let len = raw_range_total(&r, 0, n as u64 - 1)?;
        return Ok((r, len));
    }
    Err(BAD)
}
impl Source {
    pub(super) fn load(
        mut s: RangeSession,
        r: RangeResponse,
        c: &AtomicBool,
    ) -> Result<Arc<DirectMedia>, DirectError> {
        let base = url_at(&s.target.url, s.target.url.as_str(), s.destination)?;
        let manifest_len = raw_range_total(&r, 0, SAMPLE - 1)?;
        if manifest_len != r.bytes.len() as u64 {
            return Err(BAD);
        }
        let plan = parse(&r.bytes, &base, s.destination)?;
        let deadline = Instant::now() + Duration::from_secs(12);
        s.deadline = Some(deadline);
        let (r, len) = first(&mut s, plan.init, MANIFEST_LIMIT, c, deadline)?;
        if len != r.bytes.len() as u64 {
            return Err(BAD);
        }
        let mut header = r.bytes;
        let mut timeline = Timeline::from_init(&header)?;
        let mut fingerprint = Sha256::new();
        fingerprint.update(b"MovieParty clear muxed fMP4 HLS VOD sampled v5");
        fingerprint.update(Sha256::digest(&header));
        let mut parts = Vec::new();
        let mut entries = Vec::new();
        let mut offset = 0u64;
        let mut duration_ms = 0;
        for (url, ms) in plan.parts {
            if Instant::now() >= deadline {
                return Err(DirectError::VerificationTimeout);
            }
            let (r, len) = first(&mut s, url, PREFIX, c, deadline)?;
            if len > OBJECT_LIMIT {
                return Err(BAD);
            }
            let before = timeline.video_clock().1;
            let skip = timeline.segment(&r.bytes, len, ms)?;
            let ticks = u32::try_from(timeline.video_clock().1 - before).map_err(|_| BAD)?;
            duration_ms += ms;
            let size = len - skip;
            entries.push((size as u32, ticks));
            fingerprint.update(size.to_be_bytes());
            fingerprint.update(ms.to_be_bytes());
            fingerprint.update(Sha256::digest(&r.bytes[skip as usize..]));
            let tag = r
                .etag
                .filter(|v| valid_etag(v))
                .ok_or(DirectError::NotSeekable)?;
            parts.push(Part {
                url: s.target.url.clone(),
                tag,
                physical_len: len,
                skip,
                start: offset,
                inspected: r.bytes[skip as usize..].to_vec(),
            });
            offset = offset.checked_add(size).ok_or(BAD)?;
        }
        if Instant::now() >= deadline {
            return Err(DirectError::VerificationTimeout);
        }
        s.deadline = None;
        header.extend(boxes::sidx(
            timeline.video,
            timeline.video_clock().0,
            &entries,
        ));
        for part in &mut parts {
            part.start += header.len() as u64;
        }
        let length = offset + header.len() as u64;
        Ok(Arc::new(DirectMedia {
            format: DirectFormat::Mp4,
            session: Mutex::new(s),
            length,
            etag: String::new(),
            fingerprint: format!("{:x}", fingerprint.finalize()),
            exact_blocks: None,
            cache: Mutex::new(RangeCache::new()),
            failure: Mutex::new(None),
            hls: Some(Self {
                header,
                parts,
                duration_ms,
            }),
        }))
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
        activate(s, p.url.clone(), c)?;
        let r = s.request(a, b, Some(&p.tag), c)?;
        if r.status == 412 || matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            return Err(DirectError::Changed);
        }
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
            Some(DirectError::InvalidDigest)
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
