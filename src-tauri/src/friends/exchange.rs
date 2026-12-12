//! Reciprocal friendship acknowledgement.
//!
//! A link is a bearer token: whoever holds it can ask to be friends, and nothing
//! stops them claiming to themselves that they accepted. Friendship, though, is a
//! claim **both** devices make. This module is the second half — a signed
//! acceptance from the recipient and a signed acknowledgement from the issuer,
//! exchanged over the private network.
//!
//! Both messages are bound to the invitation's nonce and to both device
//! identities, so an acceptance cannot be replayed against another invitation,
//! moved to another recipient, or answered by a device that is not the one the
//! invitation names. The acknowledgement is what lets the recipient stop saying
//! "waiting for confirmation": only the issuer's own signature, over this nonce
//! and this acceptor, is proof that the issuer still considers the invitation
//! live.
//!
//! Nothing here reads a clock or touches a database, so the rules are testable in
//! isolation; the runtime supplies time and storage.

use serde::{Deserialize, Serialize};

use super::{display_name_is_valid, peer_key_is_valid};
use crate::identity::{identity_fingerprint, DeviceIdentity};
use crate::network::quic::{is_base64url_128bit, is_base64url_256bit};

/// Wire format version of the acceptance body.
pub const ACCEPT_VERSION: u8 = 1;
/// Wire format version of the acknowledgement body.
pub const ACK_VERSION: u8 = 1;
/// Fixed port of the friend exchange listener. Separate from the party port so an
/// acceptance never needs (or gets) a room, credentials, or an ongoing party.
pub const EXCHANGE_PORT: u16 = 45812;
/// One frame is a few hundred bytes; anything near this limit is not a friend
/// exchange. Bounded so a peer cannot make us buffer without limit.
pub const MAX_EXCHANGE_BYTES: usize = 16 * 1024;

const ACCEPT_DOMAIN: &str = "movieparty-friend-accept-v1";
const ACK_DOMAIN: &str = "movieparty-friend-ack-v1";

/// What the issuer decided about an acceptance. Named outcomes rather than a
/// boolean, because "refused" and "withdrawn" are different things to the person
/// looking at the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AckOutcome {
    /// Both devices are friends now.
    Accepted,
    /// The issuer withdrew this invitation; the link no longer opens anything.
    Revoked,
    /// The invitation lapsed before the acceptance arrived.
    Expired,
    /// Another device already used this invitation.
    Spent,
    /// The issuer has blocked this identity.
    Blocked,
    /// The acceptor's identity conflicts with the friendship already on file.
    Mismatch,
    /// The issuer has no record of this invitation.
    Unknown,
}

impl AckOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "ACCEPTED",
            Self::Revoked => "REVOKED",
            Self::Expired => "EXPIRED",
            Self::Spent => "SPENT",
            Self::Blocked => "BLOCKED",
            Self::Mismatch => "MISMATCH",
            Self::Unknown => "UNKNOWN",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Accepted,
            Self::Revoked,
            Self::Expired,
            Self::Spent,
            Self::Blocked,
            Self::Mismatch,
            Self::Unknown,
        ]
        .into_iter()
        .find(|outcome| outcome.as_str() == value.trim().to_ascii_uppercase())
    }

    /// Outcomes the recipient should stop retrying. A refusal is a decision, not
    /// a network failure.
    pub fn is_final(self) -> bool {
        !matches!(self, Self::Mismatch | Self::Unknown)
    }
}

/// A recipient's signed acceptance of one invitation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FriendAcceptance {
    pub v: u8,
    pub nonce: String,
    pub issuer_device_id: String,
    pub issuer_public_key: String,
    pub acceptor_device_id: String,
    pub acceptor_public_key: String,
    pub acceptor_peer_key: String,
    pub acceptor_display_name: String,
    pub accepted_at_ms: i64,
    /// The expiry the acceptor read from the signed invitation. The issuer checks
    /// it against the row it wrote, which is what stops an acceptance minted for
    /// one invitation being answered with another's lifetime.
    pub invitation_expires_at_ms: i64,
    pub signature: String,
}

