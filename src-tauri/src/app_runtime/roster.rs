//! M13: the room roster.
//!
//! V1 stored exactly one peer (`peer_participant: Option<ParticipantSnapshot>`)
//! because the transport seated exactly one guest. M13 seats a bounded group,
//! so the single slot became this roster.
//!
//! The roster is deliberately a `Vec` in join order rather than a map: a party
//! is at most `MAX_GUESTS + 1` people, so a linear scan is free, ordering is
//! the UI's participant order, and every "for each member" site reads as a
//! loop over members instead of an `Option` unwrap that silently means "the
//! other side".
//!
//! Two accessors exist because they carry different intent, and mixing them is
//! how a group session misbehaves:
//!
//! - [`PeerRoster::get_mut`] / [`PeerRoster::iter_mut`] — *attributed* work: a
//!   readiness report from `device-7` updates member `device-7` and nobody else.
//! - [`PeerRoster::sole_mut`] — *two-person* work: only meaningful when the
//!   room really has one peer (a guest's view of its host). It returns `None`
//!   once a second peer exists, so a group session cannot accidentally apply a
//!   one-guest assumption to a whole roster.
use super::ParticipantSnapshot;

#[derive(Debug, Clone, Default)]
pub struct PeerRoster {
    members: Vec<ParticipantSnapshot>,
}

impl PeerRoster {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &ParticipantSnapshot> {
        self.members.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut ParticipantSnapshot> {
        self.members.iter_mut()
    }

    /// The member with this device id, if seated.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut ParticipantSnapshot> {
        self.members.iter_mut().find(|member| member.id == id)
    }

    pub fn get(&self, id: &str) -> Option<&ParticipantSnapshot> {
        self.members.iter().find(|member| member.id == id)
    }

    /// The one peer of a two-person room. `None` for zero *and* for two or more
    /// peers, so a group session cannot take a one-peer shortcut.
    pub fn sole_mut(&mut self) -> Option<&mut ParticipantSnapshot> {
        if self.members.len() == 1 {
            self.members.first_mut()
        } else {
            None
        }
    }

    /// Insert a member, or refresh the existing one in place (keeping join order
    /// so a reconnect does not reshuffle the roster).
    pub fn upsert(&mut self, snapshot: ParticipantSnapshot) {
        if let Some(existing) = self.get_mut(&snapshot.id) {
            *existing = snapshot;
        } else {
            self.members.push(snapshot);
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.members.len();
        self.members.retain(|member| member.id != id);
        self.members.len() != before
    }

    pub fn clear(&mut self) {
        self.members.clear();
    }

    pub fn connected_count(&self) -> usize {
        self.members
            .iter()
            .filter(|member| member.connected)
            .count()
    }

    pub fn any_connected(&self) -> bool {
        self.connected_count() > 0
    }

    pub fn ids(&self) -> Vec<String> {
        self.members
            .iter()
            .map(|member| member.id.clone())
            .collect()
    }

    /// Mark every member disconnected. Used when the room itself goes away (the
    /// host left, the party ended) rather than when one member's transport
    /// dropped, which is attributed by device id instead.
    pub fn mark_all_disconnected(&mut self) {
        for member in &mut self.members {
            member.connected = false;
            member.media_ready = false;
        }
    }

    /// Group readiness: every *connected* member has reported media-ready with
    /// at least `minimum_buffer_ms` buffered.
    ///
    /// Returns the members that are holding the group up, so the UI can name
    /// them ("Waiting for Ada") instead of showing an anonymous spinner. An
    /// empty roster is *not* ready: a room with no peer has nothing to start
    /// with, and treating it as ready would start playback into an empty room.
    pub fn blocking_members(&self, minimum_buffer_ms: u64) -> Vec<ParticipantSnapshot> {
        self.members
            .iter()
            .filter(|member| {
                member.connected
                    && (!member.media_ready || member.buffer_ahead_ms < minimum_buffer_ms)
            })
            .cloned()
            .collect()
    }

    pub fn all_ready(&self, minimum_buffer_ms: u64) -> bool {
        self.any_connected() && self.blocking_members(minimum_buffer_ms).is_empty()
    }

    /// Members currently stalling with too little buffered — the group's pause
    /// blame list, not a single slot.
    pub fn stalled_members(&self, minimum_buffer_ms: u64) -> Vec<String> {
        self.members
            .iter()
            .filter(|member| member.connected && member.buffer_ahead_ms < minimum_buffer_ms)
            .map(|member| member.display_name.clone())
            .collect()
    }

    /// `stalled_members` addressed by stable device id, for the surfaces that
    /// have to point at one member when two of them share a display name.
    pub fn stalled_member_ids(&self, minimum_buffer_ms: u64) -> Vec<String> {
        self.members
            .iter()
            .filter(|member| member.connected && member.buffer_ahead_ms < minimum_buffer_ms)
            .map(|member| member.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(
        id: &str,
        name: &str,
        connected: bool,
        ready: bool,
        buffer: u64,
    ) -> ParticipantSnapshot {
        ParticipantSnapshot {
            id: id.into(),
            display_name: name.into(),
            role: "GUEST".into(),
            connected,
            media_ready: ready,
            camera_enabled: false,
            microphone_enabled: false,
            buffer_ahead_ms: buffer,
        }
    }

    #[test]
    fn upsert_keeps_join_order_and_refreshes_in_place() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("a", "Ada", true, false, 0));
        roster.upsert(member("b", "Bo", true, false, 0));
        roster.upsert(member("a", "Ada", true, true, 4000));

        assert_eq!(roster.ids(), vec!["a", "b"], "reconnect must not reorder");
        assert!(roster.get("a").expect("ada").media_ready);
    }

    #[test]
    fn sole_mut_refuses_to_pick_a_peer_out_of_a_group() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("host", "Host", true, false, 0));
        assert!(roster.sole_mut().is_some(), "one peer is unambiguous");

