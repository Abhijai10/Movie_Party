// A silent first picture is valid media. With the old pre-observation wait, the
// paused frame of this exact owned clip was lost and readiness timed out.
use super::{LocalPlayer, MpvPlayer, PlayerState};
use crate::media::direct::{fixtures::Origin, DirectError, DirectMedia};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

#[test]
fn owned_paused_video_only_mp4_delivers_its_first_picture() {
    let bytes = include_bytes!("../../../../tests/fixtures/movie_party_test_320x240.mp4");
    let origin = Origin::start(bytes.to_vec(), r#""owned-silent""#, false);
    let url = format!(
        "{}#sha256={:x}",
        origin.url("/content"),
        Sha256::digest(bytes)
    );
    let cancel = AtomicBool::new(false);
    let media = DirectMedia::probe_reporting(&url, origin.route(), None, &cancel, |_| {})
        .expect("owned range source");
    assert!(matches!(
        MpvPlayer::prepare_direct_cancellable(media.clone(), &AtomicBool::new(true)),
        Err(DirectError::Superseded)
    ));
    let mut player =
        MpvPlayer::prepare_direct_cancellable(media.clone(), &cancel).expect("paused first frame");
    assert!(player.proves_current_direct_source(&media));
    assert_eq!(player.snapshot().state, PlayerState::Paused);
    assert_eq!(player.snapshot().duration_ms, Some(3_000));
    assert_eq!(player.video_height(), Some(240));
    assert!(player.tracks().unwrap().audio.is_empty());
    assert_eq!((player.render_w, player.render_h), (320, 240));
    let mut colors = [false; 256];
    for row in player.render_buf.chunks_exact(player.render_stride) {
        for pixel in row.chunks_exact(4).take(player.render_w) {
            colors[usize::from(pixel[0])] = true;
        }
    }
    // Content-specific fixture assertion only; actual black films are valid.
    assert!(colors.into_iter().filter(|seen| *seen).count() > 5);
    player.close();
    assert!(!player.native_frame_proven());
}
