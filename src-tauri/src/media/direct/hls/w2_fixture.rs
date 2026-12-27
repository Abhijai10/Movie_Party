//! W2: deterministic owned-loopback clear media, never an external origin.
//! A six-second AVC/AAC fragment reuses the repository's generated pattern and
//! steady 440Hz test-tone packets. Only container sample tables/clocks and
//! (for the object boundary fixture) legal AVC filler NAL units change.
use super::*;
use crate::media::player::{LocalPlayer, MpvPlayer, PlayerState};
use std::{
    io::{BufReader, ErrorKind, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::atomic::AtomicUsize,
    thread,
};

const INIT: &[u8] = include_bytes!("../../../../tests/fixtures/hls-clear/av/init.mp4");
const PART: &[u8] = include_bytes!("../../../../tests/fixtures/hls-clear/av/part-0.m4s");
const ALTERNATE_PART: &[u8] = include_bytes!("../../../../tests/fixtures/hls-clear/av/part-1.m4s");
const SPEED: u64 = 1_250_000; // 10 Mbps aggregate origin payload
const VIDEO_TICKS: u64 = 144_000;
fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_be_bytes(b[p..p + 4].try_into().unwrap())
}
fn box_bytes(k: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend(k);
    out.extend(body);
    out
}
fn get_box<'a>(mut data: &'a [u8], key: &[u8; 4]) -> &'a [u8] {
    while !data.is_empty() {
        let n = u32_at(data, 0) as usize;
        assert!((8..=data.len()).contains(&n));
        if &data[4..8] == key {
            return &data[8..n];
        }
        data = &data[n..];
    }
    panic!("missing owned fixture box");
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

#[derive(Clone)]
struct Media {
    init: Vec<u8>,
    video: Vec<(Vec<u8>, u32, i32)>,
    audio: Vec<Vec<u8>>,
    scale: u64,
}
impl Media {
    fn new(fractional: bool) -> Self {
        Self::new_variant(fractional, false)
    }
    fn new_variant(fractional: bool, alternate: bool) -> Self {
        let part = if alternate { ALTERNATE_PART } else { PART };
        let mut init = INIT.to_vec();
        let mdhd = init.windows(4).position(|v| v == b"mdhd").unwrap();
        let scale = if fractional { 24_001 } else { 24_000 };
        assert_eq!(u32_at(&init, mdhd + 16), 600);
        init[mdhd + 16..mdhd + 20].copy_from_slice(&(scale as u32).to_be_bytes());
        let moof = get_box(part, b"moof");
        let v = get_box(moof, b"traf");
        let vlen = v.len() + 8;
        let mfhd_len = get_box(moof, b"mfhd").len() + 8;
        let a = get_box(&moof[mfhd_len + vlen..], b"traf");
        let vt = get_box(v, b"trun");
        let at = get_box(a, b"trun");
        assert_eq!(u32_at(vt, 0), 0x01000e01);
        assert_eq!(u32_at(at, 0), 0x00000201);
        let mut offset = u32_at(vt, 8) as usize;
        let mut video = Vec::new();
        assert_eq!(u32_at(vt, 4), 24);
        let (video_chunks, video_tail) = vt[12..].as_chunks::<12>();
        assert!(video_tail.is_empty());
        for p in video_chunks {
            let n = u32_at(p, 0) as usize;
            let cts = u32_at(p, 8) as i32 * 40;
            video.push((part[offset..offset + n].to_vec(), u32_at(p, 4), cts));
            offset += n;
        }
        assert_eq!(offset, u32_at(at, 8) as usize);
        let mut audio = Vec::new();
        let (audio_chunks, audio_tail) = at[12..].as_chunks::<4>();
        assert!(audio_tail.is_empty());
        for p in audio_chunks {
            let n = u32_at(p, 0) as usize;
            audio.push(part[offset..offset + n].to_vec());
            offset += n;
        }
        assert_eq!(offset, part.len());
        assert_eq!(audio.len(), 43);
        Self {
            init,
            video,
            audio,
            scale,
        }
    }

    fn audio_at(&self, i: u64) -> u64 {
        // Round cumulative rational clock once, not each fragment. Relative
        // AAC boundary error < half a packet even on a two-hour timeline.
        let den = self.scale * 1024;
        (i * VIDEO_TICKS * 44_100 + den / 2) / den
    }

    fn part(&self, i: usize, target_len: Option<usize>) -> Vec<u8> {
        let i = i as u64;
        let first_audio = self.audio_at(i);
        let last_audio = self.audio_at(i + 1);
        let audio: Vec<_> = (first_audio..last_audio)
            .map(|n| &self.audio[n as usize % self.audio.len()])
            .collect();
        let video: Vec<_> = (0..144).map(|n| &self.video[n % 24]).collect();
        let base_video_len: usize = video.iter().map(|v| v.0.len()).sum();
        let audio_len: usize = audio.iter().map(|a| a.len()).sum();

        let traf = |id: u32, time: u64, offset: u32, padding: usize| {
            let mut body = box_bytes(
                b"tfhd",
                &words(&[0x020008, id, if id == 1 { 1000 } else { 1024 }]),
            );
            let mut clock = words(&[0x01000000]);
            clock.extend(time.to_be_bytes());
            body.extend(box_bytes(b"tfdt", &clock));
            let mut run = if id == 1 {
                words(&[0x01000e01, video.len() as u32, offset])
            } else {
                words(&[0x00000201, audio.len() as u32, offset])
            };
            if id == 1 {
                for (n, (sample, flags, cts)) in video.iter().enumerate() {
                    let add = padding / 144 + usize::from(n < padding % 144);
                    run.extend(words(&[(sample.len() + add) as u32, *flags, *cts as u32]));
                }
            } else {
                for sample in &audio {
                    run.extend(words(&[sample.len() as u32]));
                }
            }
            body.extend(box_bytes(b"trun", &run));
            box_bytes(b"traf", &body)
        };
        let head = box_bytes(b"mfhd", &words(&[0, (i + 1) as u32]));
        let v0 = traf(1, i * VIDEO_TICKS, 0, 0);
        let a0 = traf(2, first_audio * 1024, 0, 0);
        let offset = 16 + head.len() + v0.len() + a0.len();
        let base_len = offset + base_video_len + audio_len;
        let padding = target_len.map_or(0, |n| n.checked_sub(base_len).unwrap());
        let mut moof = head;
        moof.extend(traf(1, i * VIDEO_TICKS, offset as u32, padding));
        moof.extend(traf(
            2,
            first_audio * 1024,
            (offset + base_video_len + padding) as u32,
            0,
        ));
        let mut out = box_bytes(b"moof", &moof);
        out.extend(((8 + base_video_len + padding + audio_len) as u32).to_be_bytes());
        out.extend(b"mdat");
        for (n, (sample, _, _)) in video.iter().enumerate() {
            out.extend(sample);
            let add = padding / 144 + usize::from(n < padding % 144);
            if add > 0 {
                // AVC sample lengths are 4-byte AVCC. Filler data is a
                // non-VCL NAL (type12, ff bytes, rbsp trailing 80).
                assert!(add >= 6);
                out.extend(((add - 4) as u32).to_be_bytes());
                out.push(12);
                out.resize(out.len() + add - 6, 0xff);
                out.push(0x80);
            }
        }
        for sample in audio {
            out.extend(sample);
        }
        assert_eq!(out.len(), base_len + padding);
        out
    }

    fn playlist(&self, count: usize, limit: Option<usize>) -> Vec<u8> {
        let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init.mp4\"\n");
        for i in 0..count {
            out.push_str(&format!(
                "#EXTINF:{:.6},\n{}.m4s\n",
                VIDEO_TICKS as f64 / self.scale as f64,
                i
            ));
        }
        let end = "#EXT-X-ENDLIST\n";
        if let Some(limit) = limit {
            let mut extra = limit.checked_sub(out.len() + end.len()).unwrap();
            while extra > 0 {
                let n = extra.min(2048);
                if n == 1 {
                    out.push('\n');
                } else {
                    out.push('#');
                    out.extend(std::iter::repeat_n('x', n - 2));
                    out.push('\n');
                }
                extra -= n;
            }
        }
        out.push_str(end);
        out.into_bytes()
    }
}

