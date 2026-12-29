//! Shared watchlist — movies trusted friends propose for future parties.
//!
//! Serverless by design: every device persists its own copy and merges the
//! copies it receives from peers. There is no central database and no
//! ordering authority.
//!
//! ## Conflict resolution (why merges converge)
//!
//! Each entry carries a last-writer-wins stamp `(updated_at_ms,
//! updated_by_device_id)`. The later stamp wins; when both stamps are equal the
//! lexicographically larger device id wins, so two devices that see the same
//! set of edits always pick the same winner — including after being offline.
//! Removal is a tombstone (`deleted: true`) with a fresh stamp, so a delete
//! cannot be resurrected by a peer that still holds an older copy of the row,
//! while a genuinely newer edit on another device can still bring the movie
//! back on purpose.
//!
//! The top 200 live rows are active. Overflow and deletion markers remain
//! durable and sync in bounded pages, up to the explicit retained-row ceiling;
//! refusal never silently discards an existing row.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Visible active list; retained overflow remains available in the desktop view.
pub const MAX_WATCHLIST_ENTRIES: usize = 200;
/// Independent count bound for one sync frame. Its actual encoded JSON size
/// is also bounded; Unicode makes count-only framing unsafe.
pub const MAX_SYNC_ENTRIES: usize = MAX_WATCHLIST_ENTRIES;
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_NAME_CHARS: usize = 80;
pub const MAX_ENTRY_ID_CHARS: usize = 64;
pub const MAX_SOURCE_REF_CHARS: usize = 512;
/// Bounded durable union: room ceiling 6 × 200 plus deletion/overflow space.
/// Full stores refuse new rows as a transaction; do not prune unseen deletes.
pub const MAX_RETAINED_WATCHLIST_ENTRIES: usize = 2048;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WatchlistError {
    #[error("MP-WATCH-001 empty title")]
    EmptyTitle,
    #[error("MP-WATCH-002 title too long")]
    TitleTooLong,
    #[error("MP-WATCH-003 invalid entry id")]
    InvalidEntryId,
    #[error("MP-WATCH-004 invalid source kind")]
    InvalidSourceKind,
    #[error("MP-WATCH-005 invalid timestamp")]
    InvalidTimestamp,
    #[error("MP-WATCH-006 too many entries")]
    TooManyEntries,
    #[error("MP-WATCH-007 invalid proposer name")]
    InvalidProposer,
    #[error("MP-WATCH-008 unknown entry")]
    UnknownEntry,
    #[error("MP-WATCH-009 retained watchlist capacity reached")]
    RetainedCapacity,
    #[error("MP-WATCH-010 invalid watchlist page")]
    InvalidPage,
    #[error("MP-WATCH-012 visible watchlist order changed")]
    StaleVisibleMove,
}

/// One proposed movie.
///
/// `media_id` is the proposer's local media identity — peers cannot resolve it
/// (media ids are per-device), so it is advisory: it lets the proposer resume
/// the exact file while friends see the title and can pick their own copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchlistEntry {
    pub entry_id: String,
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    pub poster_path: Option<String>,
    /// `localFile` when the proposer has a file, `online` for a provider link.
    pub source_kind: String,
    pub media_id: Option<String>,
    pub priority: u32,
    pub watched: bool,
    pub added_by_device_id: String,
    pub added_by_name: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
    pub deleted: bool,
}

/// Local-only association; never a member of WatchlistEntry or a peer frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocalFileStamp {
    identity: String,
    modified: u128,
    fingerprint: crate::media::manifest::QuickFingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocalAssociation {
    pub entry_id: String,
    pub metadata: [u8; 32],
    pub basename: String,
    pub path: std::path::PathBuf,
    pub stamp: LocalFileStamp,
}

#[derive(Clone)]
pub(crate) struct FileSelection {
    pub token: String,
    pub basename: String,
    pub path: std::path::PathBuf,
    pub stamp: LocalFileStamp,
    pub at: std::time::Instant,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChoice {
    pub choice_id: String,
    pub basename: String,
}

pub(crate) fn association_key(entry: &WatchlistEntry) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(
        serde_json::to_vec(&(&entry.title, entry.year, entry.tmdb_id)).unwrap_or_default(),
    )
    .into()
}

