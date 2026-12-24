pub mod ducking;

pub const MIC_ENABLED_INITIAL: bool = false;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CallMode {
    VideoVoice,
    VoiceOnly,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallRuntimeStatus {
    Connecting,
    Connected,
    Degraded,
    Reconnecting,
    Unavailable,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CallState {
    pub mode: CallMode,
    pub connected: bool,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CameraTier {
    A,
    B,
    C,
    D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraState {
    pub enabled: bool,
    pub tier: CameraTier,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub target_bitrate_bps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MicState {
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CallSignalType {
    Offer,
    Answer,
    Ice,
    Renegotiate,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSignal {
    pub signal_type: CallSignalType,
    pub data: String,
}

/// One pair's exchange state.
///
/// M19C: the exchange is per PAIR, not per device. A single global
/// `offer_pending` let the first guest's offer make the host accept only the
/// first answer (the second hit MP-CALL-004) and folded two guests' ICE
/// candidates into one set. Keying by the peer device id keeps each
/// connection's state independent, which is what "never apply one peer's SDP
/// to another peer's connection" needs underneath the UI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PeerSignalState {
    offer_pending: bool,
    answer_seen: bool,
    ice_candidates: std::collections::HashSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallSignalLedger {
    peers: std::collections::HashMap<String, PeerSignalState>,
    bindings: std::collections::HashMap<String, (String, String)>,
}

impl Default for CallState {
    fn default() -> Self {
        Self {
            mode: CallMode::VideoVoice,
            connected: false,
        }
    }
}

impl Default for MicState {
    fn default() -> Self {
        Self {
            enabled: MIC_ENABLED_INITIAL,
        }
    }
}

impl CameraState {
    pub fn tier_a_enabled() -> Self {
        Self {
            enabled: true,
            tier: CameraTier::A,
            width: 854,
            height: 480,
            fps: 20,
            target_bitrate_bps: 550_000,
        }
    }

    pub fn tier_b_enabled() -> Self {
        Self {
            enabled: true,
            tier: CameraTier::B,
            width: 640,
            height: 360,
            fps: 15,
            target_bitrate_bps: 350_000,
        }
    }

    pub fn tier_c_enabled() -> Self {
        Self {
            enabled: true,
            tier: CameraTier::C,
            width: 426,
            height: 240,
            fps: 12,
            target_bitrate_bps: 180_000,
        }
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            tier: CameraTier::D,
            width: 0,
            height: 0,
            fps: 0,
            target_bitrate_bps: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraFeedback {
    pub measured_goodput_bps: u64,
    pub estimated_movie_bitrate_bps: u64,
    pub guest_buffer_ms: u64,
    pub rtt_ms: u32,
}

pub fn recommend_camera_state(
    current: CameraTier,
    camera_enabled: bool,
    feedback: CameraFeedback,
) -> CameraState {
    if !camera_enabled || feedback.estimated_movie_bitrate_bps == 0 {
        return CameraState::disabled();
    }

    let ratio = feedback.measured_goodput_bps as f64 / feedback.estimated_movie_bitrate_bps as f64;

    if feedback.guest_buffer_ms < 2_000 || ratio < 1.0 {
        return CameraState::disabled();
    }

    if feedback.guest_buffer_ms < 5_000 || ratio < 1.2 || feedback.rtt_ms > 300 {
        return state_for_tier(downgrade(current));
    }

    if feedback.guest_buffer_ms > 30_000 && ratio >= 1.8 && feedback.rtt_ms <= 150 {
        return state_for_tier(upgrade(current));
    }

    state_for_tier(current)
}

pub fn state_for_tier(tier: CameraTier) -> CameraState {
    match tier {
        CameraTier::A => CameraState::tier_a_enabled(),
        CameraTier::B => CameraState::tier_b_enabled(),
        CameraTier::C => CameraState::tier_c_enabled(),
        CameraTier::D => CameraState::disabled(),
    }
}

fn downgrade(tier: CameraTier) -> CameraTier {
    match tier {
        CameraTier::A => CameraTier::B,
        CameraTier::B => CameraTier::C,
        CameraTier::C | CameraTier::D => CameraTier::D,
    }
}

fn upgrade(tier: CameraTier) -> CameraTier {
    match tier {
        CameraTier::A => CameraTier::A,
        CameraTier::B => CameraTier::A,
        CameraTier::C => CameraTier::B,
        CameraTier::D => CameraTier::C,
    }
}

impl CallSignalLedger {
    pub fn reset(&mut self) {
        self.peers.clear();
        self.bindings.clear();
    }

    /// Drop one pair's state — a member removed or disconnected must not leave
    /// a half-open exchange that blocks that id's next session.
    pub fn reset_peer(&mut self, peer_key: &str) {
        self.peers.remove(peer_key);
        self.bindings.remove(peer_key);
    }
}

/// Scoped peers validate the wire shape here, but only the live browser connection
/// can accept SDP/ICE for its current recipient. Signaling alone never proves capture
/// or connectivity. Legacy peers retain the existing SDP ledger.
pub fn scoped_signal(
    ledger: &mut CallSignalLedger,
    peer: &str,
    room: &str,
    outgoing: bool,
    signal: &CallSignal,
) -> Result<bool, String> {
    let json = serde_json::from_str::<serde_json::Value>(&signal.data).ok();
    let Some(h) = json.as_ref().and_then(|v| v.get("__pair")) else {
        return if ledger.bindings.contains_key(peer) {
            Err("MP-CALL-009 stale unbound signal".into())
        } else {
            Ok(false)
        };
    };
    let token = |s: Option<&str>| s.is_some_and(|x| !x.is_empty() && x.len() <= 160);
    let src = h.get("source").and_then(|x| x.as_str());
    let dst = h.get("recipient").and_then(|x| x.as_str());
    let phase = h.get("phase").and_then(|x| x.as_str()).unwrap_or("");
    let bad = || "MP-CALL-009 stale call binding".to_owned();
    if signal.data.len() > 65536
        || room.is_empty()
        || h.get("room").and_then(|x| x.as_str()) != Some(room)
        || !token(src)
    {
        return Err(bad());
    }
    if phase == "hello" {
        if signal.signal_type != CallSignalType::Renegotiate || dst.is_some() {
            return Err(bad());
        }
        if outgoing {
            let local = src.unwrap();
            if ledger.bindings.get(peer).is_none_or(|x| x.0 != local) {
                ledger.reset_peer(peer);
                ledger
                    .bindings
                    .insert(peer.to_owned(), (local.to_owned(), String::new()));
            }
        }
        return Ok(true);
    }
    if !token(dst) {
        return Err(bad());
    }
    let (local, remote) = ledger.bindings.get_mut(peer).ok_or_else(bad)?;
    if Some(local.as_str()) != if outgoing { src } else { dst } {
        return Err(bad());
    }
    if matches!(phase, "probe" | "echo") {
        if signal.signal_type != CallSignalType::Renegotiate
            || !token(h.get("nonce").and_then(|x| x.as_str()))
            || signal.data.len() > 2048
        {
            return Err(bad());
        }
        return Ok(true);
    }
    if phase != "data" {
        return Err(bad());
    }
    if outgoing {
        *remote = dst.unwrap().to_owned();
    } else if !remote.is_empty() && Some(remote.as_str()) != src {
        return Err(bad());
    }
    match signal.signal_type {
        CallSignalType::Offer => validate_session_description(&signal.data, "offer")?,
        CallSignalType::Answer => validate_session_description(&signal.data, "answer")?,
        CallSignalType::Ice => {
            let candidate = validate_ice_candidate(&signal.data)?;
            if candidate.is_empty() || candidate.len() > 16384 {
                return Err(bad());
            }
        }
        CallSignalType::Renegotiate if signal.data.len() > 2048 => return Err(bad()),
        CallSignalType::Renegotiate => {}
    }
    Ok(true)
}

/// Validate a signal against the two-person (unaddressed) exchange. Kept for
/// callers that really have one peer; group code must pass the pair's device
/// id through [`validate_signal_for_peer`].
pub fn validate_signal(signal: &CallSignal, ledger: &mut CallSignalLedger) -> Result<(), String> {
    validate_signal_for_peer(signal, ledger, "")
}

pub fn validate_signal_for_peer(
    signal: &CallSignal,
    ledger: &mut CallSignalLedger,
    peer_key: &str,
) -> Result<(), String> {
    // PROTOCOL_SPEC §52: CALL_SIGNAL payload max 64 KiB.
    const MAX_SIGNAL_BYTES: usize = 64 * 1024;

    let data = signal.data.trim();
    if data.is_empty() || data.len() > MAX_SIGNAL_BYTES {
        return Err("MP-CALL-001 invalid call signal".to_string());
    }

    let ledger = ledger.peers.entry(peer_key.to_owned()).or_default();
    match signal.signal_type {
        CallSignalType::Offer => {
            validate_session_description(data, "offer")?;
            if ledger.offer_pending && !ledger.answer_seen {
                return Err("MP-CALL-002 duplicate call offer".to_string());
            }
            ledger.offer_pending = true;
            ledger.answer_seen = false;
            ledger.ice_candidates.clear();
            Ok(())
        }
        CallSignalType::Answer => {
            validate_session_description(data, "answer")?;
            if !ledger.offer_pending && !is_internal_session_description(data, "answer") {
                return Err("MP-CALL-003 stale call answer".to_string());
            }
            if ledger.answer_seen {
                return Err("MP-CALL-004 duplicate call answer".to_string());
            }
            ledger.offer_pending = true;
            ledger.answer_seen = true;
            Ok(())
        }
        CallSignalType::Ice => {
            let candidate = validate_ice_candidate(data)?;
            if candidate.is_empty() || candidate.len() > 16_384 {
                return Err("MP-CALL-005 malformed ICE candidate".to_string());
            }
            if !ledger.offer_pending && !is_internal_ice_candidate(data) {
                return Err("MP-CALL-006 stale ICE candidate".to_string());
            }
            ledger.offer_pending = true;
            if !ledger.ice_candidates.insert(candidate) {
                return Err("MP-CALL-007 duplicate ICE candidate".to_string());
            }
            Ok(())
        }
        CallSignalType::Renegotiate => {
            // a renegotiation REQUEST (not an SDP) — the peer's
            // session restarted (mode change, privacy exit, view remount)
            // and needs a fresh offer from this device. Payload is a small
            // marker object. The ledger reset is CONDITIONAL: only an
            // exchange that never completed (offer pending, no answer)
            // blocks a fresh OFFER (MP-CALL-002), so only that state is
            // superseded. A completed exchange already accepts a new
            // OFFER, and resetting it would poison an ANSWER still in
            // flight (MP-CALL-003).
            if data.len() > 2_048 {
                return Err("MP-CALL-001 invalid call signal".to_string());
            }
            // Pair discovery only confirms current endpoints; an unaddressed hello must
            // not clear an in-flight SDP exchange. Actual renegotiation still follows.
            if serde_json::from_str::<serde_json::Value>(data)
                .ok()
                .and_then(|v| {
                    v.pointer("/__pair/phase")
                        .and_then(|p| p.as_str())
                        .map(str::to_owned)
                })
                .is_some_and(|p| matches!(p.as_str(), "hello" | "probe" | "echo"))
            {
                return Ok(());
            }
            if ledger.offer_pending && !ledger.answer_seen {
                ledger.offer_pending = false;
                ledger.ice_candidates.clear();
            }
            Ok(())
        }
    }
}

fn validate_session_description(data: &str, expected_type: &str) -> Result<(), String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
        return validate_json_session_description(&value, expected_type);
    }

    if is_internal_session_description(data, expected_type) {
        return Ok(());
    }

    Err("MP-CALL-001 malformed call signal".to_string())
}

fn validate_json_session_description(
    value: &serde_json::Value,
    expected_type: &str,
) -> Result<(), String> {
    let description_type = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "MP-CALL-001 malformed call signal".to_string())?;
    if description_type != expected_type {
        return Err("MP-CALL-001 malformed call signal".to_string());
    }
    let sdp = value
        .get("sdp")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .ok_or_else(|| "MP-CALL-001 malformed call signal".to_string())?;
    if sdp.is_empty() || !sdp.starts_with("v=0") {
        return Err("MP-CALL-001 malformed call signal".to_string());
    }
    Ok(())
}

fn validate_ice_candidate(data: &str) -> Result<String, String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
        return value
            .get("candidate")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .map(str::to_string)
            .ok_or_else(|| "MP-CALL-005 malformed ICE candidate".to_string());
    }

    let candidate = data.trim();
    if is_internal_ice_candidate(candidate) {
        return Ok(candidate.to_string());
    }

    Err("MP-CALL-005 malformed ICE candidate".to_string())
}

fn is_internal_session_description(data: &str, expected_type: &str) -> bool {
    let token = data.trim();
    token.len() <= 16_384
        && token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && token.contains("sdp")
        && token.ends_with(expected_type)
}

fn is_internal_ice_candidate(candidate: &str) -> bool {
    candidate.len() <= 16_384
        && candidate
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && candidate.contains("ice-candidate")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_starts_muted() {
        assert!(!MicState::default().enabled);
    }

    #[test]
    fn camera_tier_b_matches_v1_initial_constraints() {
        let state = CameraState::tier_b_enabled();

        assert!(state.enabled);
        assert_eq!(state.tier, CameraTier::B);
        assert_eq!(state.width, 640);
        assert_eq!(state.height, 360);
        assert_eq!(state.fps, 15);
        assert_eq!(state.target_bitrate_bps, 350_000);
    }

    #[test]
    fn camera_tiers_never_use_1080p() {
        for tier in [CameraTier::A, CameraTier::B, CameraTier::C] {
            let state = state_for_tier(tier);

            assert!(state.width <= 854);
            assert!(state.height <= 480);
            assert!(state.fps <= 20);
        }
    }

    #[test]
    fn pressure_downgrades_camera_before_movie_is_sacrificed() {
        let state = recommend_camera_state(
            CameraTier::B,
            true,
            CameraFeedback {
                measured_goodput_bps: 5_500_000,
                estimated_movie_bitrate_bps: 5_000_000,
                guest_buffer_ms: 4_500,
                rtt_ms: 80,
            },
        );

        assert_eq!(state.tier, CameraTier::C);
        assert!(state.target_bitrate_bps < CameraState::tier_b_enabled().target_bitrate_bps);
    }

    #[test]
    fn severe_pressure_disables_camera_to_protect_movie_continuity() {
        let state = recommend_camera_state(
            CameraTier::C,
            true,
            CameraFeedback {
                measured_goodput_bps: 4_500_000,
                estimated_movie_bitrate_bps: 5_000_000,
                guest_buffer_ms: 1_500,
                rtt_ms: 240,
            },
        );

        assert_eq!(state.tier, CameraTier::D);
        assert!(!state.enabled);
        assert_eq!(state.target_bitrate_bps, 0);
    }

    #[test]
    fn healthy_feedback_recovers_camera_one_tier_at_a_time() {
        let state = recommend_camera_state(
            CameraTier::C,
            true,
            CameraFeedback {
                measured_goodput_bps: 10_000_000,
                estimated_movie_bitrate_bps: 5_000_000,
                guest_buffer_ms: 45_000,
                rtt_ms: 60,
            },
        );

        assert_eq!(state.tier, CameraTier::B);
    }

    #[test]
    fn call_signal_requires_payload() {
        let signal = CallSignal {
            signal_type: CallSignalType::Offer,
            data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_owned(),
        };
        let mut ledger = CallSignalLedger::default();

        assert!(validate_signal(&signal, &mut ledger).is_ok());

        let empty = CallSignal {
            signal_type: CallSignalType::Ice,
            data: " ".to_owned(),
        };

        assert!(validate_signal(&empty, &mut ledger).is_err());
    }

    #[test]
    fn call_signal_rejects_duplicate_offer_before_answer() {
        let signal = CallSignal {
            signal_type: CallSignalType::Offer,
            data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_owned(),
        };
        let mut ledger = CallSignalLedger::default();

        assert!(validate_signal(&signal, &mut ledger).is_ok());
        assert!(validate_signal(&signal, &mut ledger).is_err());
    }

    #[test]
    fn call_signal_rejects_stale_answer_without_offer() {
        let signal = CallSignal {
            signal_type: CallSignalType::Answer,
            data: r#"{"type":"answer","sdp":"v=0\r\n"}"#.to_owned(),
        };
        let mut ledger = CallSignalLedger::default();

        assert!(validate_signal(&signal, &mut ledger).is_err());
    }

    #[test]
    fn each_pair_keeps_its_own_offer_answer_state() {
        // The group case that a single global exchange slot broke: offers go
        // to two guests, and BOTH answers must validate. The old ledger marked
        // the first answer seen and rejected the second as MP-CALL-004.
        let mut ledger = CallSignalLedger::default();
        let a = "device-a";
        let b = "device-b";

        assert!(validate_signal_for_peer(&offer_signal(), &mut ledger, a).is_ok());
        assert!(validate_signal_for_peer(&offer_signal(), &mut ledger, b).is_ok());
        assert!(validate_signal_for_peer(&answer_signal(), &mut ledger, a).is_ok());
        assert!(
            validate_signal_for_peer(&answer_signal(), &mut ledger, b).is_ok(),
            "the second guest's answer belongs to its own exchange"
        );
        // A duplicate answer to the same pair is still a duplicate.
        assert!(validate_signal_for_peer(&answer_signal(), &mut ledger, a).is_err());
    }

    #[test]
    fn ice_candidates_are_deduplicated_per_pair() {
        let candidate = CallSignal {
            signal_type: CallSignalType::Ice,
            data: r#"{"candidate":"candidate:1 1 udp 2130706431 192.168.1.4 5000 typ host"}"#
                .to_owned(),
        };
        let mut ledger = CallSignalLedger::default();
        for pair in ["device-a", "device-b"] {
            assert!(validate_signal_for_peer(&offer_signal(), &mut ledger, pair).is_ok());
            assert!(validate_signal_for_peer(&candidate, &mut ledger, pair).is_ok());
        }
        assert!(
            validate_signal_for_peer(&candidate, &mut ledger, "device-b").is_err(),
            "a repeat inside one pair is still a duplicate"
        );
        // The same candidate text arriving on another pair was accepted above:
        // per-pair dedupe is what keeps the second guest's route from being
        // mistaken for a duplicate of the first guest's.
    }

    #[test]
    fn removing_a_member_clears_only_that_pairs_exchange() {
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal_for_peer(&offer_signal(), &mut ledger, "device-a").is_ok());
        assert!(validate_signal_for_peer(&offer_signal(), &mut ledger, "device-b").is_ok());

        ledger.reset_peer("device-a");

        assert!(
            validate_signal_for_peer(&offer_signal(), &mut ledger, "device-a").is_ok(),
            "the removed member can be offered to again"
        );
        assert!(
            validate_signal_for_peer(&offer_signal(), &mut ledger, "device-b").is_err(),
            "the remaining pair's pending offer is untouched"
        );
    }

    #[test]
    fn m36c_native_signals_from_retired_physical_pair_never_mutate_current_ledger() {
        let mut ledger = CallSignalLedger::default();
        let message = |phase: &str, from: &str, to: Option<&str>, typ| {
            let mut pair = serde_json::json!({"room":"scope","source":from,"phase":phase});
            if let Some(target) = to {
                pair["recipient"] = target.into();
            }
            CallSignal {
                signal_type: typ,
                data: serde_json::json!({"type":"offer","sdp":"v=0","__pair":pair}).to_string(),
            }
        };
        let room = "scope";
        let peer = "guest";
        scoped_signal(
            &mut ledger,
            peer,
            room,
            true,
            &message("hello", "first", None, CallSignalType::Renegotiate),
        )
        .unwrap();
        scoped_signal(
            &mut ledger,
            peer,
            room,
            true,
            &message("hello", "second", None, CallSignalType::Renegotiate),
        )
        .unwrap();
        for kind in [
            CallSignalType::Offer,
            CallSignalType::Answer,
            CallSignalType::Ice,
            CallSignalType::Renegotiate,
        ] {
            assert!(scoped_signal(
                &mut ledger,
                peer,
                room,
                false,
                &message("data", "guest", Some("first"), kind)
            )
            .is_err());
        }
        assert!(scoped_signal(
            &mut ledger,
            peer,
            "different-room",
            false,
            &message("data", "guest", Some("second"), CallSignalType::Offer)
        )
        .is_err());
        assert!(scoped_signal(
            &mut ledger,
            peer,
            room,
            false,
            &message("data", "guest", Some("second"), CallSignalType::Renegotiate)
        )
        .unwrap());
        ledger.reset_peer(peer);
        assert!(scoped_signal(
            &mut ledger,
            peer,
            room,
            false,
            &message("data", "guest", Some("second"), CallSignalType::Renegotiate)
        )
        .is_err());
    }

    // ── Renegotiate marker semantics (§52) ─────────────────────

    const MARKER: &str = r#"{"request":"renegotiate","v":1,"id":"s1-abc123"}"#;
    const OFFER_DATA: &str = r#"{"type":"offer","sdp":"v=0\r\n"}"#;
    const ANSWER_DATA: &str = r#"{"type":"answer","sdp":"v=0\r\n"}"#;

    fn marker_signal() -> CallSignal {
        CallSignal {
            signal_type: CallSignalType::Renegotiate,
            data: MARKER.to_owned(),
        }
    }

    fn offer_signal() -> CallSignal {
        CallSignal {
            signal_type: CallSignalType::Offer,
            data: OFFER_DATA.to_owned(),
        }
    }

    fn answer_signal() -> CallSignal {
        CallSignal {
            signal_type: CallSignalType::Answer,
            data: ANSWER_DATA.to_owned(),
        }
    }

    #[test]
    fn renegotiate_marker_resets_a_never_completed_exchange() {
        // Session restart with a pending, unanswered offer: the fresh
        // session's next OFFER must validate (the marker supersedes the
        // stale exchange) instead of tripping MP-CALL-002.
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&marker_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
    }

    #[test]
    fn renegotiate_marker_preserves_a_completed_exchange() {
        // A completed exchange already accepts a fresh OFFER; resetting it
        // would poison an ANSWER still in flight (MP-CALL-003).
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&answer_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&marker_signal(), &mut ledger).is_ok());
        // The completed state is untouched: another ANSWER without a new
        // OFFER is still rejected (no state was cleared)...
        assert!(validate_signal(&answer_signal(), &mut ledger).is_err());
        // ...and a fresh OFFER proceeds as the normal renegotiation path.
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
    }

    #[test]
    fn renegotiate_marker_allows_answer_after_reset() {
        // Reset sequence: offer pending → marker clears it → fresh offer →
        // answer validates (the ANSWER belongs to the fresh exchange).
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&marker_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&answer_signal(), &mut ledger).is_ok());
    }

    #[test]
    fn renegotiate_marker_is_idempotent() {
        // Mode-toggle thrash can produce several markers in a row; each is
        // a conditional reset and must remain valid (no error, no state
        // corruption).
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&marker_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&marker_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&marker_signal(), &mut ledger).is_ok());
        assert!(validate_signal(&offer_signal(), &mut ledger).is_ok());
    }

    #[test]
    fn renegotiate_marker_rejects_oversized_payload() {
        // The marker is a small request object (≤2 KiB); a session
        // description can never fit, so a mislabeled SDP is rejected.
        let oversized = CallSignal {
            signal_type: CallSignalType::Renegotiate,
            data: "x".repeat(2_049),
        };
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal(&oversized, &mut ledger).is_err());
    }

    #[test]
    fn renegotiate_marker_at_exact_limit_is_accepted() {
        let at_limit = CallSignal {
            signal_type: CallSignalType::Renegotiate,
            data: "x".repeat(2_048),
        };
        let mut ledger = CallSignalLedger::default();
        assert!(validate_signal(&at_limit, &mut ledger).is_ok());
    }
}