#[derive(Default)]
struct Counts {
    requests: AtomicUsize,
    bytes: AtomicUsize,
    connections: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    request_active: AtomicUsize,
    request_peak: AtomicUsize,
    expired_part128: AtomicUsize,
    multivariant_master_requests: AtomicUsize,
    multivariant_low_requests: AtomicUsize,
    multivariant_high_requests: AtomicUsize,
}
struct RequestGuard<'a>(&'a Counts);
impl Drop for RequestGuard<'_> {
    fn drop(&mut self) {
        self.0.request_active.fetch_sub(1, Ordering::Relaxed);
    }
}
pub(crate) struct Origin {
    addr: SocketAddr,
    counts: Arc<Counts>,
    stop: Arc<AtomicBool>,
    fault: Arc<AtomicUsize>, // 0 normal, 1 stall prefix, 2 changed validator, 3 expired range
    worker: Option<thread::JoinHandle<()>>,
}
impl Origin {
    pub(crate) fn new(
        count: usize,
        fractional: bool,
        rtt_ms: u64,
        manifest_len: Option<usize>,
        object_len: Option<usize>,
    ) -> Self {
        Self::new_variant(
            count,
            fractional,
            rtt_ms,
            manifest_len,
            object_len,
            false,
            None,
        )
    }
    pub(crate) fn alternate(count: usize) -> Self {
        Self::new_variant(count, false, 0, None, None, true, None)
    }
    fn new_variant(
        count: usize,
        fractional: bool,
        rtt_ms: u64,
        manifest_len: Option<usize>,
        object_len: Option<usize>,
        alternate: bool,
        declared_dimensions: Option<(u16, u16)>,
    ) -> Self {
        let mut media = Media::new_variant(fractional, alternate);
        if let Some((w, h)) = declared_dimensions {
            // Change only the generated avc1 sample-entry geometry, not
            // the actual 320x240 AVC configuration/packet pixels. The
            // normal generated fixture bytes never pass through this path.
            let expected = [1, 64, 0, 240];
            let entries: Vec<_> = media
                .init
                .windows(4)
                .enumerate()
                .filter(|(i, v)| *v == b"avc1" && media.init.get(i + 28..i + 32) == Some(&expected))
                .map(|(i, _)| i + 28)
                .collect();
            assert_eq!(entries.len(), 1);
            let at = entries[0];
            media.init[at..at + 2].copy_from_slice(&w.to_be_bytes());
            media.init[at + 2..at + 4].copy_from_slice(&h.to_be_bytes());
        }
        let media = Arc::new(media);
        let manifest = Arc::new(media.playlist(count, manifest_len));
        let high = object_len.map(|n| Arc::new(media.part(0, Some(n))));
        let accept = TcpListener::bind("127.0.0.1:0").unwrap();
        accept.set_nonblocking(true).unwrap();
        let addr = accept.local_addr().unwrap();
        let counts = Arc::new(Counts::default());
        let stop = Arc::new(AtomicBool::new(false));
        let fault = Arc::new(AtomicUsize::new(0));
        let (s, c, f) = (stop.clone(), counts.clone(), fault.clone());
        let pace = Arc::new(Mutex::new(Instant::now()));
        let worker = thread::spawn(move || {
            let mut jobs: Vec<thread::JoinHandle<()>> = Vec::new();
            while !s.load(Ordering::Relaxed) {
                let mut j = 0;
                while j < jobs.len() {
                    if jobs[j].is_finished() {
                        jobs.swap_remove(j).join().unwrap();
                    } else {
                        j += 1;
                    }
                }
                match accept.accept() {
                    Ok((socket, peer)) => {
                        assert!(peer.ip().is_loopback());
                        if jobs.len() >= 12 {
                            drop(socket);
                            continue;
                        }
                        c.connections.fetch_add(1, Ordering::Relaxed);
                        let (s, c, f, p, m, l, h) = (
                            s.clone(),
                            c.clone(),
                            f.clone(),
                            pace.clone(),
                            media.clone(),
                            manifest.clone(),
                            high.clone(),
                        );
                        jobs.push(thread::spawn(move || {
                            let active = c.active.fetch_add(1, Ordering::Relaxed) + 1;
                            c.peak.fetch_max(active, Ordering::Relaxed);
                            let _ =
                                serve(socket, &s, &c, &f, &p, &m, &l, h.as_deref(), count, rtt_ms);
                            c.active.fetch_sub(1, Ordering::Relaxed);
                        }));
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => panic!("owned W2 loopback: {e}"),
                }
            }
            for job in jobs {
                job.join().unwrap();
            }
        });
        Self {
            addr,
            counts,
            stop,
            fault,
            worker: Some(worker),
        }
    }
    pub(crate) fn url(&self) -> String {
        format!("http://{}/clip.m3u8", self.addr)
    }
    pub(crate) fn multivariant_master_url(&self, reverse: bool) -> String {
        let name = if reverse {
            "master-reversed.m3u8"
        } else {
            "master-owned.m3u8"
        };
        format!("http://{}/{}", self.addr, name)
    }
    fn multivariant_child_url(&self, high: bool) -> String {
        let name = if high {
            "high/vod.m3u8"
        } else {
            "low/vod.m3u8"
        };
        format!("http://{}/{}", self.addr, name)
    }
    pub(crate) fn multivariant_counts(&self) -> (usize, usize, usize) {
        (
            self.counts
                .multivariant_master_requests
                .load(Ordering::Relaxed),
            self.counts
                .multivariant_low_requests
                .load(Ordering::Relaxed),
            self.counts
                .multivariant_high_requests
                .load(Ordering::Relaxed),
        )
    }
    pub(crate) fn set_multivariant_fault(&self, mode: usize) {
        assert!((10..=23).contains(&mode));
        self.fault.store(mode, Ordering::Relaxed);
    }
    pub(crate) fn route(&self) -> Destination {
        Destination::fixture(self.addr)
    }
    pub(crate) fn stats(&self) -> (usize, usize, usize, usize, usize, usize, usize) {
        let get = |v: &AtomicUsize| v.load(Ordering::Relaxed);
        (
            get(&self.counts.requests),
            get(&self.counts.bytes),
            get(&self.counts.connections),
            get(&self.counts.active),
            get(&self.counts.peak),
            get(&self.counts.request_active),
            get(&self.counts.request_peak),
        )
    }
}
impl Drop for Origin {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
        assert_eq!(self.stats().3, 0);
        assert_eq!(self.stats().5, 0);
    }
}
fn wait_until(until: Instant, stop: &AtomicBool) -> std::io::Result<()> {
    while Instant::now() < until {
        if stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                ErrorKind::Interrupted,
                "fixture retired",
            ));
        }
        thread::sleep(
            until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(8)),
        );
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn serve(
    mut sock: TcpStream,
    stop: &AtomicBool,
    c: &Counts,
    fault: &AtomicUsize,
    pace: &Mutex<Instant>,
    media: &Media,
    manifest: &[u8],
    high: Option<&Vec<u8>>,
    count: usize,
    rtt_ms: u64,
) -> std::io::Result<()> {
    sock.set_nonblocking(false)?;
    sock.set_nodelay(true)?;
    sock.set_read_timeout(Some(Duration::from_secs(1)))?;
    sock.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut rd = BufReader::new(sock.try_clone()?);
    while !stop.load(Ordering::Relaxed) {
        let mut line = String::new();
        if rd.read_line(&mut line)? == 0 {
            break;
        }
        let path = line
            .split_ascii_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_owned();
        let mut bounds = None;
        let mut validator = None;
        loop {
            line.clear();
            if rd.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if line == "\r\n" {
                break;
            }
            if let Some((n, v)) = line.split_once(':') {
                if n.eq_ignore_ascii_case("range") {
                    bounds = v
                        .trim()
                        .strip_prefix("bytes=")
                        .and_then(|v| v.split_once('-'))
                        .and_then(|(a, b)| a.parse::<usize>().ok().zip(b.parse::<usize>().ok()));
                }
                if n.eq_ignore_ascii_case("if-match") {
                    validator = Some(v.trim().to_owned());
                }
            }
        }
        c.requests.fetch_add(1, Ordering::Relaxed);
        c.request_peak.fetch_max(
            c.request_active.fetch_add(1, Ordering::Relaxed) + 1,
            Ordering::Relaxed,
        );
        let _request = RequestGuard(c);
        // Test-only same-origin owned master/child routing. Existing paths
        // retain their original resource and counters.
        let (variant, resource) = if let Some(s) = path.strip_prefix("/low/") {
            c.multivariant_low_requests.fetch_add(1, Ordering::Relaxed);
            (1, Some(s))
        } else if let Some(s) = path.strip_prefix("/high/") {
            c.multivariant_high_requests.fetch_add(1, Ordering::Relaxed);
            (2, Some(s))
        } else {
            (0, path.strip_prefix('/'))
        };
        if matches!(
            path.as_str(),
            "/master-owned.m3u8" | "/master-reversed.m3u8"
        ) {
            c.multivariant_master_requests
                .fetch_add(1, Ordering::Relaxed);
        }
        let index = resource
            .and_then(|s| s.strip_suffix(".m4s"))
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|i| *i < count);
        let mode = fault.load(Ordering::Relaxed);
        let is_master = matches!(
            path.as_str(),
            "/master-owned.m3u8" | "/master-reversed.m3u8"
        );
        if mode == 10 && is_master && validator.is_some() {
            return sock.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        if mode == 12 && path == "/low/vod.m3u8" {
            // Different origin, even though both are loopback; never contact it.
            return sock.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/rejected.m3u8\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        if mode == 19 && path == "/low/vod.m3u8" {
            wait_until(Instant::now() + Duration::from_secs(20), stop)?;
        }
        let object;
        let (mime, data) = match path.as_str() {
            "/clip.m3u8" if fault.load(Ordering::Relaxed) == 7 => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-STREAM-INF:BANDWIDTH=400000,CODECS=\"avc1.42e01e,mp4a.40.2\"\nchosen.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=800000,CODECS=\"avc1.42e01e,mp4a.40.2\"\nother.m3u8\n".as_slice()),
            "/clip.m3u8" | "/without-extension" => ("application/vnd.apple.mpegurl", manifest),
            // Real generated AVC High-profile 64000d/AAC-LC 40.2, 320x240.
            // The higher-bandwidth branch uses legal AVC filler in the
            // exact owned packets; no alternate external media/network.
            "/master-owned.m3u8" => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nhigh/vod.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nlow/vod.m3u8\n".as_slice()),
            "/master-reversed.m3u8" => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nlow/vod.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nhigh/vod.m3u8\n".as_slice()),
            "/low/vod.m3u8" if mode == 15 => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nhigh/vod.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=320x240,CODECS=\"avc1.64000d,mp4a.40.2\"\nlow/vod.m3u8\n".as_slice()),
            "/low/vod.m3u8" if mode == 18 => ("application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"http://127.0.0.1:1/init.mp4\"\n#EXTINF:6.000000,\n0.m4s\n#EXT-X-ENDLIST\n".as_slice()),
            "/low/vod.m3u8" | "/high/vod.m3u8" => ("application/vnd.apple.mpegurl", manifest),
            "/low/init.mp4" | "/high/init.mp4" => ("video/mp4", media.init.as_slice()),
            "/init.mp4" => ("video/mp4", media.init.as_slice()),
            "/fixture.mp4" => ("video/mp4", crate::media::direct::fixtures::Origin::CLIP),
            "/fixture.webm" => ("video/webm", crate::media::direct::fixtures::Origin::WEBM),
            _ if index.is_some() => {
                let i = index.unwrap();
                if variant == 1 && mode == 22 {
                    // Keep the owned muxed stream structurally valid, but
                    // replace the first actual selected raw AAC packet with
                    // the C43 native decoder's truncated negative.
                    let mut corrupt=(*media).clone();
                    corrupt.audio[0]=vec![0];
                    object=corrupt.part(i,None);
                    ("video/iso.segment",object.as_slice())
                } else if variant == 1 && mode == 23 {
                    // First audio packet deliberately beyond the validated
                    // 16KiB prefix; no native cache yet in the absence gate.
                    object=media.part(i,Some(600_000));
                    ("video/iso.segment",object.as_slice())
                } else if variant == 2 {
                    object = media.part(i, Some(600_000));
                    ("video/iso.segment", object.as_slice())
                } else if let Some(high) = high.filter(|_| i == 0) {
                    ("video/iso.segment", high.as_slice())
                } else {
                    object = media.part(i, None);
                    ("video/iso.segment", object.as_slice())
                }
            }
            _ => {
                return sock.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
            }
        };
        let changed;
        let data = if (mode == 11 && path == "/low/vod.m3u8" && validator.is_some())
            || (mode == 17 && is_master && validator.is_some())
        {
            let mut bytes = data.to_vec();
            let at = bytes
                .windows(16)
                .position(|v| v == b"#EXT-X-VERSION:7")
                .unwrap()
                + 15;
            bytes[at] = b'6'; // valid syntax, identical length and ETag, different bytes
            changed = bytes;
            changed.as_slice()
        } else if mode == 13 && path == "/low/init.mp4" {
            let mut bytes = data.to_vec();
            let at = bytes.windows(4).position(|v| v == b"avcC").unwrap() + 5;
            bytes[at] ^= 1; // actual selected AVC profile mismatch
            changed = bytes;
            changed.as_slice()
        } else if mode == 23 && is_master {
            let text = std::str::from_utf8(data).unwrap();
            // Exact selected rate400k->800k, alternate800k->1600k.
            changed = text
                .replace("BANDWIDTH=800000", "BANDWIDTH=1600000")
                .replace("BANDWIDTH=400000", "BANDWIDTH=800000")
                .into_bytes();
            changed.as_slice()
        } else if (mode == 14 || mode == 21) && is_master {
            let mut bytes = data.to_vec();
            let at = bytes
                .windows(16)
                .position(|v| v == b"BANDWIDTH=400000")
                .unwrap()
                + 10;
            if mode == 14 {
                bytes[at..at + 6].copy_from_slice(b"000001"); // measured bitrate exceeds declared bound
            } else {
                bytes[at + 5] = b'1'; // valid distinct canonical descriptor, same bytes/timing
            }
            changed = bytes;
            changed.as_slice()
        } else {
            data
        };
        if index == Some(18) && (mode == 5 || mode == 6) {
            return sock.write_all(if mode == 5 {
                b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            });
        }
        if (index == Some(0) && mode == 1) || (index == Some(10) && mode == 4) {
            wait_until(Instant::now() + Duration::from_secs(20), stop)?;
        }
        if index == Some(128) && validator.is_some() && mode == 8 {
            c.expired_part128.fetch_add(1, Ordering::Relaxed);
            eprintln!("W2 actual conditional fragment 128 received HTTP 410 Gone");
            return sock
                .write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        if index == Some(0) && validator.is_some() && (mode == 2 || mode == 3) {
            return sock.write_all(if mode==2 {b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"}else{b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"});
        }
        if validator
            .as_deref()
            .is_some_and(|tag| tag != "\"owned-w2\"")
        {
            return sock.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        wait_until(Instant::now() + Duration::from_millis(rtt_ms), stop)?;
        let (a, b) = bounds.expect("native guarded request must be range");
        let b = b.min(data.len() - 1);
        if a > b {
            return sock.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        let data_len = b - a + 1;
        let trace =
            std::env::var_os("MP_W2_READ_TRACE").is_some() && index.is_some_and(|i| i + 2 >= count);
        let t = Instant::now();
        if trace {
            eprintln!(
                "W2 origin tail range start part={} range={a}-{b} length={}",
                index.unwrap(),
                data.len()
            );
        }
        let tag = if mode == 16 && is_master {
            "W/\"owned-w2\""
        } else {
            "\"owned-w2\""
        };
        write!(sock,"HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {data_len}\r\nContent-Range: bytes {a}-{b}/{}\r\nETag: {tag}\r\nConnection: keep-alive\r\n\r\n",data.len())?;
        for chunk in data[a..=b].chunks(16 * 1024) {
            if rtt_ms > 0 {
                let end = {
                    let mut next = pace.lock().unwrap();
                    let at = (*next).max(Instant::now())
                        + Duration::from_micros((chunk.len() as u64 * 1_000_000).div_ceil(SPEED));
                    *next = at;
                    at
                };
                wait_until(end, stop)?;
            }
            sock.write_all(chunk)?;
            c.bytes.fetch_add(chunk.len(), Ordering::Relaxed);
        }
        if trace {
            eprintln!(
                "W2 origin tail range complete part={} body={data_len} ms={}",
                index.unwrap(),
                t.elapsed().as_millis()
            );
        }
    }
    Ok(())
}

fn peak_rss() -> i64 {
    let mut r = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, r.as_mut_ptr()) },
        0
    );
    unsafe { r.assume_init() }.ru_maxrss
}
fn decode(media: Arc<DirectMedia>, started: Instant) -> u64 {
    let audio_rate = if media.format() == DirectFormat::WebM {
        "48000"
    } else {
        "44100"
    };
    let mut p = MpvPlayer::prepare_direct(media.clone()).expect("actual owned native preroll");
    let frame = started.elapsed().as_millis();
    p.set_volume(0.0).unwrap();
    p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
        .unwrap();
    let duration = p.duration().unwrap();
    assert!(
        media.timeline_matches(duration),
        "actual duration {duration}"
    );
    assert_eq!(p.video_height(), Some(240));
    assert_eq!(p.tracks().unwrap().audio.len(), 1);
    let mut seeks = Vec::new();
    for target in [1_000, duration / 2, duration - 300] {
        let t = Instant::now();
        if std::env::var_os("MP_W2_CURRENT_FRAME_TRACE").is_some() {
            eprintln!("W2 exact single fragment seek target={target}, before={:?}, seekable={:?}, raw={:?}, epoch={}",p.snapshot().state,p.property_text("seekable"),p.property_text("time-pos"),p.native_frame_epoch());
        }
        p.verify_direct_seek(target).unwrap();
        let pos = p.snapshot().position_ms;
        assert!(pos.abs_diff(target) <= 150);
        seeks.push((target, pos, t.elapsed().as_millis()));
    }
    p.verify_direct_seek(1000).unwrap();
    p.play().unwrap();
    let t = Instant::now();
    let mut frames = 0;
    while t.elapsed() < Duration::from_millis(650) {
        frames += usize::from(p.render_next_frame().is_some());
        assert_ne!(p.snapshot().state, PlayerState::Error);
        thread::sleep(Duration::from_millis(15));
    }
    assert!(frames > 4);
    assert_eq!(
        p.property_text("audio-params/samplerate").as_deref(),
        Some(audio_rate)
    );
    let final_pos = p.snapshot().position_ms;
    assert!(final_pos >= 1400);
    p.close();
    eprintln!("W2 decode duration={duration}ms first-frame={frame}ms seeks={seeks:?} frames={frames} observedClock={final_pos} audioRate={audio_rate} muted");
    duration
}