/// File path is private and only accepted after a real owned picker choice.
/// This checks the exact local filesystem identity, stat and bounded edge
/// fingerprint; final room loading still verifies its own full media identity.
pub(crate) fn local_file_stamp(path: &std::path::Path) -> Option<LocalFileStamp> {
    fn stat(meta: &std::fs::Metadata) -> Option<(String, u128, u64)> {
        if !meta.is_file() {
            return None;
        }
        let modified = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            format!(
                "{}:{}:{}:{}",
                meta.dev(),
                meta.ino(),
                meta.ctime(),
                meta.ctime_nsec()
            )
        };
        #[cfg(not(unix))]
        let identity = String::new(); // Windows exact replacement proof remains a separate physical gate.
        Some((identity, modified, meta.len()))
    }
    let before = stat(&std::fs::metadata(path).ok()?)?;
    let fingerprint = crate::media::manifest::quick_fingerprint(path).ok()?;
    let after = stat(&std::fs::metadata(path).ok()?)?;
    if before != after || fingerprint.file_size != after.2 {
        return None;
    }
    Some(LocalFileStamp {
        identity: after.0,
        modified: after.1,
        fingerprint,
    })
}

/// What the UI asks for when proposing a movie. Identity and stamps are
/// assigned here, never by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchlistInput {
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    pub poster_path: Option<String>,
    pub source_kind: String,
    pub media_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MergeReport {
    pub accepted: usize,
    pub rejected: usize,
    pub changed: usize,
}

fn is_valid_source_kind(kind: &str) -> bool {
    matches!(kind, "localFile" | "online")
}

/// Validate a proposer name from the identity; the display name is user text.
fn validate_name(name: &str) -> Result<(), WatchlistError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(WatchlistError::InvalidProposer);
    }
    Ok(())
}

/// Validate one entry, whether it was built locally or arrived from a peer.
pub fn validate_entry(entry: &WatchlistEntry) -> Result<(), WatchlistError> {
    if entry.entry_id.trim().is_empty() || entry.entry_id.chars().count() > MAX_ENTRY_ID_CHARS {
        return Err(WatchlistError::InvalidEntryId);
    }
    if entry.title.trim().is_empty() {
        return Err(WatchlistError::EmptyTitle);
    }
    if entry.title.chars().count() > MAX_TITLE_CHARS {
        return Err(WatchlistError::TitleTooLong);
    }
    if !is_valid_source_kind(&entry.source_kind) {
        return Err(WatchlistError::InvalidSourceKind);
    }
    if entry.created_at_ms <= 0 || entry.updated_at_ms <= 0 {
        return Err(WatchlistError::InvalidTimestamp);
    }
    if let Some(media_id) = &entry.media_id {
        if media_id.chars().count() > MAX_SOURCE_REF_CHARS
            || media_id.contains(['/', '\\', ':'])
            || media_id.chars().any(char::is_control)
        {
            return Err(WatchlistError::InvalidSourceKind);
        }
    }
    if entry.poster_path.as_ref().is_some_and(|poster| {
        poster.len() > 1024
            || poster.chars().any(char::is_control)
            || !poster.starts_with("https://image.tmdb.org/t/p/")
            || poster.contains(['?', '#'])
    }) {
        return Err(WatchlistError::InvalidSourceKind);
    }
    validate_name(&entry.added_by_name)?;
    if entry.added_by_device_id.trim().is_empty() || entry.added_by_device_id.len() > 128 {
        return Err(WatchlistError::InvalidProposer);
    }
    if entry.updated_by_device_id.trim().is_empty() || entry.updated_by_device_id.len() > 128 {
        return Err(WatchlistError::InvalidProposer);
    }
    Ok(())
}

/// Ordering key of an entry's last write. Higher wins.
fn stamp(entry: &WatchlistEntry) -> (i64, &str) {
    (entry.updated_at_ms, entry.updated_by_device_id.as_str())
}