fn canonical_acceptance_message(acceptance: &FriendAcceptance) -> String {
    format!(
        "{ACCEPT_DOMAIN}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        acceptance.v,
        acceptance.nonce,
        acceptance.issuer_device_id,
        acceptance.issuer_public_key,
        acceptance.acceptor_device_id,
        acceptance.acceptor_public_key,
        acceptance.acceptor_peer_key,
        acceptance.acceptor_display_name,
        acceptance.accepted_at_ms,
        acceptance.invitation_expires_at_ms
    )
}

/// Everything the issuer may trust about an acceptance, with the acceptor's
/// signature already checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAcceptance {
    pub nonce: String,
    pub acceptor_device_id: String,
    pub acceptor_public_key: String,
    pub acceptor_peer_key: String,
    pub acceptor_display_name: String,
    pub invitation_expires_at_ms: i64,
    pub fingerprint: String,
}

/// The facts an acceptance is minted against: everything here comes from the
/// signed invitation, verified when it was recorded.
#[derive(Debug, Clone, Copy)]
pub struct AcceptanceTarget<'a> {
    pub nonce: &'a str,
    pub issuer_device_id: &'a str,
    pub issuer_public_key: &'a str,
    pub expires_at_ms: i64,
}

impl<'a> AcceptanceTarget<'a> {
    pub fn from_invite(invite: &'a super::FriendInvite) -> Self {
        Self {
            nonce: &invite.nonce,
            issuer_device_id: &invite.from_device_id,
            issuer_public_key: &invite.from_public_key,
            expires_at_ms: invite.expires_at_ms,
        }
    }
}

impl FriendAcceptance {
    /// Build the acceptance for `target` and sign it with this device's identity.
    pub fn seal(
        identity: &DeviceIdentity,
        target: &AcceptanceTarget<'_>,
        acceptor_peer_key: &str,
        acceptor_display_name: &str,
        now_ms: i64,
    ) -> Result<Self, ExchangeError> {
        let nonce = target.nonce;
        let issuer_device_id = target.issuer_device_id;
        let issuer_public_key = target.issuer_public_key;
        let invitation_expires_at_ms = target.expires_at_ms;
        let mut acceptance = Self {
            v: ACCEPT_VERSION,
            nonce: nonce.to_string(),
            issuer_device_id: issuer_device_id.to_string(),
            issuer_public_key: issuer_public_key.to_string(),
            acceptor_device_id: identity.device_id.clone(),
            acceptor_public_key: identity.public_key_base64(),
            acceptor_peer_key: acceptor_peer_key.trim().to_string(),
            acceptor_display_name: acceptor_display_name.trim().to_string(),
            accepted_at_ms: now_ms,
            invitation_expires_at_ms,
            signature: String::new(),
        };
        if !acceptance_shape_is_valid(&acceptance) {
            return Err(ExchangeError::Malformed);
        }
        acceptance.signature = identity.sign_message(&canonical_acceptance_message(&acceptance));
        Ok(acceptance)
    }

    /// Verify an acceptance that claims to be addressed to *this* device.
    ///
    /// `our_device_id` and `our_public_key` are the issuer's own identity: an
    /// acceptance for anybody else is not ours to answer. The nonce and expiry
    /// are checked again against storage by the caller — this function proves the
    /// cryptographic claim, not the invitation's current state.
    pub fn verify(
        &self,
        our_device_id: &str,
        our_public_key: &str,
        now_ms: i64,
    ) -> Result<VerifiedAcceptance, ExchangeError> {
        if self.v != ACCEPT_VERSION {
            return Err(ExchangeError::Malformed);
        }
        if !acceptance_shape_is_valid(self) {
            return Err(ExchangeError::Malformed);
        }
        if self.issuer_device_id != our_device_id || self.issuer_public_key != our_public_key {
            return Err(ExchangeError::WrongIssuer);
        }
        if self.acceptor_device_id == our_device_id {
            return Err(ExchangeError::Malformed);
        }
        // The acceptor's clock is not evidence. Their timestamp only has to be a
        // plausible positive value; expiry is judged by *our* clock against the
        // expiry *we* signed.
        if self.accepted_at_ms <= 0 || now_ms >= self.invitation_expires_at_ms {
            return Err(ExchangeError::Expired);
        }
        DeviceIdentity::verify_message(
            &self.acceptor_public_key,
            &self.signature,
            &canonical_acceptance_message(self),
        )
        .map_err(|_| ExchangeError::AcceptanceSignature)?;
        let fingerprint = identity_fingerprint(&self.acceptor_public_key)
            .map_err(|_| ExchangeError::Malformed)?;
        Ok(VerifiedAcceptance {
            nonce: self.nonce.clone(),
            acceptor_device_id: self.acceptor_device_id.clone(),
            acceptor_public_key: self.acceptor_public_key.clone(),
            acceptor_peer_key: self.acceptor_peer_key.clone(),
            acceptor_display_name: self.acceptor_display_name.clone(),
            invitation_expires_at_ms: self.invitation_expires_at_ms,
            fingerprint,
        })
    }
}

