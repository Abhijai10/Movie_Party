//! M13: how many guests a host can actually carry.
//!
//! The transport ceiling (`network::quic::MAX_GUESTS`) is what the build can
//! seat. This module answers the different question the UI must answer
//! honestly: how many the *host's own connection* can carry, given the stream
//! it is serving.
//!
//! The model is the star topology ADR-0008 chose: the host uploads one stream
//! per guest, plus control traffic, and receives one audio stream per guest.
//! Download is not the constraint on a consumer link, so capacity is driven by
//! uplink divided by what one guest costs.
//!
//! Nothing here measures the network; the numbers are inputs. [`MeasuredUplink`]
//! makes the caller say which it has: a figure observed from real host→guest
//! traffic, a figure the host typed in, or the conservative default used when
//! neither exists. The distinction matters because only an observation may be
//! presented as measured.

/// Opus call audio one guest costs the host's uplink, with headroom for
/// packetisation and jitter buffers.
pub const AUDIO_PER_GUEST_BPS: u64 = 48_000;

/// Control traffic (position reports, readiness, drift corrections) per guest.
/// Small, but included so the model does not pretend it is free.
pub const CONTROL_PER_GUEST_BPS: u64 = 16_000;

/// The conservative assumption when the host has not provided an uplink figure:
/// a party of two, which is what V1 verified. Never a larger number "because it
/// will probably be fine" — an unverified capacity is exactly what M13 forbids
/// advertising.
pub const CONSERVATIVE_UPLINK_BPS: u64 = 8_000_000;

/// Where an uplink figure came from. Surfaced to the UI: a measured number may
/// say what the connection supports, a default may only say "safe default".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UplinkSource {
    /// Observed while the host was actually sending a stream to a guest.
    Measured,
    /// The host told the app what its uplink is. A real input, but not an
    /// observation, so copy must not call it measured.
    HostConfigured,
    ConservativeDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredUplink {
    pub bits_per_second: u64,
    pub source: UplinkSource,
}

impl MeasuredUplink {
    pub fn measured(bits_per_second: u64) -> Self {
        Self {
            bits_per_second,
            source: UplinkSource::Measured,
        }
    }

    /// The host supplied the number itself (Settings › Host my uplink).
    pub fn configured(bits_per_second: u64) -> Self {
        Self {
            bits_per_second,
            source: UplinkSource::HostConfigured,
        }
    }

    /// Used when the host has not configured an uplink budget.
    pub fn conservative_default() -> Self {
        Self {
            bits_per_second: CONSERVATIVE_UPLINK_BPS,
            source: UplinkSource::ConservativeDefault,
        }
    }
}

impl Default for MeasuredUplink {
    fn default() -> Self {
        Self::conservative_default()
    }
}

/// The answer the UI needs: how many guests fit, and how the number was
/// reached, so the copy can be honest about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartyCapacity {
    /// Guests that fit: at least 1, never above the transport ceiling.
    pub guests: usize,
    /// Bits per second one guest costs the host's uplink.
    pub per_guest_bps: u64,
    pub uplink: MeasuredUplink,
}

/// Guests that fit inside `uplink`, serving `stream_bitrate_bps` per guest.
///
/// - The host does not consume its own uplink, so `guests` is what remains after
///   dividing, not the participant count.
/// - A host always gets at least one guest: a party of one is not a party, and
///   a bandwidth estimate must not silently disable the product.
/// - Clamped to `MAX_GUESTS` so this can never advertise more than the build
///   seats.
pub fn recommend_capacity(uplink: MeasuredUplink, stream_bitrate_bps: u64) -> PartyCapacity {
    let stream = stream_bitrate_bps.max(1);
    let per_guest_bps = stream
        .saturating_add(AUDIO_PER_GUEST_BPS)
        .saturating_add(CONTROL_PER_GUEST_BPS);

    // Keep a tenth of the link free: QUIC flows that saturate the uplink also
    // delay the control traffic that keeps the room synchronised.
    let usable = uplink
        .bits_per_second
        .saturating_sub(uplink.bits_per_second / 10);

    let guests = (usable / per_guest_bps) as usize;
    PartyCapacity {
        guests: guests.clamp(1, crate::network::quic::MAX_GUESTS),
        per_guest_bps,
        uplink,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEGABIT: u64 = 1_000_000;

    #[test]
    fn a_strong_uplink_carries_a_full_ceiling_group() {
        // 100 Mbps up, 5 Mbps 1080p stream: well past the transport ceiling,
        // which must never be exceeded.
        let capacity = recommend_capacity(MeasuredUplink::measured(100 * MEGABIT), 5 * MEGABIT);
        assert_eq!(capacity.guests, crate::network::quic::MAX_GUESTS);
    }

    #[test]
    fn a_typical_home_uplink_carries_a_small_group() {
        // 20 Mbps up, 4 Mbps 720p: usable 18 Mbps / 4.064 Mbps -> 4 guests.
        let capacity = recommend_capacity(MeasuredUplink::measured(20 * MEGABIT), 4 * MEGABIT);
        assert_eq!(capacity.guests, 4);
    }

    #[test]
    fn an_unconfigured_host_is_capable_of_the_two_person_party_only() {
        let capacity = recommend_capacity(MeasuredUplink::conservative_default(), 5 * MEGABIT);
        assert_eq!(
            capacity.guests, 1,
            "an unmeasured link must not advertise a group it may not carry"
        );
        assert_eq!(capacity.uplink.source, UplinkSource::ConservativeDefault);
    }

    #[test]
    fn a_slow_link_still_allows_one_guest() {
        // 2 Mbps up cannot carry a 5 Mbps stream, but the product must still
        // offer a two-person party; the honest signal is elsewhere (the stream
        // choice), not a capacity of zero.
        let capacity = recommend_capacity(MeasuredUplink::measured(2 * MEGABIT), 5 * MEGABIT);
        assert_eq!(capacity.guests, 1);
    }

    #[test]
    fn a_host_configured_uplink_is_not_reported_as_measured() {
        // A typed-in number is a real input but not an observation. Labelling it
        // measured would let the UI claim a test that never ran.
        let capacity = recommend_capacity(MeasuredUplink::configured(20 * MEGABIT), 4 * MEGABIT);
        assert_eq!(capacity.guests, 4);
        assert_eq!(capacity.uplink.source, UplinkSource::HostConfigured);
    }

    #[test]
    fn capacity_accounts_for_audio_and_control_per_guest() {
        let capacity = recommend_capacity(MeasuredUplink::measured(50 * MEGABIT), MEGABIT);
        assert_eq!(
            capacity.per_guest_bps,
            MEGABIT + AUDIO_PER_GUEST_BPS + CONTROL_PER_GUEST_BPS
        );
    }

    #[test]
    fn a_zero_stream_bitrate_cannot_divide_by_zero() {
        let capacity = recommend_capacity(MeasuredUplink::measured(10 * MEGABIT), 0);
        assert!(capacity.guests >= 1);
    }
}
