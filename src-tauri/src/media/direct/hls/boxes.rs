//! Structural checks for the deliberately small muxed-fMP4 profile. No decoder,
//! XML/playlist execution, URL dereferencing or recursive unbounded box walk.
use super::{DirectError, BAD};
type R<T> = Result<T, DirectError>;
fn u32at(b: &[u8], n: usize) -> R<u32> {
    Ok(u32::from_be_bytes(
        b.get(n..n + 4).ok_or(BAD)?.try_into().map_err(|_| BAD)?,
    ))
}
fn u64at(b: &[u8], n: usize) -> R<u64> {
    Ok(u64::from_be_bytes(
        b.get(n..n + 8).ok_or(BAD)?.try_into().map_err(|_| BAD)?,
    ))
}
fn pop(b: &mut &[u8]) -> R<u32> {
    let v = u32at(b, 0)?;
    *b = &b[4..];
    Ok(v)
}
fn children(mut b: &[u8]) -> R<Vec<(&[u8], &[u8])>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let n = u32at(b, 0)? as usize;
        if !(8..=b.len()).contains(&n) || out.len() >= 128 {
            return Err(BAD);
        }
        out.push((&b[4..8], &b[8..n]));
        b = &b[n..];
    }
    Ok(out)
}
fn one<'a>(b: &'a [u8], key: &[u8]) -> R<&'a [u8]> {
    let mut found = None;
    for (k, v) in children(b)? {
        if k == key && found.replace(v).is_some() {
            return Err(BAD);
        }
    }
    found.ok_or(BAD)
}
// Master-only codec proof. Legacy single-rendition parsing is unchanged.
// ISO-BMFF descriptor variable lengths are at most four 7-bit groups.
fn descriptor<'a>(data: &mut &'a [u8], tag: u8) -> R<&'a [u8]> {
    if data.first() != Some(&tag) {
        return Err(BAD);
    }
    let mut length = 0usize;
    for i in 1..=4 {
        let octet = *data.get(i).ok_or(BAD)?;
        length = length
            .checked_mul(128)
            .and_then(|n| n.checked_add(usize::from(octet & 127)))
            .ok_or(BAD)?;
        if octet & 128 == 0 {
            let start = i + 1;
            let end = start.checked_add(length).ok_or(BAD)?;
            let value = data.get(start..end).ok_or(BAD)?;
            *data = &data[end..];
            return Ok(value);
        }
    }
    Err(BAD)
}
fn aac_lc(entry: &[u8]) -> R<super::audio_proof::AudioConfig> {
    // Base mp4a audio sample entry, no versioned/alternative extensions.
    if entry.get(8..10) != Some(&[0, 0]) {
        return Err(BAD);
    }
    let channels = u32at(entry, 16)? >> 16;
    if !(1..=2).contains(&channels) {
        return Err(BAD);
    }
    let rate = u32at(entry, 24)?;
    let full = one(entry.get(28..).ok_or(BAD)?, b"esds")?;
    if full.get(..4) != Some(&[0, 0, 0, 0]) {
        return Err(BAD);
    }
    let mut body = &full[4..];
    let es = descriptor(&mut body, 3)?;
    if !body.is_empty() || es.get(2) != Some(&0) {
        return Err(BAD);
    }
    let mut es = es.get(3..).ok_or(BAD)?;
    let decoder = descriptor(&mut es, 4)?;
    if decoder.first() != Some(&0x40) || decoder.get(1).is_none_or(|&v| v >> 2 != 5 || v & 2 != 0) {
        return Err(BAD);
    }
    let mut decoder = decoder.get(13..).ok_or(BAD)?;
    let config = descriptor(&mut decoder, 5)?;
    if config.len() != 2 || !decoder.is_empty() || descriptor(&mut es, 6)? != [2] || !es.is_empty()
    {
        return Err(BAD);
    }
    let asc = <[u8; 2]>::try_from(config).map_err(|_| BAD)?;
    let config = u16::from_be_bytes(asc);
    let frequency_index = ((config >> 7) & 15) as usize;
    let frequency = *[
        96000u32, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ]
    .get(frequency_index)
    .ok_or(BAD)?;
    // LC object type2, one or two real config channels, no explicit frequency,
    // PCE, frame-size/core-coder/extension/SBR. MP4's channelcount is often a
    // generic 2 even for mono; the authoritative ASC is in the decoder config.
    if config >> 11 != 2
        || !(1..=2).contains(&((config >> 3) & 15))
        || config & 7 != 0
        || u64::from(rate) != u64::from(frequency) * 65536
    {
        return Err(BAD);
    }
    Ok(super::audio_proof::AudioConfig {
        asc,
        rate: frequency,
    })
}
fn avc_configuration(entry: &[u8], expected: [u8; 3]) -> R<()> {
    let avcc = one(entry.get(78..).ok_or(BAD)?, b"avcC")?;
    if avcc.first() != Some(&1)
        || avcc.get(1..4) != Some(expected.as_slice())
        || avcc.get(4) != Some(&0xff)
    {
        return Err(BAD);
    }
    let header = *avcc.get(5).ok_or(BAD)?;
    let sps = header & 31;
    if header & 0xe0 != 0xe0 || !(1..=8).contains(&sps) {
        return Err(BAD);
    }
    let mut rest = avcc.get(6..).ok_or(BAD)?;
    fn nal<'a>(rest: &mut &'a [u8]) -> R<&'a [u8]> {
        let n = usize::from(u16::from_be_bytes(
            rest.get(..2).ok_or(BAD)?.try_into().map_err(|_| BAD)?,
        ));
        let body = rest.get(2..2 + n).ok_or(BAD)?;
        *rest = &rest[2 + n..];
        Ok(body)
    }
    for _ in 0..sps {
        let unit = nal(&mut rest)?;
        if unit.first().is_none_or(|v| v & 0x9f != 7) || unit.get(1..4) != Some(expected.as_slice())
        {
            return Err(BAD);
        }
    }
    let pps = *rest.first().ok_or(BAD)?;
    rest = &rest[1..];
    if !(1..=16).contains(&pps) {
        return Err(BAD);
    }
    for _ in 0..pps {
        if nal(&mut rest)?.first().is_none_or(|v| v & 0x9f != 8) {
            return Err(BAD);
        }
    }
    // Permit the common High profile chroma/depth descriptor only, with no
    // supplemental SPS extension (unsupported profile variants fail closed).
    if !rest.is_empty()
        && !(matches!(expected[0], 100 | 110 | 122 | 144)
            && rest.len() == 4
            && rest[0] & 0xfc == 0xfc
            && rest[1] & 0xf8 == 0xf8
            && rest[2] & 0xf8 == 0xf8
            && rest[3] == 0)
    {
        return Err(BAD);
    }
    Ok(())
}