        roster.upsert(member("guest", "Guest", true, false, 0));
        assert!(
            roster.sole_mut().is_none(),
            "a two-member roster must not answer the one-peer question"
        );
    }

    #[test]
    fn group_readiness_names_the_members_that_block_it() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("a", "Ada", true, true, 5000));
        roster.upsert(member("b", "Bo", true, false, 0));
        roster.upsert(member("c", "Cy", false, false, 0));

        assert!(!roster.all_ready(2000));
        let blocking = roster.blocking_members(2000);
        assert_eq!(blocking.len(), 1);
        assert_eq!(
            blocking[0].id, "b",
            "a disconnected member cannot block a start"
        );

        roster.get_mut("b").expect("bo").media_ready = true;
        roster.get_mut("b").expect("bo").buffer_ahead_ms = 5000;
        assert!(roster.all_ready(2000), "every connected member is ready");
    }

    #[test]
    fn m36_no_connected_participant_means_no_consensus() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("guest", "Ada", false, true, 9000));
        assert!(
            !roster.all_ready(5000),
            "disconnected seats cannot make a group ready"
        );
    }

    #[test]
    fn an_empty_roster_is_not_ready() {
        let roster = PeerRoster::new();
        assert!(
            !roster.all_ready(0),
            "a room with no peer has nobody to start with"
        );
    }

    #[test]
    fn removing_a_member_does_not_disturb_the_rest() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("a", "Ada", true, true, 0));
        roster.upsert(member("b", "Bo", true, true, 0));

        assert!(roster.remove("a"));
        assert_eq!(roster.ids(), vec!["b"]);
        assert!(
            !roster.remove("a"),
            "removing twice reports nothing removed"
        );
    }

    #[test]
    fn stalled_members_are_a_list_not_one_blame_slot() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("a", "Ada", true, true, 500));
        roster.upsert(member("b", "Bo", true, true, 300));

        let stalled = roster.stalled_members(1000);
        assert_eq!(stalled, vec!["Ada", "Bo"]);
    }

    #[test]
    fn stalled_ids_tell_two_members_apart_when_they_share_a_name() {
        let mut roster = PeerRoster::new();
        roster.upsert(member("phone-a", "Sam", true, true, 400));
        roster.upsert(member("phone-b", "Sam", true, true, 9_000));

        // The name list cannot say which Sam is short: one entry, ambiguous.
        assert_eq!(roster.stalled_members(5_000), vec!["Sam"]);
        assert_eq!(
            roster.stalled_member_ids(5_000),
            vec!["phone-a"],
            "only the member that is actually short of buffer is named"
        );

        roster.get_mut("phone-a").expect("sam a").buffer_ahead_ms = 6_000;
        assert!(roster.stalled_member_ids(5_000).is_empty());
    }
}
