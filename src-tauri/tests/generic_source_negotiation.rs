//! M18A: two participants negotiate a generic website source over the real
//! authenticated loopback QUIC control channel. No browser is involved: the
//! descriptor is the same value the host runtime publishes from its own page.
use movie_party_lib::providers::generic::MediaCapabilities;
use movie_party_lib::providers::generic_source::{
    negotiate, GenericSourceDescriptor, GenericSourceError, GenericSourceLifecycle,
    GenericSourcePhase, GuestObservation, OpenIntent, SafeDestination, SourceCompatibility,
    SourceFacts, DURATION_TOLERANCE_MS,
};
use movie_party_lib::{
    identity::DeviceIdentity,
    network::quic::{loopback_bind_addr, QuicClient, QuicServer, RoomCredentials},
    providers::selection::ProviderRoomAuthority,
};
use std::sync::{Arc, Mutex};

fn capabilities() -> MediaCapabilities {
    MediaCapabilities {
        position: true,
        duration_finite: true,
        seekable: true,
        play_pause: true,
        set_rate: true,
        buffered: true,
        ended: true,
        errors: true,
    }
}

fn facts(generation: u64) -> SourceFacts {
    SourceFacts {
        url: "https://cinema.example/watch/42?token=do-not-share-this".into(),
        title: Some("The Long Night".into()),
        canonical: Some("https://cinema.example/film/42".into()),
        media_path: Some("/media/42/master.mp4".into()),
        duration_ms: Some(5_400_000),
        live: false,
        generation,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_guest_receives_the_published_source_and_negotiates_it_itself() {
    let credentials = RoomCredentials::generate();
    let descriptor =
        GenericSourceDescriptor::new(&credentials.room_id, &facts(1), capabilities(), false)
            .expect("descriptor");
    let state = Arc::new(Mutex::new(ProviderRoomAuthority::default()));
    state.lock().unwrap().generic_source = Some(descriptor.clone());

    let server = QuicServer::bind(
        loopback_bind_addr(),
        credentials.clone(),
        "Host".into(),
        DeviceIdentity::new_ephemeral().device_id,
    )
    .unwrap()
    .with_provider_room(state.clone());
    let address = server.local_addr().unwrap();
    let fingerprint = server.certificate_fingerprint();
    let task = tokio::spawn(server.run(None));

    let (client, _auth) = QuicClient::connect(
        address,
        fingerprint,
        credentials.clone(),
        DeviceIdentity::new_ephemeral(),
        "Guest".into(),
    )
    .await
    .unwrap();

    let received = client.generic_source().await.unwrap().expect("descriptor");
    assert_eq!(received, descriptor);
    assert_eq!(received.version, 1);
    assert!(
        !serde_json::to_string(&received)
            .unwrap()
            .contains("do-not-share-this"),
        "the signed query string must not travel"
    );

    let mut lifecycle = GenericSourceLifecycle::new(&credentials.room_id);
    lifecycle.offer(&received).expect("offer");
    assert_eq!(lifecycle.phase, GenericSourcePhase::Offered);
    lifecycle
        .approve_open(&received, OpenIntent::Local)
        .expect("approve");

    let guest = GuestObservation {
        destination: SafeDestination::parse("https://cinema.example/watch/42?session=guest-own")
            .ok(),
        fingerprint: received.fingerprint.clone(),
        title: Some("The Long Night".into()),
        duration_ms: Some(5_400_000),
        live: false,
        player: Some(capabilities()),
    };
    let verdict = lifecycle.observe(&received, &guest).expect("observe");
    assert_eq!(verdict.compatibility, SourceCompatibility::Verified);
    assert_eq!(lifecycle.phase, GenericSourcePhase::Ready);
    assert_eq!(lifecycle.authorize(received.generation), Ok(()));

    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_without_a_generic_source_serves_nothing_rather_than_a_guess() {
    let credentials = RoomCredentials::generate();
    let state = Arc::new(Mutex::new(ProviderRoomAuthority::default()));
    let server = QuicServer::bind(
        loopback_bind_addr(),
        credentials.clone(),
        "Host".into(),
        DeviceIdentity::new_ephemeral().device_id,
    )
    .unwrap()
    .with_provider_room(state);
    let address = server.local_addr().unwrap();
    let fingerprint = server.certificate_fingerprint();
    let task = tokio::spawn(server.run(None));

    let (client, _auth) = QuicClient::connect(
        address,
        fingerprint,
        credentials.clone(),
        DeviceIdentity::new_ephemeral(),
        "Guest".into(),
    )
    .await
    .unwrap();
    assert!(client.generic_source().await.unwrap().is_none());
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_on_a_different_movie_is_a_mismatch_over_the_wire() {
    let credentials = RoomCredentials::generate();
    let descriptor =
        GenericSourceDescriptor::new(&credentials.room_id, &facts(3), capabilities(), false)
            .expect("descriptor");
    let state = Arc::new(Mutex::new(ProviderRoomAuthority::default()));
    state.lock().unwrap().generic_source = Some(descriptor.clone());

    let server = QuicServer::bind(
        loopback_bind_addr(),
        credentials.clone(),
        "Host".into(),
        DeviceIdentity::new_ephemeral().device_id,
    )
    .unwrap()
    .with_provider_room(state);
    let address = server.local_addr().unwrap();
    let fingerprint = server.certificate_fingerprint();
    let task = tokio::spawn(server.run(None));

    let (client, _auth) = QuicClient::connect(
        address,
        fingerprint,
        credentials.clone(),
        DeviceIdentity::new_ephemeral(),
        "Guest".into(),
    )
    .await
    .unwrap();
    let received = client.generic_source().await.unwrap().expect("descriptor");

    let mut lifecycle = GenericSourceLifecycle::new(&credentials.room_id);
    lifecycle.offer(&received).expect("offer");
    lifecycle
        .approve_open(&received, OpenIntent::Local)
        .expect("approve");

    // Same site, same advertised duration, different stable identifier: a
    // different movie that must not become ready through any click.
    let guest = GuestObservation {
        destination: SafeDestination::parse("https://cinema.example/watch/42").ok(),
        fingerprint: Some("0123456789abcdef".into()),
        title: Some("The Long Night".into()),
        duration_ms: Some(5_400_000),
        live: false,
        player: Some(capabilities()),
    };
    let verdict = lifecycle.observe(&received, &guest).expect("observe");
    assert_eq!(verdict.compatibility, SourceCompatibility::Mismatch);
    assert_eq!(lifecycle.phase, GenericSourcePhase::Mismatch);
    assert_eq!(
        lifecycle.confirm_metadata(),
        Err(GenericSourceError::ContentMismatch)
    );
    assert_eq!(
        lifecycle.authorize(received.generation),
        Err(GenericSourceError::ContentMismatch)
    );
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duration_within_tolerance_never_makes_a_missing_identifier_a_match() {
    let credentials = RoomCredentials::generate();
    let mut bare = facts(2);
    bare.canonical = None;
    bare.media_path = None;
    let descriptor =
        GenericSourceDescriptor::new(&credentials.room_id, &bare, capabilities(), false)
            .expect("descriptor");
    let mut lifecycle = GenericSourceLifecycle::new(&credentials.room_id);
    lifecycle.offer(&descriptor).expect("offer");
    lifecycle
        .approve_open(&descriptor, OpenIntent::Local)
        .expect("approve");
    let guest = GuestObservation {
        destination: Some(descriptor.destination.clone()),
        fingerprint: None,
        title: Some("The Long Night".into()),
        duration_ms: Some(descriptor.duration_ms.unwrap() + DURATION_TOLERANCE_MS / 2),
        live: false,
        player: Some(capabilities()),
    };
    let verdict = negotiate(&descriptor, &guest);
    assert_eq!(
        verdict.compatibility,
        SourceCompatibility::MetadataMatchNeedsConfirmation
    );
    lifecycle.observe(&descriptor, &guest).expect("observe");
    assert_eq!(lifecycle.phase, GenericSourcePhase::NeedsConfirmation);
}