fn acceptance_shape_is_valid(acceptance: &FriendAcceptance) -> bool {
    uuid::Uuid::parse_str(&acceptance.issuer_device_id).is_ok()
        && uuid::Uuid::parse_str(&acceptance.acceptor_device_id).is_ok()
        && is_base64url_128bit(&acceptance.nonce)
        && is_base64url_256bit(&acceptance.issuer_public_key)
        && is_base64url_256bit(&acceptance.acceptor_public_key)
        && peer_key_is_valid(&acceptance.acceptor_peer_key)
        && display_name_is_valid(&acceptance.acceptor_display_name)
        && acceptance.accepted_at_ms > 0
        && acceptance.invitation_expires_at_ms > acceptance.accepted_at_ms
        && acceptance.issuer_device_id != acceptance.acceptor_device_id
}

/// The issuer's signed answer to one acceptance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FriendAcknowledgement {
    pub v: u8,
    pub nonce: String,
    pub issuer_device_id: String,
    pub acceptor_device_id: String,
    pub outcome: AckOutcome,
    pub decided_at_ms: i64,
    pub signature: String,
}

fn canonical_acknowledgement_message(ack: &FriendAcknowledgement) -> String {
    format!(
        "{ACK_DOMAIN}\n{}\n{}\n{}\n{}\n{}\n{}",
        ack.v,
        ack.nonce,
        ack.issuer_device_id,
        ack.acceptor_device_id,
        ack.outcome.as_str(),
        ack.decided_at_ms
    )
}

impl FriendAcknowledgement {
    pub fn seal(
        identity: &DeviceIdentity,
        nonce: &str,
        acceptor_device_id: &str,
        outcome: AckOutcome,
        now_ms: i64,
    ) -> Self {
        let mut ack = Self {
            v: ACK_VERSION,
            nonce: nonce.to_string(),
            issuer_device_id: identity.device_id.clone(),
            acceptor_device_id: acceptor_device_id.to_string(),
            outcome,
            decided_at_ms: now_ms,
            signature: String::new(),
        };
        ack.signature = identity.sign_message(&canonical_acknowledgement_message(&ack));
        ack
    }

    /// Verify the issuer's answer against the acceptance this device sent.
    ///
    /// The signature must come from the key inside the signed invitation — not
    /// from whatever key the transport negotiated — and the acknowledgement must
    /// name this nonce and this acceptor. A replayed answer for another
    /// invitation fails on the nonce.
    pub fn verify(
        &self,
        acceptance: &FriendAcceptance,
        issuer_public_key: &str,
    ) -> Result<AckOutcome, ExchangeError> {
        if self.v != ACK_VERSION
            || !is_base64url_128bit(&self.nonce)
            || !is_base64url_256bit(issuer_public_key)
            || uuid::Uuid::parse_str(&self.issuer_device_id).is_err()
            || uuid::Uuid::parse_str(&self.acceptor_device_id).is_err()
            || self.decided_at_ms <= 0
        {
            return Err(ExchangeError::Malformed);
        }
        if self.nonce != acceptance.nonce
            || self.issuer_device_id != acceptance.issuer_device_id
            || self.acceptor_device_id != acceptance.acceptor_device_id
        {
            return Err(ExchangeError::Mismatch);
        }
        DeviceIdentity::verify_message(
            issuer_public_key,
            &self.signature,
            &canonical_acknowledgement_message(self),
        )
        .map_err(|_| ExchangeError::AcknowledgementSignature)?;
        Ok(self.outcome)
    }
}