#[derive(Default)]
struct Track {
    id: u32,
    scale: u32,
    duration: u32,
    size: u32,
    flags: u32,
    next: u64,
    presentation_end: Option<i128>,
}
pub(super) struct Timeline {
    pub video: u32,
    pub(super) video_dimensions: (u32, u32),
    tracks: Vec<Track>,
    sequence: Option<u32>,
}
impl Timeline {
    #[cfg(test)]
    pub(super) fn validate_master_profile(b: &[u8], expected: super::master::Descriptor) -> R<u32> {
        Ok(Self::master_audio_config(b, expected)?.rate)
    }
    pub(super) fn master_audio_config(
        b: &[u8],
        expected: super::master::Descriptor,
    ) -> R<super::audio_proof::AudioConfig> {
        let moov = one(b, b"moov")?;
        let (mut video, mut audio) = (false, None);
        for (_, track) in children(moov)?.into_iter().filter(|&(k, _)| k == b"trak") {
            let md = one(track, b"mdia")?;
            let handler = one(md, b"hdlr")?.get(8..12).ok_or(BAD)?;
            let stsd = one(one(one(md, b"minf")?, b"stbl")?, b"stsd")?;
            let entries = children(stsd.get(8..).ok_or(BAD)?)?;
            if u32at(stsd, 4)? != 1 || entries.len() != 1 {
                return Err(BAD);
            }
            let (kind, entry) = entries[0];
            match (handler, kind) {
                (b"vide", b"avc1") if !video => {
                    let dims = u32at(entry, 24)?;
                    if (dims >> 16, dims & 65535) != (expected.width, expected.height) {
                        return Err(DirectError::HlsGeometry);
                    }
                    avc_configuration(entry, expected.avc)?;
                    video = true;
                }
                (b"soun", b"mp4a") if audio.is_none() => {
                    audio = Some(aac_lc(entry)?);
                }
                _ => return Err(BAD),
            }
        }
        if !video {
            return Err(BAD);
        }
        audio.ok_or(BAD)
    }
    pub fn video_clock(&self) -> (u32, u64) {
        let t = self
            .tracks
            .iter()
            .find(|t| t.id == self.video)
            .expect("validated video track");
        (t.scale, t.next)
    }
    pub fn from_init(b: &[u8]) -> R<Self> {
        if b.get(4..8) != Some(b"ftyp")
            || b.windows(4)
                .any(|k| matches!(k, b"pssh" | b"sinf" | b"tenc" | b"encv" | b"enca"))
        {
            return Err(BAD);
        }
        let moov = one(b, b"moov")?;
        if children(b)?
            .iter()
            .any(|&(k, _)| !matches!(k, b"ftyp" | b"moov" | b"free"))
        {
            return Err(BAD);
        }
        let defaults = children(one(moov, b"mvex")?)?;
        let mut tracks = Vec::<Track>::new();
        let mut video = None;
        let mut video_dimensions = None;
        for (_, tr) in children(moov)?.into_iter().filter(|&(k, _)| k == b"trak") {
            let tk = one(tr, b"tkhd")?;
            let id = u32at(
                tk,
                match tk.first() {
                    Some(0) => 12,
                    Some(1) => 20,
                    _ => return Err(BAD),
                },
            )?;
            let md = one(tr, b"mdia")?;
            let mh = one(md, b"mdhd")?;
            let scale = u32at(
                mh,
                match mh.first() {
                    Some(0) => 12,
                    Some(1) => 20,
                    _ => return Err(BAD),
                },
            )?;
            let minf = one(md, b"minf")?;
            let refs = one(one(minf, b"dinf")?, b"dref")?;
            if u32at(refs, 4)? != 1 || one(refs.get(8..).ok_or(BAD)?, b"url ")? != [0, 0, 0, 1] {
                return Err(BAD);
            }
            let stsd = one(one(minf, b"stbl")?, b"stsd")?;
            let entries = children(stsd.get(8..).ok_or(BAD)?)?;
            if u32at(stsd, 4)? != 1 || entries.len() != 1 {
                return Err(BAD);
            }
            let handler = one(md, b"hdlr")?.get(8..12).ok_or(BAD)?;
            if entries[0].1.get(6..8) != Some(&[0, 1]) {
                return Err(BAD);
            }
            if handler == b"vide" && entries[0].0 == b"avc1" {
                let dim = u32at(entries[0].1, 24)?;
                let (w, h) = (dim >> 16, dim & 65535);
                if !(1..=3840).contains(&w)
                    || !(1..=2160).contains(&h)
                    || one(entries[0].1.get(78..).ok_or(BAD)?, b"avcC")?.len() < 7
                {
                    return Err(BAD);
                }
                if video.replace(id).is_some() {
                    return Err(BAD);
                }
                video_dimensions = Some((w, h));
            } else if !(handler == b"soun" && entries[0].0 == b"mp4a") {
                return Err(BAD);
            }
            if id == 0 || scale == 0 || tracks.len() >= 2 || tracks.iter().any(|t| t.id == id) {
                return Err(BAD);
            }
            let trex = defaults
                .iter()
                .find(|&&(k, v)| k == b"trex" && u32at(v, 4) == Ok(id))
                .ok_or(BAD)?
                .1;
            if u32at(trex, 8)? != 1 {
                return Err(BAD);
            }
            tracks.push(Track {
                id,
                scale,
                duration: u32at(trex, 12)?,
                size: u32at(trex, 16)?,
                flags: u32at(trex, 20)?,
                next: 0,
                presentation_end: None,
            })
        }
        Ok(Self {
            video: video.ok_or(BAD)?,
            video_dimensions: video_dimensions.ok_or(BAD)?,
            tracks,
            sequence: None,
        })
    }
    pub fn segment(&mut self, b: &[u8], length: u64, advertised: u64) -> R<u64> {
        let mut pos = 0;
        while matches!(b.get(pos + 4..pos + 8), Some(b"styp" | b"sidx" | b"free")) {
            let n = u32at(b, pos)? as usize;
            if n < 8 || n > b.len() - pos {
                return Err(BAD);
            }
            pos += n
        }
        let n = u32at(b, pos)? as usize;
        if n < 8 || b.get(pos + 4..pos + 8) != Some(b"moof") {
            return Err(BAD);
        }
        let moof = b.get(pos + 8..pos + n).ok_or(BAD)?;
        let m = pos + n;
        let mdat = u32at(b, m)? as usize;
        if b.get(m + 4..m + 8) != Some(b"mdat") || mdat <= 8 || length != (m + mdat) as u64 {
            return Err(BAD);
        }
        let seq = u32at(one(moof, b"mfhd")?, 4)?;
        if self.sequence.is_some_and(|s| s.checked_add(1) != Some(seq)) {
            return Err(BAD);
        }
        self.sequence = Some(seq);
        let mut seen = Vec::new();
        let mut spans = Vec::new();
        for (_, traf) in children(moof)?.into_iter().filter(|&(k, _)| k == b"traf") {
            if children(traf)?
                .iter()
                .any(|&(k, _)| !matches!(k, b"tfhd" | b"tfdt" | b"trun" | b"sdtp"))
            {
                return Err(BAD);
            }
            let mut tf = one(traf, b"tfhd")?;
            let flags = pop(&mut tf)?;
            if flags & !0x020038 != 0 || flags & 0x020000 == 0 {
                return Err(BAD);
            }
            let id = pop(&mut tf)?;
            let t = self.tracks.iter_mut().find(|t| t.id == id).ok_or(BAD)?;
            if seen.contains(&id) {
                return Err(BAD);
            }
            seen.push(id);
            let dur = if flags & 8 != 0 {
                pop(&mut tf)?
            } else {
                t.duration
            };
            let sz = if flags & 16 != 0 {
                pop(&mut tf)?
            } else {
                t.size
            };
            let sf = if flags & 32 != 0 {
                pop(&mut tf)?
            } else {
                t.flags
            };
            if !tf.is_empty() {
                return Err(BAD);
            }
            let dt = one(traf, b"tfdt")?;
            let time = match u32at(dt, 0)? {
                0 => u32at(dt, 4)? as u64,
                0x01000000 => u64at(dt, 4)?,
                _ => return Err(BAD),
            };
            if time != t.next {
                return Err(BAD);
            }
            let mut tr = one(traf, b"trun")?;
            let f = pop(&mut tr)?;
            if f >> 24 > 1 || f & 0xffffff & !0xf05 != 0 || f & 1 == 0 || f & 0x404 == 0x404 {
                return Err(BAD);
            }
            let samples = pop(&mut tr)?;
            if !(1..=4096).contains(&samples) {
                return Err(BAD);
            }
            let begin = pop(&mut tr)? as u64;
            let first = if f & 4 != 0 { pop(&mut tr)? } else { sf };
            let mut size = 0u64;
            let mut presentation = Vec::with_capacity(samples as usize);
            for i in 0..samples {
                let d = if f & 0x100 != 0 { pop(&mut tr)? } else { dur };
                let z = if f & 0x200 != 0 { pop(&mut tr)? } else { sz };
                let fl = if f & 0x400 != 0 {
                    pop(&mut tr)?
                } else if i == 0 {
                    first
                } else {
                    sf
                };
                let raw_cts = if f & 0x800 != 0 { pop(&mut tr)? } else { 0 };
                let cts = if f >> 24 == 1 {
                    i64::from(raw_cts as i32)
                } else {
                    i64::from(raw_cts)
                };
                if cts.unsigned_abs() > 2 * u64::from(t.scale) {
                    return Err(BAD);
                }
                let pts = i128::from(t.next) + i128::from(cts);
                presentation.push((pts, pts + i128::from(d)));
                if d == 0
                    || z == 0
                    || (id == self.video && i == 0 && (fl & 0x10000 != 0 || (fl >> 24) & 3 != 2))
                {
                    return Err(BAD);
                }
                t.next = t.next.checked_add(d as u64).ok_or(BAD)?;
                size += z as u64;
            }
            if !tr.is_empty() {
                return Err(BAD);
            }
            presentation.sort_unstable();
            let mut previous = t.presentation_end;
            for (a, b) in presentation {
                if previous.is_some_and(|end| end != a) {
                    return Err(BAD);
                }
                previous = Some(b);
            }
            t.presentation_end = previous;
            let actual = (t.next - time) * 1000 / t.scale as u64;
            if actual.abs_diff(advertised) > if id == self.video { 2 } else { 100 } {
                return Err(BAD);
            }
            spans.push((begin, begin + size));
        }
        if seen.len() != self.tracks.len() {
            return Err(BAD);
        }
        // Per-fragment tolerance alone can accumulate enough AAC drift to
        // lose sync over a long playlist. Compare exact rational end clocks
        // at every boundary, without rounding each fragment's duration.
        let video = self.tracks.iter().find(|t| t.id == self.video).ok_or(BAD)?;
        for audio in self.tracks.iter().filter(|t| t.id != self.video) {
            let scale = u128::from(video.scale) * u128::from(audio.scale);
            let decode_diff = (u128::from(video.next) * u128::from(audio.scale))
                .abs_diff(u128::from(audio.next) * u128::from(video.scale));
            let presentation_diff = (video.presentation_end.ok_or(BAD)? * i128::from(audio.scale))
                .abs_diff(audio.presentation_end.ok_or(BAD)? * i128::from(video.scale));
            if decode_diff * 1000 > scale * 150 || presentation_diff * 1000 > scale * 150 {
                return Err(BAD);
            }
        }
        spans.sort_unstable();
        let mut off = (n + 8) as u64;
        for (s, e) in spans {
            if s != off {
                return Err(BAD);
            }
            off = e;
        }
        if off != length - pos as u64 {
            return Err(BAD);
        }
        Ok(pos as u64)
    }
    // Master-only exact first AAC access-unit span, after segment() has
    // validated this same prefix's full tables, timeline and mdat spans.
    // Coordinates are relative to the retained virtual moof, not raw URL.
    pub(super) fn first_master_audio_span(
        &self,
        prefix: &[u8],
        skip: u64,
        length: u64,
    ) -> R<(u64, usize)> {
        if self.tracks.len() != 2 {
            return Err(BAD);
        }
        let audio = self.tracks.iter().find(|t| t.id != self.video).ok_or(BAD)?;
        let pos = usize::try_from(skip).map_err(|_| BAD)?;
        let n = u32at(prefix, pos)? as usize;
        if n < 8 || prefix.get(pos + 4..pos + 8) != Some(b"moof") {
            return Err(BAD);
        }
        let moof = prefix
            .get(pos + 8..pos.checked_add(n).ok_or(BAD)?)
            .ok_or(BAD)?;
        for (_, traf) in children(moof)?.into_iter().filter(|&(k, _)| k == b"traf") {
            let mut tf = one(traf, b"tfhd")?;
            let flags = pop(&mut tf)?;
            let id = pop(&mut tf)?;
            if id != audio.id {
                continue;
            }
            if flags & !0x020038 != 0 || flags & 0x020000 == 0 {
                return Err(BAD);
            }
            if flags & 8 != 0 {
                pop(&mut tf)?;
            }
            let default_size = if flags & 16 != 0 {
                pop(&mut tf)?
            } else {
                audio.size
            };
            if flags & 32 != 0 {
                pop(&mut tf)?;
            }
            if !tf.is_empty() {
                return Err(BAD);
            }
            let mut tr = one(traf, b"trun")?;
            let flags = pop(&mut tr)?;
            if flags >> 24 > 1
                || flags & 0xffffff & !0xf05 != 0
                || flags & 1 == 0
                || flags & 0x404 == 0x404
            {
                return Err(BAD);
            }
            if !(1..=4096).contains(&pop(&mut tr)?) {
                return Err(BAD);
            }
            let begin = u64::from(pop(&mut tr)?);
            if flags & 4 != 0 {
                pop(&mut tr)?;
            }
            if flags & 0x100 != 0 {
                pop(&mut tr)?;
            }
            let bytes = if flags & 0x200 != 0 {
                pop(&mut tr)?
            } else {
                default_size
            };
            if !(1..=super::audio_proof::RAW_LIMIT as u32).contains(&bytes)
                || begin < (n as u64 + 8)
                || begin
                    .checked_add(u64::from(bytes))
                    .is_none_or(|end| end > length.saturating_sub(skip))
            {
                return Err(BAD);
            }
            return Ok((begin, bytes as usize));
        }
        Err(BAD)
    }
}
pub(super) fn sidx(id: u32, scale: u32, entries: &[(u32, u32)]) -> Vec<u8> {
    let mut s = Vec::new();
    s.extend((32u32 + 12 * entries.len() as u32).to_be_bytes());
    s.extend(b"sidx");
    for v in [0, id, scale, 0, 0] {
        s.extend(v.to_be_bytes());
    }
    s.extend([0, 0]);
    s.extend((entries.len() as u16).to_be_bytes());
    for &(sz, ms) in entries {
        s.extend(sz.to_be_bytes());
        s.extend(ms.to_be_bytes());
        s.extend(0x90000000u32.to_be_bytes());
    }
    s
}

