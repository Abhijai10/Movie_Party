pub const V1_PARTICIPANT_COUNT: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParticipantReadiness {
    pub player_ready: bool,
    pub adapter_confirmed: bool,
    pub buffer_ahead_ms: u64,
    pub stalled: bool,
}

impl ParticipantReadiness {
    pub fn ready(buffer_ahead_ms: u64) -> Self {
        Self {
            player_ready: true,
            adapter_confirmed: false,
            buffer_ahead_ms,
            stalled: false,
        }
    }

    pub fn confirmed_adapter() -> Self {
        Self {
            adapter_confirmed: true,
            ..Self::ready(0)
        }
    }
    pub fn satisfies(self, minimum: u64) -> bool {
        self.player_ready
            && !self.stalled
            && (self.adapter_confirmed || self.buffer_ahead_ms >= minimum)
    }
    pub fn not_ready(_reason: &str) -> Self {
        Self {
            player_ready: false,
            adapter_confirmed: false,
            buffer_ahead_ms: 0,
            stalled: false,
        }
    }
}

pub fn all_participants_ready(
    host: ParticipantReadiness,
    guest: ParticipantReadiness,
    minimum_buffer_ms: u64,
) -> bool {
    [host, guest]
        .into_iter()
        .all(|participant| participant.satisfies(minimum_buffer_ms))
}

/// M13: the group readiness window. A member that has not reported ready within
/// this window stops holding the start, so one dead laptop cannot stall a
/// party forever. The window is deliberately generous relative to a seek (a
/// member on a slow disk can need several seconds), and it is *reported*: the
/// host sees who was skipped, rather than the group silently starting without
/// them.
pub const GROUP_READY_WINDOW_MS: u64 = 20_000;

/// The readiness verdict for a group of any size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupReadiness {
    /// Members the group is waiting for: connected, seated, and not ready.
    pub blocking: Vec<String>,
    /// Whether the group may start now: at least one member is present and
    /// nobody is blocking.
    pub ready: bool,
    /// Whether the wait has outlived [`GROUP_READY_WINDOW_MS`], in which case
    /// the host may start with the members that are ready and name the ones
    /// that were skipped.
    pub window_expired: bool,
}

/// Evaluate readiness for a group. `members` is every seated member *including*
/// the host; `waited_ms` is how long the group has been waiting for them.
///
/// The two-person verdict is a special case of this, not a separate rule: with
/// one ready guest the result is `ready`. It is kept separate in the V1
/// function above only because the local coordinator's flags are still a pair.
pub fn group_readiness(
    members: &[(&str, ParticipantReadiness)],
    minimum_buffer_ms: u64,
    waited_ms: u64,
) -> GroupReadiness {
    let blocking: Vec<String> = members
        .iter()
        .filter(|(_, readiness)| !readiness.satisfies(minimum_buffer_ms))
        .map(|(name, _)| (*name).to_owned())
        .collect();

    GroupReadiness {
        ready: !members.is_empty() && blocking.is_empty(),
        window_expired: !blocking.is_empty() && waited_ms >= GROUP_READY_WINDOW_MS,
        blocking,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        all_participants_ready, group_readiness, ParticipantReadiness, GROUP_READY_WINDOW_MS,
    };

    fn ready(buffer: u64) -> ParticipantReadiness {
        ParticipantReadiness::ready(buffer)
    }

    #[test]
    fn a_group_starts_only_when_every_member_is_ready() {
        let members = [
            ("Host", ready(5_000)),
            ("Ada", ready(5_000)),
            ("Bo", ready(5_000)),
        ];
        let verdict = group_readiness(&members, 5_000, 0);
        assert!(verdict.ready);
        assert!(verdict.blocking.is_empty());
    }

    #[test]
    fn a_group_names_every_member_that_holds_it_up() {
        let members = [
            ("Host", ready(5_000)),
            ("Ada", ParticipantReadiness::not_ready("seeking")),
            ("Bo", ready(100)),
        ];
        let verdict = group_readiness(&members, 5_000, 1_000);
        assert!(!verdict.ready);
        assert_eq!(verdict.blocking, vec!["Ada", "Bo"]);
        assert!(!verdict.window_expired, "the window has not run out yet");
    }

    #[test]
    fn the_window_expires_so_one_dead_member_cannot_stall_the_party() {
        let members = [
            ("Host", ready(5_000)),
            ("Ada", ParticipantReadiness::not_ready("gone")),
        ];
        let verdict = group_readiness(&members, 5_000, GROUP_READY_WINDOW_MS);
        assert!(!verdict.ready, "not ready while a member is still blocking");
        assert!(
            verdict.window_expired,
            "the host must be able to start without the missing member"
        );
        assert_eq!(verdict.blocking, vec!["Ada"]);
    }

    #[test]
    fn an_empty_group_is_never_ready_to_start() {
        assert!(!group_readiness(&[], 0, 0).ready);
    }

    #[test]
    fn a_two_person_room_is_just_the_smallest_group() {
        let members = [("Host", ready(5_000)), ("Guest", ready(5_000))];
        assert!(group_readiness(&members, 5_000, 0).ready);
    }

    #[test]
    fn requires_both_participants_to_be_ready() {
        assert!(all_participants_ready(
            ParticipantReadiness::ready(5_000),
            ParticipantReadiness::ready(5_000),
            5_000,
        ));
        assert!(!all_participants_ready(
            ParticipantReadiness::ready(5_000),
            ParticipantReadiness {
                stalled: true,
                ..ParticipantReadiness::ready(5_000)
            },
            5_000,
        ));
    }
}
