//! Real libmpv playing a film **through the loopback range server**.
//!
//! This is the path a guest actually uses for Local Perfect: mpv opens
//! `http://127.0.0.1:<port>/media/<id>?token=…`, the range server answers from
//! the sparse cache, and the transfer worker fills it on demand. The response is
//! bounded (`max_response_bytes`) so a film is never allocated whole, which means
//! mpv must handle a 206 that covers less than it asked for and continue from
//! the returned `Content-Range`.
//!
//! Nothing covered that interaction before: the unit tests use a raw HTTP
//! client, and the other real-* tests open a local file path. If libavformat
//! mishandled a short 206, guest playback would stall and no test would say so.
//!
//! macOS-only, like the other `real_*` tests: it loads the bundled
//! `mpv_runtime/libmpv.dylib` directly. Video and audio use mpv's `null`
//! drivers, so it runs headless.

#![cfg(target_os = "macos")]

mod common;

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use movie_party_lib::media::cache::SparseCache;
use movie_party_lib::media::manifest::build_manifest;
use movie_party_lib::media::stream::range_server::{
    start_range_server, ChunkWake, RangeServerConfig,
};
use movie_party_lib::media::transfer::ChunkDemandHandle;

type MpvHandle = *mut c_void;

const MPV_FORMAT_DOUBLE: c_int = 5;
/// Deliberately far below the fixture's size so playback needs several windows.
const RESPONSE_CAP_BYTES: u64 = 16 * 1024;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bundled_libmpv_plays_a_film_through_bounded_range_responses() {
    exercise_decoder(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m36b_decoder_recovers_corrupt_cache_after_real_process_exit_and_seeks() {
    exercise_decoder(true).await;
}

#[test]
fn m36b_fixture_writer_process() {
    let Some(root) = std::env::var_os("MOVIE_PARTY_M36B_RANGE_CHILD") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    assert!(
        root.parent() == Some(std::env::temp_dir().as_path())
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("m36b-native-")
    );
    let fixture = common::require_fixture();
    let manifest = build_manifest(&fixture).unwrap();
    let mut cache = SparseCache::open(&root, manifest.clone()).unwrap();
    let bytes = std::fs::read(fixture).unwrap();
    for (i, chunk) in bytes.chunks(manifest.chunk_size as usize).enumerate() {
        cache.write_chunk(i as u64, chunk).unwrap();
    }
    std::process::exit(86); // only this fixture subprocess; deliberately no Drop/close
}

async fn exercise_decoder(after_fault: bool) {
    let fixture = common::require_fixture();
    let lib_path = std::env::var_os("MOVIE_PARTY_LIBMPV_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(common::require_libmpv);
    assert!(lib_path.is_file(), "missing native runtime");
    let manifest = build_manifest(&fixture).expect("manifest");
    assert!(
        manifest.file_size > RESPONSE_CAP_BYTES * 2,
        "the fixture must need more than one bounded response ({} bytes)",
        manifest.file_size
    );

    let root = std::env::temp_dir().join(format!("m36b-native-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let file = std::fs::read(&fixture).expect("read fixture");
    if after_fault {
        use std::io::{Seek, SeekFrom, Write};
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "m36b_fixture_writer_process"])
            .env("MOVIE_PARTY_M36B_RANGE_CHILD", &root)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(86));
        let mut part = std::fs::OpenOptions::new()
            .write(true)
            .open(root.join(&manifest.media_id).join("data.part"))
            .unwrap();
        part.seek(SeekFrom::End(-1)).unwrap();
        part.write_all(&[file[file.len() - 1] ^ 0xff]).unwrap();
        part.sync_all().unwrap();
    }
    let mut cache = SparseCache::open(&root, manifest.clone()).expect("cache");
    if !after_fault {
        for (i, chunk) in file.chunks(manifest.chunk_size as usize).enumerate() {
            cache.write_chunk(i as u64, chunk).expect("chunk");
        }
    }
    let cache = Arc::new(tokio::sync::Mutex::new(cache));
    let demand = ChunkDemandHandle::new();
    let wake = Arc::new(ChunkWake::new());
    let repair = if after_fault {
        // Use a real authenticated loopback sender and a real receiver. Only
        // the test control plane wires a deterministic one-shot repair; payload
        // framing, transport, verification, cache and local range IO are real.
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let host = common::isolated_runtime();
        let snap = host
            .create_local_party(Some(fixture.to_string_lossy().into_owned()), false)
            .await
            .unwrap();
        let invite = movie_party_lib::room::parse_invite(&snap.room.invite_code.unwrap()).unwrap();
        let (client, _) = movie_party_lib::network::quic::QuicClient::connect(
            movie_party_lib::room::invite_socket_addr(&invite).unwrap(),
            invite.server_certificate_fingerprint.clone(),
            movie_party_lib::room::invite_to_credentials(&invite),
            movie_party_lib::identity::DeviceIdentity::new_ephemeral(),
            "Fixture participant".into(),
        )
        .await
        .unwrap();
        let (d, w, c, m) = (
            demand.clone(),
            wake.clone(),
            cache.clone(),
            manifest.clone(),
        );
        Some((
            host,
            tokio::spawn(async move {
                let req = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        if let Some(req) = d.pop_next() {
                            break req;
                        }
                        d.notified().await;
                    }
                })
                .await
                .expect("decoder requested repair");
                assert_eq!(req.index, m.chunk_count - 1);
                let packet = client
                    .fetch_local_media_chunk(&m.media_id, req.index)
                    .await
                    .unwrap();
                movie_party_lib::media::transfer::validate_chunk_packet(&m, &packet).unwrap();
                c.lock()
                    .await
                    .write_chunk(req.index, &packet.payload)
                    .unwrap();
                d.finish_fetch(req.index);
                w.notify();
                packet.payload.len()
            }),
        ))
    } else {
        None
    };

    let server = start_range_server(RangeServerConfig {
        manifest: manifest.clone(),
        cache: cache.clone(),
        session_token: "range-playback".to_string(),
        chunk_wake: wake,
        demand,
        wait_timeout_ms: 2_000,
        connection_timeout_ms: 5_000,
        max_response_bytes: RESPONSE_CAP_BYTES,
    })
    .await
    .expect("range server");

    let lib = unsafe { libloading::Library::new(&lib_path) }.expect("libmpv");
    type CreateFn = unsafe extern "C" fn() -> MpvHandle;
    type SetOptionFn = unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int;
    type InitializeFn = unsafe extern "C" fn(MpvHandle) -> c_int;
    type CommandFn = unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int;
    type GetPropFn = unsafe extern "C" fn(MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
    type WaitEventFn = unsafe extern "C" fn(MpvHandle, f64) -> *const c_void;
    type TerminateFn = unsafe extern "C" fn(MpvHandle);

    #[allow(clippy::explicit_auto_deref)]
    let mpv_create: &CreateFn = unsafe { &*lib.get(b"mpv_create\0").expect("mpv_create") };
    #[allow(clippy::explicit_auto_deref)]
    let mpv_set_option_string: &SetOptionFn = unsafe {
        &*lib
            .get(b"mpv_set_option_string\0")
            .expect("mpv_set_option_string")
    };
    #[allow(clippy::explicit_auto_deref)]
    let mpv_initialize: &InitializeFn =
        unsafe { &*lib.get(b"mpv_initialize\0").expect("mpv_initialize") };
    #[allow(clippy::explicit_auto_deref)]
    let mpv_command: &CommandFn = unsafe { &*lib.get(b"mpv_command\0").expect("mpv_command") };
    #[allow(clippy::explicit_auto_deref)]
    let mpv_get_property: &GetPropFn =
        unsafe { &*lib.get(b"mpv_get_property\0").expect("mpv_get_property") };
    #[allow(clippy::explicit_auto_deref)]
    let mpv_wait_event: &WaitEventFn =
        unsafe { &*lib.get(b"mpv_wait_event\0").expect("mpv_wait_event") };
    #[allow(clippy::explicit_auto_deref)]
    let mpv_terminate_destroy: &TerminateFn = unsafe {
        &*lib
            .get(b"mpv_terminate_destroy\0")
            .expect("mpv_terminate_destroy")
    };

    let handle = unsafe { mpv_create() };
    assert!(!handle.is_null(), "mpv_create returned null");
    for (name, value) in [
        ("vo", "null"),
        ("ao", "null"),
        ("terminal", "yes"),
        ("msg-level", "all=v"),
    ] {
        let c_name = CString::new(name).unwrap();
        let c_value = CString::new(value).unwrap();
        let rc = unsafe { mpv_set_option_string(handle, c_name.as_ptr(), c_value.as_ptr()) };
        assert_eq!(rc, 0, "setting {name}={value} failed");
    }
    assert_eq!(unsafe { mpv_initialize(handle) }, 0, "mpv_initialize");
    // `terminal=yes` + `msg-level=all=v` make a failed load explain itself in
    // the captured output (this is how "Protocol not found. Make sure FFmpeg is
    // compiled with networking support" was found). libtest only shows it when
    // the test fails, so a passing run stays quiet.

    let property = |name: &str| -> Option<f64> {
        let c_name = CString::new(name).unwrap();
        let mut value: f64 = 0.0;
        let rc = unsafe {
            mpv_get_property(
                handle,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut value as *mut _ as *mut c_void,
            )
        };
        (rc == 0).then_some(value)
    };

    let url = CString::new(server.media_url.as_str()).unwrap();
    let loadfile = CString::new("loadfile").unwrap();
    let replace = CString::new("replace").unwrap();
    let args = [
        loadfile.as_ptr(),
        url.as_ptr(),
        replace.as_ptr(),
        ptr::null(),
    ];
    assert_eq!(
        unsafe { mpv_command(handle, args.as_ptr()) },
        0,
        "loadfile {} failed",
        server.media_url
    );

    // Probing the container needs the moov atom; if the short 206 responses
    // confused libavformat, this is where it would show up.
    let probe_deadline = Instant::now() + Duration::from_secs(10);
    let duration = loop {
        unsafe { mpv_wait_event(handle, 0.05) };
        if let Some(duration) = property("duration").filter(|value| *value > 1.0) {
            break duration;
        }
        assert!(
            Instant::now() < probe_deadline,
            "mpv never learned the duration over the bounded range server \
             (media_url={})",
            server.media_url
        );
    };

    let set = CString::new("set").unwrap();
    let pause = CString::new("pause").unwrap();
    let no = CString::new("no").unwrap();
    let args = [set.as_ptr(), pause.as_ptr(), no.as_ptr(), ptr::null()];
    assert_eq!(unsafe { mpv_command(handle, args.as_ptr()) }, 0, "play");

    // Give the player a moment to pull and decode a few windows.
    let start = Instant::now();
    let mut advanced = 0.0_f64;
    while start.elapsed() < Duration::from_secs(6) {
        unsafe { mpv_wait_event(handle, 0.1) };
        advanced = property("time-pos").unwrap_or(0.0);
        if advanced > 0.3 {
            break;
        }
    }
    assert!(
        advanced > 0.3,
        "playback did not advance over the range server (time-pos={advanced}, \
         duration={duration}, media_url={})",
        server.media_url
    );

    // A seek far from the current window exercises the on-demand path again.
    let seek = CString::new("seek").unwrap();
    let target = CString::new(format!("{:.3}", duration / 2.0)).unwrap();
    let absolute = CString::new("absolute").unwrap();
    let args = [
        seek.as_ptr(),
        target.as_ptr(),
        absolute.as_ptr(),
        ptr::null(),
    ];
    assert_eq!(unsafe { mpv_command(handle, args.as_ptr()) }, 0, "seek");

    let seek_deadline = Instant::now() + Duration::from_secs(6);
    let seek_position = loop {
        unsafe { mpv_wait_event(handle, 0.01) };
        let position = property("time-pos").unwrap_or(0.0);
        if (position - duration / 2.0).abs() < 0.35 && position > advanced + 0.3 {
            break position;
        }
        assert!(
            Instant::now() < seek_deadline,
            "seek to {:.2}s never took effect (time-pos={position})",
            duration / 2.0
        );
    };
    eprintln!("M36B decoder after_fault={after_fault} duration={duration:.3}s advanced={advanced:.3}s seek={seek_position:.3}s");
    if let Some((host, worker)) = repair {
        let n = worker.await.unwrap();
        assert_eq!(
            cache
                .lock()
                .await
                .read_range(0, manifest.file_size)
                .unwrap()
                .as_deref(),
            Some(file.as_slice())
        );
        eprintln!("M36B validated QUIC repair bytes={n}, decoder consumed verified ranges only");
        host.leave_party();
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    }
    unsafe { mpv_terminate_destroy(handle) };
    std::mem::forget(lib);
    server.shutdown();
    let _ = std::fs::remove_dir_all(&root);

    eprintln!(
        "PASS: libmpv played and seeked through bounded range responses \
         (cap={RESPONSE_CAP_BYTES} bytes, file={} bytes)",
        manifest.file_size
    );
}