#[test]
fn w2_fixture_continuous_rational_timeline() {
    for frac in [false, true] {
        let media = Media::new(frac);
        let mut timeline = Timeline::from_init(&media.init).unwrap();
        for i in 0..1200 {
            let p = media.part(i, None);
            timeline
                .segment(&p[..PREFIX], p.len() as u64, 6000)
                .unwrap();
        }
        assert_eq!(
            timeline.video_clock(),
            (media.scale as u32, 1200 * VIDEO_TICKS)
        );
    }
}

// Current candidate measurements are deliberately separate from the archived,
// hash-frozen old-profile baseline. No failing decoder is swallowed here.
fn probe_index(origin: &Origin, count: usize) -> Arc<DirectMedia> {
    let start = Instant::now();
    let processes = RANGE_SUBPROCESSES.load(Ordering::Relaxed);
    let mut progress = Vec::new();
    let result = DirectMedia::probe_reporting(
        &origin.url(),
        origin.route(),
        None,
        &AtomicBool::new(false),
        |p| progress.push(p),
    )
    .unwrap();
    assert_eq!(
        progress.first().unwrap().playlist_index,
        Some([0, count as u16])
    );
    assert_eq!(
        progress.last().unwrap().playlist_index,
        Some([count as u16, count as u16])
    );
    assert!(progress
        .windows(2)
        .all(|v| v[0].playlist_index.unwrap()[0] <= v[1].playlist_index.unwrap()[0]));
    assert!(progress
        .iter()
        .all(|v| v.verified_bytes <= (PART_LIMIT * PREFIX) as u64));
    assert_eq!(origin.stats().0, count + 2);
    assert_eq!(RANGE_SUBPROCESSES.load(Ordering::Relaxed), processes);
    assert_eq!(
        serde_json::to_value(progress.last().unwrap()).unwrap()["playlistIndex"],
        serde_json::json!([count, count])
    );
    if count == 1200 {
        if let Some(path) = std::env::var_os("MP_W2_PROGRESS_CAPTURE") {
            std::fs::write(path, serde_json::to_vec(&progress).unwrap()).unwrap();
        }
    }
    assert!(origin.stats().4 <= INDEX_WORKERS);
    assert!(!result.identity(6000).is_exact());
    assert_eq!(
        result.identity(6000).version,
        if count <= LEGACY_PART_LIMIT {
            DIRECT_HLS_VERSION
        } else {
            DIRECT_HLS_LONG_VERSION
        }
    );
    eprintln!("W2 candidate complete index count={count}, admission={}ms requests/bytes/sockets/active/peak/activeReq/peakReq={:?}, progress={} first={:?} last={:?}, peakRSS={}",start.elapsed().as_millis(),origin.stats(),progress.len(),progress.first().unwrap(),progress.last().unwrap(),peak_rss());
    result
}

// Same generated one-part media and unchanged native decode/seek oracle as
// the boundary test. Execute each independent comparator even if the other
// fails. Trace is explicit, isolated, and test-only.
#[test]
fn w2_single_fragment_frame_trace_ordinary() {
    let o = Origin::new(1, false, 0, None, None);
    let started = Instant::now();
    let media = probe_index(&o, 1);
    assert_eq!(decode(media, started), 6000);
}
#[test]
fn w2_single_fragment_frame_trace_padded_manifest() {
    let o = Origin::new(1, false, 0, Some(MANIFEST_LIMIT), None);
    let started = Instant::now();
    let media = probe_index(&o, 1);
    assert_eq!(decode(media, started), 6000);
}

#[test]
fn w2_native_geometry_mismatch_refuses_before_admission() {
    // A checked finite playlist is not enough: native actual dimensions
    // must agree with its exact init. No old owner or frame is published.
    let bad = Origin::new_variant(1, false, 0, None, None, false, Some((640, 360)));
    let media = probe_index(&bad, 1);
    assert_eq!(media.hls_render_dimensions(), Some((640, 360)));
    assert!(matches!(
        MpvPlayer::prepare_direct(media.clone()),
        Err(DirectError::HlsGeometry)
    ));
    assert_eq!(media.failure(), Some(DirectError::HlsGeometry));
    // Independent correctly declared source remains usable, not a sticky
    // failure on the whole engine.
    let good = Origin::new(1, false, 0, None, None);
    let normal = probe_index(&good, 1);
    assert_eq!(normal.hls_render_dimensions(), Some((320, 240)));
    assert_eq!(decode(normal, Instant::now()), 6000);
    eprintln!("W2 actual native mismatch typed HlsGeometry before readiness; independent exact same generated 320x240 source decoded.");
}

#[test]
fn w2_current_boundaries_decode_and_profile_refusal() {
    for (count, manifest_len, object_len) in [
        (1, None, None),
        (256, None, None),
        (257, None, None),
        (2048, None, None),
        (2049, None, None),
        (1, Some(MANIFEST_LIMIT), None),
        (1, Some(MANIFEST_LIMIT + 1), None),
        (1, None, Some(OBJECT_LIMIT as usize)),
        (1, None, Some(OBJECT_LIMIT as usize + 1)),
    ] {
        let o = Origin::new(count, false, 0, manifest_len, object_len);
        let started = Instant::now();
        let reject = count > PART_LIMIT
            || manifest_len == Some(MANIFEST_LIMIT + 1)
            || object_len == Some(OBJECT_LIMIT as usize + 1);
        if reject {
            assert_eq!(
                DirectMedia::probe(&o.url(), o.route()).err(),
                Some(DirectError::Hls)
            );
            assert_eq!(o.stats().0, if object_len.is_some() { 3 } else { 1 });
        } else {
            let media = probe_index(&o, count);
            let duration = decode(media, started);
            assert_eq!(duration, count as u64 * 6000);
        }
        eprintln!("W2 candidate boundary n={count} manifest={manifest_len:?} object={object_len:?} reject={reject} stats={:?} elapsed={}ms RSS={}",o.stats(),started.elapsed().as_millis(),peak_rss());
    }
    let o = Origin::new(6, false, 0, None, None);
    o.fault.store(7, Ordering::Relaxed);
    assert_eq!(
        DirectMedia::probe(&o.url(), o.route()).err(),
        Some(DirectError::Hls)
    );
    assert_eq!(o.stats().0, 1, "multivariant master is not dereferenced");
    o.fault.store(0, Ordering::Relaxed);
    let raw = format!(
        "http://{}/without-extension#sha256={}",
        o.addr,
        "a".repeat(64)
    );
    assert_eq!(
        DirectMedia::probe(&raw, o.route()).err(),
        Some(DirectError::PlaylistDigest)
    );
    assert_eq!(
        o.stats().0,
        2,
        "explicit digest discovered playlist; no prefixes/fallback"
    );
}

// Controlled two clear renditions are independently real, not mocked.
// Both share the exact generated movie timeline/geometry/audio and have
// distinct encoded byte lengths. This is the pre-existing media-path control.
#[test]
fn w2_multivariant_owned_two_valid_renditions_control() {
    let o = Origin::new(1, false, 0, None, None);
    let low_start = Instant::now();
    let low = DirectMedia::probe(&o.multivariant_child_url(false), o.route()).unwrap();
    let high_start = Instant::now();
    let high = DirectMedia::probe(&o.multivariant_child_url(true), o.route()).unwrap();
    let low_id = low.identity(6000);
    let high_id = high.identity(6000);
    assert_eq!(low_id.version, DIRECT_HLS_VERSION);
    assert_eq!(high_id.version, DIRECT_HLS_VERSION);
    assert!(!low_id.matches(&high_id));
    assert!(high.length() > low.length());
    assert_eq!(decode(low, low_start), 6000);
    assert_eq!(decode(high, high_start), 6000);
    let counts = o.multivariant_counts();
    assert_eq!(counts.0, 0);
    assert!(counts.1 > 0 && counts.2 > 0);
    eprintln!("W2 owned real two compatible renditions control: 6000ms each, distinct sampled bytes, actual audio/video seek; requests={counts:?}");
}

// Required positive master test. Both owned origins are independently
// exercised before asserting, and the unchosen rendition must never be
// requested. C38 is expected red before either child is dereferenced.
#[test]
fn w2_multivariant_owned_master_deterministic_lowest_before_ready() {
    let a = Origin::new(1, false, 0, None, None);
    let b = Origin::new(1, false, 0, None, None);
    let started_a = Instant::now();
    let ra = DirectMedia::probe(&a.multivariant_master_url(false), a.route());
    let started_b = Instant::now();
    let rb = DirectMedia::probe(&b.multivariant_master_url(true), b.route());
    eprintln!("W2 owned master baseline: reversed order A error={:?} requests={:?}; B error={:?} requests={:?}",ra.as_ref().err(),a.multivariant_counts(),rb.as_ref().err(),b.multivariant_counts());
    assert!(
        ra.is_ok() && rb.is_ok(),
        "required deterministic clear muxed multivariant admission is missing"
    );
    let ma = ra.unwrap();
    let mb = rb.unwrap();
    let ia = ma.identity(6000);
    let ib = mb.identity(6000);
    assert_eq!(ia.version, 7);
    assert_eq!(ib.version, 7);
    assert!(
        ia.matches(&ib),
        "chosen rendition identity must ignore list order"
    );
    assert!(!ia.is_exact());
    assert_eq!(decode(ma, started_a), 6000);
    assert_eq!(decode(mb, started_b), 6000);
    for c in [a.multivariant_counts(), b.multivariant_counts()] {
        // One complete master fetch and one complete conditional recheck.
        assert_eq!(c.0, 2);
        assert!(c.1 > 0);
        assert_eq!(c.2, 0, "unchosen high rendition must never be fetched");
    }
}

