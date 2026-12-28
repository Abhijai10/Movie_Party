//! Complete, bounded prefix indexing before a decoder/source lease is issued.
//! Workers never publish partial identities or play unverified timeline regions.
use super::*;
use std::sync::{atomic::AtomicUsize, mpsc};

struct Prefix {
    url: Url,
    tag: String,
    length: u64,
    bytes: Vec<u8>,
}

fn fetch(
    session: &mut RangeSession,
    spec: &PartSpec,
    cancel: &AtomicBool,
    deadline: Instant,
    origin: Option<&url::Origin>,
) -> Result<Prefix, DirectError> {
    let (r, length) = first(session, spec.url.clone(), PREFIX, cancel, deadline, origin)?;
    if length > OBJECT_LIMIT {
        return Err(BAD);
    }
    Ok(Prefix {
        url: session.target.url.clone(),
        tag: r
            .etag
            .filter(|v| valid_etag(v))
            .ok_or(DirectError::NotSeekable)?,
        length,
        bytes: r.bytes,
    })
}

struct OrderedIndex {
    timeline: Timeline,
    fingerprint: Sha256,
    version: u16,
    parts: Vec<Part>,
    entries: Vec<(u32, u32)>,
    offset: u64,
    duration_ms: u64,
    duration_micros: u64,
    prefixes: u64,
    master: Option<master::Descriptor>,
    master_audio_config: Option<audio_proof::AudioConfig>,
    master_audio_span: Option<(u64, usize)>,
    master_runtime: Option<audio_proof::RuntimePin>,
}

impl OrderedIndex {
    fn new(header: &[u8], count: usize) -> Result<Self, DirectError> {
        let version = if count > LEGACY_PART_LIMIT {
            DIRECT_HLS_LONG_VERSION
        } else {
            DIRECT_HLS_VERSION
        };
        let mut fingerprint = Sha256::new();
        if version == DIRECT_HLS_VERSION {
            fingerprint.update(b"MovieParty clear muxed fMP4 HLS VOD sampled v5");
        } else {
            fingerprint.update(b"MovieParty clear muxed fMP4 HLS VOD sampled full index v6");
        }
        fingerprint.update(Sha256::digest(header));
        Ok(Self {
            timeline: Timeline::from_init(header)?,
            fingerprint,
            version,
            parts: Vec::with_capacity(count),
            entries: Vec::with_capacity(count),
            offset: 0,
            duration_ms: 0,
            duration_micros: 0,
            prefixes: 0,
            master: None,
            master_audio_config: None,
            master_audio_span: None,
            master_runtime: None,
        })
    }

    fn for_master(
        header: &[u8],
        count: usize,
        descriptor: master::Descriptor,
        runtime: audio_proof::RuntimePin,
    ) -> Result<Self, DirectError> {
        // Keep all standalone constructor/fingerprint semantics untouched.
        let audio_config = Timeline::master_audio_config(header, descriptor)?;
        let mut ordered = Self::new(header, count)?;
        ordered.version = DIRECT_HLS_MASTER_VERSION;
        ordered.master = Some(descriptor);
        ordered.master_audio_config = Some(audio_config);
        ordered.master_runtime = Some(runtime);
        let mut fingerprint = Sha256::new();
        fingerprint.update(b"MovieParty clear muxed fMP4 HLS selected rendition sampled v7");
        descriptor.fingerprint(&mut fingerprint);
        fingerprint.update(Sha256::digest(header));
        ordered.fingerprint = fingerprint;
        Ok(ordered)
    }

    fn append(&mut self, spec: &PartSpec, mut part: Prefix) -> Result<(), DirectError> {
        self.prefixes = self
            .prefixes
            .checked_add(part.bytes.len() as u64)
            .ok_or(BAD)?;
        if self.prefixes > (PART_LIMIT * PREFIX) as u64 {
            return Err(BAD);
        }
        if let Some(descriptor) = self.master {
            descriptor.validate_rate(part.length, spec.micros)?;
        }
        let before = self.timeline.video_clock().1;
        let skip = self.timeline.segment(&part.bytes, part.length, spec.ms)?;
        if self.master.is_some() && self.parts.is_empty() {
            self.master_audio_span = Some(self.timeline.first_master_audio_span(
                &part.bytes,
                skip,
                part.length,
            )?);
        }
        let (scale, after) = self.timeline.video_clock();
        let ticks = u32::try_from(after - before).map_err(|_| BAD)?;
        if let Some(descriptor) = self.master {
            descriptor.validate_clock_rate(part.length, ticks, scale)?;
        }
        self.duration_ms += spec.ms;
        self.duration_micros += spec.micros;
        let size = part.length - skip;
        self.entries
            .push((u32::try_from(size).map_err(|_| BAD)?, ticks));
        self.fingerprint.update(size.to_be_bytes());
        if self.version == DIRECT_HLS_VERSION {
            // Exact historical v5 digest meaning, including rounded EXTINF.
            self.fingerprint.update(spec.ms.to_be_bytes());
        } else {
            self.fingerprint.update(spec.micros.to_be_bytes());
            self.fingerprint.update(ticks.to_be_bytes());
        }
        self.fingerprint
            .update(Sha256::digest(&part.bytes[skip as usize..]));
        part.bytes.drain(..skip as usize);
        self.parts.push(Part {
            url: part.url,
            tag: part.tag,
            physical_len: part.length,
            skip,
            start: self.offset,
            inspected: part.bytes,
        });
        self.offset = self.offset.checked_add(size).ok_or(BAD)?;
        if self.offset > MAX_MEDIA_LEN {
            return Err(BAD);
        }
        Ok(())
    }