/// A frame on the friend exchange channel: JSON, size-bounded before parsing.
pub fn encode_frame<T: Serialize>(value: &T) -> Result<String, ExchangeError> {
    let json = serde_json::to_string(value).map_err(|_| ExchangeError::Malformed)?;
    if json.len() > MAX_EXCHANGE_BYTES {
        return Err(ExchangeError::TooLarge);
    }
    Ok(json)
}

pub fn decode_frame<T: for<'de> Deserialize<'de>>(frame: &str) -> Result<T, ExchangeError> {
    if frame.len() > MAX_EXCHANGE_BYTES {
        return Err(ExchangeError::TooLarge);
    }
    serde_json::from_str(frame).map_err(|_| ExchangeError::Malformed)
}

/// Why an exchange could not complete. Codes are stable: the UI maps them to
/// copy, and "try again" is only offered where trying again can help.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExchangeError {
    #[error("MP-FRIEND-011 the acceptance signature is invalid")]
    AcceptanceSignature,
    #[error("MP-FRIEND-012 the acknowledgement signature is invalid")]
    AcknowledgementSignature,
    #[error("MP-FRIEND-013 the acknowledgement does not match this invitation")]
    Mismatch,
    #[error("MP-FRIEND-014 the invitation was withdrawn by its sender")]
    Withdrawn,
    #[error("MP-FRIEND-015 the sender's device could not be reached")]
    Unreachable,
    #[error("MP-FRIEND-016 that device identity is already linked to another friend")]
    IdentityConflict,
    #[error("MP-FRIEND-017 the friend exchange message is malformed")]
    Malformed,
    #[error("MP-FRIEND-017 the friend exchange message is too large")]
    TooLarge,
    #[error("MP-FRIEND-018 the invitation has expired")]
    Expired,
    #[error("MP-FRIEND-019 the acceptance was addressed to another device")]
    WrongIssuer,
}