// Causal diagnostic only: inspect one actual selected v7 source at the
// same genuine paused preroll point as the original runtime RED. No Play,
// seek, player option/write, extra frame, retry or changed production check.
#[test]
fn w2_multivariant_owned_paused_native_audio_causal_capture() {
    let origin = Origin::new(1, false, 0, None, None);
    let source =
        DirectMedia::probe(&origin.multivariant_master_url(false), origin.route()).unwrap();
    assert_eq!(source.identity(6000).version, DIRECT_HLS_MASTER_VERSION);
    let expected = source.hls_master_audio_rate().unwrap();
    let mut player = MpvPlayer::prepare_direct(source.clone()).unwrap();
    // Keep the original runtime's native query order: tracks then actual
    // audio-params, then current-frame proof. Extra metadata is read after.
    let before = player.native_frame_proven();
    assert!(before);
    let position_before = player.snapshot().position_ms;
    let epoch_before = player.native_frame_epoch();
    let tracks = player.tracks().unwrap();
    let count = tracks.audio.len();
    let selected = tracks
        .audio
        .first()
        .is_some_and(|track| tracks.selected_audio == Some(track.id));
    let track_aac = tracks
        .audio
        .first()
        .and_then(|t| t.codec.as_deref())
        .is_some_and(|c| c.eq_ignore_ascii_case("aac"));
    let number = |k: &str| player.property_text(k).and_then(|v| v.parse::<u32>().ok());
    let decoded_rate = number("audio-params/samplerate");
    let guard_frame = player.native_frame_proven();
    let output_rate = number("audio-out-params/samplerate");
    let demux_rate = number("current-tracks/audio/demux-samplerate");
    let current_codec_aac = player
        .property_text("audio-codec-name")
        .is_some_and(|c| c.eq_ignore_ascii_case("aac"));
    let after = player.native_frame_proven();
    let paused_after = player.property_text("pause").as_deref() == Some("yes");
    let seeking_after = player.property_text("seeking").as_deref() == Some("no");
    let epoch_after = player.native_frame_epoch();
    let position_after = player.snapshot().position_ms;
    eprintln!("W2 v7 paused audio gate causal: expected_rate={expected} audio_count={count} selected={selected} track_aac={track_aac} decoded_rate={decoded_rate:?} output_rate={output_rate:?} demux_rate={demux_rate:?} decoder_codec_aac={current_codec_aac} real_frame_before={before} original_guard_frame={guard_frame} real_frame_after={after} paused_after={paused_after} seeking_false_after={seeking_after} same_epoch={} same_position={} original_guard_pass={}", epoch_before == epoch_after, position_before == position_after, count == 1 && decoded_rate == Some(expected) && guard_frame);
    // Evidence-only diagnostic succeeds when the observation is from the
    // same proven paused source/frame. Do not assert or change the actual
    // failed shipping pre-publication audio guard here.
    assert!(after && paused_after && seeking_after);
    assert_eq!(epoch_before, epoch_after);
    assert_eq!(position_before, position_after);
    assert_eq!(origin.multivariant_counts().0, 2);
    assert_eq!(origin.multivariant_counts().2, 0);
    player.close();
}

// C42 diagnostic only: one explicit selection of the sole actual AAC track
// while the same genuine current video frame is paused. Keep the original
// 12-second initial-preroll deadline, never Play/seek or render a substitute.
#[test]
fn w2_multivariant_owned_paused_unique_aid_causal_capture() {
    let origin = Origin::new(1, false, 0, None, None);
    let source =
        DirectMedia::probe(&origin.multivariant_master_url(false), origin.route()).unwrap();
    assert_eq!(source.identity(6000).version, DIRECT_HLS_MASTER_VERSION);
    let expected = source.hls_master_audio_rate().unwrap();
    // This is conservative: the original preparation's internal deadline
    // starts after load_current_media; count from before preparation here.
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut player = MpvPlayer::prepare_direct(source).unwrap();
    assert!(Instant::now() < deadline && player.native_frame_proven());
    let tracks = player.tracks().unwrap();
    assert_eq!(tracks.audio.len(), 1);
    let track = &tracks.audio[0];
    assert!(track
        .codec
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case("aac")));
    let id = track.id;
    let initial_selected = tracks.selected_audio == Some(id);
    let initial_rate = player
        .property_text("audio-params/samplerate")
        .and_then(|v| v.parse::<u32>().ok());
    let initial_guard = initial_rate == Some(expected) && player.native_frame_proven();
    assert!(
        !initial_guard,
        "no causal correction when original guard already passes"
    );
    assert_eq!(player.property_text("pause").as_deref(), Some("yes"));
    assert_eq!(player.property_text("seeking").as_deref(), Some("no"));
    let position = player.snapshot().position_ms;
    let raw_position = player.property_text("time-pos").unwrap();
    let epoch = player.native_frame_epoch();
    let requests = origin.multivariant_counts();
    // The sole permitted intervention: same existing file-local track ID,
    // not an output driver, unpause, seek, timeout extension or new source.
    let selected_started = Instant::now();
    let setter_ok = player
        .set_properties(&[("aid".into(), id.to_string())])
        .is_ok();
    let until = deadline.min(selected_started + Duration::from_millis(1000));
    let mut observations = 0;
    let (selected, decoded_rate, frame_same, paused, not_seeking, clock_same) = loop {
        let tracks = player.tracks().unwrap();
        let selected = tracks.audio.len() == 1
            && tracks.selected_audio == Some(id)
            && tracks.audio[0].id == id
            && tracks.audio[0]
                .codec
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("aac"));
        let decoded_rate = player
            .property_text("audio-params/samplerate")
            .and_then(|v| v.parse::<u32>().ok());
        let frame_same = player.native_frame_proven() && player.native_frame_epoch() == epoch;
        let paused = player.property_text("pause").as_deref() == Some("yes");
        let not_seeking = player.property_text("seeking").as_deref() == Some("no");
        let clock_same = player.snapshot().position_ms == position
            && player.property_text("time-pos").as_deref() == Some(raw_position.as_str());
        observations += 1;
        if !setter_ok
            || !frame_same
            || !paused
            || !not_seeking
            || !clock_same
            || (selected && decoded_rate == Some(expected))
            || Instant::now() >= until
        {
            break (
                selected,
                decoded_rate,
                frame_same,
                paused,
                not_seeking,
                clock_same,
            );
        }
        thread::sleep(
            Duration::from_millis(20).min(until.saturating_duration_since(Instant::now())),
        );
    };
    let after_requests = origin.multivariant_counts();
    let within_deadline = Instant::now() <= deadline;
    let accepted = setter_ok
        && selected
        && decoded_rate == Some(expected)
        && frame_same
        && paused
        && not_seeking
        && clock_same
        && within_deadline;
    eprintln!("W2 v7 one unique aid paused causal: expected_rate={expected} initial_selected={initial_selected} initial_rate={initial_rate:?} original_guard={initial_guard} setter_ok={setter_ok} selected={selected} decoded_rate={decoded_rate:?} frame_same={frame_same} paused={paused} seeking_false={not_seeking} clock_same={clock_same} deadline_ok={within_deadline} observations={observations} elapsed_ms={} requests_before={requests:?} requests_after={after_requests:?} actual_audio_proven={accepted}", selected_started.elapsed().as_millis());
    // Diagnostic completion is not a product pass or claim of decoded audio.
    // Preserve a genuine negative outcome rather than forcing a second aid.
    assert_eq!(after_requests.0, 2);
    assert_eq!(after_requests.2, 0);
    player.close();
}

// Test-only isolated bundled AAC decoder proof. This does NOT create a room
// player, open an audio output, play, seek, use a URL or change shipping code.
mod c43_owned_aac_probe {
    use super::*;
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr;

