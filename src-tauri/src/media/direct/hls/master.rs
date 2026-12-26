//! Deliberately narrow, deterministic, clear muxed fMP4 master selection.
//! Only the chosen child is fetched. No adaptation, alternate media or URL
//! sharing. A verified sampled rendition is distinct from standalone v5/v6.
use super::*;

const VARIANT_LIMIT: usize = 8;
const DECLARED_BANDWIDTH_LIMIT: u64 = 100_000_000;
const SELECTED_BANDWIDTH_LIMIT: u64 = 10_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Descriptor {
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub avc: [u8; 3],
}
impl Descriptor {
    fn rank(self) -> (u64, u64, u32, u32, [u8; 3]) {
        (
            self.bandwidth,
            u64::from(self.width) * u64::from(self.height),
            self.width,
            self.height,
            self.avc,
        )
    }
    pub(super) fn fingerprint(self, digest: &mut Sha256) {
        digest.update(self.bandwidth.to_be_bytes());
        digest.update(self.width.to_be_bytes());
        digest.update(self.height.to_be_bytes());
        digest.update(self.avc);
        // The narrow master profile always has exactly one AAC-LC track.
        digest.update(b"mp4a.40.2");
    }
    pub(super) fn validate_rate(self, length: u64, micros: u64) -> Result<(), DirectError> {
        // Compare integer bits per declared segment duration, without rounding
        // or floating point. Include all transported fragment bytes.
        if micros == 0
            || u128::from(length) * 8_000_000 > u128::from(self.bandwidth) * u128::from(micros)
        {
            return Err(BAD);
        }
        Ok(())
    }
    pub(super) fn validate_clock_rate(
        self,
        length: u64,
        ticks: u32,
        scale: u32,
    ) -> Result<(), DirectError> {
        // Also bind the measured byte rate to the actual validated media
        // clock; an inflated EXTINF cannot make an over-budget stream fit.
        if ticks == 0
            || scale == 0
            || u128::from(length) * 8 * u128::from(scale)
                > u128::from(self.bandwidth) * u128::from(ticks)
        {
            return Err(BAD);
        }
        Ok(())
    }
}
pub(super) struct Selected {
    pub descriptor: Descriptor,
    pub url: Url,
}

pub(super) fn is_master(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|s| s.lines().any(|l| l.starts_with("#EXT-X-STREAM-INF")))
}
pub(super) fn same_origin(url: &Url, origin: &url::Origin) -> Result<(), DirectError> {
    if url.origin() != *origin {
        return Err(DirectError::Restricted);
    }
    Ok(())
}
fn decimal(v: &str) -> Result<u64, DirectError> {
    if v.is_empty() || v.len() > 12 || !v.bytes().all(|c| c.is_ascii_digit()) {
        return Err(BAD);
    }
    v.parse().map_err(|_| BAD)
}
fn codecs(v: &str) -> Result<[u8; 3], DirectError> {
    let mut avc = None;
    let mut audio = false;
    let mut count = 0;
    for codec in v.split(',') {
        count += 1;
        if codec == "mp4a.40.2" && !audio {
            audio = true;
        } else if let Some(hex) = codec.strip_prefix("avc1.").filter(|_| avc.is_none()) {
            if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(BAD);
            }
            let mut out = [0; 3];
            for (i, byte) in out.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| BAD)?;
            }
            avc = Some(out);
        } else {
            return Err(BAD);
        }
    }
    if count != 2 || !audio {
        return Err(BAD);
    }
    avc.ok_or(BAD)
}
fn attributes(mut rest: &str) -> Result<Descriptor, DirectError> {
    let (mut bandwidth, mut dimensions, mut avc) = (None, None, None);
    while !rest.is_empty() {
        let (key, tail) = rest.split_once('=').ok_or(BAD)?;
        let quoted = tail.starts_with('"');
        let (value, remaining) = if let Some(tail) = tail.strip_prefix('"') {
            let (value, remaining) = tail.split_once('"').ok_or(BAD)?;
            (value, remaining)
        } else {
            let end = tail.find(',').unwrap_or(tail.len());
            (&tail[..end], &tail[end..])
        };
        rest = if remaining.is_empty() {
            ""
        } else {
            let next = remaining.strip_prefix(',').ok_or(BAD)?;
            if next.is_empty() {
                return Err(BAD);
            }
            next
        };
        match key {
            "BANDWIDTH" if !quoted && bandwidth.is_none() => {
                let n = decimal(value)?;
                if !(1..=DECLARED_BANDWIDTH_LIMIT).contains(&n) {
                    return Err(BAD);
                }
                bandwidth = Some(n);
            }
            "RESOLUTION" if !quoted && dimensions.is_none() => {
                let (w, h) = value.split_once('x').ok_or(BAD)?;
                let (w, h) = (decimal(w)?, decimal(h)?);
                if !(1..=3840).contains(&w) || !(1..=2160).contains(&h) {
                    return Err(BAD);
                }
                dimensions = Some((w as u32, h as u32));
            }
            "CODECS" if quoted && avc.is_none() => avc = Some(codecs(value)?),
            _ => return Err(BAD),
        }
    }
    let (width, height) = dimensions.ok_or(BAD)?;
    Ok(Descriptor {
        bandwidth: bandwidth.ok_or(BAD)?,
        width,
        height,
        avc: avc.ok_or(BAD)?,
    })
}
pub(super) fn select(
    bytes: &[u8],
    base: &Url,
    route: Destination,
) -> Result<Selected, DirectError> {
    if bytes.len() > MANIFEST_LIMIT {
        return Err(BAD);
    }
    let origin = base.origin();
    let mut lines = std::str::from_utf8(bytes).map_err(|_| BAD)?.lines();
    if lines.next() != Some("#EXTM3U") {
        return Err(BAD);
    }
    let (mut version, mut independent) = (false, false);
    let mut pending = None;
    let mut variants: Vec<Selected> = Vec::new();
    for (n, line) in lines.enumerate() {
        if n > 128 || line.len() > 2048 || line.chars().any(char::is_control) {
            return Err(BAD);
        }
        if let Some(descriptor) = pending.take() {
            if line.is_empty() || line.starts_with('#') || line.contains(['{', '}']) {
                return Err(BAD);
            }
            let url = url_at(base, line, route)?;
            same_origin(&url, &origin)?;
            if &url == base
                || variants
                    .iter()
                    .any(|v| v.url == url || v.descriptor == descriptor)
            {
                return Err(BAD);
            }
            variants.push(Selected { descriptor, url });
            continue;
        }
        match line {
            "" => {}
            "#EXT-X-INDEPENDENT-SEGMENTS" if !independent && variants.is_empty() => {
                independent = true
            }
            _ if line.starts_with("#EXT-X-VERSION:") && !version && variants.is_empty() => {
                if !(6..=10).contains(&decimal(&line[15..])?) {
                    return Err(BAD);
                }
                version = true;
            }
            _ if line.starts_with("#EXT-X-STREAM-INF:") && variants.len() < VARIANT_LIMIT => {
                pending = Some(attributes(&line[18..])?);
            }
            _ if line.starts_with('#') && !line.starts_with("#EXT") => {}
            // No alternate rendition members, live/media tags, keys, session
            // data, nested instructions, variable declarations or steering.
            _ => return Err(BAD),
        }
    }
    if !version || !independent || pending.is_some() || variants.len() < 2 {
        return Err(BAD);
    }
    // Canonical numeric rank; never playlist order or a URL/ticket.
    let selected = variants
        .into_iter()
        .min_by_key(|v| v.descriptor.rank())
        .ok_or(BAD)?;
    if selected.descriptor.bandwidth > SELECTED_BANDWIDTH_LIMIT {
        return Err(BAD);
    }
    Ok(selected)
}