/// True when `candidate` should replace `current` under the merge rule.
pub(crate) fn supersedes(candidate: &WatchlistEntry, current: &WatchlistEntry) -> bool {
    stamp(candidate)
        .cmp(&stamp(current))
        .then(candidate.deleted.cmp(&current.deleted))
        // Equal actor and wall stamp with conflicting rows is unexpected but
        // possible in a restored duplicate device; deterministic, delete first.
        .then_with(|| {
            if candidate == current {
                std::cmp::Ordering::Equal
            } else {
                let a = serde_json::to_vec(candidate).unwrap_or_default();
                let b = serde_json::to_vec(current).unwrap_or_default();
                a.cmp(&b)
            }
        })
        .is_gt()
}

/// Deterministic display order: highest priority first, then oldest proposal.
fn display_order(a: &WatchlistEntry, b: &WatchlistEntry) -> std::cmp::Ordering {
    b.priority
        .cmp(&a.priority)
        .then(a.created_at_ms.cmp(&b.created_at_ms))
        .then(a.entry_id.cmp(&b.entry_id))
}

/// Merge `incoming` into `local` and return the converged list.
///
/// Preserve the durable local union; count malformed incoming rows so the
/// transaction can refuse the whole page rather than silently accepting a
/// subset. The storage layer enforces total retained capacity.
pub fn merge_lists(
    local: &[WatchlistEntry],
    incoming: &[WatchlistEntry],
) -> (Vec<WatchlistEntry>, MergeReport) {
    let mut merged: BTreeMap<String, WatchlistEntry> = BTreeMap::new();
    let mut report = MergeReport::default();

    for entry in local {
        // Never discard an existing retained row merely because a new schema
        // validator would not admit it today. Sync refuses invalid pages.
        merged.insert(entry.entry_id.clone(), entry.clone());
    }
    report.rejected = incoming.len().saturating_sub(MAX_SYNC_ENTRIES);

    let mut accepted_ids = std::collections::BTreeSet::new();
    for entry in incoming.iter().take(MAX_SYNC_ENTRIES) {
        if validate_entry(entry).is_err() {
            report.rejected += 1;
            continue;
        }
        report.accepted += 1;
        match merged.get(&entry.entry_id) {
            Some(current) if !supersedes(entry, current) => {}
            _ => {
                merged.insert(entry.entry_id.clone(), entry.clone());
                accepted_ids.insert(entry.entry_id.clone());
            }
        }
    }

    let mut all: Vec<WatchlistEntry> = merged.into_values().collect();
    all.sort_by(|a, b| a.deleted.cmp(&b.deleted).then_with(|| display_order(a, b)));
    report.changed = accepted_ids.len();
    (all, report)
}

/// Pages for an exact empty serialized client request or server envelope.
/// Compute JSON array expansion (entries and commas) before any send. The
/// caller reserves the worst-case sequence/time overhead, and validates the
/// full list before returning pages so a bad row never hides the rest.
pub fn sync_pages(
    entries: &[WatchlistEntry],
    empty_frame_bytes: usize,
) -> Result<Vec<Vec<WatchlistEntry>>, WatchlistError> {
    if entries.len() > MAX_RETAINED_WATCHLIST_ENTRIES
        || empty_frame_bytes >= crate::protocol::MAX_CONTROL_MESSAGE_BYTES
    {
        return Err(WatchlistError::RetainedCapacity);
    }
    let mut pages = Vec::new();
    let mut page = Vec::new();
    let mut size = empty_frame_bytes;
    for entry in entries {
        validate_entry(entry)?;
        let bytes = serde_json::to_vec(entry)
            .map_err(|_| WatchlistError::InvalidPage)?
            .len();
        if empty_frame_bytes.saturating_add(bytes) > crate::protocol::MAX_CONTROL_MESSAGE_BYTES {
            return Err(WatchlistError::InvalidPage);
        }
        if page.len() == MAX_SYNC_ENTRIES
            || size.saturating_add(bytes + usize::from(!page.is_empty()))
                > crate::protocol::MAX_CONTROL_MESSAGE_BYTES
        {
            pages.push(std::mem::take(&mut page));
            size = empty_frame_bytes;
        }
        size += bytes + usize::from(!page.is_empty());
        page.push(entry.clone());
    }
    if !page.is_empty() {
        pages.push(page);
    }
    Ok(pages)
}

