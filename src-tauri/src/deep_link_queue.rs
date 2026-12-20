//! The native process owns pending invitations until the main UI explicitly
//! acknowledges opening/dismissing them. Event wakeups never carry an invite.
use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 16;
const MAX_RECENT: usize = 32;
const MAX_INVITE_BYTES: usize = 4096;
const NATIVE_DUPLICATE_WINDOW: Duration = Duration::from_secs(2);

#[derive(Clone, serde::Serialize)]
pub(crate) struct QueuedInvite {
    id: u32,
    url: String,
}

#[derive(serde::Serialize)]
pub(crate) struct PendingInviteView {
    revision: u32,
    links: Vec<QueuedInvite>,
}

#[derive(Default)]
struct Queue {
    revision: u32,
    next_id: u32,
    pending: VecDeque<QueuedInvite>,
    recent: VecDeque<(String, Instant)>,
}

#[derive(Default)]
pub(crate) struct PendingDeepLinks(Mutex<Queue>);

impl PendingDeepLinks {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn push(&self, value: &str) -> bool {
        let raw = value.trim();
        if raw.len() > MAX_INVITE_BYTES {
            return false;
        }
        let Some((scheme, _)) = raw.split_once("://") else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("movieparty") {
            return false;
        }
        let now = Instant::now();
        let mut queue = self.lock();
        queue
            .recent
            .retain(|(_, sent)| now.duration_since(*sent) < NATIVE_DUPLICATE_WINDOW);
        if queue.pending.len() >= MAX_PENDING
            || queue.pending.iter().any(|invite| invite.url == raw)
            || queue.recent.iter().any(|(url, _)| url == raw)
        {
            return false;
        }

        queue.next_id += 1;
        let id = queue.next_id;
        queue.pending.push_back(QueuedInvite {
            id,
            url: raw.to_owned(),
        });
        queue.revision += 1;
        true
    }

    pub(crate) fn view(&self) -> PendingInviteView {
        let queue = self.lock();
        PendingInviteView {
            revision: queue.revision,
            links: queue.pending.iter().cloned().collect(),
        }
    }

    pub(crate) fn acknowledge(&self, id: u32) -> PendingInviteView {
        let mut queue = self.lock();
        if queue.pending.front().is_some_and(|link| link.id == id) {
            if let Some(link) = queue.pending.pop_front() {
                if queue.recent.len() == MAX_RECENT {
                    queue.recent.pop_front();
                }
                queue.recent.push_back((link.url, Instant::now()));
                queue.revision += 1;
            }
        }
        PendingInviteView {
            revision: queue.revision,
            links: queue.pending.iter().cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingDeepLinks, MAX_PENDING};

    #[test]
    fn reading_does_not_lose_links_and_only_the_head_can_be_acknowledged() {
        let queue = PendingDeepLinks::default();
        assert!(queue.push("movieparty://friend/fixture-friend"));
        assert!(queue.push("movieparty://join/fixture-room"));
        assert!(!queue.push("movieparty://friend/fixture-friend"));
        let first = queue.view();
        assert_eq!(first.links.len(), 2);
        assert_eq!(
            queue.view().links.len(),
            2,
            "an interrupted listener cannot drain the queue"
        );
        assert_eq!(
            queue.acknowledge(first.links[1].id).revision,
            first.revision
        );
        let second = queue.acknowledge(first.links[0].id);
        assert_eq!(second.links[0].id, first.links[1].id);
        assert!(second.revision > first.revision);
        assert!(
            !queue.push("movieparty://friend/fixture-friend"),
            "repeated OS delivery after ACK"
        );
        assert_eq!(queue.acknowledge(first.links[0].id).links.len(), 1);
    }

    #[test]
    fn refuses_other_schemes_and_preserves_unhandled_entries_at_the_cap() {
        let queue = PendingDeepLinks::default();
        assert!(!queue.push("https://example.test"));
        for index in 0..MAX_PENDING {
            assert!(queue.push(&format!("movieparty://join/fixture-{index}")));
        }
        assert!(!queue.push("movieparty://join/last"));
        assert_eq!(queue.view().links[0].url, "movieparty://join/fixture-0");
        assert_eq!(queue.view().links.len(), MAX_PENDING);
    }
}
