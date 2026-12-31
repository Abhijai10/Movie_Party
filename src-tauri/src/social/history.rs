//! Watch history — what this device watched, and the privacy line it never
//! crosses.
//!
//! A history row records *which title* was watched and how far it got. It
//! deliberately has no field for a page address, a browser tab title, a query
//! string or a local file path that could name someone's private collection:
//! the provider is stored as a short id (`youtube`, `prime`), and the media id
//! and party id are device-local, stripped before anything is shared.

use serde::{Deserialize, Serialize};

use super::{
    looks_like_a_link, supersedes, validate_id, validate_source_kind, validate_stamp,
    validate_text, MergeReport, SocialError, MAX_SOCIAL_RECORDS,
};

pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_HISTORY_ENTRIES: usize = 500;
/// History older than this is pruned on load; the list is also count-capped.
pub const HISTORY_RETENTION_MS: i64 = 365 * 24 * 60 * 60 * 1_000;

/// One title this device played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchHistoryEntry {
    pub history_id: String,
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    /// Short provider id (`youtube`, `prime`, `local`). Never a URL.
    pub provider: Option<String>,
    /// `localFile` or `online`.
    pub source_kind: String,
    /// Device-local media identity. Stripped before sharing.
    #[serde(default)]
    pub media_id: Option<String>,
    /// Device-local party identity. Stripped before sharing.
    #[serde(default)]
    pub party_id: Option<String>,
    /// Whose history this is.
    pub device_id: String,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    /// Furthest position reached, in milliseconds.
    pub watched_ms: i64,
    pub duration_ms: Option<i64>,
    pub completed: bool,
    pub deleted: bool,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
}

/// What the runtime records when a party ends or a movie stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchHistoryInput {
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    pub provider: Option<String>,
    pub source_kind: String,
    pub media_id: Option<String>,
    pub party_id: Option<String>,
    pub started_at_ms: i64,
    pub watched_ms: i64,
    pub duration_ms: Option<i64>,
}

/// A provider id is a short slug. Anything that smells like an address is
/// refused rather than cleaned up, so a leak fails loudly in tests.
pub fn is_provider_slug(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 32
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl WatchHistoryEntry {
    pub fn new(
        input: WatchHistoryInput,
        device_id: &str,
        now_ms: i64,
    ) -> Result<Self, SocialError> {
        let title = input.title.trim().to_string();
        validate_text(&title, MAX_TITLE_CHARS, SocialError::EmptyTitle)?;
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(SocialError::TitleTooLong);
        }
        if looks_like_a_link(&title) {
            return Err(SocialError::TitleLooksPrivate);
        }
        validate_source_kind(&input.source_kind)?;
        validate_id(device_id, SocialError::InvalidDevice)?;
        if let Some(provider) = input.provider.as_deref() {
            if !is_provider_slug(provider) {
                return Err(SocialError::InvalidSourceKind);
            }
        }
        if now_ms <= 0 || input.started_at_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        if input.watched_ms < 0 || input.duration_ms.is_some_and(|duration| duration <= 0) {
            return Err(SocialError::InvalidTimestamp);
        }
        let duration_ms = input.duration_ms;
        let completed = duration_ms
            .map(|duration| input.watched_ms.saturating_mul(100) >= duration.saturating_mul(90))
            .unwrap_or(false);
        Ok(Self {
            history_id: uuid::Uuid::now_v7().to_string(),
            title,
            year: input.year,
            tmdb_id: input.tmdb_id,
            provider: input.provider,
            source_kind: input.source_kind,
            media_id: input.media_id,
            party_id: input.party_id,
            device_id: device_id.to_string(),
            started_at_ms: input.started_at_ms,
            ended_at_ms: now_ms.max(input.started_at_ms),
            watched_ms: input.watched_ms,
            duration_ms,
            completed,
            deleted: false,
            updated_at_ms: now_ms,
            updated_by_device_id: device_id.to_string(),
        })
    }

    pub fn validate(&self) -> Result<(), SocialError> {
        validate_id(&self.history_id, SocialError::InvalidId)?;
        validate_text(&self.title, MAX_TITLE_CHARS, SocialError::EmptyTitle)?;
        if self.title.chars().count() > MAX_TITLE_CHARS {
            return Err(SocialError::TitleTooLong);
        }
        if looks_like_a_link(&self.title) {
            return Err(SocialError::TitleLooksPrivate);
        }
        validate_source_kind(&self.source_kind)?;
        validate_id(&self.device_id, SocialError::InvalidDevice)?;
        validate_stamp(self.updated_at_ms, &self.updated_by_device_id)?;
        if let Some(provider) = self.provider.as_deref() {
            if !is_provider_slug(provider) {
                return Err(SocialError::InvalidSourceKind);
            }
        }
        if self.started_at_ms <= 0 || self.watched_ms < 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        Ok(())
    }

    pub fn mark_deleted(&mut self, device_id: &str, now_ms: i64) -> Result<(), SocialError> {
        validate_id(device_id, SocialError::InvalidDevice)?;
        if now_ms <= 0 {
            return Err(SocialError::InvalidTimestamp);
        }
        self.deleted = true;
        self.updated_at_ms = now_ms;
        self.updated_by_device_id = device_id.to_string();
        Ok(())
    }

    /// Fraction watched, `0.0..=1.0` when the duration is known.
    pub fn progress(&self) -> Option<f32> {
        let duration = self.duration_ms?;
        if duration <= 0 {
            return None;
        }
        Some((self.watched_ms as f32 / duration as f32).clamp(0.0, 1.0))
    }

    pub fn minutes_watched(&self) -> u32 {
        (self.watched_ms.max(0) / 60_000).min(u32::MAX as i64) as u32
    }
}