#[cfg(test)]
#[test]
fn w2_master_actual_selected_init_codec_and_track_proof() {
    let init = include_bytes!("../../../../tests/fixtures/hls-clear/av/init.mp4");
    let expected = super::master::Descriptor {
        bandwidth: 400000,
        width: 320,
        height: 240,
        avc: [0x64, 0, 0x0d],
    };
    assert!(Timeline::from_init(init).is_ok());
    assert_eq!(Timeline::validate_master_profile(init, expected), Ok(44100));
    assert_eq!(
        Timeline::validate_master_profile(
            init,
            super::master::Descriptor {
                width: 321,
                ..expected
            }
        ),
        Err(DirectError::HlsGeometry)
    );
    assert_eq!(
        Timeline::validate_master_profile(
            init,
            super::master::Descriptor {
                avc: [0x64, 0, 0x0e],
                ..expected
            }
        ),
        Err(BAD)
    );
    let avcc = init.windows(4).position(|v| v == b"avcC").unwrap();
    let sps = init[avcc + 4..]
        .windows(4)
        .position(|v| v == [0x27, 0x64, 0, 0x0d])
        .unwrap()
        + avcc
        + 4;
    let asc = init
        .windows(6)
        .position(|v| v == [0x05, 0x80, 0x80, 0x80, 0x02, 0x12])
        .unwrap()
        + 5;
    let esds = init.windows(4).position(|v| v == b"esds").unwrap();
    let sound = init.windows(4).position(|v| v == b"soun").unwrap();
    for (index, value) in [
        (sps + 1, 0x4d),
        (asc, 0x2a),
        (asc + 1, 0),
        (esds + 12, 0xff),
        (sound, b'v'),
    ] {
        let mut bad = init.to_vec();
        bad[index] = value;
        assert!(Timeline::validate_master_profile(&bad, expected).is_err());
    }
}
