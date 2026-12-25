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
    tracks: Vec<Track>,
    sequence: Option<u32>,
}
impl Timeline {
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
