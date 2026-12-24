use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap, HashSet},
    io::Read,
    sync::Arc,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

use crate::media::{
    cache::{chunk_len, SparseCache},
    manifest::{MediaManifest, FINGERPRINT_EDGE_BYTES},
};

pub const CHUNK_MAGIC: &[u8; 4] = b"MPCK";
pub const CHUNK_STREAM_VERSION: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRequest {
    pub index: u64,
    pub priority: ChunkPriority,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChunkPriority {
    Critical = 0,
    ImmediateFuture = 1,
    TargetBuffer = 2,
    Background = 3,
    Speculative = 4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkPacket {
    pub media_id: String,
    pub chunk_index: u32,
    pub hash: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub media_id: String,
    pub bytes_available: u64,
    pub bytes_total: u64,
    pub buffer_ahead_ms: u64,
    pub goodput_bps: u64,
}

impl TransferProgress {
    pub fn fraction(&self) -> f32 {
        if self.bytes_total == 0 {
            return 1.0;
        }

        self.bytes_available as f32 / self.bytes_total as f32
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("MP-MEDIA-002 chunk index out of range")]
    ChunkOutOfRange,
    #[error("MP-MEDIA-002 chunk length is invalid")]
    InvalidChunkLength,
    #[error("MP-MEDIA-002 chunk hash mismatch")]
    HashMismatch,
    #[error("MP-MEDIA-002 chunk stream is malformed")]
    MalformedChunk,
    #[error("MP-MEDIA-005 the host's copy of the movie changed during transfer")]
    SourceChanged,
    #[error("MP-MEDIA-002 cache could not be read back for verification")]
    CacheUnreadable,
}

#[derive(Debug, Clone, Default)]
pub struct ChunkScheduler {
    queue: BinaryHeap<QueuedChunk>,
}
impl ChunkScheduler {
    pub fn request(&mut self, request: ChunkRequest) {
        self.queue.push(QueuedChunk(request));
    }

    pub fn next_request(&mut self) -> Option<ChunkRequest> {
        self.queue.pop().map(|queued| queued.0)
    }

    pub fn prioritize_playback_window(
        &mut self,
        manifest: &MediaManifest,
        playback_position_bytes: u64,
        window_bytes: u64,
    ) {
        let start = playback_position_bytes / manifest.chunk_size;
        let end = playback_position_bytes
            .saturating_add(window_bytes)
            .min(manifest.file_size)
            / manifest.chunk_size;

        for index in start..=end.min(manifest.chunk_count.saturating_sub(1)) {
            self.request(ChunkRequest {
                index,
                priority: ChunkPriority::Critical,
            });
        }
    }

    pub fn restore_missing_as_background(&mut self, missing_chunks: impl IntoIterator<Item = u64>) {
        for index in missing_chunks {
            self.request(ChunkRequest {
                index,
                priority: ChunkPriority::Background,
            });
        }
    }
}

/// Shared, bounded demand channel that connects the loopback HTTP range
/// server to the guest QUIC transfer worker.
///
/// The range server enqueues missing chunk indices at `Critical` priority
/// when it receives an HTTP Range request for uncached data. The transfer
/// worker pops the highest-priority chunk, fetches it over QUIC, validates
/// it, writes it to the sparse cache, and notifies the range server via the
/// wake channel. Duplicate requests for the same chunk are silently ignored
/// while the chunk is already queued or in-flight.
#[derive(Debug, Clone)]
pub struct ChunkDemandHandle {
    inner: Arc<ChunkDemandInner>,
}

impl Default for ChunkDemandHandle {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
struct ChunkDemandInner {
    queue: std::sync::Mutex<ChunkDemandQueue>,
    wake: tokio::sync::Notify,
}

#[derive(Debug, Default)]
struct ChunkDemandQueue {
    heap: BinaryHeap<QueuedChunk>,
    in_flight: HashSet<u64>,
    queued: HashMap<u64, ChunkPriority>,
}

impl ChunkDemandHandle {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ChunkDemandInner {
                queue: std::sync::Mutex::new(ChunkDemandQueue::default()),
                wake: tokio::sync::Notify::new(),
            }),
        }
    }

    /// Enqueue a chunk for transfer. Silently dropped if the chunk is
    /// already queued or in-flight (no duplicate simultaneous fetch).
    pub fn request(&self, index: u64, priority: ChunkPriority) {
        let mut queue = match self.inner.queue.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        const MAX_PENDING: usize = 1024;
        if queue.in_flight.contains(&index) {
            return;
        }
        if queue.queued.get(&index).is_some_and(|old| *old <= priority) {
            return;
        }
        if queue.queued.contains_key(&index) {
            // A seek must promote an already-queued background fetch.
            queue.heap.retain(|item| item.0.index != index);
        } else if queue.queued.len() >= MAX_PENDING {
            let Some(evict) = queue
                .queued
                .iter()
                .filter(|(_, p)| **p > priority)
                .max_by_key(|(i, p)| (**p, **i))
                .map(|(i, _)| *i)
            else {
                return;
            };
            queue.queued.remove(&evict);
            queue.heap.retain(|item| item.0.index != evict);
        }
        queue.queued.insert(index, priority);
        queue
            .heap
            .push(QueuedChunk(ChunkRequest { index, priority }));
        drop(queue);
        self.inner.wake.notify_one();
    }

    /// Pop the highest-priority chunk that is not in-flight, marking it
    /// in-flight. Returns `None` when nothing remains.
    pub fn pop_next(&self) -> Option<ChunkRequest> {
        let mut queue = match self.inner.queue.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        while let Some(queued) = queue.heap.pop() {
            if queue.in_flight.contains(&queued.0.index) {
                continue;
            }
            queue.queued.remove(&queued.0.index);
            queue.in_flight.insert(queued.0.index);
            return Some(queued.0);
        }
        None
    }

    /// Mark a chunk fetch as completed (or failed), releasing it from the
    /// in-flight set so a subsequent range request can re-demand it.
    pub fn finish_fetch(&self, index: u64) {
        let mut queue = match self.inner.queue.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        queue.in_flight.remove(&index);
    }

    /// Wait until at least one chunk is newly enqueued. Uses tokio's
    /// `Notify` with stored-permit semantics so a notification that
    /// arrives before the wait is not lost.
    pub async fn notified(&self) {
        self.inner.wake.notified().await;
    }

    /// Number of elements queued but not yet started.
    pub fn len(&self) -> usize {
        match self.inner.queue.lock() {
            Ok(g) => g.heap.len(),
            Err(p) => p.into_inner().heap.len(),
        }
    }

    /// True for a queued or currently fetched demanded range. In-flight
    /// work remains pending until finish_fetch, even with an empty heap.
    pub(crate) fn has_pending(&self) -> bool {
        let queue = self.inner.queue.lock().unwrap_or_else(|p| p.into_inner());
        !queue.queued.is_empty() || !queue.in_flight.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn transfer_progress(
    manifest: &MediaManifest,
    bytes_available: u64,
    buffer_ahead_ms: u64,
    goodput_bps: u64,
) -> TransferProgress {
    TransferProgress {
        media_id: manifest.media_id.clone(),
        bytes_available,
        bytes_total: manifest.file_size,
        buffer_ahead_ms,
        goodput_bps,
    }
}

pub fn build_chunk_packet(
    manifest: &MediaManifest,
    index: u64,
    payload: Vec<u8>,
) -> Result<ChunkPacket, TransferError> {
    if index >= manifest.chunk_count {
        return Err(TransferError::ChunkOutOfRange);
    }

    if payload.len() as u64 != chunk_len(manifest, index) {
        return Err(TransferError::InvalidChunkLength);
    }

    Ok(ChunkPacket {
        media_id: manifest.media_id.clone(),
        chunk_index: u32::try_from(index).map_err(|_| TransferError::ChunkOutOfRange)?,
        hash: chunk_hash(&payload),
        payload,
    })
}

pub fn validate_chunk_packet(
    manifest: &MediaManifest,
    packet: &ChunkPacket,
) -> Result<(), TransferError> {
    if packet.media_id != manifest.media_id || u64::from(packet.chunk_index) >= manifest.chunk_count
    {
        return Err(TransferError::ChunkOutOfRange);
    }

    if packet.payload.len() as u64 != chunk_len(manifest, u64::from(packet.chunk_index)) {
        return Err(TransferError::InvalidChunkLength);
    }

    if packet.hash != chunk_hash(&packet.payload) {
        return Err(TransferError::HashMismatch);
    }

    Ok(())
}

pub fn encode_chunk_stream(packet: &ChunkPacket) -> Result<Vec<u8>, TransferError> {
    let media_id = packet.media_id.as_bytes();
    let media_id_len = u8::try_from(media_id.len()).map_err(|_| TransferError::MalformedChunk)?;
    let payload_len =
        u32::try_from(packet.payload.len()).map_err(|_| TransferError::InvalidChunkLength)?;
    let hash = URL_SAFE_NO_PAD
        .decode(&packet.hash)
        .map_err(|_| TransferError::MalformedChunk)?;
    if hash.len() != 32 {
        return Err(TransferError::MalformedChunk);
    }

    let mut bytes =
        Vec::with_capacity(4 + 1 + 1 + media_id.len() + 4 + 4 + 32 + packet.payload.len());
    bytes.extend_from_slice(CHUNK_MAGIC);
    bytes.push(CHUNK_STREAM_VERSION);
    bytes.push(media_id_len);
    bytes.extend_from_slice(media_id);
    bytes.extend_from_slice(&packet.chunk_index.to_be_bytes());
    bytes.extend_from_slice(&payload_len.to_be_bytes());
    bytes.extend_from_slice(&hash);
    bytes.extend_from_slice(&packet.payload);
    Ok(bytes)
}

pub fn decode_chunk_stream(bytes: &[u8]) -> Result<ChunkPacket, TransferError> {
    if bytes.len() < 46 || &bytes[..4] != CHUNK_MAGIC || bytes[4] != CHUNK_STREAM_VERSION {
        return Err(TransferError::MalformedChunk);
    }

    let media_id_len = bytes[5] as usize;
    let media_start = 6;
    let index_start = media_start + media_id_len;
    let payload_len_start = index_start + 4;
    let hash_start = payload_len_start + 4;
    let payload_start = hash_start + 32;
    if bytes.len() < payload_start {
        return Err(TransferError::MalformedChunk);
    }

    let media_id = std::str::from_utf8(&bytes[media_start..index_start])
        .map_err(|_| TransferError::MalformedChunk)?
        .to_string();
    let chunk_index = u32::from_be_bytes(
        bytes[index_start..payload_len_start]
            .try_into()
            .map_err(|_| TransferError::MalformedChunk)?,
    );
    let payload_len = u32::from_be_bytes(
        bytes[payload_len_start..hash_start]
            .try_into()
            .map_err(|_| TransferError::MalformedChunk)?,
    ) as usize;
    let payload = bytes
        .get(payload_start..payload_start + payload_len)
        .ok_or(TransferError::MalformedChunk)?
        .to_vec();

    Ok(ChunkPacket {
        media_id,
        chunk_index,
        hash: URL_SAFE_NO_PAD.encode(&bytes[hash_start..payload_start]),
        payload,
    })
}

fn chunk_hash(payload: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(blake3::hash(payload).as_bytes())
}

/// Outcome of binding the cached bytes to the manifest's content hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceIntegrity {
    /// The checked bytes match the hashes recorded when the host prepared
    /// the movie.
    Verified,
    /// The bytes for the check are not in the cache yet (edge regions not
    /// contiguous, or the film is still downloading).
    NotYetContiguous,
}

/// Verify the guest's cached copy against the content hashes in the manifest,
/// so a host file that is replaced mid-transfer is caught instead of being
/// spliced into the guest's cache.
///
/// Checks only the leading and trailing [`FINGERPRINT_EDGE_BYTES`] once they
/// are contiguous, at bounded cost. The manifest's `full_hash` covers the
/// whole film for the complete check, which [`verify_source_complete`] does.
pub fn verify_source_transfer(
    cache: &mut SparseCache,
    manifest: &MediaManifest,
) -> Result<SourceIntegrity, TransferError> {
    let edge = manifest.file_size.min(FINGERPRINT_EDGE_BYTES);
    let mut checked = false;
    for (start, expected) in [
        (0, &manifest.quick_fingerprint.first_hash),
        (
            manifest.file_size.saturating_sub(edge),
            &manifest.quick_fingerprint.last_hash,
        ),
    ] {
        let Some(bytes) = cache
            .read_range(start, edge)
            .map_err(|_| TransferError::CacheUnreadable)?
        else {
            continue;
        };
        if chunk_hash(&bytes) != *expected {
            return Err(TransferError::SourceChanged);
        }
        checked = true;
    }

    Ok(if checked {
        SourceIntegrity::Verified
    } else {
        SourceIntegrity::NotYetContiguous
    })
}

/// True when writing `index` can change the result of
/// [`verify_source_transfer`]: the chunk overlaps a leading or trailing
/// fingerprint edge. Once both edges are verified, re-hashing them for every
/// other chunk only re-reads bytes that cannot have changed.
pub fn chunk_touches_source_edges(manifest: &MediaManifest, index: u64) -> bool {
    if manifest.chunk_count == 0 {
        return true;
    }
    let chunk_size = manifest.chunk_size.max(1);
    let edge_chunks = FINGERPRINT_EDGE_BYTES.div_ceil(chunk_size);
    let last = manifest.chunk_count - 1;
    index < edge_chunks || last.saturating_sub(index) < edge_chunks
}

/// Hash the fully transferred file and compare with the manifest.
///
/// Reads the data file directly instead of going through the cache so a large
/// film does not stall the loopback range server behind the cache mutex. Only
/// call once [`SparseCache::complete`] is true: every chunk is written and
/// nothing is being written concurrently.
pub fn verify_source_complete(
    data_path: &std::path::Path,
    expected_hash: &str,
) -> Result<(), TransferError> {
    let mut file = std::fs::File::open(data_path).map_err(|_| TransferError::CacheUnreadable)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|_| TransferError::CacheUnreadable)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if URL_SAFE_NO_PAD.encode(hasher.finalize().as_bytes()) != expected_hash {
        return Err(TransferError::SourceChanged);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct QueuedChunk(ChunkRequest);

impl Ord for QueuedChunk {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .0
            .priority
            .cmp(&self.0.priority)
            .then_with(|| other.0.index.cmp(&self.0.index))
    }
}

impl PartialOrd for QueuedChunk {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_chunk_packet, decode_chunk_stream, encode_chunk_stream, validate_chunk_packet,
        verify_source_complete, verify_source_transfer, ChunkPriority, ChunkRequest,
        ChunkScheduler, SourceIntegrity, TransferError,
    };
    use crate::media::cache::SparseCache;
    use crate::media::manifest::{build_manifest, MediaManifest, QuickFingerprint};

    /// Open a cache for a manifest built from `contents` on disk and write the
    /// cache's chunks from `served` (what a host would send).
    fn cache_for(
        contents: &[u8],
        served: &[u8],
    ) -> (SparseCache, MediaManifest, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir_all(&dir).expect("temp dir");
        let media = dir.join("movie.bin");
        std::fs::write(&media, contents).expect("media");
        let manifest = build_manifest(&media).expect("manifest");
        let root = dir.join("cache");
        let mut cache = SparseCache::open(&root, manifest.clone()).expect("cache");
        cache.write_chunk(0, served).expect("chunk");
        (cache, manifest, media)
    }

    #[test]
    fn verifies_transferred_bytes_against_the_manifest_hashes() {
        let payload: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let (mut cache, manifest, _media) = cache_for(&payload, &payload);

        assert_eq!(
            verify_source_transfer(&mut cache, &manifest).expect("integrity"),
            SourceIntegrity::Verified
        );
        verify_source_complete(&cache.data_path(), &manifest.full_hash).expect("complete hash");
    }

    #[test]
    fn detects_a_host_file_replaced_during_transfer() {
        // Same length, different bytes: what a host serves no longer matches
        // the hashes recorded when the movie was prepared.
        let original: Vec<u8> = vec![0x11; 4096];
        let replacement: Vec<u8> = vec![0x22; 4096];
        let (mut cache, manifest, _media) = cache_for(&original, &replacement);

        assert!(matches!(
            verify_source_transfer(&mut cache, &manifest),
            Err(TransferError::SourceChanged)
        ));
        assert!(matches!(
            verify_source_complete(&cache.data_path(), &manifest.full_hash),
            Err(TransferError::SourceChanged)
        ));
    }

    #[test]
    fn defers_the_edge_check_until_the_edge_is_contiguous() {
        // Two chunks; only the first has arrived. The 2 MiB edge region
        // needs both, so the check reports "not yet" instead of a spurious
        // failure (or a false pass).
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir_all(&dir).expect("temp dir");
        let media = dir.join("movie.bin");
        let contents: Vec<u8> = (0..2 * 1_048_576u32).map(|i| (i % 200) as u8).collect();
        std::fs::write(&media, &contents).expect("media");
        let manifest = build_manifest(&media).expect("manifest");
        let mut cache = SparseCache::open(dir.join("cache"), manifest.clone()).expect("cache");
        cache
            .write_chunk(0, &contents[..1_048_576])
            .expect("chunk 0");

        assert_eq!(
            verify_source_transfer(&mut cache, &manifest).expect("integrity"),
            SourceIntegrity::NotYetContiguous
        );
    }

    #[test]
    fn validates_and_round_trips_chunk_stream() {
        let manifest = manifest();
        let packet = build_chunk_packet(&manifest, 0, b"abcd".to_vec()).expect("packet");
        validate_chunk_packet(&manifest, &packet).expect("valid");

        let decoded =
            decode_chunk_stream(&encode_chunk_stream(&packet).expect("encode")).expect("decode");
        assert_eq!(decoded, packet);
    }

    #[test]
    fn rejects_truncated_frame() {
        let manifest = manifest();
        let packet = build_chunk_packet(&manifest, 0, b"abcd".to_vec()).expect("packet");
        let encoded = encode_chunk_stream(&packet).expect("encode");

        for cut in 0..encoded.len() {
            let truncated = &encoded[..cut];
            if let Ok(decoded) = decode_chunk_stream(truncated) {
                assert_ne!(decoded, packet, "truncated frame must differ at cut {cut}");
            }
        }
        assert!(decode_chunk_stream(&[]).is_err());
        assert!(decode_chunk_stream(&encoded[..4]).is_err());
    }

    #[test]
    fn rejects_oversized_claimed_payload() {
        let manifest = manifest();
        let packet = build_chunk_packet(&manifest, 0, b"abcd".to_vec()).expect("packet");
        let encoded = encode_chunk_stream(&packet).expect("encode");

        // Claim a larger payload than the frame actually carries: the
        // decoder must reject rather than slice out-of-bounds or fabricate.
        let mut claimed = encoded.clone();
        let payload_len_pos = 6 + packet.media_id.len() + 4;
        let claimed_len = 10_000u32;
        claimed[payload_len_pos..payload_len_pos + 4].copy_from_slice(&claimed_len.to_be_bytes());
        assert!(decode_chunk_stream(&claimed).is_err());
    }

    #[test]
    fn rejects_wrong_media_id_and_index() {
        let manifest = manifest();
        let packet = build_chunk_packet(&manifest, 0, b"abcd".to_vec()).expect("packet");

        let mut wrong_media = packet.clone();
        wrong_media.media_id = "other".to_string();
        assert!(matches!(
            validate_chunk_packet(&manifest, &wrong_media),
            Err(TransferError::ChunkOutOfRange),
        ));

        let mut wrong_index = packet.clone();
        wrong_index.chunk_index = 99;
        assert!(matches!(
            validate_chunk_packet(&manifest, &wrong_index),
            Err(TransferError::ChunkOutOfRange),
        ));

        let mut wrong_len = packet.clone();
        wrong_len.payload.push(0);
        assert!(matches!(
            validate_chunk_packet(&manifest, &wrong_len),
            Err(TransferError::InvalidChunkLength),
        ));
    }

    #[test]
    fn rejects_corrupt_chunk_hash() {
        let manifest = manifest();
        let mut packet = build_chunk_packet(&manifest, 0, b"abcd".to_vec()).expect("packet");
        packet.payload[0] = b'x';

        assert!(matches!(
            validate_chunk_packet(&manifest, &packet),
            Err(TransferError::HashMismatch),
        ));
    }

    #[test]
    fn binary_stream_is_raw_not_base64_json() {
        let manifest = manifest();
        let packet = build_chunk_packet(&manifest, 0, b"abcd".to_vec()).expect("packet");
        let encoded = encode_chunk_stream(&packet).expect("encode");

        // The encoded frame must be raw binary (MPCK magic + version), not a
        // JSON/base64 envelope carrying the media payload.
        assert_eq!(&encoded[..4], super::CHUNK_MAGIC);
        assert_eq!(encoded[4], super::CHUNK_STREAM_VERSION);
        assert!(!encoded.starts_with(b"{"));

        // The trailing payload bytes are the raw media bytes, not base64 text.
        let trailing = &encoded[encoded.len() - 4..];
        assert_eq!(trailing, b"abcd");
        let blob = serde_json::to_vec(&packet).expect("json");
        assert!(!encoded.windows(blob.len()).any(|w| w == blob));
    }

    #[test]
    fn scheduler_prioritizes_playback_chunks() {
        let mut scheduler = ChunkScheduler::default();
        scheduler.request(ChunkRequest {
            index: 4,
            priority: ChunkPriority::Background,
        });
        scheduler.request(ChunkRequest {
            index: 1,
            priority: ChunkPriority::Critical,
        });

        assert_eq!(scheduler.next_request().expect("next").index, 1);
    }

    #[test]
    fn restores_missing_chunks_after_disconnect() {
        let mut scheduler = ChunkScheduler::default();
        scheduler.restore_missing_as_background([2, 3, 4]);

        assert_eq!(scheduler.next_request().expect("next").index, 2);
        assert_eq!(scheduler.next_request().expect("next").index, 3);
        assert_eq!(scheduler.next_request().expect("next").index, 4);
    }

    #[test]
    fn reports_transfer_progress_fraction() {
        let progress = super::transfer_progress(&manifest(), 4, 1_000, 8_000);

        assert_eq!(progress.bytes_total, 8);
        assert_eq!(progress.fraction(), 0.5);
    }

    #[test]
    fn m36b_demand_upgrades_and_bounds_random_seeks() {
        let d = super::ChunkDemandHandle::new();
        for i in 0..1500 {
            d.request(i, ChunkPriority::Background);
        }
        assert_eq!(d.len(), 1024);
        d.request(999, ChunkPriority::Critical);
        assert_eq!(d.pop_next().unwrap().index, 999);
        d.request(1400, ChunkPriority::Critical);
        assert_eq!(d.pop_next().unwrap().index, 1400);
        assert!(d.len() <= 1024);
    }

    #[test]
    fn demand_pops_highest_priority_first() {
        let demand = super::ChunkDemandHandle::new();
        demand.request(0, ChunkPriority::Background);
        demand.request(50, ChunkPriority::Critical);
        demand.request(4, ChunkPriority::Background);

        let first = demand.pop_next().expect("first");
        assert_eq!(first.index, 50);
        assert_eq!(first.priority, ChunkPriority::Critical);
        let second = demand.pop_next().expect("second");
        assert_eq!(second.index, 0);
        let third = demand.pop_next().expect("third");
        assert_eq!(third.index, 4);
        assert!(demand.pop_next().is_none());
    }

    #[test]
    fn demand_deduplicates_concurrent_requests() {
        let demand = super::ChunkDemandHandle::new();
        demand.request(7, ChunkPriority::Critical);
        demand.request(7, ChunkPriority::Critical);
        demand.request(7, ChunkPriority::Background);

        assert_eq!(demand.len(), 1);
        let req = demand.pop_next().expect("pop");
        assert_eq!(req.index, 7);
        assert!(demand.is_empty());
    }

    #[test]
    fn demand_in_flight_chunk_is_not_popped_twice() {
        let demand = super::ChunkDemandHandle::new();
        demand.request(3, ChunkPriority::Critical);
        let req = demand.pop_next().expect("pop");
        assert_eq!(req.index, 3);

        demand.request(3, ChunkPriority::Critical);
        assert!(demand.pop_next().is_none());

        demand.finish_fetch(3);
        demand.request(3, ChunkPriority::Critical);
        let again = demand.pop_next().expect("repop");
        assert_eq!(again.index, 3);
    }

    #[test]
    fn demand_wakes_waiter_on_new_request() {
        let demand = super::ChunkDemandHandle::new();
        let tx = demand.clone();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                let waiter = tokio::spawn(async move {
                    tx.notified().await;
                    tx.pop_next().expect("popped").index
                });
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                demand.request(9, ChunkPriority::Critical);
                let index = waiter.await.expect("waiter");
                assert_eq!(index, 9);
            });
    }

    fn manifest() -> MediaManifest {
        MediaManifest {
            media_id: "local-test".to_string(),
            filename: "movie.bin".to_string(),
            file_size: 8,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: QuickFingerprint {
                file_size: 8,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size: 4,
            chunk_count: 2,
        }
    }

    /// Only chunks overlapping a fingerprint edge can change the verdict, so
    /// a transfer skips the 2 x 4 MiB re-hash for every interior chunk.
    #[test]
    fn only_edge_chunks_can_change_the_source_verdict() {
        let manifest = MediaManifest {
            media_id: "edges".to_string(),
            filename: "movie.bin".to_string(),
            file_size: 16 * 1024 * 1024,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: QuickFingerprint {
                file_size: 16 * 1024 * 1024,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size: 1024 * 1024,
            chunk_count: 16,
        };
        // Edge = 4 MiB = 4 chunks at each end of 16.
        for index in 0..16u64 {
            let expected = !(4..12).contains(&index);
            assert_eq!(
                super::chunk_touches_source_edges(&manifest, index),
                expected,
                "chunk {index}"
            );
        }
        // A tiny file whose edges overlap: every chunk is an edge.
        let tiny = MediaManifest {
            file_size: 1024,
            chunk_count: 1,
            chunk_size: 1024,
            ..manifest
        };
        assert!(super::chunk_touches_source_edges(&tiny, 0));
    }
}