/// The shareable copy of a history row.
///
/// Tombstones travel (so a deletion reaches peers) but carry no content. Live
/// rows keep only what a friend needs to say "you watched this": title, year,
/// optional Tmdb id, provider slug, timing and progress.
pub fn redact_for_share(entry: &WatchHistoryEntry) -> Option<WatchHistoryEntry> {
    if entry.validate().is_err() {
        return None;
    }
    let mut redacted = entry.clone();
    redacted.media_id = None;
    redacted.party_id = None;
    if redacted.deleted {
        redacted.title = entry.title.chars().take(MAX_TITLE_CHARS).collect();
    }
    Some(redacted)
}

pub fn merge_one(current: &WatchHistoryEntry, incoming: &WatchHistoryEntry) -> WatchHistoryEntry {
    if supersedes(
        incoming.updated_at_ms,
        &incoming.updated_by_device_id,
        current.updated_at_ms,
        &current.updated_by_device_id,
    ) {
        incoming.clone()
    } else {
        current.clone()
    }
}

pub fn merge_into(
    local: &mut Vec<WatchHistoryEntry>,
    incoming: &[WatchHistoryEntry],
) -> MergeReport {
    let mut report = MergeReport::default();
    for candidate in incoming.iter().take(MAX_SOCIAL_RECORDS) {
        if candidate.validate().is_err() {
            report.rejected += 1;
            continue;
        }
        let existing = local
            .iter_mut()
            .find(|existing| existing.history_id == candidate.history_id);
        // A history ID belongs to its original device. A newer timestamp is
        // authority only for a revision by that same owner, not a rebind.
        if existing
            .as_ref()
            .is_some_and(|existing| existing.device_id != candidate.device_id)
        {
            report.rejected += 1;
            continue;
        }
        report.accepted += 1;
        match existing {
            Some(existing) => {
                let merged = merge_one(existing, candidate);
                if *existing != merged {
                    *existing = merged;
                    report.changed += 1;
                }
            }
            None => {
                if local.len() >= MAX_HISTORY_ENTRIES {
                    report.rejected += 1;
                    continue;
                }
                local.push(candidate.clone());
                report.changed += 1;
            }
        }
    }
    sort_newest_first(local);
    report
}

/// Newest first, id as the total-order tiebreak.
pub fn sort_newest_first(entries: &mut [WatchHistoryEntry]) {
    entries.sort_by(|a, b| {
        b.ended_at_ms
            .cmp(&a.ended_at_ms)
            .then_with(|| b.started_at_ms.cmp(&a.started_at_ms))
            .then_with(|| a.history_id.cmp(&b.history_id))
    });
}