/// Build a new entry proposed on this device.
pub fn new_entry(
    input: WatchlistInput,
    device_id: &str,
    display_name: &str,
    now_ms: i64,
    existing: &[WatchlistEntry],
) -> Result<WatchlistEntry, WatchlistError> {
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err(WatchlistError::EmptyTitle);
    }
    validate_name(display_name)?;
    if device_id.trim().is_empty() {
        return Err(WatchlistError::InvalidProposer);
    }
    if !is_valid_source_kind(&input.source_kind) {
        return Err(WatchlistError::InvalidSourceKind);
    }
    let priority = existing
        .iter()
        .filter(|entry| !entry.deleted)
        .map(|entry| entry.priority)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let entry = WatchlistEntry {
        entry_id: Uuid::now_v7().to_string(),
        title,
        year: input.year,
        tmdb_id: input.tmdb_id,
        poster_path: input.poster_path,
        source_kind: input.source_kind,
        media_id: input.media_id,
        priority,
        watched: false,
        added_by_device_id: device_id.to_string(),
        added_by_name: display_name.trim().to_string(),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        updated_by_device_id: device_id.to_string(),
        deleted: false,
    };
    validate_entry(&entry)?;
    Ok(entry)
}

/// An existing live entry for the same movie, so re-proposing a title the
/// friend already added does not create a duplicate row.
pub fn find_duplicate<'a>(
    entries: &'a [WatchlistEntry],
    input: &WatchlistInput,
) -> Option<&'a WatchlistEntry> {
    let title = input.title.trim().to_lowercase();
    entries.iter().find(|entry| {
        !entry.deleted
            && match (input.tmdb_id, entry.tmdb_id) {
                (Some(left), Some(right)) => left == right,
                _ => entry.title.trim().to_lowercase() == title && entry.year == input.year,
            }
    })
}

/// Apply a local mutation (the caller owns the clock): bump the stamp so the
/// change wins over any stale copy the peers hold.
pub fn touch(entry: &mut WatchlistEntry, device_id: &str, now_ms: i64) {
    entry.updated_at_ms = now_ms.max(entry.updated_at_ms.saturating_add(1));
    entry.updated_by_device_id = device_id.to_string();
}

/// Local UI-only authority for an active unwatched row move. Both exact rows
/// are the versions actually displayed to the user, not peer mutation data.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VisibleWatchlistMove {
    pub entry: WatchlistEntry,
    pub neighbor: WatchlistEntry,
    pub delta: i32,
}

/// Swap two adjacent displayed active unwatched slots against the latest
/// transaction-owned rows. A watched row between them must not absorb the
/// move; watched and retained overflow positions are never moved by this
/// operation. Keep the existing full-list reorder separately for promotion.
pub fn reorder_visible_proposal(
    entries: &mut [WatchlistEntry],
    scope: &VisibleWatchlistMove,
    device_id: &str,
    now_ms: i64,
) -> Result<(), WatchlistError> {
    if !matches!(scope.delta, -1 | 1) || scope.entry.entry_id == scope.neighbor.entry_id {
        return Err(WatchlistError::StaleVisibleMove);
    }
    let mut live: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.deleted)
        .map(|(index, _)| index)
        .collect();
    live.sort_by(|left, right| display_order(&entries[*left], &entries[*right]));
    let proposed: Vec<usize> = live
        .iter()
        .take(MAX_WATCHLIST_ENTRIES)
        .enumerate()
        .filter(|(_, index)| !entries[**index].watched)
        .map(|(global_position, _)| global_position)
        .collect();
    let from = proposed
        .iter()
        .position(|position| entries[live[*position]].entry_id == scope.entry.entry_id)
        .ok_or(WatchlistError::StaleVisibleMove)?;
    let to = (from as i32 + scope.delta)
        .try_into()
        .ok()
        .filter(|to: &usize| *to < proposed.len())
        .ok_or(WatchlistError::StaleVisibleMove)?;
    let (left, right) = (proposed[from], proposed[to]);
    // Exact row comparison also handles the deterministic equal-stamp peer
    // conflict: do not act on a different displayed title or a different
    // neighbour merely because its actor/time stamp survived a merge.
    if entries[live[left]] != scope.entry || entries[live[right]] != scope.neighbor {
        return Err(WatchlistError::StaleVisibleMove);
    }
    live.swap(left, right);
    for (rank, index) in live.iter().enumerate() {
        let entry = &mut entries[*index];
        let new_priority = (live.len() - rank) as u32;
        if entry.priority != new_priority {
            entry.priority = new_priority;
            touch(entry, device_id, now_ms);
        }
    }
    Ok(())
}

