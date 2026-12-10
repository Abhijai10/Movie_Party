//! Movie-volume ducking while people talk (M8A).
//!
//! Ducking lowers the movie's own volume while a voice/video conversation is
//! active, so dialogue does not fight the soundtrack. It is a LOCAL listening
//! convenience: it must never touch the canonical playback contract (position,
//! play/pause, rate stay host-authoritative) and must never change another
//! participant's volume. M2A's "per-participant volume settings remain
//! independent" rule is why this lives beside the call state rather than in
//! `playback::contract`.
//!
//! Only adapters with an independently controllable movie volume can duck:
//! the native libmpv route can, while a browser-integrated player (YouTube,
//! managed Chromium, generic page) keeps its own mixer and is reported as
//! unsupported instead of pretending.

/// How far the movie drops while a conversation is active.
///
/// -12 dB is roughly a quarter of the linear amplitude: speech is clearly
/// audible over the soundtrack, and the film is still present. A deeper duck
/// makes the movie feel broken; a shallower one does nothing audible.
pub const CONVERSATION_DUCK_FACTOR: f32 = 0.25;

/// What a call state allows: ducking is a setting, and it only applies while a
/// call is connected AND this device is actually capturing the microphone.
///
/// A muted microphone means nobody is talking, so the movie must come back to
/// full volume at once — a duck that outlives the conversation is a bug the
/// listener hears.
pub fn ducking_should_apply(
    ducking_enabled: bool,
    call_connected: bool,
    microphone_enabled: bool,
) -> bool {
    ducking_enabled && call_connected && microphone_enabled
}

/// The volume actually sent to the player: the user's choice, ducked while a
/// conversation is active. Clamped to the player's 0..=1 range so a duck can
/// never produce an invalid value for libmpv.
pub fn effective_movie_volume(base_volume: f32, ducking: bool) -> f32 {
    let base = base_volume.clamp(0.0, 1.0);
    if ducking {
        (base * CONVERSATION_DUCK_FACTOR).clamp(0.0, 1.0)
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ducks_only_while_a_conversation_is_audible() {
        assert!(ducking_should_apply(true, true, true));
        // Muted microphone: nobody is talking, the movie returns to full.
        assert!(!ducking_should_apply(true, true, false));
        // No call: nothing to duck.
        assert!(!ducking_should_apply(true, false, true));
        // The user turned the feature off.
        assert!(!ducking_should_apply(false, true, true));
    }

    #[test]
    fn duck_is_a_quarter_of_the_users_volume() {
        assert!((effective_movie_volume(1.0, true) - 0.25).abs() < 1e-6);
        assert!((effective_movie_volume(0.5, true) - 0.125).abs() < 1e-6);
        // Unducked is exactly the user's choice, not a re-quantised value.
        assert!((effective_movie_volume(0.63, false) - 0.63).abs() < 1e-6);
    }

    #[test]
    fn never_emits_a_volume_outside_the_player_range() {
        assert_eq!(effective_movie_volume(-1.0, false), 0.0);
        assert_eq!(effective_movie_volume(4.0, false), 1.0);
        assert_eq!(effective_movie_volume(-1.0, true), 0.0);
        assert_eq!(effective_movie_volume(4.0, true), 0.25);
    }
}