    fn finish(
        self,
        mut header: Vec<u8>,
        mut session: RangeSession,
    ) -> Result<Arc<DirectMedia>, DirectError> {
        let (scale, ticks) = self.timeline.video_clock();
        let tail_start_ticks = ticks
            .checked_sub(u64::from(self.entries.last().ok_or(BAD)?.1))
            .ok_or(BAD)?;
        let duration_ms = if self.version == DIRECT_HLS_VERSION {
            self.duration_ms
        } else {
            // One rational cumulative conversion, never 1200 rounded EXTINF
            // durations added together. Reject an inaccurate declared total.
            let from_media = u64::try_from(
                (u128::from(ticks) * 1000 + u128::from(scale) / 2) / u128::from(scale),
            )
            .map_err(|_| BAD)?;
            let declared = (self.duration_micros + 500) / 1000;
            if from_media.abs_diff(declared) > 150 {
                return Err(BAD);
            }
            from_media
        };
        header.extend(boxes::sidx(self.timeline.video, scale, &self.entries));
        let mut parts = self.parts;
        for part in &mut parts {
            part.start += header.len() as u64;
        }
        let length = self
            .offset
            .checked_add(header.len() as u64)
            .filter(|n| *n <= MAX_MEDIA_LEN)
            .ok_or(BAD)?;
        let master_audio = match (
            self.master_audio_config,
            self.master_audio_span,
            self.master_runtime,
        ) {
            (Some(config), Some((relative, length)), Some(runtime)) => {
                let start = parts
                    .first()
                    .ok_or(BAD)?
                    .start
                    .checked_add(relative)
                    .ok_or(BAD)?;
                Some(audio_proof::MasterAudio {
                    config,
                    start,
                    length,
                    runtime,
                })
            }
            (None, None, None) => None,
            _ => return Err(BAD),
        };
        session.deadline = None;
        Ok(Arc::new(DirectMedia {
            format: DirectFormat::Mp4,
            session: Mutex::new(session),
            length,
            etag: String::new(),
            fingerprint: format!("{:x}", self.fingerprint.finalize()),
            exact_blocks: None,
            cache: Mutex::new(RangeCache::new()),
            failure: Mutex::new(None),
            hls: Some(Source {
                header,
                parts,
                duration_ms,
                version: self.version,
                tail_start_ticks,
                video_scale: scale,
                video_dimensions: self.timeline.video_dimensions,
                master_audio,
            }),
        }))
    }
}

struct Feedback<'a, F> {
    start: Instant,
    last: Instant,
    total: usize,
    report: &'a mut F,
}
impl<F: FnMut(ExactProgress)> Feedback<'_, F> {
    fn send(&mut self, done: usize, bytes: u64, force: bool) {
        let elapsed = self.start.elapsed().as_millis() as u64;
        if force || self.last.elapsed() >= Duration::from_millis(250) {
            self.last = Instant::now();
            (self.report)(ExactProgress {
                // The UI distinguishes the fragment counter. These bytes
                // describe a bounded prefix workload, never complete media.
                total_bytes: (self.total * PREFIX) as u64,
                verified_bytes: bytes,
                elapsed_ms: elapsed,
                estimated_seconds: if done == 0 {
                    0
                } else {
                    ((self.total - done) as u64 * elapsed).div_ceil(done as u64 * 1000)
                },
                measured_bytes_per_second: bytes.saturating_mul(1000) / elapsed.max(1),
                playlist_index: Some([done as u16, self.total as u16]),
            });
        }
    }
}