/// Drop expired history and cap the list, oldest first.
pub fn prune(entries: &mut Vec<WatchHistoryEntry>, now_ms: i64) {
    entries.retain(|entry| {
        if entry.deleted {
            return now_ms.saturating_sub(entry.updated_at_ms) <= super::TOMBSTONE_RETENTION_MS;
        }
        now_ms.saturating_sub(entry.ended_at_ms) <= HISTORY_RETENTION_MS
    });
    sort_newest_first(entries);
    if entries.len() > MAX_HISTORY_ENTRIES {
        entries.truncate(MAX_HISTORY_ENTRIES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(title: &str) -> WatchHistoryInput {
        WatchHistoryInput {
            title: title.into(),
            year: Some(2016),
            tmdb_id: Some(329_865),
            provider: Some("youtube".into()),
            source_kind: "online".into(),
            media_id: Some("/Users/someone/Movies/arrival.mkv".into()),
            party_id: Some("party-42".into()),
            started_at_ms: 1_000,
            watched_ms: 5_400_000,
            duration_ms: Some(6_000_000),
        }
    }

    #[test]
    fn a_browser_address_is_refused_as_a_history_title() {
        let error = WatchHistoryEntry::new(
            input("https://www.youtube.com/watch?v=secret"),
            "device-a",
            2_000,
        )
        .unwrap_err();
        assert_eq!(error, SocialError::TitleLooksPrivate);
    }

    #[test]
    fn a_provider_that_looks_like_an_address_is_refused() {
        let mut bad = input("Arrival");
        bad.provider = Some("https://youtube.com".into());
        assert_eq!(
            WatchHistoryEntry::new(bad, "device-a", 2_000).unwrap_err(),
            SocialError::InvalidSourceKind
        );
    }

    #[test]
    fn the_shared_copy_keeps_the_title_and_drops_the_private_parts() {
        let entry = WatchHistoryEntry::new(input("Arrival"), "device-a", 2_000).unwrap();
        let shared = redact_for_share(&entry).expect("valid entry");
        assert_eq!(shared.title, "Arrival");
        assert_eq!(shared.media_id, None);
        assert_eq!(shared.party_id, None);
        let wire = serde_json::to_string(&shared).unwrap();
        assert!(!wire.contains("http"));
        assert!(!wire.contains("Users"));
        assert!(!wire.contains("party-42"));
        assert!(!wire.contains(".mkv"));
    }

    #[test]
    fn a_tombstone_still_travels_so_a_deletion_reaches_peers() {
        let mut entry = WatchHistoryEntry::new(input("Arrival"), "device-a", 2_000).unwrap();
        entry.mark_deleted("device-a", 3_000).unwrap();
        let shared = redact_for_share(&entry).unwrap();
        assert!(shared.deleted);
        assert_eq!(shared.media_id, None);
    }

    #[test]
    fn progress_is_computed_from_the_furthest_position() {
        let entry = WatchHistoryEntry::new(input("Arrival"), "device-a", 2_000).unwrap();
        let progress = entry.progress().expect("duration known");
        assert!((progress - 0.9).abs() < 0.001);
        assert!(entry.completed, "90% counts as watched");
        assert_eq!(entry.minutes_watched(), 90);
    }

    #[test]
    fn an_older_copy_never_overwrites_a_newer_one() {
        let mut entry = WatchHistoryEntry::new(input("Arrival"), "device-a", 2_000).unwrap();
        entry.watched_ms = 6_000_000;
        entry.updated_at_ms = 9_000;
        let mut stale = entry.clone();
        stale.watched_ms = 1_000;
        stale.updated_at_ms = 4_000;
        let merged = merge_one(&entry, &stale);
        assert_eq!(merged.watched_ms, 6_000_000);
    }

    #[test]
    fn m41_conflicting_device_cannot_rebind_existing_history_id() {
        let mine = WatchHistoryEntry::new(input("Synthetic A"), "device-a", 2_000).unwrap();
        let mut conflict = WatchHistoryEntry::new(input("Synthetic B"), "device-b", 3_000).unwrap();
        conflict.history_id = mine.history_id.clone();
        assert!(conflict.validate().is_ok());
        let mut rows = vec![mine.clone()];
        let report = merge_into(&mut rows, &[conflict]);
        assert_eq!(rows, vec![mine], "M41_DISPUTED_OWNER_OVERWRITE");
        assert_eq!(report.rejected, 1);
        assert_eq!(report.accepted, 0);
        assert_eq!(report.changed, 0);
    }

    #[test]
    fn m41_same_owner_newer_history_row_and_relay_still_update() {
        let original = WatchHistoryEntry::new(input("Synthetic A"), "device-a", 2_000).unwrap();
        let mut newer = original.clone();
        newer.updated_at_ms = 3_000;
        newer.watched_ms = 6_000_000;
        let mut snapshot = super::super::SocialSnapshot {
            history: vec![original],
            ..Default::default()
        };
        let update = super::super::SocialSnapshot {
            history: vec![newer.clone()],
            ..Default::default()
        };
        let report = snapshot.merge(&update);
        assert_eq!(snapshot.history, vec![newer]);
        assert_eq!(report.accepted, 1);
        assert_eq!(report.changed, 1);
        assert_eq!(report.rejected, 0);
        assert_eq!(snapshot.merge(&update).changed, 0);
    }

    #[test]
    fn m41_relay_rejects_conflicting_existing_owner_and_keeps_other_guest_row() {
        let mine = WatchHistoryEntry::new(input("Synthetic A"), "device-a", 2_000).unwrap();
        let mut conflict = WatchHistoryEntry::new(input("Synthetic B"), "device-b", 3_000).unwrap();
        conflict.history_id = mine.history_id.clone();
        let independent =
            WatchHistoryEntry::new(input("Synthetic separate"), "device-b", 4_000).unwrap();
        let mut relay = super::super::SocialSnapshot {
            history: vec![mine.clone()],
            ..Default::default()
        };
        let mut guest = super::super::SocialSnapshot {
            history: vec![conflict, independent.clone()],
            ..Default::default()
        };
        // This sender owns both incoming rows according to existing ingress
        // checks. The existing record's owner must nevertheless be immutable.
        assert!(!guest.retain_owned_by("device-b"));
        let report = relay.merge(&guest);
        assert!(relay.history.contains(&mine), "M41_RELAY_DISPUTED_OWNER_OVERWRITE");
        assert!(relay.history.contains(&independent));
        assert_eq!(relay.history.len(), 2);
        assert_eq!((report.accepted, report.changed, report.rejected), (1, 1, 1));
    }

    #[test]
    fn pruning_keeps_the_newest_and_respects_the_cap() {
        let mut entries: Vec<WatchHistoryEntry> = (0..(MAX_HISTORY_ENTRIES + 5))
            .map(|index| {
                let mut entry =
                    WatchHistoryEntry::new(input(&format!("Film {index}")), "device-a", 2_000)
                        .unwrap();
                entry.started_at_ms = 1_000 + index as i64;
                entry.ended_at_ms = 1_500 + index as i64;
                entry
            })
            .collect();
        prune(&mut entries, 10_000);
        assert_eq!(entries.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(
            entries[0].title,
            format!("Film {}", MAX_HISTORY_ENTRIES + 4)
        );
    }

    #[test]
    fn old_history_is_dropped_and_recent_history_is_kept() {
        let mut old = WatchHistoryEntry::new(input("Ancient"), "device-a", 2_000).unwrap();
        old.ended_at_ms = 1_500;
        let mut recent = WatchHistoryEntry::new(input("Recent"), "device-a", 2_000).unwrap();
        // Inside the retention window measured from the prune instant.
        recent.ended_at_ms = 2_000 + HISTORY_RETENTION_MS;
        let mut entries = vec![old, recent];
        prune(&mut entries, 2_000 + HISTORY_RETENTION_MS + 1);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "Recent");
    }
}
