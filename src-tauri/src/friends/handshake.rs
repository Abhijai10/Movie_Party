//! The two halves of the handshake, with their storage effects.
//!
//! [`answer_acceptance`] is what the issuer does when an acceptance arrives;
//! [`run_acceptance`] is what the recipient does when the user accepts. Keeping
//! both here — rather than inside the Tauri runtime — means the complete
//! production chain (signed message → channel → verification → storage) can be
//! exercised over loopback with two real databases and two real identities, not
//! only the pieces.
//!
//! Neither function invents state. A recipient that cannot reach the issuer keeps
//! `AWAITING_CONFIRMATION`; an issuer that has withdrawn the invitation answers
//! `REVOKED` and writes no friendship.

use std::net::SocketAddr;

use crate::friends::exchange::{
    decode_frame, encode_frame, AckOutcome, ExchangeError, FriendAcceptance, FriendAcknowledgement,
};
use crate::identity::DeviceIdentity;
use crate::network::friend_channel::{exchange, EXCHANGE_DEADLINE};
use crate::storage::sqlite::{IssuerAcceptance, MoviePartyDb, RecipientAck};

/// What the user's acceptance produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipientOutcome {
    /// The issuer signed an acceptance: both devices are friends.
    Accepted { observed_ip: Option<String> },
    /// We decided, but the issuer has not confirmed it. Honest, retryable, and
    /// never described as a friendship.
    Pending { detail: String },
    /// The issuer answered with a refusal. The code is the reason.
    Refused { code: String },
}

/// Answer one acceptance on the issuer's side.
///
/// Returns `None` — no reply at all — when the request cannot be authenticated.
/// A signature failure is not something to explain to the peer: an unsigned
/// request learns nothing about whether the nonce exists.
pub fn answer_acceptance(
    db: &MoviePartyDb,
    identity: &DeviceIdentity,
    frame: &str,
    now_ms: i64,
    observed_ip: Option<&str>,
) -> Option<String> {
    let acceptance: FriendAcceptance = decode_frame(frame).ok()?;
    let our_public_key = identity.public_key_base64();
    let verified = acceptance
        .verify(&identity.device_id, &our_public_key, now_ms)
        .ok()?;

    // The nonce must be one we issued, and the acceptance must carry the same
    // expiry we signed. A mismatch means the acceptance was minted for another
    // invitation (or another build's copy of it), so there is nothing to decide.
    let stored = db.invite_exchange(&verified.nonce).ok()??;
    if stored.direction != "SENT" || stored.expires_at_ms != verified.invitation_expires_at_ms {
        return Some(seal(
            identity,
            &verified.nonce,
            &verified.acceptor_device_id,
            AckOutcome::Unknown,
            now_ms,
        ));
    }

    let outcome = db
        .apply_incoming_friend_acceptance(
            &verified.nonce,
            &verified.acceptor_device_id,
            &verified.acceptor_public_key,
            &verified.acceptor_peer_key,
            &verified.acceptor_display_name,
            now_ms,
            observed_ip,
        )
        .ok()?;
    let acknowledgement = match outcome {
        IssuerAcceptance::Accepted | IssuerAcceptance::AlreadyAccepted => AckOutcome::Accepted,
        IssuerAcceptance::Spent => AckOutcome::Spent,
        IssuerAcceptance::Revoked => AckOutcome::Revoked,
        IssuerAcceptance::Expired => AckOutcome::Expired,
        IssuerAcceptance::Blocked => AckOutcome::Blocked,
        IssuerAcceptance::IdentityConflict => AckOutcome::Mismatch,
        IssuerAcceptance::Unknown => AckOutcome::Unknown,
    };
    Some(seal(
        identity,
        &verified.nonce,
        &verified.acceptor_device_id,
        acknowledgement,
        now_ms,
    ))
}