// At most four workers and a four-result channel; even out-of-order retained
// prefixes are bounded by validated count × 16KiB. Only the coordinator
// advances the validated timeline and progress in declared media order.
fn parallel_index(
    base: RangeSession,
    specs: &[PartSpec],
    ordered: &mut OrderedIndex,
    feedback: &mut Feedback<'_, impl FnMut(ExactProgress)>,
    cancel: &AtomicBool,
    deadline: Instant,
    origin: Option<&url::Origin>,
) -> Result<RangeSession, DirectError> {
    let mut sessions = vec![base];
    for _ in 1..INDEX_WORKERS.min(specs.len() - 1) {
        sessions.push(sessions[0].fork(cancel)?);
    }
    let stop = AtomicBool::new(false);
    let next = AtomicUsize::new(1);
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel::<Result<(usize, Prefix), DirectError>>(INDEX_WORKERS);
        let mut handles = Vec::new();
        let mut setup = Ok(());
        for mut session in sessions {
            let tx = tx.clone();
            let stop = &stop;
            let next = &next;
            match std::thread::Builder::new()
                .name("hls-index".into())
                .spawn_scoped(scope, move || {
                    while !stop.load(Ordering::Relaxed) {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(spec) = specs.get(i) else {
                            break;
                        };
                        let result =
                            fetch(&mut session, spec, stop, deadline, origin).map(|p| (i, p));
                        let failed = result.is_err();
                        if tx.send(result).is_err() || failed {
                            break;
                        }
                    }
                    session
                }) {
                Ok(handle) => handles.push(handle),
                Err(_) => {
                    setup = Err(DirectError::Connection);
                    break;
                }
            }
        }
        drop(tx);
        let result = setup.and_then(|()| {
            let mut pending = (0..specs.len())
                .map(|_| None)
                .collect::<Vec<Option<Prefix>>>();
            while ordered.parts.len() < specs.len() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DirectError::Superseded);
                }
                if Instant::now() >= deadline {
                    return Err(DirectError::PlaylistIndexTimeout);
                }
                match rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(Ok((i, part))) => {
                        if i < ordered.parts.len() || pending[i].replace(part).is_some() {
                            return Err(BAD);
                        }
                        while let Some(part) =
                            pending.get_mut(ordered.parts.len()).and_then(Option::take)
                        {
                            let spec = &specs[ordered.parts.len()];
                            ordered.append(spec, part)?;
                        }
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(DirectError::Connection)
                    }
                }
                feedback.send(ordered.parts.len(), ordered.prefixes, false);
            }
            Ok(())
        });
        // A blocked worker send or native request is now explicitly retired,
        // not detached. Drop the receiver before joining all sessions.
        stop.store(true, Ordering::Relaxed);
        drop(rx);
        let mut primary = None;
        for handle in handles {
            let session = handle.join().map_err(|_| DirectError::Connection)?;
            if primary.is_none() {
                primary = Some(session);
            }
        }
        result?;
        if cancel.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        primary.ok_or(DirectError::Connection)
    })
}

