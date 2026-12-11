//! Shared viewing statistics — counts, never content.
//!
//! Statistics are an opt-in projection of the local watch history: a device
//! counts its own rows and shares four numbers plus a display name. The
//! aggregate the room sees (`RoomTotals`) is computed from the merged rows, so
//! no server, no analytics endpoint and no per-title traffic is involved.

use serde::{Deserialize, Serialize};

use super::{
    history::WatchHistoryEntry, supersedes, validate_id, validate_stamp, validate_text,
    MergeReport, SocialError,
};

pub const MAX_NAME_CHARS: usize = 64;

/// One device's viewing totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewingStats {
    pub device_id: String,
    /// The display name the owner already shares with friends.
    pub display_name: String,
    pub parties_joined: u32,
    pub titles_watched: u32,
    pub minutes_watched: u32,
    pub updated_at_ms: i64,
    pub updated_by_device_id: String,
}

impl ViewingStats {
    pub fn validate(&self) -> Result<(), SocialError> {
        validate_id(&self.device_id, SocialError::InvalidDevice)?;
        validate_text(
            &self.display_name,
            MAX_NAME_CHARS,
            SocialError::InvalidDevice,
        )?;
        validate_stamp(self.updated_at_ms, &self.updated_by_device_id)
    }
}

/// Fold this device's history into its totals.
///
/// `parties_joined` counts distinct parties this device was actually in, which
/// is why it uses the (device-local) party id and is therefore only computed
/// on the owning device.
pub fn compute_local(
    history: &[WatchHistoryEntry],
    device_id: &str,
    display_name: &str,
    now_ms: i64,
) -> ViewingStats {
    let mut parties: Vec<&str> = Vec::new();
    let mut titles = 0u32;
    let mut minutes = 0u64;
    for entry in history
        .iter()
        .filter(|entry| entry.device_id == device_id && !entry.deleted)
    {
        titles += 1;
        minutes = minutes.saturating_add(entry.minutes_watched() as u64);
        if let Some(party) = entry.party_id.as_deref() {
            if !parties.contains(&party) {
                parties.push(party);
            }
        }
    }
    ViewingStats {
        device_id: device_id.to_string(),
        display_name: display_name.trim().to_string(),
        parties_joined: parties.len().min(u32::MAX as usize) as u32,
        titles_watched: titles,
        minutes_watched: minutes.min(u32::MAX as u64) as u32,
        updated_at_ms: now_ms.max(1),
        updated_by_device_id: device_id.to_string(),
    }
}

/// Outbound view: nothing unless the owner opted in.
pub fn outbound(stats: &[ViewingStats], limit: usize) -> Vec<ViewingStats> {
    stats
        .iter()
        .filter(|row| row.validate().is_ok())
        .take(limit)
        .cloned()
        .collect()
}

pub fn merge_one(current: &ViewingStats, incoming: &ViewingStats) -> ViewingStats {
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

/// Merge inbound rows per device. Totals never add up across devices: each
/// device owns its own row, and the newest row for that device wins.
pub fn merge_into(local: &mut Vec<ViewingStats>, incoming: &[ViewingStats]) -> MergeReport {
    let mut report = MergeReport::default();
    for candidate in incoming {
        if candidate.validate().is_err() {
            report.rejected += 1;
            continue;
        }
        report.accepted += 1;
        match local
            .iter_mut()
            .find(|row| row.device_id == candidate.device_id)
        {
            Some(existing) => {
                let merged = merge_one(existing, candidate);
                if *existing != merged {
                    *existing = merged;
                    report.changed += 1;
                }
            }
            None => {
                local.push(candidate.clone());
                report.changed += 1;
            }
        }
    }
    local.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    report
}

/// The room's combined numbers, for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomTotals {
    pub participants: u32,
    pub titles_watched: u32,
    pub minutes_watched: u32,
}

