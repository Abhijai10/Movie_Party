//! Opt-in local measurement through the actual AppSnapshot constructor and
//! serde format. This fixture intentionally does not start an app, database,
//! browser, playback device or network listener.
use super::*;
use std::time::Instant;

fn signal(sequence: u64) -> CallSignalSnapshot {
    let data = match sequence % 3 {
        0 => {
            r#"{"type":"offer","sdp":"v=0\r\ns=Fixture\r\nt=0 0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=rtpmap:96 VP8/90000\r\na=sendrecv\r\n"}"#
        }
        1 => {
            r#"{"type":"answer","sdp":"v=0\r\ns=Fixture\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=sendrecv\r\n"}"#
        }
        _ => {
            r#"{"candidate":"candidate:4 1 udp 2113937151 127.0.0.1 49152 typ host","sdpMid":"0","sdpMLineIndex":0}"#
        }
    };
    CallSignalSnapshot {
        sequence: 0,
        signal_type: ["OFFER", "ANSWER", "ICE"][(sequence % 3) as usize].into(),
        data: data.into(),
        from_device_id: format!("synthetic-peer-{}", sequence % 3),
        to_device_id: Some("synthetic-local".into()),
        created_host_time_us: sequence,
    }
}

fn make_probe(signal_count: u64) -> AppRuntime {
    let runtime = AppRuntime::new_without_emitter();
    let mut state = runtime.lock();
    state.screen = "CINEMA".into();
    for id in 0..96 {
        state.chat.push(ChatSnapshot {
            id: format!("fixture-chat-{id}"),
            sender: format!("synthetic-peer-{}", id % 3),
            body: "This is one ordinary synthetic chat entry during a watched movie.".into(),
            created_host_time_us: id,
        });
    }
    for sequence in 0..signal_count {
        remember_call_signal(&mut state.call_signals, signal(sequence));
    }
    drop(state);
    runtime
}

#[test]
#[ignore = "local snapshot measurement, not a wall-clock CI gate"]
fn m34a_snapshot_construction_and_serialization_probe() {
    const SAMPLES: usize = 400;
    for (name, count) in [("short", 16), ("long", 480)] {
        let runtime = make_probe(count);
        let bytes = serde_json::to_vec(&runtime.snapshot()).unwrap().len();
        let signal_count = runtime.snapshot().call_signals.len();
        let mut times = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            for _ in 0..SAMPLES {
                let payload = serde_json::to_vec(&runtime.snapshot()).unwrap();
                std::hint::black_box(payload);
            }
            times.push(start.elapsed().as_micros());
        }
        times.sort_unstable();
        println!(
            "M34A snapshot={name} signals={signal_count} bytes={bytes} projected_bytes_per_sec_5hz={} median_us_per_400={} range_us_per_400={}-{}",
            bytes * 5,
            times[2],
            times[0],
            times[4]
        );
    }
}

#[test]
fn m34a_call_snapshot_keeps_recent_room_signals_in_order() {
    let short = make_probe(16).snapshot();
    assert_eq!(short.call_signals.len(), 16);
    assert_eq!(short.call_signals[0].created_host_time_us, 0);
    let long = make_probe(480).snapshot();
    assert_eq!(long.call_signals.len(), CALL_SIGNAL_UI_LIMIT);
    assert_eq!(long.call_signals.first().unwrap().created_host_time_us, 224);
    assert_eq!(long.call_signals.last().unwrap().created_host_time_us, 479);
    assert!(long
        .call_signals
        .windows(2)
        .all(|pair| pair[0].created_host_time_us + 1 == pair[1].created_host_time_us));
}

/// Same-process comparison against the exact expensive operation that the
/// old advanced_context executed on every read. No wall-clock correctness
/// gate or fabricated provider/account measurements.
#[test]
#[ignore = "comparative local runtime timing, not a CI duration assertion"]
fn m39_advanced_context_profile() {
    let runtime = make_probe(480);
    const N: usize = 2000;
    let mut clone_cost = Vec::new();
    let mut context_cost = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        for _ in 0..N {
            std::hint::black_box(runtime.snapshot());
        }
        clone_cost.push(start.elapsed().as_micros());
        let start = Instant::now();
        for _ in 0..N {
            std::hint::black_box(runtime.advanced_context());
        }
        context_cost.push(start.elapsed().as_micros());
    }
    clone_cost.sort_unstable();
    context_cost.sort_unstable();
    println!("M39 full-snapshot component of old context vs new coherent context, median µs/{N}: {} vs {}",clone_cost[2],context_cost[2]);
    assert_eq!(runtime.snapshot().call_signals.len(), CALL_SIGNAL_UI_LIMIT);
}