/// Move an entry one slot up (`delta = -1`) or down (`delta = 1`) in the
/// priority order, renumbering only as far as needed.
pub fn reorder(
    entries: &mut [WatchlistEntry],
    entry_id: &str,
    delta: i32,
    device_id: &str,
    now_ms: i64,
) -> Result<(), WatchlistError> {
    let mut live: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.deleted)
        .map(|(index, _)| index)
        .collect();
    live.sort_by(|left, right| display_order(&entries[*left], &entries[*right]));
    let position = live
        .iter()
        .position(|index| entries[*index].entry_id == entry_id)
        .ok_or(WatchlistError::UnknownEntry)?;
    let target = position as i32 + delta;
    if target < 0 || target as usize >= live.len() {
        return Ok(());
    }
    let target = target as usize;
    let moved = live.remove(position);
    live.insert(target, moved);
    // Renumber live entries by their new order; only the moved entry needs a
    // fresh stamp, the rest keep theirs so peers accept the new ranks.
    for (rank, index) in live.iter().enumerate() {
        let entry = &mut entries[*index];
        let new_priority = (live.len() - rank) as u32;
        if entry.priority != new_priority {
            entry.priority = new_priority;
            touch(entry, device_id, now_ms);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, title: &str, updated_at_ms: i64, device: &str) -> WatchlistEntry {
        WatchlistEntry {
            entry_id: id.to_string(),
            title: title.to_string(),
            year: Some(2024),
            tmdb_id: None,
            poster_path: None,
            source_kind: "localFile".to_string(),
            media_id: None,
            priority: 1,
            watched: false,
            added_by_device_id: device.to_string(),
            added_by_name: "Ada".to_string(),
            created_at_ms: 1_000,
            updated_at_ms,
            updated_by_device_id: device.to_string(),
            deleted: false,
        }
    }

    fn input(title: &str) -> WatchlistInput {
        WatchlistInput {
            title: title.to_string(),
            year: None,
            tmdb_id: None,
            poster_path: None,
            source_kind: "localFile".to_string(),
            media_id: None,
        }
    }

    #[test]
    fn later_stamp_wins_regardless_of_arrival_order() {
        let older = entry("a", "Dune", 1_000, "device-a");
        let mut newer = older.clone();
        newer.priority = 5;
        newer.updated_at_ms = 2_000;
        newer.updated_by_device_id = "device-b".to_string();

        let (left, _) = merge_lists(std::slice::from_ref(&older), std::slice::from_ref(&newer));
        let (right, _) = merge_lists(std::slice::from_ref(&newer), std::slice::from_ref(&older));
        assert_eq!(left, right);
        assert_eq!(left[0].priority, 5);
    }

    #[test]
    fn equal_stamps_break_ties_by_device_id_so_both_sides_converge() {
        let mut from_a = entry("a", "Dune", 2_000, "device-a");
        from_a.priority = 2;
        let mut from_b = entry("a", "Dune", 2_000, "device-b");
        from_b.priority = 9;

        let (left, _) = merge_lists(std::slice::from_ref(&from_a), std::slice::from_ref(&from_b));
        let (right, _) = merge_lists(std::slice::from_ref(&from_b), std::slice::from_ref(&from_a));
        assert_eq!(left, right);
        assert_eq!(left[0].priority, 9, "device-b wins the tie on both sides");
    }

    #[test]
    fn removal_is_a_tombstone_that_beats_an_older_edit() {
        let live = entry("a", "Dune", 1_000, "device-a");
        let mut removed = live.clone();
        removed.deleted = true;
        removed.updated_at_ms = 2_000;
        removed.updated_by_device_id = "device-b".to_string();

        let (merged, report) =
            merge_lists(std::slice::from_ref(&live), std::slice::from_ref(&removed));
        assert_eq!(merged.len(), 1);
        assert!(merged[0].deleted);
        assert_eq!(report.changed, 1);

        // The peer that only has the live row pushes it again: the tombstone
        // is newer, so the movie stays removed.
        let (again, _) = merge_lists(&merged, &[live]);
        assert!(again[0].deleted);
    }

    #[test]
    fn a_newer_edit_can_bring_a_removed_movie_back() {
        let mut removed = entry("a", "Dune", 1_000, "device-a");
        removed.deleted = true;
        removed.updated_at_ms = 2_000;

        let mut restored = removed.clone();
        restored.deleted = false;
        restored.updated_at_ms = 3_000;
        restored.updated_by_device_id = "device-b".to_string();

        let (merged, _) = merge_lists(&[removed], &[restored]);
        assert!(!merged[0].deleted);
    }

    #[test]
    fn offline_edits_on_both_devices_converge_after_one_sync() {
        let base = entry("a", "Dune", 1_000, "device-a");
        let mut watched = base.clone();
        watched.watched = true;
        watched.updated_at_ms = 2_000;

        let mut reprioritized = base.clone();
        reprioritized.priority = 7;
        reprioritized.updated_at_ms = 3_000;
        reprioritized.updated_by_device_id = "device-b".to_string();

        let (host, _) = merge_lists(&[watched.clone()], &[reprioritized.clone()]);
        let (guest, _) = merge_lists(&[reprioritized], &[watched]);
        assert_eq!(host, guest);
        // Last write wins wholesale: the later edit carries its own flags.
        assert_eq!(host[0].priority, 7);
        assert!(!host[0].watched);
    }

    #[test]
    fn malformed_peer_entries_are_rejected_without_dropping_good_ones() {
        let good = entry("a", "Dune", 1_000, "device-a");
        let mut empty_title = entry("b", "  ", 1_000, "device-b");
        empty_title.title = "   ".to_string();
        let mut bad_kind = entry("c", "Heat", 1_000, "device-b");
        bad_kind.source_kind = "ftp".to_string();
        let mut zero_stamp = entry("d", "Heat", 0, "device-b");
        zero_stamp.updated_at_ms = 0;

        let (merged, report) = merge_lists(&[], &[good, empty_title, bad_kind, zero_stamp]);
        assert_eq!(merged.len(), 1);
        assert_eq!(report.accepted, 1);
        assert_eq!(report.rejected, 3);
    }

    #[test]
    fn active_limit_keeps_ranked_overflow_durable() {
        let local: Vec<WatchlistEntry> = (0..MAX_WATCHLIST_ENTRIES)
            .map(|index| {
                let mut item = entry(&format!("local-{index}"), "Dune", 1_000, "device-a");
                item.priority = 100;
                item
            })
            .collect();
        let incoming: Vec<WatchlistEntry> = (0..50)
            .map(|index| {
                let mut item = entry(&format!("peer-{index}"), "Heat", 2_000, "device-b");
                item.priority = 1;
                item
            })
            .collect();

        let (merged, _) = merge_lists(&local, &incoming);
        assert_eq!(merged.len(), MAX_WATCHLIST_ENTRIES + 50);
        assert!(merged[..MAX_WATCHLIST_ENTRIES]
            .iter()
            .all(|item| item.priority == 100));
        assert!(merged[MAX_WATCHLIST_ENTRIES..]
            .iter()
            .all(|item| item.priority == 1));
    }

    #[test]
    fn retained_tombstone_defeats_old_copy_regardless_of_age() {
        let mut removed = entry("a", "Dune", 1_000, "device-a");
        let old = removed.clone();
        removed.deleted = true;
        removed.updated_at_ms = 2_000;
        let (merged, _) = merge_lists(&[removed.clone()], &[old]);
        assert_eq!(merged, vec![removed]);
    }

    #[test]
    fn new_entry_trims_the_title_and_ranks_above_existing_entries() {
        let existing = vec![entry("a", "Dune", 1_000, "device-a")];
        let created =
            new_entry(input("  Heat  "), "device-b", " Grace ", 5_000, &existing).expect("valid");
        assert_eq!(created.title, "Heat");
        assert_eq!(created.added_by_name, "Grace");
        assert_eq!(created.priority, 2);
        assert_eq!(created.updated_at_ms, 5_000);
    }

    #[test]
    fn new_entry_rejects_blank_titles_and_proposers() {
        assert_eq!(
            new_entry(input("   "), "device-b", "Grace", 5_000, &[]).unwrap_err(),
            WatchlistError::EmptyTitle
        );
        assert_eq!(
            new_entry(input("Heat"), "device-b", "   ", 5_000, &[]).unwrap_err(),
            WatchlistError::InvalidProposer
        );
        assert!(new_entry(input("Heat"), "device-b", "Grace", 5_000, &[]).is_ok());
    }

    #[test]
    fn duplicate_proposals_are_detected_by_title_year_or_tmdb_id() {
        let mut existing = entry("a", "Dune", 1_000, "device-a");
        existing.year = Some(2021);
        existing.tmdb_id = Some(438_631);
        let entries = vec![existing];

        let mut by_tmdb = input("Some localized title");
        by_tmdb.tmdb_id = Some(438_631);
        by_tmdb.year = Some(1999);
        assert!(find_duplicate(&entries, &by_tmdb).is_some());

        let mut by_title = input(" dune ");
        by_title.year = Some(2021);
        assert!(find_duplicate(&entries, &by_title).is_some());

        let mut different = input("Heat");
        different.year = Some(1995);
        assert!(find_duplicate(&entries, &different).is_none());
    }

    #[test]
    fn reorder_moves_an_entry_up_and_stamps_only_what_changed() {
        let mut entries = vec![
            entry("a", "Dune", 1_000, "device-a"),
            entry("b", "Heat", 1_000, "device-a"),
            entry("c", "Alien", 1_000, "device-a"),
        ];
        entries[0].priority = 3;
        entries[1].priority = 2;
        entries[2].priority = 1;

        reorder(&mut entries, "c", -1, "device-a", 5_000).expect("reorder");
        let by_id = |id: &str| entries.iter().find(|entry| entry.entry_id == id).unwrap();
        assert_eq!(by_id("c").priority, 2);
        assert_eq!(by_id("b").priority, 1);
        assert_eq!(by_id("c").updated_at_ms, 5_000);
        // Sorting by display order puts Alien above Heat now.
        let mut sorted = entries.clone();
        sorted.sort_by(display_order);
        assert_eq!(sorted[0].entry_id, "a");
        assert_eq!(sorted[1].entry_id, "c");
        assert_eq!(sorted[2].entry_id, "b");
    }

    #[test]
    fn reorder_at_the_edges_is_a_no_op() {
        let mut entries = vec![entry("a", "Dune", 1_000, "device-a")];
        reorder(&mut entries, "a", -1, "device-a", 2_000).expect("no-op");
        assert_eq!(entries[0].priority, 1);
        assert_eq!(
            reorder(&mut entries, "missing", 1, "device-a", 2_000).unwrap_err(),
            WatchlistError::UnknownEntry
        );
    }

    #[test]
    fn entries_serialize_with_camel_case_fields_for_the_ui() {
        let value = serde_json::to_value(entry("a", "Dune", 1_000, "device-a")).expect("json");
        assert!(value.get("entryId").is_some());
        assert!(value.get("updatedAtMs").is_some());
        assert!(value.get("deleted").is_some());
    }
}