pub(super) struct ManifestStamp {
    url: Url,
    tag: String,
    length: u64,
    hash: [u8; 32],
}
impl ManifestStamp {
    pub(super) fn capture(url: &Url, response: &RangeResponse) -> Result<Self, DirectError> {
        let plain = response
            .content_type
            .as_deref()
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("text/plain");
        if !matches!(media_type(response), Err(DirectError::Hls) | Ok(None)) && !plain {
            return Err(BAD);
        }
        let length = raw_range_total(response, 0, SAMPLE - 1)?;
        if length != response.bytes.len() as u64 || length > MANIFEST_LIMIT as u64 {
            return Err(BAD);
        }
        let tag = response
            .etag
            .as_ref()
            .filter(|t| valid_etag(t))
            .ok_or(DirectError::NotSeekable)?
            .clone();
        Ok(Self {
            url: url.clone(),
            tag,
            length,
            hash: Sha256::digest(&response.bytes).into(),
        })
    }
    pub(super) fn recheck(
        &self,
        session: &mut RangeSession,
        origin: &url::Origin,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), DirectError> {
        same_origin(&self.url, origin)?;
        let _permit = OriginPermit::acquire(&self.url, cancel, Some(deadline))?;
        activate(session, self.url.clone(), cancel).map_err(index_error)?;
        let response = session
            .request(0, SAMPLE - 1, Some(&self.tag), cancel)
            .map_err(index_error)?;
        if response.status == 412 || matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Err(DirectError::Changed);
        }
        normalize_status(&response)?;
        let now = Self::capture(&self.url, &response)?;
        if now.tag != self.tag || now.length != self.length || now.hash != self.hash {
            return Err(DirectError::Changed);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        if Instant::now() >= deadline {
            return Err(DirectError::PlaylistIndexTimeout);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HEADER: &str = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n";
    const LOW: &str = "#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nlow/vod.m3u8\n";
    const HIGH: &str = "#EXT-X-STREAM-INF:CODECS=\"mp4a.40.2,avc1.64000D\",RESOLUTION=320x240,BANDWIDTH=800000\nhigh/vod.m3u8\n";
    fn chosen(list: &str) -> Result<Selected, DirectError> {
        select(
            list.as_bytes(),
            &Url::parse("https://owned.example/master.m3u8").unwrap(),
            Destination::default(),
        )
    }
    #[test]
    fn w2_master_canonical_selection_and_rate_bounds() {
        let a = chosen(&format!("{HEADER}{LOW}{HIGH}")).unwrap();
        let b = chosen(&format!("{HEADER}{HIGH}{LOW}")).unwrap();
        assert_eq!(a.url, b.url);
        assert_eq!(a.descriptor, b.descriptor);
        assert_eq!(a.descriptor.bandwidth, 400000);
        assert!(a.url.path().ends_with("/low/vod.m3u8"));
        assert_eq!(a.descriptor.validate_rate(300000, 6_000_000), Ok(()));
        assert_eq!(a.descriptor.validate_rate(300001, 6_000_000), Err(BAD));
        assert_eq!(a.descriptor.validate_rate(1, 0), Err(BAD));
        assert_eq!(
            a.descriptor.validate_clock_rate(300000, 144000, 24000),
            Ok(())
        );
        assert_eq!(
            a.descriptor.validate_clock_rate(300001, 144000, 24000),
            Err(BAD)
        );
        let tie = HIGH
            .replace("800000", "400000")
            .replace("320x240", "640x360");
        assert!(chosen(&format!("{HEADER}{tie}{LOW}"))
            .unwrap()
            .url
            .path()
            .ends_with("/low/vod.m3u8"));
        // Both codec orders and hex letter case canonicalize. A tie with
        // different URLs must refuse rather than depend on list order.
        let same = HIGH.replace("800000", "400000");
        assert_eq!(chosen(&format!("{HEADER}{LOW}{same}")).err(), Some(BAD));
    }
    #[test]
    fn w2_master_strict_profile_and_origin_negatives() {
        let list = format!("{HEADER}{LOW}{HIGH}");
        let negatives = [
            list.replace("BANDWIDTH=400000", "BANDWIDTH=0"),
            list.replace("BANDWIDTH=400000", "BANDWIDTH=100000001"),
            list.replace("BANDWIDTH=400000", "BANDWIDTH=400000,BANDWIDTH=400000"),
            list.replace("RESOLUTION=320x240", "RESOLUTION=5000x240"),
            list.replace(
                "RESOLUTION=320x240",
                "RESOLUTION=320x240,RESOLUTION=320x240",
            ),
            list.replace(",RESOLUTION=320x240", ""),
            list.replace(
                "CODECS=\"avc1.64000d,mp4a.40.2\"",
                "CODECS=\"avc1.64000d,mp4a.40.5\"",
            ),
            list.replace("avc1.64000d", "avc1.64000z"),
            list.replace("mp4a.40.2", "mp4a.40.2,mp4a.40.2"),
            list.replace(
                "CODECS=\"avc1.64000d,mp4a.40.2\"",
                "CODECS=avc1.64000d,mp4a.40.2",
            ),
            list.replace(
                "CODECS=\"avc1.64000d,mp4a.40.2\"",
                "CODECS=\"avc1.64000d,mp4a.40.2",
            ),
            list.replace("BANDWIDTH=400000", "BANDWIDTH=400000,AUDIO=\"group\""),
            list.replace("high/vod.m3u8", "low/vod.m3u8"),
            list.replace("low/vod.m3u8", "master.m3u8"),
            list.replace("#EXT-X-INDEPENDENT-SEGMENTS\n", ""),
            list.replace("#EXT-X-VERSION:7", "#EXT-X-VERSION:5"),
            format!("{HEADER}{LOW}"),
            format!("{list}#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n"),
            format!("{list}#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI=\"key\"\n"),
            format!("{list}#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"x\"\n"),
            format!("{list}#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,URI=\"frame\"\n"),
            format!("{list}#EXT-X-CONTENT-STEERING:SERVER-URI=\"x\"\n"),
            format!("{list}#EXT-X-ENDLIST\n"),
            format!("{list}#EXTINF:1,\nother.m4s\n"),
            list.replace("low/vod.m3u8", "low/vod.m3u8#hidden"),
            list.replace("low/vod.m3u8", "https://user:pass@owned.example/vod.m3u8"),
            list.replace("low/vod.m3u8", "https://foreign.example/vod.m3u8"),
            list.replace("low/vod.m3u8", "https://owned.example:444/vod.m3u8"),
            list.replace("low/vod.m3u8", "low/with space.m3u8"),
            list.replace("low/vod.m3u8", "low/{$unsupported}.m3u8"),
            format!(
                "{HEADER}{LOW}{}",
                (0..8)
                    .map(|n| HIGH
                        .replace("800000", &(800000 + n).to_string())
                        .replace("high/vod.m3u8", &format!("v{n}/vod.m3u8")))
                    .collect::<String>()
            ),
            format!("{list}#{}\n", "x".repeat(MANIFEST_LIMIT)),
            list.replace("400000", "11000000")
                .replace("800000", "12000000"),
        ];
        for (n, item) in negatives.iter().enumerate() {
            assert!(chosen(item).is_err(), "master negative {n} admitted");
        }
    }
}