    // Public AVBufferRef prefix only, pinned exact bundled libavutil60.26.100.
    // Do not allocate or mutate this library-owned structure or assume its
    // total size. Returned reference remains borrowed from the live AVFrame.
    #[repr(C)]
    struct BufferRefPrefix {
        buffer: *mut c_void,
        data: *mut u8,
        size: usize,
    }
    type Opaque = *mut c_void;
    type FreeOpaque = unsafe extern "C" fn(*mut Opaque);
    struct Fns {
        context_free: FreeOpaque,
        packet_free: FreeOpaque,
        frame_free: FreeOpaque,
        free: unsafe extern "C" fn(Opaque),
    }
    struct Owned<'a> {
        f: &'a Fns,
        context: Opaque,
        packet: Opaque,
        frame: Opaque,
        unowned: Opaque,
    }
    impl Drop for Owned<'_> {
        fn drop(&mut self) {
            // av_packet_from_data takes ownership ONLY after success. FFmpeg
            // alloc/free APIs release all objects; never Rust free/deref PCM.
            unsafe {
                if !self.unowned.is_null() {
                    (self.f.free)(self.unowned);
                }
                if !self.packet.is_null() {
                    (self.f.packet_free)(&mut self.packet);
                }
                if !self.frame.is_null() {
                    (self.f.frame_free)(&mut self.frame);
                }
                if !self.context.is_null() {
                    (self.f.context_free)(&mut self.context);
                }
            }
        }
    }
    #[derive(Debug)]
    struct Observation {
        send: c_int,
        receive: Option<c_int>,
        actual_decoder_rate: Option<i64>,
        pcm_buffer_bytes: usize,
    }
    fn decode_one(
        au: &[u8],
        codec_lib: &libloading::Library,
        util_lib: &libloading::Library,
    ) -> Observation {
        // Input is a single complete ADTS-framed owned raw AAC packet; no
        // other decoder, flush, retries, file IO, room state or audio output.
        assert!((8..=8191).contains(&au.len()));
        macro_rules! symbol {
            ($lib:expr, $name:literal, $t:ty) => {{
                unsafe { *$lib.get::<$t>(concat!($name, "\0").as_bytes()).unwrap() }
            }};
        }
        let codec_version = symbol!(codec_lib, "avcodec_version", unsafe extern "C" fn() -> u32);
        let util_version = symbol!(util_lib, "avutil_version", unsafe extern "C" fn() -> u32);
        assert_eq!(unsafe { codec_version() }, (62 << 16) | (28 << 8) | 100);
        assert_eq!(unsafe { util_version() }, (60 << 16) | (26 << 8) | 100);
        let codec_find = symbol!(
            codec_lib,
            "avcodec_find_decoder_by_name",
            unsafe extern "C" fn(*const c_char) -> Opaque
        );
        let alloc_context = symbol!(
            codec_lib,
            "avcodec_alloc_context3",
            unsafe extern "C" fn(Opaque) -> Opaque
        );
        let open_context = symbol!(
            codec_lib,
            "avcodec_open2",
            unsafe extern "C" fn(Opaque, Opaque, *mut Opaque) -> c_int
        );
        let alloc_packet = symbol!(
            codec_lib,
            "av_packet_alloc",
            unsafe extern "C" fn() -> Opaque
        );
        let from_data = symbol!(
            codec_lib,
            "av_packet_from_data",
            unsafe extern "C" fn(Opaque, *mut u8, c_int) -> c_int
        );
        let send_packet = symbol!(
            codec_lib,
            "avcodec_send_packet",
            unsafe extern "C" fn(Opaque, Opaque) -> c_int
        );
        let receive_frame = symbol!(
            codec_lib,
            "avcodec_receive_frame",
            unsafe extern "C" fn(Opaque, Opaque) -> c_int
        );
        let alloc_frame = symbol!(util_lib, "av_frame_alloc", unsafe extern "C" fn() -> Opaque);
        let plane_buffer = symbol!(
            util_lib,
            "av_frame_get_plane_buffer",
            unsafe extern "C" fn(Opaque, c_int) -> *const BufferRefPrefix
        );
        let mallocz = symbol!(
            util_lib,
            "av_mallocz",
            unsafe extern "C" fn(usize) -> Opaque
        );
        let opt_set_int = symbol!(
            util_lib,
            "av_opt_set_int",
            unsafe extern "C" fn(Opaque, *const c_char, i64, c_int) -> c_int
        );
        let opt_get_int = symbol!(
            util_lib,
            "av_opt_get_int",
            unsafe extern "C" fn(Opaque, *const c_char, c_int, *mut i64) -> c_int
        );
        let f = Fns {
            context_free: symbol!(codec_lib, "avcodec_free_context", FreeOpaque),
            packet_free: symbol!(codec_lib, "av_packet_free", FreeOpaque),
            frame_free: symbol!(util_lib, "av_frame_free", FreeOpaque),
            free: symbol!(util_lib, "av_free", unsafe extern "C" fn(Opaque)),
        };
        let codec = unsafe { codec_find(c"aac".as_ptr()) };
        assert!(!codec.is_null());
        let mut owned = Owned {
            f: &f,
            context: ptr::null_mut(),
            packet: ptr::null_mut(),
            frame: ptr::null_mut(),
            unowned: ptr::null_mut(),
        };
        owned.context = unsafe { alloc_context(codec) };
        assert!(!owned.context.is_null());
        assert_eq!(
            unsafe { opt_set_int(owned.context, c"threads".as_ptr(), 1, 0) },
            0
        );
        assert_eq!(
            unsafe { open_context(owned.context, codec, ptr::null_mut()) },
            0
        );
        owned.packet = unsafe { alloc_packet() };
        owned.frame = unsafe { alloc_frame() };
        assert!(!owned.packet.is_null() && !owned.frame.is_null());
        // AV_INPUT_BUFFER_PADDING_SIZE is 64. Zeroed overread padding and
        // a maximum 8191-byte transport AU; allocation belongs to FFmpeg.
        owned.unowned = unsafe { mallocz(au.len() + 64) };
        assert!(!owned.unowned.is_null());
        unsafe {
            ptr::copy_nonoverlapping(au.as_ptr(), owned.unowned.cast::<u8>(), au.len());
        }
        assert_eq!(
            unsafe { from_data(owned.packet, owned.unowned.cast::<u8>(), au.len() as c_int) },
            0
        );
        owned.unowned = ptr::null_mut();
        let send = unsafe { send_packet(owned.context, owned.packet) };
        if send != 0 {
            return Observation {
                send,
                receive: None,
                actual_decoder_rate: None,
                pcm_buffer_bytes: 0,
            };
        }
        let receive = unsafe { receive_frame(owned.context, owned.frame) };
        if receive != 0 {
            return Observation {
                send,
                receive: Some(receive),
                actual_decoder_rate: None,
                pcm_buffer_bytes: 0,
            };
        }
        let plane = unsafe { plane_buffer(owned.frame, 0) };
        let pcm_buffer_bytes = if plane.is_null() {
            0
        } else {
            // Library-owned live reference, pinned public field prefix. Do
            // not dereference bytes; verify non-empty actual decoded buffer.
            let buffer = unsafe { ptr::addr_of!((*plane).buffer).read() };
            let data = unsafe { ptr::addr_of!((*plane).data).read() };
            let size = unsafe { ptr::addr_of!((*plane).size).read() };
            if buffer.is_null() || data.is_null() {
                0
            } else {
                size
            }
        };
        let mut rate = 0i64;
        let actual_decoder_rate =
            (unsafe { opt_get_int(owned.context, c"ar".as_ptr(), 0, &mut rate) } == 0)
                .then_some(rate);
        Observation {
            send,
            receive: Some(receive),
            actual_decoder_rate,
            pcm_buffer_bytes,
        }
    }
    fn owned_asc(init: &[u8]) -> [u8; 2] {
        // Independent concrete fixture traversal: read the genuine sound
        // entry's AudioSpecificConfig from the actual ESDS, not a guessed rate.
        let mut tracks = get_box(init, b"moov");
        let mut found = None;
        while !tracks.is_empty() {
            let n = u32_at(tracks, 0) as usize;
            assert!((8..=tracks.len()).contains(&n));
            if &tracks[4..8] == b"trak" {
                let md = get_box(&tracks[8..n], b"mdia");
                if &get_box(md, b"hdlr")[8..12] == b"soun" {
                    let stsd = get_box(get_box(get_box(md, b"minf"), b"stbl"), b"stsd");
                    let esds = get_box(&get_box(&stsd[8..], b"mp4a")[28..], b"esds");
                    fn desc<'a>(body: &mut &'a [u8], tag: u8) -> &'a [u8] {
                        assert_eq!(body[0], tag);
                        let mut len = 0usize;
                        for i in 1..=4 {
                            let octet = body[i];
                            len = len * 128 + usize::from(octet & 127);
                            if octet & 128 == 0 {
                                let end = i + 1 + len;
                                let value = &body[i + 1..end];
                                *body = &body[end..];
                                return value;
                            }
                        }
                        panic!("fixture descriptor is not bounded");
                    }
                    let mut body = &esds[4..];
                    let es = desc(&mut body, 3);
                    assert!(body.is_empty() && es[2] == 0);
                    let mut body = &es[3..];
                    let decoder = desc(&mut body, 4);
                    assert_eq!(decoder[0], 0x40);
                    let mut decoder = &decoder[13..];
                    let asc = desc(&mut decoder, 5);
                    assert!(decoder.is_empty());
                    assert!(found.replace(<[u8; 2]>::try_from(asc).unwrap()).is_none());
                }
            }
            tracks = &tracks[n..];
        }
        found.unwrap()
    }
    fn adts(asc: [u8; 2], raw: &[u8]) -> Vec<u8> {
        let config = u16::from_be_bytes(asc);
        let object = (config >> 11) as u8;
        let index = ((config >> 7) & 15) as u8;
        let channels = ((config >> 3) & 15) as u8;
        assert!(object == 2 && index <= 12 && (1..=2).contains(&channels) && config & 7 == 0);
        let length = raw.len() + 7;
        assert!((8..=8191).contains(&length));
        let mut data = vec![
            0xff,
            0xf1,
            ((object - 1) << 6) | (index << 2) | (channels >> 2),
            ((channels & 3) << 6) | ((length >> 11) as u8 & 3),
            (length >> 3) as u8,
            ((length as u8 & 7) << 5) | 0x1f,
            0xfc,
        ];
        data.extend_from_slice(raw);
        data
    }
    #[test]
    fn w2_owned_isolated_bundled_aac_actual_frame_and_corrupt_packet() {
        let media = Media::new(false);
        let expected = master::Descriptor {
            bandwidth: 400000,
            width: 320,
            height: 240,
            avc: [0x64, 0, 0x0d],
        };
        let verified_rate = Timeline::validate_master_profile(&media.init, expected).unwrap();
        let asc = owned_asc(&media.init);
        assert_eq!(verified_rate, 44100);
        let raw = &media.audio[0];
        assert!((1..=8184).contains(&raw.len()));
        // Exact sibling libraries of the runner-pinned bundled libmpv; never
        // search a generic system path or load a provider's code.
        let mpv = std::path::PathBuf::from(std::env::var_os("MOVIE_PARTY_LIBMPV_PATH").unwrap());
        let runtime = mpv.parent().unwrap();
        let codec_lib =
            unsafe { libloading::Library::new(runtime.join("libavcodec.62.dylib")) }.unwrap();
        let util_lib =
            unsafe { libloading::Library::new(runtime.join("libavutil.60.dylib")) }.unwrap();
        let actual = decode_one(&adts(asc, raw), &codec_lib, &util_lib);
        // Fresh independent decoder and an intentionally truncated raw
        // sample; there is no prior valid PCM buffer to mistake as success.
        let corrupt = decode_one(&adts(asc, &[0u8]), &codec_lib, &util_lib);
        eprintln!("W2 isolated bundled owned AAC actual decode: raw_bytes={} expected_rate={verified_rate} actual={actual:?} corrupt={corrupt:?} no_room_play=true no_audio_output=true no_network=true",raw.len());
        assert_eq!(actual.send, 0);
        assert_eq!(actual.receive, Some(0));
        assert_eq!(actual.actual_decoder_rate, Some(i64::from(verified_rate)));
        assert!((1..=1024 * 1024).contains(&actual.pcm_buffer_bytes));
        assert!(corrupt.send < 0 || corrupt.receive.is_some_and(|v| v < 0));
        assert_eq!(corrupt.pcm_buffer_bytes, 0);
    }
}