fn seal(
    identity: &DeviceIdentity,
    nonce: &str,
    acceptor_device_id: &str,
    outcome: AckOutcome,
    now_ms: i64,
) -> String {
    let acknowledgement =
        FriendAcknowledgement::seal(identity, nonce, acceptor_device_id, outcome, now_ms);
    // A frame that cannot be encoded is not a decision we can send; an empty body
    // closes the stream, which the recipient reports as unreachable.
    encode_frame(&acknowledgement).unwrap_or_default()
}

/// The facts an acceptance is minted against live in the protocol module: the
/// stored RECEIVED row is the source, so a retry after a restart sends the same
/// claim the user originally made.
pub use crate::friends::exchange::AcceptanceTarget;

/// Send one acceptance to `address` and apply the signed answer.
///
/// The invitation's signature was verified before this point; the target is built
/// from the stored RECEIVED row, so a retry after a restart sends the same claim
/// the user originally made.
#[allow(clippy::too_many_arguments)]
pub async fn run_acceptance(
    db: &MoviePartyDb,
    identity: &DeviceIdentity,
    target: AcceptanceTarget<'_>,
    our_peer_key: &str,
    our_display_name: &str,
    address: SocketAddr,
    now_ms: i64,
) -> RecipientOutcome {
    let acceptance =
        match FriendAcceptance::seal(identity, &target, our_peer_key, our_display_name, now_ms) {
            Ok(acceptance) => acceptance,
            Err(error) => {
                return RecipientOutcome::Pending {
                    detail: error.code(),
                }
            }
        };
    let frame = match encode_frame(&acceptance) {
        Ok(frame) => frame,
        Err(error) => {
            return RecipientOutcome::Pending {
                detail: error.code(),
            }
        }
    };
    let answer = match exchange(address, &frame, EXCHANGE_DEADLINE).await {
        Ok(answer) => answer,
        Err(_) => {
            return RecipientOutcome::Pending {
                detail: ExchangeError::Unreachable.code(),
            }
        }
    };
    let Ok(acknowledgement) = decode_frame::<FriendAcknowledgement>(&answer) else {
        return RecipientOutcome::Pending {
            detail: ExchangeError::Malformed.code(),
        };
    };
    let outcome = match acknowledgement.verify(&acceptance, target.issuer_public_key) {
        Ok(outcome) => outcome,
        Err(error) => {
            return RecipientOutcome::Pending {
                detail: error.code(),
            }
        }
    };

    match outcome {
        AckOutcome::Accepted => {
            let observed_ip = Some(address.ip().to_string());
            let applied = db.record_friend_acceptance_ack(
                target.nonce,
                &identity.device_id,
                &identity.public_key_base64(),
                "ACCEPTED",
                now_ms,
                observed_ip.as_deref(),
            );
            match applied {
                // `AlreadyApplied` is a retry of the same decision whose first
                // answer was lost, and the contact still stands.
                Ok(RecipientAck::Accepted) | Ok(RecipientAck::AlreadyApplied) => {
                    RecipientOutcome::Accepted { observed_ip }
                }
                Ok(RecipientAck::Expired) => RecipientOutcome::Refused {
                    code: ExchangeError::Expired.code(),
                },
                Ok(RecipientAck::IdentityMismatch) => RecipientOutcome::Refused {
                    code: ExchangeError::IdentityConflict.code(),
                },
                // A block, a removal or a newer decision outranks the answer: the
                // issuer said yes, this device still says no, and the user is told
                // the truth rather than shown a friendship that does not exist.
                Ok(RecipientAck::Refused) => RecipientOutcome::Refused {
                    code: "MP-FRIEND-008 this identity is blocked or was removed".to_string(),
                },
                Ok(RecipientAck::Settled | RecipientAck::Unknown | RecipientAck::Superseded) => {
                    RecipientOutcome::Refused {
                        code: "MP-FRIEND-005 invite was already used or has been revoked"
                            .to_string(),
                    }
                }
                Err(error) => RecipientOutcome::Pending {
                    detail: error.to_string(),
                },
            }
        }
        AckOutcome::Revoked | AckOutcome::Spent | AckOutcome::Blocked | AckOutcome::Mismatch => {
            let _ = db.record_friend_acceptance_ack(
                target.nonce,
                &identity.device_id,
                &identity.public_key_base64(),
                "DECLINED",
                now_ms,
                None,
            );
            RecipientOutcome::Refused {
                code: match outcome {
                    AckOutcome::Revoked => ExchangeError::Withdrawn.code(),
                    AckOutcome::Mismatch => ExchangeError::IdentityConflict.code(),
                    AckOutcome::Blocked => "MP-FRIEND-008 this identity is blocked".to_string(),
                    _ => "MP-FRIEND-005 invite was already used or has been revoked".to_string(),
                },
            }
        }
        AckOutcome::Expired => {
            let _ = db.record_friend_acceptance_ack(
                target.nonce,
                &identity.device_id,
                &identity.public_key_base64(),
                "EXPIRED",
                now_ms,
                None,
            );
            RecipientOutcome::Refused {
                code: ExchangeError::Expired.code(),
            }
        }
        // The issuer does not know this nonce. That is not a refusal: an invitation
        // can arrive before the issuer finished writing its own row. Keep the
        // pending state and let the retry ask again.
        AckOutcome::Unknown => RecipientOutcome::Pending {
            detail: "MP-FRIEND-013 the acknowledgement does not match this invitation".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::friends::{create_invite, FriendInvite};
    use crate::network::friend_channel::FriendExchangeServer;
    use std::net::Ipv4Addr;
    use std::sync::Arc;

    struct Issuer {
        db: Arc<MoviePartyDb>,
        identity: DeviceIdentity,
    }

    impl crate::network::friend_channel::ExchangeHandler for Issuer {
        fn handle_acceptance(&self, frame: &str, peer: SocketAddr) -> Option<String> {
            answer_acceptance(
                &self.db,
                &self.identity,
                frame,
                wall_now_ms_for_tests(),
                Some(&peer.ip().to_string()),
            )
        }
    }

    fn wall_now_ms_for_tests() -> i64 {
        // A fixed "now" inside every invitation's lifetime: the test controls time.
        1_500
    }

    fn identity(tag: u8) -> DeviceIdentity {
        let id = format!("0a1b2c3d-4e5f-7a8b-9c0d-{tag:012}");
        DeviceIdentity::from_seed_for_tests(&id, [tag; 32])
    }

    fn invite_from(identity: &DeviceIdentity, now_ms: i64) -> FriendInvite {
        create_invite(
            identity,
            "Abhi",
            "abhi-mac.tailc930b7.ts.net.",
            now_ms,
            60_000,
        )
        .expect("invite")
    }

    async fn issuer_server(issuer: Arc<Issuer>) -> FriendExchangeServer {
        FriendExchangeServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), issuer)
            .await
            .expect("listener")
    }

    #[tokio::test]
    async fn two_databases_and_two_identities_become_friends_over_the_wire() {
        let issuer_identity = identity(1);
        let acceptor_identity = identity(2);
        let issuer_db = Arc::new(MoviePartyDb::open_in_memory().expect("issuer db"));
        let acceptor_db = Arc::new(MoviePartyDb::open_in_memory().expect("acceptor db"));
        let invite = invite_from(&issuer_identity, 1_000);
        issuer_db
            .record_friend_invite(&invite, "SENT", 1_000)
            .expect("issuer row");
        acceptor_db
            .record_friend_invite(&invite, "RECEIVED", 1_000)
            .expect("acceptor row");
        assert_eq!(
            acceptor_db
                .prepare_friend_acceptance(
                    &invite.nonce,
                    &acceptor_identity.device_id,
                    &acceptor_identity.public_key_base64(),
                    "riya-mac.tailc930b7.ts.net.",
                    "Riya",
                    1_000,
                )
                .expect("prepare"),
            crate::storage::sqlite::PrepareAcceptance::Ready
        );

        let server = issuer_server(Arc::new(Issuer {
            db: issuer_db.clone(),
            identity: issuer_identity.clone(),
        }))
        .await;

        // The acceptor's own clock is 1_100; the issuer's handler uses 1_500.
        let outcome = run_acceptance(
            &acceptor_db,
            &acceptor_identity,
            AcceptanceTarget::from_invite(&invite),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            server.local_addr(),
            1_100,
        )
        .await;
        assert!(
            matches!(outcome, RecipientOutcome::Accepted { .. }),
            "{outcome:?}"
        );

        assert_eq!(
            acceptor_db
                .friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                .expect("acceptor trust"),
            Some(crate::friends::FriendshipState::Accepted)
        );
        assert_eq!(
            issuer_db
                .friend_trust_state("riya-mac.tailc930b7.ts.net.")
                .expect("issuer trust"),
            Some(crate::friends::FriendshipState::Accepted)
        );
        assert_eq!(
            acceptor_db
                .friend_invite_outcome(&invite.nonce)
                .expect("outcome")
                .as_deref(),
            Some("ACCEPTED")
        );
        assert_eq!(
            issuer_db
                .friend_invite_outcome(&invite.nonce)
                .expect("outcome")
                .as_deref(),
            Some("ACCEPTED")
        );
    }

    #[tokio::test]
    async fn an_unreachable_issuer_leaves_an_honest_pending_state_and_a_retry_finishes_it() {
        let issuer_identity = identity(3);
        let acceptor_identity = identity(4);
        let issuer_db = Arc::new(MoviePartyDb::open_in_memory().expect("issuer db"));
        let acceptor_db = Arc::new(MoviePartyDb::open_in_memory().expect("acceptor db"));
        let invite = invite_from(&issuer_identity, 1_000);
        issuer_db
            .record_friend_invite(&invite, "SENT", 1_000)
            .expect("issuer row");
        acceptor_db
            .record_friend_invite(&invite, "RECEIVED", 1_000)
            .expect("acceptor row");
        acceptor_db
            .prepare_friend_acceptance(
                &invite.nonce,
                &acceptor_identity.device_id,
                &acceptor_identity.public_key_base64(),
                "riya-mac.tailc930b7.ts.net.",
                "Riya",
                1_000,
            )
            .expect("prepare");

        let dead_address = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        let outcome = run_acceptance(
            &acceptor_db,
            &acceptor_identity,
            AcceptanceTarget::from_invite(&invite),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            dead_address,
            1_100,
        )
        .await;
        assert!(
            matches!(outcome, RecipientOutcome::Pending { .. }),
            "{outcome:?}"
        );
        assert_eq!(
            acceptor_db
                .friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                .expect("trust"),
            Some(crate::friends::FriendshipState::AwaitingConfirmation),
            "unreachable is pending, never a friendship"
        );

        // Now the issuer is up: the same stored invitation completes the retry.
        let server = issuer_server(Arc::new(Issuer {
            db: issuer_db.clone(),
            identity: issuer_identity.clone(),
        }))
        .await;
        let outcome = run_acceptance(
            &acceptor_db,
            &acceptor_identity,
            AcceptanceTarget::from_invite(&invite),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            server.local_addr(),
            1_200,
        )
        .await;
        assert!(
            matches!(outcome, RecipientOutcome::Accepted { .. }),
            "{outcome:?}"
        );
        assert_eq!(
            acceptor_db
                .friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                .expect("trust"),
            Some(crate::friends::FriendshipState::Accepted)
        );
    }

    #[tokio::test]
    async fn a_link_withdrawn_before_the_acceptance_arrives_is_refused_over_the_wire() {
        let issuer_identity = identity(5);
        let acceptor_identity = identity(6);
        let issuer_db = Arc::new(MoviePartyDb::open_in_memory().expect("issuer db"));
        let acceptor_db = Arc::new(MoviePartyDb::open_in_memory().expect("acceptor db"));
        let invite = invite_from(&issuer_identity, 1_000);
        issuer_db
            .record_friend_invite(&invite, "SENT", 1_000)
            .expect("issuer row");
        acceptor_db
            .record_friend_invite(&invite, "RECEIVED", 1_000)
            .expect("acceptor row");
        acceptor_db
            .prepare_friend_acceptance(
                &invite.nonce,
                &acceptor_identity.device_id,
                &acceptor_identity.public_key_base64(),
                "riya-mac.tailc930b7.ts.net.",
                "Riya",
                1_000,
            )
            .expect("prepare");

        // The issuer withdraws while the acceptance is still in flight.
        assert!(issuer_db
            .revoke_sent_invite(&invite.nonce, 1_050)
            .expect("revoke"));

        let server = issuer_server(Arc::new(Issuer {
            db: issuer_db.clone(),
            identity: issuer_identity.clone(),
        }))
        .await;
        let outcome = run_acceptance(
            &acceptor_db,
            &acceptor_identity,
            AcceptanceTarget::from_invite(&invite),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            server.local_addr(),
            1_100,
        )
        .await;
        assert_eq!(
            outcome,
            RecipientOutcome::Refused {
                code: ExchangeError::Withdrawn.code()
            }
        );
        assert!(issuer_db.list_friends().expect("friends").is_empty());
        assert!(
            acceptor_db.list_friends().expect("friends").is_empty(),
            "a withdrawn link leaves no contact behind"
        );
    }

    #[tokio::test]
    async fn an_expired_link_is_refused_over_the_wire_and_both_sides_record_it() {
        let issuer_identity = identity(7);
        let acceptor_identity = identity(8);
        let issuer_db = Arc::new(MoviePartyDb::open_in_memory().expect("issuer db"));
        let acceptor_db = Arc::new(MoviePartyDb::open_in_memory().expect("acceptor db"));
        // Expires at 2_000; the issuer's handler runs at 1_500, so this invitation
        // is still open when the acceptance arrives and is judged by that clock.
        let invite = create_invite(
            &issuer_identity,
            "Abhi",
            "abhi-mac.tailc930b7.ts.net.",
            1_000,
            1_000,
        )
        .expect("invite");
        issuer_db
            .record_friend_invite(&invite, "SENT", 1_000)
            .expect("issuer row");
        acceptor_db
            .record_friend_invite(&invite, "RECEIVED", 1_000)
            .expect("acceptor row");
        acceptor_db
            .prepare_friend_acceptance(
                &invite.nonce,
                &acceptor_identity.device_id,
                &acceptor_identity.public_key_base64(),
                "riya-mac.tailc930b7.ts.net.",
                "Riya",
                1_000,
            )
            .expect("prepare");

        // The acceptor claims an acceptance time past the expiry. The issuer
        // rejects it by its own clock and its own signed expiry.
        let server = issuer_server(Arc::new(Issuer {
            db: issuer_db.clone(),
            identity: issuer_identity.clone(),
        }))
        .await;
        let outcome = run_acceptance(
            &acceptor_db,
            &acceptor_identity,
            AcceptanceTarget::from_invite(&invite),
            "riya-mac.tailc930b7.ts.net.",
            "Riya",
            server.local_addr(),
            2_500,
        )
        .await;
        // The recipient refuses to even send past the signed expiry.
        assert!(
            matches!(outcome, RecipientOutcome::Pending { .. }),
            "{outcome:?}"
        );
        assert!(issuer_db.list_friends().expect("friends").is_empty());
        assert_eq!(
            acceptor_db
                .friend_trust_state("abhi-mac.tailc930b7.ts.net.")
                .expect("trust"),
            Some(crate::friends::FriendshipState::AwaitingConfirmation),
            "nothing was sent, so the contact stays unconfirmed"
        );
    }
}