pub fn room_totals(stats: &[ViewingStats]) -> RoomTotals {
    let mut totals = RoomTotals::default();
    for row in stats {
        totals.participants += 1;
        totals.titles_watched = totals.titles_watched.saturating_add(row.titles_watched);
        totals.minutes_watched = totals.minutes_watched.saturating_add(row.minutes_watched);
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::social::history::{WatchHistoryEntry, WatchHistoryInput};

    fn history(title: &str, party: &str, watched_ms: i64, device: &str) -> WatchHistoryEntry {
        WatchHistoryEntry::new(
            WatchHistoryInput {
                title: title.into(),
                year: None,
                tmdb_id: None,
                provider: Some("local".into()),
                source_kind: "localFile".into(),
                media_id: None,
                party_id: Some(party.into()),
                started_at_ms: 1_000,
                watched_ms,
                duration_ms: Some(7_200_000),
            },
            device,
            2_000,
        )
        .unwrap()
    }

    #[test]
    fn totals_come_from_the_owners_own_rows_only() {
        let rows = vec![
            history("A", "party-1", 600_000, "device-a"),
            history("B", "party-1", 300_000, "device-a"),
            history("C", "party-2", 120_000, "device-a"),
            history("D", "party-9", 900_000, "device-b"),
        ];
        let stats = compute_local(&rows, "device-a", "Abhi", 5_000);
        assert_eq!(stats.parties_joined, 2);
        assert_eq!(stats.titles_watched, 3);
        assert_eq!(stats.minutes_watched, 17);
        assert_eq!(stats.display_name, "Abhi");
    }

    #[test]
    fn deleted_rows_do_not_count() {
        let mut gone = history("A", "party-1", 600_000, "device-a");
        gone.mark_deleted("device-a", 3_000).unwrap();
        let stats = compute_local(&[gone], "device-a", "Abhi", 5_000);
        assert_eq!(stats.titles_watched, 0);
        assert_eq!(stats.parties_joined, 0);
    }

    #[test]
    fn each_device_owns_its_row_and_the_newest_wins() {
        let mut local = vec![ViewingStats {
            device_id: "device-a".into(),
            display_name: "Abhi".into(),
            parties_joined: 1,
            titles_watched: 2,
            minutes_watched: 30,
            updated_at_ms: 1_000,
            updated_by_device_id: "device-a".into(),
        }];
        let newer = ViewingStats {
            device_id: "device-a".into(),
            display_name: "Abhi".into(),
            parties_joined: 3,
            titles_watched: 4,
            minutes_watched: 90,
            updated_at_ms: 2_000,
            updated_by_device_id: "device-a".into(),
        };
        let older = ViewingStats {
            updated_at_ms: 500,
            minutes_watched: 1,
            ..newer.clone()
        };
        merge_into(&mut local, &[newer]);
        merge_into(&mut local, &[older]);
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].minutes_watched, 90);
    }

    #[test]
    fn room_totals_sum_what_was_shared() {
        let totals = room_totals(&[
            ViewingStats {
                device_id: "a".into(),
                display_name: "A".into(),
                parties_joined: 1,
                titles_watched: 2,
                minutes_watched: 30,
                updated_at_ms: 1,
                updated_by_device_id: "a".into(),
            },
            ViewingStats {
                device_id: "b".into(),
                display_name: "B".into(),
                parties_joined: 1,
                titles_watched: 3,
                minutes_watched: 45,
                updated_at_ms: 1,
                updated_by_device_id: "b".into(),
            },
        ]);
        assert_eq!(
            totals,
            RoomTotals {
                participants: 2,
                titles_watched: 5,
                minutes_watched: 75
            }
        );
    }

    #[test]
    fn a_row_with_no_name_is_refused() {
        let bad = ViewingStats {
            device_id: "device-a".into(),
            display_name: "   ".into(),
            parties_joined: 0,
            titles_watched: 0,
            minutes_watched: 0,
            updated_at_ms: 1_000,
            updated_by_device_id: "device-a".into(),
        };
        assert!(bad.validate().is_err());
        let mut local = Vec::new();
        assert_eq!(merge_into(&mut local, &[bad]).rejected, 1);
    }
}