#[test]
fn w2_master_actual_cached_audio_span_and_production_decoder() {
    let origin = Origin::new(1, false, 0, None, None);
    let source =
        DirectMedia::probe(&origin.multivariant_master_url(false), origin.route()).unwrap();
    let original = Media::new(false);
    let hls = source.hls.as_ref().unwrap();
    let audio = hls.master_audio.as_ref().unwrap();
    assert_eq!(audio.config.rate, 44100);
    assert_eq!(audio.length, original.audio[0].len());
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut player = MpvPlayer::prepare_direct_cancellable_until(
        source.clone(),
        &AtomicBool::new(false),
        Some(deadline),
    )
    .unwrap();
    assert!(player.native_frame_proven());
    let epoch = player.native_frame_epoch();
    let clock = player.property_text("time-pos").unwrap();
    let requests = origin.multivariant_counts();
    let raw = hls
        .master_cached_sample(&source.cache.lock().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(raw, original.audio[0]);
    source
        .prove_hls_master_audio_cached(&AtomicBool::new(false), deadline)
        .unwrap();
    assert!(player.native_frame_proven());
    assert_eq!(player.native_frame_epoch(), epoch);
    assert_eq!(
        player.property_text("time-pos").as_deref(),
        Some(clock.as_str())
    );
    assert_eq!(player.property_text("pause").as_deref(), Some("yes"));
    assert_eq!(origin.multivariant_counts(), requests);
    assert_eq!(
        source.prove_hls_master_audio_cached(&AtomicBool::new(true), deadline),
        Err(DirectError::Superseded)
    );
    assert_eq!(
        source.prove_hls_master_audio_cached(&AtomicBool::new(false), Instant::now()),
        Err(DirectError::NotSeekable)
    );
    *source.failure.lock().unwrap() = Some(DirectError::Changed);
    assert_eq!(
        source.prove_hls_master_audio_cached(&AtomicBool::new(false), deadline),
        Err(DirectError::Changed)
    );
    assert_eq!(origin.multivariant_counts(), requests);
    eprintln!("W2 selected cached exact raw sample proof, canceled/expired/failed lease no decode or new network, real frame unchanged; requests={requests:?}");
    player.close();
}

#[test]
fn w2_master_actual_corrupt_cached_audio_and_absent_sample_fail_closed() {
    let bad = Origin::new(1, false, 0, None, None);
    bad.set_multivariant_fault(22);
    let source = DirectMedia::probe(&bad.multivariant_master_url(false), bad.route()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut player = MpvPlayer::prepare_direct_cancellable_until(
        source.clone(),
        &AtomicBool::new(false),
        Some(deadline),
    )
    .unwrap();
    assert!(player.native_frame_proven());
    let before = bad.multivariant_counts();
    let raw = source
        .hls
        .as_ref()
        .unwrap()
        .master_cached_sample(&source.cache.lock().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(raw, [0]);
    assert_eq!(
        source.prove_hls_master_audio_cached(&AtomicBool::new(false), deadline),
        Err(DirectError::Unsupported)
    );
    assert_eq!(bad.multivariant_counts(), before);
    player.close();
    let absent = Origin::new(1, false, 0, None, None);
    absent.set_multivariant_fault(23);
    let source =
        DirectMedia::probe(&absent.multivariant_master_url(false), absent.route()).unwrap();
    let hls = source.hls.as_ref().unwrap();
    let sample = hls.master_audio.as_ref().unwrap();
    assert!(sample.start - hls.parts[0].start > hls.parts[0].inspected.len() as u64);
    assert!(source.cache.lock().unwrap().is_empty());
    let before_absent = absent.multivariant_counts();
    assert_eq!(
        source.prove_hls_master_audio_cached(
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(12)
        ),
        Err(DirectError::NotSeekable)
    );
    assert_eq!(absent.multivariant_counts(), before_absent);
    eprintln!("W2 actual truncated selected AAC denied and absent resident span denied without hidden request: corrupt={before:?} absent={before_absent:?}");
}

#[test]
fn w2_multivariant_owned_parallel_index_uses_one_selected_rendition() {
    let origin = Origin::new(17, false, 25, None, None);
    let started = Instant::now();
    let media = DirectMedia::probe(&origin.multivariant_master_url(false), origin.route()).unwrap();
    assert_eq!(media.identity(102000).version, DIRECT_HLS_MASTER_VERSION);
    assert_eq!(origin.multivariant_counts(), (2, 20, 0));
    assert!(
        (2..=INDEX_WORKERS).contains(&origin.stats().6),
        "actual bounded parallel overlap"
    );
    assert_eq!(decode(media, started), 102000);
    assert_eq!(origin.multivariant_counts().0, 2);
    assert_eq!(origin.multivariant_counts().2, 0);
}

#[test]
fn w2_multivariant_owned_proof_required_and_no_fallback() {
    for (mode, expected, counts) in [
        (10, DirectError::Changed, (2, 3, 0)),
        (11, DirectError::Changed, (2, 4, 0)),
        (12, DirectError::Restricted, (1, 1, 0)),
        (13, DirectError::Hls, (1, 2, 0)),
        (14, DirectError::Hls, (1, 3, 0)),
        (15, DirectError::Hls, (1, 1, 0)),
        (16, DirectError::NotSeekable, (1, 0, 0)),
        (17, DirectError::Changed, (2, 3, 0)),
        (18, DirectError::Restricted, (1, 1, 0)),
    ] {
        let origin = Origin::new(1, false, 0, None, None);
        origin.set_multivariant_fault(mode);
        let failed = DirectMedia::probe(&origin.multivariant_master_url(false), origin.route());
        assert_eq!(failed.err(), Some(expected), "master fault mode {mode}");
        assert_eq!(
            origin.multivariant_counts(),
            counts,
            "master fault mode {mode}"
        );
        eprintln!(
            "W2 owned master fault {mode} {expected:?}, requests={counts:?}, no lease/no alternate"
        );
    }
}

// Independent cold-start scenario. Run this test alone in a fresh process
// to exercise the real system initializer. In a shared/previously warm
// process, cancellation targets the owned pending child instead.
#[test]
fn w2_mac_http_init_real_probe_retirement_and_reuse() {
    let origin = Origin::new(1, false, 0, None, None);
    origin.set_multivariant_fault(19);
    let cancelled = AtomicBool::new(false);
    let start = Instant::now();
    let (failed, (observed_init, issued)) = thread::scope(|scope| {
        let retire = scope.spawn(|| {
            while !macos_http::initializing_for_test()
                && origin.multivariant_counts().1 == 0
                && start.elapsed() < Duration::from_secs(3)
            {
                thread::sleep(Duration::from_millis(1));
            }
            let observed_init = macos_http::initializing_for_test();
            let t = Instant::now();
            cancelled.store(true, Ordering::Relaxed);
            (observed_init, t)
        });
        let result = DirectMedia::probe_cancellable(
            &origin.multivariant_master_url(false),
            origin.route(),
            None,
            &cancelled,
        );
        (result, retire.join().unwrap())
    });
    let latency = issued.elapsed();
    assert_eq!(failed.err(), Some(DirectError::Superseded));
    assert!(
        latency < Duration::from_millis(500),
        "retirement: {latency:?}"
    );
    let counts = origin.multivariant_counts();
    // A retired owner must not send its first range just because an
    // independent initializer later becomes ready.
    drop(macos_http::Client::new().unwrap());
    assert_eq!(origin.multivariant_counts(), counts);
    if observed_init {
        assert_eq!(counts, (0, 0, 0));
    }
    eprintln!("W2 real native init observed at cancellation={observed_init}; cancel_to_result={latency:?}; ready_after={:?}; origin={counts:?}", start.elapsed());
}

#[test]
fn w2_multivariant_owned_cancel_while_selected_child_pending() {
    // This gate times cancellation while a selected child is pending, not
    // one-time OS library startup. The cold owner, with no first request
    // possible, is exercised separately by w2_mac_http_init_real_probe_retirement_and_reuse.
    drop(macos_http::Client::new().unwrap());
    let origin = Origin::new(1, false, 0, None, None);
    origin.set_multivariant_fault(19);
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let (failed, (before_cancel, issued)) = thread::scope(|scope| {
        let retire = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while origin.multivariant_counts().1 == 0 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let counts = origin.multivariant_counts();
            let issued = Instant::now();
            cancel.store(true, Ordering::Relaxed);
            (counts, issued)
        });
        let result = DirectMedia::probe_cancellable(
            &origin.multivariant_master_url(false),
            origin.route(),
            None,
            &cancel,
        );
        (result, retire.join().unwrap())
    });
    eprintln!("W2 cancel fixture requests at retirement={before_cancel:?}; startup={:?} cancel_to_result={:?} result={:?}", issued.duration_since(started), issued.elapsed(), failed.as_ref().err());
    assert_eq!(before_cancel, (1, 1, 0));
    assert_eq!(failed.err(), Some(DirectError::Superseded));
    assert!(started.elapsed() < Duration::from_secs(3));
    thread::sleep(Duration::from_millis(150));
    assert_eq!(origin.multivariant_counts(), (1, 1, 0));
    eprintln!(
        "W2 actual selected child canceled in {}ms, no further requests",
        started.elapsed().as_millis()
    );
}

#[test]
fn w2_current_origin_concurrency_cancel_expiry_and_typed_timeout() {
    // Two distinct admissions to the same owned origin, not two network
    // credentials. The actual concurrent request counter is independent of
    // the number of idle/reusable sockets.
    let o = Origin::new(64, false, 50, None, None);
    let pair = thread::scope(|s| {
        let a = s.spawn(|| DirectMedia::probe(&o.url(), o.route()).unwrap());
        let b = s.spawn(|| DirectMedia::probe(&o.url(), o.route()).unwrap());
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(pair.0.identity(384000).matches(&pair.1.identity(384000)));
    assert_eq!(o.stats().0, 132);
    assert!(
        o.stats().6 <= INDEX_WORKERS,
        "actual per-origin peak {:?}",
        o.stats()
    );
    assert!(o.stats().6 >= 2, "pool must actually overlap requests");
    eprintln!(
        "W2 two simultaneous index admissions same-origin stats={:?}",
        o.stats()
    );
    drop(pair);
    drop(o);
    for mode in [2, 3] {
        let o = Origin::new(1, false, 50, None, None);
        let media = probe_index(&o, 1);
        o.fault.store(mode, Ordering::Relaxed);
        let start = media.hls.as_ref().unwrap().header.len() as u64;
        let mut bytes = [0x55; 32];
        let expected = if mode == 2 {
            DirectError::Changed
        } else {
            DirectError::Expired
        };
        assert_eq!(
            media.read(start, &mut bytes, &AtomicBool::new(false)),
            Err(expected)
        );
        assert_eq!(bytes, [0x55; 32]);
        assert_eq!(
            media.read(0, &mut bytes, &AtomicBool::new(false)),
            Err(expected)
        );
        eprintln!(
            "W2 post-index fault mode={mode} {expected:?} stats={:?}",
            o.stats()
        );
    }
    for mode in [5, 6] {
        let o = Origin::new(64, false, 50, None, None);
        o.fault.store(mode, Ordering::Relaxed);
        let expected = if mode == 5 {
            DirectError::Expired
        } else {
            DirectError::Changed
        };
        assert_eq!(
            DirectMedia::probe(&o.url(), o.route()).err(),
            Some(expected)
        );
        assert!(o.stats().0 < 66);
        eprintln!(
            "W2 indexing fault mode={mode} {expected:?} stats={:?}",
            o.stats()
        );
    }
    let o = Origin::new(64, false, 100, None, None);
    o.fault.store(4, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    let waiter = cancel.clone();
    let started = Instant::now();
    let retire = thread::spawn(move || {
        thread::sleep(Duration::from_millis(1100));
        waiter.store(true, Ordering::Relaxed);
    });
    let result = DirectMedia::probe_cancellable(&o.url(), o.route(), None, &cancel);
    retire.join().unwrap();
    let elapsed = started.elapsed().as_millis();
    assert_eq!(result.err(), Some(DirectError::Superseded));
    assert!(elapsed < 3000);
    let requests = o.stats().0;
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        o.stats().0,
        requests,
        "no retired worker issues new requests"
    );
    eprintln!(
        "W2 in-flight pool cancellation elapsed={elapsed}ms stats={:?}",
        o.stats()
    );
    drop(o);
    let o = Origin::new(64, false, 100, None, None);
    let cancel = AtomicBool::new(false);
    let mut session = RangeSession::new(o.route(), Url::parse(&o.url()).unwrap(), &cancel).unwrap();
    let response = session.request(0, SAMPLE - 1, None, &cancel).unwrap();
    assert_eq!(INDEX_LIMIT, Duration::from_secs(180));
    let start = Instant::now();
    // Same production complete-index engine, bounded shorter test-only
    // deadline. Exact 180-second constant remains independently pinned.
    let result = index::load_with_limit(
        session,
        response,
        &cancel,
        &mut |_| {},
        Duration::from_millis(450),
    );
    let elapsed = start.elapsed().as_millis();
    assert_eq!(result.err(), Some(DirectError::PlaylistIndexTimeout));
    assert!(elapsed < 1800);
    eprintln!(
        "W2 real shortened 450ms index deadline, elapsed={elapsed}ms stats={:?}",
        o.stats()
    );
}

#[test]
fn w2_cache_same_range_fast_disjoint_fresh_and_failed_seek_native() {
    // Virtual media above the actual 16 MiB forward / 8 MiB backward
    // cache caps, so both a true same-range and a real uncached gap exist.
    let o = Origin::new(256, false, 0, None, None);
    let media = probe_index(&o, 256);
    assert!(matches!(
        MpvPlayer::prepare_direct_cancellable(media.clone(), &AtomicBool::new(true)),
        Err(DirectError::Superseded)
    ));
    let mut p = MpvPlayer::prepare_direct(media.clone()).expect("real owned HLS preview");
    p.set_volume(0.0).unwrap();
    p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
        .unwrap();
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    // Establish the fast path from the actual decoder's reported continuous
    // time range, never from the requested position or an invented range.
    // The initial held frame may be before the first cache seek keyframe.
    let observed = |p: &MpvPlayer| {
        let current = p
            .property_text("time-pos")
            .and_then(|v| v.parse::<f64>().ok())?;
        let ranges = p.hls_cache_ranges_for_test()?;
        for delta in [0.5, -0.5] {
            let nearby = ((current + delta) * 1000.0).round() as u64;
            let target = nearby as f64 / 1000.0;
            if (target - current).abs() >= 0.45
                && ranges
                    .iter()
                    .filter(|(a, b)| *a <= current && current <= *b)
                    .count()
                    == 1
                && ranges
                    .iter()
                    .filter(|(a, b)| *a <= target && target <= *b)
                    .count()
                    == 1
                && ranges
                    .iter()
                    .any(|(a, b)| *a <= current.min(target) && current.max(target) <= *b)
            {
                return Some(nearby);
            }
        }
        None
    };
    let trace = |p: &MpvPlayer, phase: &str| {
        eprintln!("W2 actual cache observation {phase} time={:?} ranges={:?} rawRanges={:?} cacheDuration={:?} seekableCache={:?} position={}",p.property_text("time-pos"),p.hls_cache_ranges_for_test(),p.property_text("demuxer-cache-state/seekable-ranges"),p.property_text("demuxer-cache-duration"),p.property_text("options/demuxer-seekable-cache"),p.snapshot().position_ms);
    };
    trace(&p, "initial paused");
    let wait = Instant::now();
    let mut nearby = observed(&p);
    while nearby.is_none() && wait.elapsed() < Duration::from_secs(2) {
        p.render_next_frame();
        thread::sleep(Duration::from_millis(15));
        nearby = observed(&p);
    }
    trace(&p, "paused observation after bounded wait");
    if nearby.is_none() {
        // This is a fixture preparation step only, rather than moving the
        // product's tolerance/EOF threshold or altering its cache settings.
        // Actually play into the admitted cache and then pause before the
        // ordinary same-range seek. Record evidence if this cannot happen.
        p.play().unwrap();
        let warm = Instant::now();
        let mut frames = 0;
        while warm.elapsed() < Duration::from_secs(2) {
            frames += usize::from(p.render_next_frame().is_some());
            if frames > 4 && observed(&p).is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        trace(&p, "warm playing");
        p.pause().unwrap();
        assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
        assert!(frames > 4, "actual cache warm-up frames={frames}");
        nearby = observed(&p);
        trace(&p, "warm paused");
    }
    let nearby =
        nearby.expect("actual same-range cache not observed after initial/warmed native frame");
    let first = p.hls_seek_paths_for_test();
    p.verify_direct_seek(nearby).unwrap();
    assert_eq!(p.hls_seek_paths_for_test(), (first.0 + 1, first.1));
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    assert!(p.snapshot().position_ms.abs_diff(nearby) <= 150);

    // A target far outside the current cache must reset only this decoder's
    // queue, maintain pause and observe the actual precise new frame.
    let far = p.duration().unwrap() - 4_000;
    assert!(!p
        .hls_cache_ranges_for_test()
        .unwrap()
        .iter()
        .any(|(a, b)| *a <= far as f64 / 1000.0 && far as f64 / 1000.0 <= *b));
    let before = p.hls_seek_paths_for_test();
    p.verify_direct_seek(far).unwrap();
    assert_eq!(p.hls_seek_paths_for_test(), (before.0, before.1 + 1));
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    assert!(p.snapshot().position_ms.abs_diff(far) <= 150);

    // The ordinary seek path while playing must retain actual PLAY intent
    // rather than the explicitly paused-preparation semantics above.
    p.play().unwrap();
    let before = p.hls_seek_paths_for_test();
    p.seek(1_500).unwrap();
    assert_eq!(p.hls_seek_paths_for_test(), (before.0, before.1 + 1));
    assert_eq!(p.property_text("pause").as_deref(), Some("no"));
    let run = Instant::now();
    let mut frames = 0;
    let arrived = loop {
        frames += usize::from(p.render_next_frame().is_some());
        let current = p.snapshot();
        assert_ne!(current.state, PlayerState::Error);
        if current.position_ms >= 1_800 && current.position_ms < 2_500 && frames > 3 {
            break current.position_ms;
        }
        assert!(
            run.elapsed() < Duration::from_secs(5),
            "actual playing seek did not advance"
        );
        thread::sleep(Duration::from_millis(15));
    };
    p.pause().unwrap();
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    let counts = p.hls_seek_paths_for_test();

    // Expire a different, uncached middle fragment through the real origin
    // and ensure a later seek cannot publish or manipulate a stale decoder.
    let offset = media.hls.as_ref().unwrap().parts[128].start;
    let bounds = media.block_bounds(offset).unwrap();
    assert_eq!(bounds.0, offset, "part128's exact independent block");
    assert!(!media
        .cache
        .lock()
        .unwrap()
        .iter()
        .any(|(start, _)| *start == bounds.0));
    assert_eq!(o.counts.expired_part128.load(Ordering::Relaxed), 0);
    o.fault.store(8, Ordering::Relaxed);
    let mut untouched = [0x55; 32];
    assert_eq!(
        media.read(offset, &mut untouched, &AtomicBool::new(false)),
        Err(DirectError::Expired)
    );
    assert_eq!(untouched, [0x55; 32]);
    assert_eq!(
        o.counts.expired_part128.load(Ordering::Relaxed),
        1,
        "exact fresh conditional HTTP410 observed"
    );
    assert_eq!(media.failure(), Some(DirectError::Expired));
    let requests = o.stats().0;
    assert_eq!(p.verify_direct_seek(768_000), Err(DirectError::Expired));
    assert!(p.seek(768_000).is_err());
    assert!(matches!(
        p.w2_same_owner_reopen_for_test(&media, 768_000),
        Err(DirectError::Expired)
    ));
    assert_eq!(p.hls_seek_paths_for_test(), counts);
    assert_eq!(p.snapshot().state, PlayerState::Error);
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    assert_eq!(o.stats().0, requests);
    assert_eq!(o.counts.expired_part128.load(Ordering::Relaxed), 1);
    p.close();
    assert!(p.seek(0).is_err());
    assert!(matches!(
        p.w2_same_owner_reopen_for_test(&media, 0),
        Err(DirectError::Superseded)
    ));
    assert_eq!(p.hls_seek_paths_for_test(), counts);
    eprintln!("W2 actual cache paths same-range/fresh={counts:?}; cached target={nearby}ms, exact paused disjoint={far}ms, playing discontinuity observed={arrived}ms/{frames} frames, typed expiry and retired callbacks refused");
}

#[test]
fn w2_regular_disjoint_seek_caption_waits_for_real_native_frame() {
    struct OwnedCaption(std::path::PathBuf);
    impl Drop for OwnedCaption {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let local = OwnedCaption(
        std::env::temp_dir().join(format!("w2-regular-caption-{}.srt", uuid::Uuid::now_v7())),
    );
    std::fs::write(
        &local.0,
        b"1\n00:12:47,000 --> 00:12:50,000\nOwned normal seek caption\n",
    )
    .unwrap();
    let origin = Origin::new(256, false, 0, None, None);
    let media = probe_index(&origin, 256);
    let mut p = MpvPlayer::prepare_direct(media).unwrap();
    p.set_volume(0.0).unwrap();
    p.set_properties(&[("ao".into(), "null".into())]).unwrap();
    let entry = p.w2_playlist_entry_for_test();
    let epoch = p.native_presentation_epoch();
    let guard = p.property_text("options/demuxer-lavf-o");
    p.seek(768_000).unwrap();
    assert_eq!(p.w2_playlist_entry_for_test(), entry);
    assert_eq!(p.native_presentation_epoch(), epoch);
    assert!(
        !p.native_frame_proven(),
        "normal disjoint seek has not rendered a new actual frame"
    );
    let native = p.snapshot();
    eprintln!("W2 actual normal disjoint seek pending frame=false nativeState={:?} lastObserved={} rawNativeClock={:?} nativeSeeking={:?}",native.state,native.position_ms,p.property_text("time-pos"),p.property_text("seeking"));
    assert!(matches!(
        p.add_subtitle_file(&local.0, true),
        Err(crate::media::player::PlayerError::NotReady)
    ));
    assert_eq!(
        p.property_text("options/demuxer-lavf-format").as_deref(),
        Some("mov")
    );
    assert_eq!(p.property_text("options/demuxer-lavf-o"), guard);
    assert!(p.tracks().unwrap().subtitles.is_empty());
    let started = Instant::now();
    loop {
        p.render_next_frame();
        let native = p.snapshot();
        if p.native_frame_proven()
            && p.property_text("seeking").as_deref() == Some("no")
            && native.state == PlayerState::Paused
            && native.position_ms.abs_diff(768_000) <= 150
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "actual normal precise seek did not settle"
        );
        thread::sleep(Duration::from_millis(15));
    }
    p.add_subtitle_file(&local.0, true).unwrap();
    assert!(p.tracks().unwrap().selected_subtitle.is_some());
    let started = Instant::now();
    loop {
        p.render_next_frame();
        if p.property_text("sub-text")
            .is_some_and(|s| s.contains("Owned normal seek caption"))
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "selected normal-seek caption not observed"
        );
        thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(p.w2_playlist_entry_for_test(), entry);
    assert_eq!(p.native_presentation_epoch(), epoch);
    assert_eq!(p.property_text("options/demuxer-lavf-o"), guard);
    assert_eq!(
        p.property_text("options/demuxer-lavf-format").as_deref(),
        Some("mov")
    );
    assert!(p.snapshot().position_ms.abs_diff(768_000) <= 150);
    p.close();
    eprintln!("W2 actual disjoint seek refused pending local caption, then real settled same-owner native frame selected text and exact guard preserved");
}

#[test]
fn w2_product_reopen_latest_seek_play_intent_and_source_failure_native() {
    struct OwnedCaption(std::path::PathBuf);
    impl Drop for OwnedCaption {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let caption = OwnedCaption(
        std::env::temp_dir().join(format!("w2-pending-caption-{}.srt", uuid::Uuid::now_v7())),
    );
    std::fs::write(
        &caption.0,
        b"1\n00:00:00,000 --> 00:00:02,900\nOwned pending-caption negative\n",
    )
    .unwrap();
    let o = Origin::new(256, false, 0, None, None);
    let media = probe_index(&o, 256);
    let mut p = MpvPlayer::prepare_direct(media.clone()).unwrap();
    p.set_volume(0.0).unwrap();
    p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
        .unwrap();
    let callbacks = p.w2_callback_counts_for_test().unwrap();
    let generation = p.native_decoder_generation_for_test();
    let tail = p.duration().unwrap() - 4_000;
    p.verify_direct_seek(tail).unwrap();
    p.verify_direct_seek(1_000).unwrap();
    let original = p.snapshot().position_ms;
    let epoch = p.native_presentation_epoch();
    let prior_entry = p.w2_playlist_entry_for_test().unwrap();

    // A successor replaces the exact in-flight native entry, not a second
    // player. The previous target/presentation may never be acknowledged.
    p.seek(tail).unwrap();
    let superseded = p.w2_playlist_entry_for_test().unwrap();
    assert!(superseded > prior_entry);
    assert_eq!(p.snapshot().state, PlayerState::Seeking);
    assert_eq!(p.snapshot().position_ms, original);
    assert!(!p.native_frame_proven());
    // The still-valid local caption cannot address the retired demux while
    // this real successor is pending. Guards remain exactly unchanged.
    let before_guard = p.property_text("options/demuxer-lavf-o");
    assert_eq!(
        p.property_text("options/demuxer-lavf-format").as_deref(),
        Some("mov")
    );
    assert!(matches!(
        p.add_subtitle_file(&caption.0, true),
        Err(crate::media::player::PlayerError::NotReady)
    ));
    assert_eq!(
        p.property_text("options/demuxer-lavf-format").as_deref(),
        Some("mov")
    );
    assert_eq!(p.property_text("options/demuxer-lavf-o"), before_guard);
    assert_eq!(p.w2_playlist_entry_for_test(), Some(superseded));
    p.play().unwrap(); // permit intent only, not native playback while loading
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    let latest = 900_000;
    p.seek(latest).unwrap();
    let accepted = p.w2_playlist_entry_for_test().unwrap();
    assert!(accepted > superseded);
    p.pause().unwrap(); // latest pause supersedes the earlier play intent
    assert_eq!(p.snapshot().position_ms, original);
    let wait = Instant::now();
    while !p.native_frame_proven() && wait.elapsed() < Duration::from_secs(5) {
        let _ = p.render_next_frame();
        if p.snapshot().state == PlayerState::Seeking {
            assert_eq!(p.snapshot().position_ms, original);
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(p.native_frame_proven());
    assert_eq!(p.w2_playlist_entry_for_test(), Some(accepted));
    assert_eq!(p.snapshot().state, PlayerState::Paused);
    assert!(p.snapshot().position_ms.abs_diff(latest) <= 150);
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    assert_eq!(p.native_presentation_epoch(), epoch + 3);
    assert_eq!(p.native_decoder_generation_for_test(), generation);
    assert_eq!(callbacks.snapshot().3, 1);

    // Reopen from the actual playing state: loading itself stays paused;
    // only the surviving original play intent resumes after new evidence.
    p.verify_direct_seek(1_000).unwrap();
    p.play().unwrap();
    p.seek(tail).unwrap();
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    let wait = Instant::now();
    while !p.native_frame_proven() && wait.elapsed() < Duration::from_secs(5) {
        let _ = p.render_next_frame();
        thread::sleep(Duration::from_millis(15));
    }
    assert!(p.native_frame_proven());
    assert_eq!(p.snapshot().state, PlayerState::Playing);
    assert_eq!(p.property_text("pause").as_deref(), Some("no"));
    let start = Instant::now();
    let mut frames = 0;
    while start.elapsed() < Duration::from_millis(550) {
        frames += usize::from(p.render_next_frame().is_some());
        thread::sleep(Duration::from_millis(15));
    }
    let advanced = p.snapshot().position_ms;
    assert!(advanced >= tail + 250 && frames > 4);
    p.pause().unwrap();

    // A late source expiry during the newest replacement must refuse
    // readiness, preserve no stale operation and never resume audio.
    p.verify_direct_seek(1_000).unwrap();
    let offset = media.hls.as_ref().unwrap().parts[128].start;
    assert!(!media
        .cache
        .lock()
        .unwrap()
        .iter()
        .any(|(start, _)| *start == offset));
    o.fault.store(8, Ordering::Relaxed);
    p.seek(tail).unwrap();
    p.seek(768_000).unwrap();
    let wait = Instant::now();
    while p.snapshot().state != PlayerState::Error && wait.elapsed() < Duration::from_secs(5) {
        let _ = p.render_next_frame();
        thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(media.failure(), Some(DirectError::Expired));
    assert_eq!(o.counts.expired_part128.load(Ordering::Relaxed), 1);
    assert_eq!(p.snapshot().state, PlayerState::Error);
    assert!(!p.native_frame_proven());
    assert!(p.play().is_err());
    assert!(p.seek(1_500).is_err());
    let before_guard = p.property_text("options/demuxer-lavf-o");
    let before_format = p.property_text("options/demuxer-lavf-format");
    assert!(p.add_subtitle_file(&caption.0, true).is_err());
    assert_eq!(p.property_text("options/demuxer-lavf-o"), before_guard);
    assert_eq!(
        p.property_text("options/demuxer-lavf-format"),
        before_format
    );
    eprintln!("W2 PRODUCT actual pending successor and expired source refuse explicit local caption, no demux option mutation");
    p.close();
    let (opened, closed, active, peak) = callbacks.snapshot();
    assert_eq!((opened, active, peak), (closed, 0, 1));
    eprintln!("W2 PRODUCT latest exact entry {accepted} superseded {superseded}; paused {latest}ms, preserved playing intent advanced {advanced}ms/{frames} frames; actual HTTP410 during newest replacement rejected; callbacks={opened}/{closed}/{active}/{peak}");
}

#[test]
fn w2_causal_reopen_wrong_owner_is_rejected_before_any_effect() {
    let good = Origin::new(1, false, 0, None, None);
    let wrong = Origin::new(1, false, 0, None, None);
    let a = probe_index(&good, 1);
    let b = probe_index(&wrong, 1);
    let mut p = MpvPlayer::prepare_direct(a.clone()).unwrap();
    let before = p.native_decoder_generation_for_test();
    let count = p.hls_seek_paths_for_test();
    assert!(matches!(
        p.w2_same_owner_reopen_for_test(&b, 3_000),
        Err(DirectError::Superseded)
    ));
    assert_eq!(p.native_decoder_generation_for_test(), before);
    assert_eq!(p.hls_seek_paths_for_test(), count);
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    assert_eq!(
        p.property_text("path").as_deref(),
        Some("moviepartydirect://movie")
    );
    p.close();
}

#[test]
#[ignore = "Explicit feature-length shaped local benchmark; six independent RTT/profile and three matched legacy runs"]
fn w2_current_full_length_shaped_decode() {
    let rtt: u64 = std::env::var("MP_W2_RTT").unwrap().parse().unwrap();
    let fractional: bool = std::env::var("MP_W2_FRACTIONAL").unwrap().parse().unwrap();
    let count: usize = std::env::var("MP_W2_COUNT").unwrap().parse().unwrap();
    assert!([50, 100, 200].contains(&rtt));
    assert!([256, 1200].contains(&count));
    let o = Origin::new(count, fractional, rtt, None, None);
    let started = Instant::now();
    let media = probe_index(&o, count);
    let mut p =
        MpvPlayer::prepare_direct(media.clone()).expect("real complete-index native first picture");
    let first = started.elapsed().as_millis();
    p.set_volume(0.0).unwrap();
    p.set_properties(&[("ao".into(), "null".into()), ("aid".into(), "1".into())])
        .unwrap();
    let duration = p.duration().unwrap();
    assert!(media.timeline_matches(duration));
    let tail_seconds =
        (count as u64 - 1) as f64 * VIDEO_TICKS as f64 / if fractional { 24001.0 } else { 24000.0 };
    assert!((media.hls_tail_start_seconds().unwrap() - tail_seconds).abs() < 0.000001);
    assert_eq!(media.hls_render_dimensions(), Some((320, 240)));
    assert_eq!(p.video_height(), Some(240));
    assert_eq!(p.property_text("video-params/w").as_deref(), Some("320"));
    assert_eq!(p.property_text("video-params/h").as_deref(), Some("240"));
    assert_eq!(p.tracks().unwrap().audio.len(), 1);
    let expected =
        (count as u64 * VIDEO_TICKS * 1000 + 12000) / if fractional { 24001 } else { 24000 };
    assert!(
        duration.abs_diff(expected) <= 150,
        "actual timeline {duration}, expected {expected}"
    );
    let mut seeks = Vec::new();
    for t in [
        1000,
        duration / 4,
        duration / 2,
        duration * 3 / 4,
        duration - 700,
    ] {
        let t0 = Instant::now();
        let before = o.stats();
        p.verify_direct_seek(t).unwrap();
        let pos = p.snapshot().position_ms;
        assert!(pos.abs_diff(t) <= 150);
        assert!(p.native_frame_proven());
        eprintln!(
            "W2 shaped confirmed actual target={t} epoch={} nativeDrops={:?} geometry={:?}",
            p.native_frame_epoch(),
            p.dropped_frames(),
            media.hls_render_dimensions()
        );
        seeks.push((
            t,
            pos,
            t0.elapsed().as_millis(),
            o.stats().0 - before.0,
            o.stats().1 - before.1,
        ));
    }
    eprintln!("W2 observed actual firstFrame={first} duration={duration} all prior seeks={seeks:?} requests={:?}",o.stats());
    // Decode actual crossing of a fragment boundary and sampled end-of-title.
    p.verify_direct_seek(5800).unwrap();
    p.play().unwrap();
    let t0 = Instant::now();
    let mut frames = 0;
    while t0.elapsed() < Duration::from_millis(1300) {
        frames += usize::from(p.render_next_frame().is_some());
        assert_ne!(p.snapshot().state, PlayerState::Error);
        thread::sleep(Duration::from_millis(15));
    }
    let crossed = p.snapshot().position_ms;
    assert!(
        crossed >= 6200 && frames > 4,
        "boundary clock {crossed}, frames {frames}"
    );
    assert_eq!(
        p.property_text("audio-params/samplerate").as_deref(),
        Some("44100")
    );
    eprintln!(
        "W2 observed actual boundary clock={crossed} frames={frames}, current origin stats {:?}",
        o.stats()
    );
    p.pause().unwrap();
    // Explicit opt-in causal experiment is separately labeled. Normal W2
    // still exercises the precise seek and will reproduce its observed red.
    let callbacks = p.w2_callback_counts_for_test().unwrap();
    let before_callbacks = callbacks.snapshot();
    let before_epoch = p.native_presentation_epoch();
    let before_entry = p.w2_playlist_entry_for_test().unwrap();
    let before_generation = p.native_decoder_generation_for_test();
    let causal_only = std::env::var_os("MP_W2_SAME_REOPEN").is_some();
    if causal_only {
        p.w2_same_owner_reopen_for_test(&media, duration - 700)
            .unwrap();
    } else {
        // Normal product path (no diagnostic substitute): same-owner
        // native replacement and actual frame must satisfy ordinary seek.
        p.verify_direct_seek(duration - 700).unwrap();
        assert_eq!(p.native_presentation_epoch(), before_epoch + 2);
    }
    let after_callbacks = callbacks.snapshot();
    assert_eq!(
        after_callbacks,
        (before_callbacks.0 + 1, before_callbacks.1 + 1, 1, 1)
    );
    assert!(p
        .w2_playlist_entry_for_test()
        .is_some_and(|id| id > before_entry));
    assert_eq!(p.native_decoder_generation_for_test(), before_generation);
    assert_eq!(p.property_text("pause").as_deref(), Some("yes"));
    assert!(p.native_frame_proven());
    eprintln!("W2 actual {} same-owner tail revisit: callback open/close/active/peak={after_callbacks:?}, native frame proven, epoch={}",if causal_only{"causal-only"}else{"PRODUCT"},p.native_presentation_epoch());
    let trace = std::env::var_os("MP_W2_READ_TRACE").is_some();
    let sample = |p: &MpvPlayer, elapsed: u128, stage: &str| {
        let props = [
            "time-pos",
            "duration",
            "pause",
            "paused-for-cache",
            "cache-buffering-state",
            "demuxer-cache-duration",
            "demuxer-cache-state/eof",
            "demuxer-cache-state/reader-pts",
            "demuxer-cache-state/cache-end",
            "demuxer-cache-state/idle",
            "demuxer-cache-time",
            "eof-reached",
            "seeking",
            "stream-pos",
            "options/cache-pause-wait",
            "audio-pts",
            "video-pts",
        ]
        .iter()
        .map(|k| (*k, p.property_text(k)))
        .collect::<Vec<_>>();
        let snap = p.snapshot();
        let blocks = media
            .cache
            .lock()
            .unwrap()
            .iter()
            .map(|(offset, data)| (*offset, data.len()))
            .collect::<Vec<_>>();
        eprintln!("W2 EOF trace {stage} elapsed={elapsed}ms state={:?} pos={} buffer={:?} mediaLen={} failure={:?} cache={blocks:?} origin={:?} props={props:?}",snap.state,snap.position_ms,snap.buffered_ahead_ms,media.length(),media.failure(),o.stats());
    };
    if trace {
        sample(&p, 0, "paused prepared");
    }
    p.play().unwrap();
    let end = Instant::now();
    let mut next_trace = 0;
    while p.snapshot().state != PlayerState::Completed && end.elapsed() < Duration::from_secs(6) {
        p.render_next_frame();
        assert_ne!(p.snapshot().state, PlayerState::Error);
        let elapsed = end.elapsed().as_millis();
        if trace && elapsed >= next_trace {
            sample(&p, elapsed, "playing");
            next_trace = elapsed + 250;
        }
        thread::sleep(Duration::from_millis(15));
    }
    if trace {
        sample(&p, end.elapsed().as_millis(), "terminal");
    }
    assert_eq!(
        p.snapshot().state,
        PlayerState::Completed,
        "actual decoder EOF; final pos {} / {}ms with {:?}",
        p.snapshot().position_ms,
        duration,
        o.stats()
    );
    assert_eq!(
        media.read(media.length(), &mut [0; 1], &AtomicBool::new(false)),
        Ok(0)
    );
    let end_clock = p.snapshot().position_ms;
    let paths = p.hls_seek_paths_for_test();
    assert!(
        paths.1 > 0,
        "discontinuous native range reset must be exercised"
    );
    eprintln!("W2 actual seek paths cached/fresh={paths:?}");
    p.close();
    let (opened, closed, active, peak) = callbacks.snapshot();
    assert_eq!(opened, closed);
    assert_eq!(active, 0);
    assert_eq!(peak, 1);
    assert!(p.seek(0).is_err());
    assert!(matches!(
        p.w2_same_owner_reopen_for_test(&media, 0),
        Err(DirectError::Superseded)
    ));
    eprintln!("W2 same-owned teardown actual callback counts opened={opened} closed={closed} active={active} peak={peak}; retired source declined");
    drop(p);
    drop(media);
    eprintln!("W2 real shaped feature timeline count={count} fractional={fractional} RTT={rtt}ms duration={duration} firstFrame={first}ms seeks={seeks:?} crossed={crossed} frames={frames} EOF={end_clock} stats={:?} RSS={}",o.stats(),peak_rss());
    let clean = Instant::now();
    drop(o);
    eprintln!("W2 real shaped teardown={}ms", clean.elapsed().as_millis());
}