pub(super) fn load(
    session: RangeSession,
    response: RangeResponse,
    cancel: &AtomicBool,
    report: &mut impl FnMut(ExactProgress),
) -> Result<Arc<DirectMedia>, DirectError> {
    load_with_limit(session, response, cancel, report, INDEX_LIMIT)
}
pub(super) fn load_with_limit(
    mut session: RangeSession,
    response: RangeResponse,
    cancel: &AtomicBool,
    report: &mut impl FnMut(ExactProgress),
    budget: Duration,
) -> Result<Arc<DirectMedia>, DirectError> {
    let base = url_at(
        &session.target.url,
        session.target.url.as_str(),
        session.destination,
    )?;
    let manifest_len = raw_range_total(&response, 0, SAMPLE - 1)?;
    if manifest_len != response.bytes.len() as u64 {
        return Err(BAD);
    }
    // Master/child selection and validator rechecks share one deadline.
    // The media-only path keeps its original start, grammar and identity.
    let (plan, start, selected) = if master::is_master(&response.bytes) {
        let start = Instant::now();
        let deadline = start + budget;
        session.deadline = Some(deadline);
        let origin = base.origin();
        let master_stamp = master::ManifestStamp::capture(&base, &response)?;
        let variant = master::select(&response.bytes, &base, session.destination)?;
        // Local exact signed bundled runtime prerequisite, v7 only; no
        // generic decoder path. Same original index deadline/cancel.
        let runtime = audio_proof::RuntimePin::resolve()?;
        if cancel.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        if Instant::now() >= deadline {
            return Err(DirectError::PlaylistIndexTimeout);
        }
        let (child, length) = first(
            &mut session,
            variant.url,
            MANIFEST_LIMIT,
            cancel,
            deadline,
            Some(&origin),
        )?;
        if length != child.bytes.len() as u64 {
            return Err(BAD);
        }
        let child_url = session.target.url.clone();
        let child_stamp = master::ManifestStamp::capture(&child_url, &child)?;
        // Existing finite media-only grammar rejects nested masters, keys,
        // alternate tracks, live tags and discontinuities.
        if std::str::from_utf8(&child.bytes)
            .map_err(|_| BAD)?
            .contains(['{', '}'])
        {
            return Err(BAD);
        }
        let plan = parse(&child.bytes, &child_url, session.destination)?;
        master::same_origin(&plan.init, &origin)?;
        for spec in &plan.parts {
            master::same_origin(&spec.url, &origin)?;
        }
        (
            plan,
            start,
            Some((
                variant.descriptor,
                origin,
                master_stamp,
                child_stamp,
                runtime,
            )),
        )
    } else {
        (
            parse(&response.bytes, &base, session.destination)?,
            Instant::now(),
            None,
        )
    };
    let deadline = start + budget;
    session.deadline = Some(deadline);
    let origin = selected.as_ref().map(|(_, origin, _, _, _)| origin);
    let mut feedback = Feedback {
        start,
        last: start,
        total: plan.parts.len(),
        report,
    };
    feedback.send(0, 0, true);
    let (r, len) = first(
        &mut session,
        plan.init,
        MANIFEST_LIMIT,
        cancel,
        deadline,
        origin,
    )?;
    if len != r.bytes.len() as u64 {
        return Err(BAD);
    }
    let header = r.bytes;
    let mut ordered = if let Some((descriptor, _, _, _, runtime)) = &selected {
        OrderedIndex::for_master(&header, plan.parts.len(), *descriptor, runtime.clone())?
    } else {
        OrderedIndex::new(&header, plan.parts.len())?
    };
    // An invalid initial timeline/profile fails after the first fragment,
    // before parallel work starts. Small clips retain a single easy handle.
    let spec = plan.parts.first().ok_or(BAD)?;
    let part = fetch(&mut session, spec, cancel, deadline, origin)?;
    ordered.append(spec, part)?;
    feedback.send(ordered.parts.len(), ordered.prefixes, false);
    if plan.parts.len() > 16 {
        session = parallel_index(
            session,
            &plan.parts,
            &mut ordered,
            &mut feedback,
            cancel,
            deadline,
            origin,
        )?;
    } else {
        for spec in &plan.parts[1..] {
            let part = fetch(&mut session, spec, cancel, deadline, origin)?;
            ordered.append(spec, part)?;
            feedback.send(ordered.parts.len(), ordered.prefixes, false);
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DirectError::Superseded);
    }
    if Instant::now() >= deadline {
        return Err(DirectError::PlaylistIndexTimeout);
    }
    if let Some((_, origin, master_stamp, child_stamp, _)) = &selected {
        // Full exact master/child bytes and same strong validator, no
        // redirects or new selection, before any source lease.
        master_stamp.recheck(&mut session, origin, cancel, deadline)?;
        child_stamp.recheck(&mut session, origin, cancel, deadline)?;
    }
    let total = ordered.parts.len();
    let prefixes = ordered.prefixes;
    let result = ordered.finish(header, session)?;
    feedback.send(total, prefixes, true);
    if cancel.load(Ordering::Relaxed) {
        return Err(DirectError::Superseded);
    }
    Ok(result)
}

#[cfg(test)]
#[test]
fn w2_index_aggregate_bounds_reject_before_a_source_exists() {
    // Controlled reducer boundary, not a claim of downloading 32 GiB.
    let header = include_bytes!("../../../../tests/fixtures/hls-clear/init.mp4");
    let part = include_bytes!("../../../../tests/fixtures/hls-clear/part-0.m4s");
    let spec = PartSpec {
        url: Url::parse("https://owned.example/part.m4s").unwrap(),
        micros: 1_000_000,
        ms: 1000,
    };
    let prefix = || Prefix {
        url: spec.url.clone(),
        tag: "\"owned\"".into(),
        length: part.len() as u64,
        bytes: part[..part.len().min(PREFIX)].to_vec(),
    };
    let mut bytes_cap = OrderedIndex::new(header, LEGACY_PART_LIMIT + 1).unwrap();
    bytes_cap.prefixes = (PART_LIMIT * PREFIX) as u64;
    assert_eq!(bytes_cap.append(&spec, prefix()), Err(BAD));
    let mut virtual_cap = OrderedIndex::new(header, LEGACY_PART_LIMIT + 1).unwrap();
    virtual_cap.offset = MAX_MEDIA_LEN - 1;
    assert_eq!(virtual_cap.append(&spec, prefix()), Err(BAD));
}