impl ExchangeError {
    /// Only network failures are worth retrying. A bad signature, a withdrawal or
    /// an expiry is a decision: retrying it forever would be a lie about progress.
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Unreachable)
    }

    pub fn code(self) -> String {
        self.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::DeviceIdentity;
    use base64::Engine as _;

    fn issuer() -> DeviceIdentity {
        DeviceIdentity::from_seed_for_tests("0190f000-0000-7000-8000-000000000001", [7u8; 32])
    }

    fn acceptor() -> DeviceIdentity {
        DeviceIdentity::from_seed_for_tests("0190f000-0000-7000-8000-000000000002", [9u8; 32])
    }

    fn nonce() -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([3u8; 16])
    }

    fn acceptance(from: &DeviceIdentity, to: &DeviceIdentity, now_ms: i64) -> FriendAcceptance {
        FriendAcceptance::seal(
            from,
            &AcceptanceTarget {
                nonce: &nonce(),
                issuer_device_id: &to.device_id,
                issuer_public_key: &to.public_key_base64(),
                expires_at_ms: now_ms + 60_000,
            },
            "acceptor-host.tailnet.ts.net",
            "Ada",
            now_ms,
        )
        .expect("sealed")
    }

    #[test]
    fn an_acceptance_verifies_and_binds_both_identities() {
        let issuer = issuer();
        let acceptor = acceptor();
        let acceptance = acceptance(&acceptor, &issuer, 1_000);
        let verified = acceptance
            .verify(&issuer.device_id, &issuer.public_key_base64(), 2_000)
            .expect("verified");
        assert_eq!(verified.acceptor_device_id, acceptor.device_id);
        assert_eq!(verified.acceptor_public_key, acceptor.public_key_base64());
        assert_eq!(verified.nonce, nonce());
        assert_eq!(verified.fingerprint.len(), 22);
    }

    #[test]
    fn an_acceptance_edited_after_signing_is_refused() {
        let issuer = issuer();
        let mut acceptance = acceptance(&acceptor(), &issuer, 1_000);
        acceptance.acceptor_display_name = "Mallory".into();
        assert_eq!(
            acceptance
                .verify(&issuer.device_id, &issuer.public_key_base64(), 2_000)
                .unwrap_err(),
            ExchangeError::AcceptanceSignature
        );
    }

    #[test]
    fn an_acceptance_for_another_issuer_is_not_ours_to_answer() {
        let other =
            DeviceIdentity::from_seed_for_tests("0190f000-0000-7000-8000-000000000003", [11u8; 32]);
        let acceptance = acceptance(&acceptor(), &other, 1_000);
        assert_eq!(
            acceptance
                .verify(&issuer().device_id, &issuer().public_key_base64(), 2_000)
                .unwrap_err(),
            ExchangeError::WrongIssuer
        );
    }

    #[test]
    fn an_acceptance_arriving_after_the_signed_expiry_is_refused() {
        let issuer = issuer();
        let acceptance = acceptance(&acceptor(), &issuer, 1_000);
        assert_eq!(
            acceptance
                .verify(&issuer.device_id, &issuer.public_key_base64(), 61_000)
                .unwrap_err(),
            ExchangeError::Expired
        );
    }

    #[test]
    fn an_acknowledgement_verifies_only_for_the_invitation_it_answers() {
        let issuer = issuer();
        let acceptor = acceptor();
        let acceptance = acceptance(&acceptor, &issuer, 1_000);
        let ack = FriendAcknowledgement::seal(
            &issuer,
            &nonce(),
            &acceptor.device_id,
            AckOutcome::Accepted,
            1_500,
        );
        assert_eq!(
            ack.verify(&acceptance, &issuer.public_key_base64())
                .expect("verified"),
            AckOutcome::Accepted
        );

        // Same acknowledgement, replayed for a different nonce: refused.
        let mut other = acceptance.clone();
        other.nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([4u8; 16]);
        assert_eq!(
            ack.verify(&other, &issuer.public_key_base64()).unwrap_err(),
            ExchangeError::Mismatch
        );
    }

    #[test]
    fn an_acknowledgement_signed_by_anyone_but_the_issuer_is_refused() {
        let issuer = issuer();
        let acceptor = acceptor();
        let acceptance = acceptance(&acceptor, &issuer, 1_000);
        let mut ack = FriendAcknowledgement {
            v: ACK_VERSION,
            nonce: nonce(),
            issuer_device_id: issuer.device_id.clone(),
            acceptor_device_id: acceptor.device_id.clone(),
            outcome: AckOutcome::Accepted,
            decided_at_ms: 1_500,
            signature: String::new(),
        };
        ack.signature = acceptor.sign_message(&canonical_acknowledgement_message(&ack));
        assert_eq!(
            ack.verify(&acceptance, &issuer.public_key_base64())
                .unwrap_err(),
            ExchangeError::AcknowledgementSignature
        );
    }

    #[test]
    fn an_acknowledgement_cannot_be_rebound_to_another_acceptor() {
        let issuer = issuer();
        let acceptor = acceptor();
        let acceptance = acceptance(&acceptor, &issuer, 1_000);
        let ack = FriendAcknowledgement::seal(
            &issuer,
            &nonce(),
            "0190f000-0000-7000-8000-000000000009",
            AckOutcome::Accepted,
            1_500,
        );
        assert_eq!(
            ack.verify(&acceptance, &issuer.public_key_base64())
                .unwrap_err(),
            ExchangeError::Mismatch
        );
    }

    #[test]
    fn frames_are_bounded_and_strict() {
        let oversized = format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_EXCHANGE_BYTES));
        assert_eq!(
            decode_frame::<FriendAcceptance>(&oversized).unwrap_err(),
            ExchangeError::TooLarge
        );
        assert_eq!(
            decode_frame::<FriendAcceptance>("{\"unexpected\":true}").unwrap_err(),
            ExchangeError::Malformed
        );
    }
}
