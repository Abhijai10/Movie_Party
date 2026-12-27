//! Fixed-text, local-only presentation. The room/transport and provider permission
//! gates never consult these rows. A player report is not an account, licence,
//! transferable session, mirror grant or proof of both timelines.
use super::*;
use crate::providers::{
    playback::{Action, Outcome, Phase},
    selection::{ContentLoadingState, ProviderRoomAuthority, ProviderRoomDescriptor},
};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    #[serde(rename = "Provider account")]
    Account,
    #[serde(rename = "Title access")]
    Access,
    #[serde(rename = "Selected title")]
    Title,
    #[serde(rename = "Embedded playback")]
    Render,
    #[serde(rename = "App mirroring")]
    Mirror,
    #[serde(rename = "Player state")]
    Player,
    #[serde(rename = "Last command")]
    Command,
    #[serde(rename = "Timeline match")]
    Timeline,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fact {
    #[serde(rename = "Not checked")]
    Unknown,
    #[serde(rename = "Not enabled")]
    Off,
    #[serde(rename = "Not inspected")]
    NotInspected,
    #[serde(rename = "Host selected")]
    Selected,
    #[serde(rename = "Identity matched")]
    Matched,
    #[serde(rename = "Unavailable here")]
    Unavailable,
    #[serde(rename = "Owner blocked embed")]
    EmbedDenied,
    #[serde(rename = "In-app player observed")]
    Rendered,
    #[serde(rename = "Player ready")]
    Ready,
    #[serde(rename = "Not ready")]
    NotReady,
    #[serde(rename = "Manual controls")]
    Manual,
    #[serde(rename = "Play confirmed")]
    Played,
    #[serde(rename = "Pause confirmed")]
    Paused,
    #[serde(rename = "Seek confirmed")]
    Sought,
    #[serde(rename = "Not confirmed")]
    NotConfirmed,
}
pub type EvidenceRows = [(Axis, Fact, Fact); 8];
pub(super) fn room_evidence(
    s: &AppRuntimeState,
    d: &ProviderRoomDescriptor,
    authority: Option<&ProviderRoomAuthority>,
) -> Option<EvidenceRows> {
    use Fact::*;
    let selected = d.selection.as_ref()?;
    if selected.provider != "youtube"
        || s.privacy_mode
        || s.shutting_down
        || !AppRuntime::has_live_room(s)
        || s.credentials
            .as_ref()
            .is_none_or(|r| r.room_id != selected.room_id)
        || s.youtube.proposed.is_some()
    {
        return None;
    }
    let host = AppRuntime::is_host_role(s);
    // Existing provider selection ACKs represent a single guest, not every
    // connected seat in a multi-person room. Do not attribute that aggregate.
    let mut connected = s.peers.iter().filter(|p| p.connected);
    let single = connected.next().filter(|_| connected.next().is_none());
    let got_partner = single.is_some_and(|p| {
        if host {
            !p.role.eq_ignore_ascii_case("host")
        } else {
            s.network.connected
                && p.role.eq_ignore_ascii_case("host")
                && s.invite.as_ref().is_some_and(|i| i.host_device_id == p.id)
        }
    });
    let latest_ack = authority
        .filter(|a| {
            single
                .zip(a.ack_seat.as_ref())
                .is_some_and(|(p, (id, generation))| {
                    p.id == *id
                        && s.member_control
                            .as_ref()
                            .is_some_and(|control| control.owns_seat(id, *generation))
                })
        })
        .and_then(|a| {
            a.acknowledged_at
                .filter(|at| at.elapsed() <= std::time::Duration::from_secs(12))
                .and(a.guest_ack.as_ref())
        })
        .filter(|a| {
            got_partner
                && a.state_epoch == selected.state_epoch
                && a.host_sequence == selected.host_sequence
                && a.content_revision == selected.content_revision
        });
    let exact = |e: &crate::providers::selection::ContentEvidence| {
        selected
            .evidence
            .matches(e, &selected.provider, &selected.content_id)
    };
    let local_id = if host {
        Selected
    } else if s.guest_provider.observed.as_ref().is_some_and(exact) {
        Matched
    } else {
        Unknown
    };
    let peer_id = if !got_partner {
        Unknown
    } else if !host {
        Selected
    } else if latest_ack
        .and_then(|a| a.observed.as_ref())
        .is_some_and(exact)
    {
        Matched
    } else {
        Unknown
    };
    let local_ready = if host {
        s.provider.readiness == crate::providers::sync::ProviderReadiness::PlaybackReady
    } else {
        local_id == Matched && s.guest_provider.state == ContentLoadingState::PlaybackReady
    };
    let peer_ready = if !got_partner {
        Unknown
    } else if host {
        latest_ack.map_or(Unknown, |a| {
            if peer_id == Matched && a.state == ContentLoadingState::PlaybackReady {
                Ready
            } else {
                NotReady
            }
        })
    } else if single.is_some_and(|p| p.media_ready) {
        Ready
    } else {
        NotConfirmed
    };
    let op = d
        .playback
        .as_ref()
        .filter(|op| op.context == selected.context() && op.phase != Phase::Failed);
    let outcome = |is_host| {
        if d.manual_sync {
            return Manual;
        }
        let Some(op) = op else { return NotConfirmed };
        let report = if is_host {
            op.host.as_ref()
        } else if host {
            latest_ack
                .and_then(|a| a.playback.as_ref())
                .filter(|r| op.guest.as_ref() == Some(*r))
        } else {
            s.guest_provider
                .playback_report
                .as_ref()
                .filter(|r| op.guest.as_ref() == Some(*r))
        };
        let Some(r) = report.filter(|r| {
            r.context == op.context
                && r.operation_id == op.operation_id
                && r.action == op.action
                && r.outcome == Outcome::Applied
                && r.position_ms.abs_diff(op.target_ms) <= 1500
        }) else {
            return NotConfirmed;
        };
        match r.action {
            Action::Play => Played,
            Action::Pause => Paused,
            Action::Seek => Sought,
        }
    };
    let render = if !s.youtube.enabled {
        Unknown
    } else if matches!(s.youtube.error, Some(101 | 150)) {
        EmbedDenied
    } else if AppRuntime::recently_observed_embed(s, selected) && local_ready {
        Rendered
    } else {
        Unknown
    };
    let access = if s.provider.readiness
        == crate::providers::sync::ProviderReadiness::AccessRestricted
        || (s.youtube.enabled && s.youtube.error == Some(100))
    {
        Unavailable
    } else {
        Unknown
    };
    Some([
        (Axis::Account, NotInspected, NotInspected),
        (Axis::Access, access, Unknown),
        (Axis::Title, local_id, peer_id),
        (Axis::Render, render, Unknown),
        (Axis::Mirror, Off, Off),
        (
            Axis::Player,
            if local_ready
                && (!s.youtube.enabled || AppRuntime::recently_observed_embed(s, selected))
            {
                Ready
            } else {
                NotConfirmed
            },
            peer_ready,
        ),
        (
            Axis::Command,
            outcome(host),
            if got_partner { outcome(!host) } else { Unknown },
        ),
        (Axis::Timeline, NotConfirmed, NotConfirmed),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{
        content::parse_content,
        playback::{Operation, Report},
        selection::{ContentEvidence, SelectionAck},
    };
    #[test]
    fn b1_evidence_separates_solo_group_access_expiry_commands_and_rights() {
        use Axis::*;
        use Fact::*;
        let app = AppRuntime::new();
        let mut s = app.lock();
        s.local_participant.role = "Host".into();
        let c = RoomCredentials::generate();
        s.credentials = Some(c.clone());
        let mut a = ProviderRoomAuthority::default();
        let sel = a
            .publish(
                &c.room_id,
                &parse_content("youtube", "https://www.youtube.com/watch?v=abcdefghijk").unwrap(),
                ContentEvidence {
                    title: "PRIVATE_FIXTURE_LABEL".into(),
                    duration_ms: 120000,
                    player_content_id: Some("abcdefghijk".into()),
                },
            )
            .unwrap();
        let take = |s: &AppRuntimeState, a: &ProviderRoomAuthority| {
            room_evidence(s, &a.descriptor, Some(a))
        };
        assert!(take(&s, &a).is_none());
        s.invite = Some(crate::room::MoviePartyInvite {
            v: 1,
            protocol_major: crate::protocol::ENVELOPE_V_MAJOR,
            protocol_minor: crate::protocol::ENVELOPE_V_MINOR,
            room_id: c.room_id.clone(),
            join_secret: "LOCAL_ONLY_TOKEN".into(),
            host_device_id: "host-fixture".into(),
            host_ip: "127.0.0.1".into(),
            host_port: 1,
            server_certificate_fingerprint: "fake".into(),
            expires_at_ms: i64::MAX,
        });
        let row = |s: &AppRuntimeState, a: &ProviderRoomAuthority, axis| {
            let (_, you, other) = take(s, a)
                .unwrap()
                .into_iter()
                .find(|r| r.0 == axis)
                .unwrap();
            (you, other)
        };
        assert_eq!(row(&s, &a, Account), (NotInspected, NotInspected));
        assert_eq!(row(&s, &a, Title), (Selected, Unknown));
        assert_eq!(row(&s, &a, Player), (NotConfirmed, Unknown));
        let member = |id: &str| ParticipantSnapshot {
            id: id.into(),
            display_name: "Fixture".into(),
            role: "Guest".into(),
            connected: true,
            media_ready: true,
            camera_enabled: false,
            microphone_enabled: false,
            buffer_ahead_ms: 9000,
        };
        s.peers.upsert(member("seat-a"));
        assert_eq!(row(&s, &a, Player).1, Unknown);
        a.acknowledge(SelectionAck::for_selection(
            &sel,
            1,
            ContentLoadingState::PlaybackReady,
            Some(sel.evidence.clone()),
        ))
        .unwrap();
        // A matching ACK by itself is not attributable to the currently shown viewer.
        assert_eq!(row(&s, &a, Title), (Selected, Unknown));
        assert_eq!(row(&s, &a, Player).1, Unknown);
        a.ack_seat = Some(("other-seat".into(), 1));
        assert_eq!(row(&s, &a, Title).1, Unknown);
        assert_eq!(row(&s, &a, Access), (Unknown, Unknown));
        assert_eq!(row(&s, &a, Render), (Unknown, Unknown));
        assert_eq!(row(&s, &a, Mirror), (Off, Off));
        assert_eq!(row(&s, &a, Timeline), (NotConfirmed, NotConfirmed));
        a.acknowledged_at = Some(std::time::Instant::now() - Duration::from_secs(13));
        assert_eq!(row(&s, &a, Player).1, Unknown);
        assert_eq!(row(&s, &a, Title).1, Unknown);
        a.acknowledge(SelectionAck::for_selection(
            &sel,
            2,
            ContentLoadingState::PlaybackReady,
            Some(sel.evidence.clone()),
        ))
        .unwrap();
        let report = Report {
            context: sel.context(),
            operation_id: "LOCAL_OP".into(),
            action: Action::Pause,
            outcome: Outcome::Applied,
            position_ms: 1500,
        };
        a.descriptor.playback = Some(Operation {
            context: sel.context(),
            operation_id: report.operation_id.clone(),
            sequence: 1,
            action: Action::Pause,
            target_ms: 1500,
            resume: false,
            phase: Phase::Verifying,
            host: Some(report),
            guest: None,
        });
        assert_eq!(row(&s, &a, Command), (Paused, NotConfirmed));
        a.descriptor.manual_sync = true;
        assert_eq!(row(&s, &a, Command), (Manual, Manual));
        a.descriptor.manual_sync = false;
        a.descriptor
            .playback
            .as_mut()
            .unwrap()
            .context
            .host_sequence += 1;
        assert_eq!(row(&s, &a, Command), (NotConfirmed, NotConfirmed));
        s.youtube.enabled = true;
        s.youtube.error = Some(101);
        assert_eq!(row(&s, &a, Render), (EmbedDenied, Unknown));
        s.youtube.error = Some(100);
        assert_eq!(row(&s, &a, Access), (Unavailable, Unknown));
        s.peers.upsert(member("seat-b"));
        assert_eq!(row(&s, &a, Title).1, Unknown);
        assert_eq!(row(&s, &a, Player).1, Unknown);
        let public = serde_json::to_string(&take(&s, &a)).unwrap();
        for secret in [
            "PRIVATE_FIXTURE_LABEL",
            "LOCAL_ONLY_TOKEN",
            "abcdefghijk",
            "LOCAL_OP",
            "http",
            "seat-",
            &c.room_id,
        ] {
            assert!(!public.contains(secret));
        }
        s.privacy_mode = true;
        assert!(take(&s, &a).is_none());
    }
}
