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

#[test]
fn m41k_emitted_and_returned_event_are_one_observation() {
    // No real store, provider, OS UI or external transport.
    #[derive(Default)]
    struct Evidence(Mutex<Vec<(usize, usize, Vec<u8>)>>);
    impl SnapshotSink for Evidence {
        fn emit(&self, s: &AppSnapshot) {
            self.0.lock().unwrap().push((
                s.chat.as_ptr() as usize,
                s.call_signals.as_ptr() as usize,
                serde_json::to_vec(s).unwrap(),
            ));
        }
    }
    let sink = Arc::new(Evidence::default());
    let r = make_probe(480);
    {
        let mut st = r.lock();
        while st.chat.len() < MAX_CHAT_HISTORY {
            let n = st.chat.len() as u64;
            st.chat.push(ChatSnapshot {
                id: format!("extra-{n}"),
                sender: "fixture".into(),
                body: "synthetic".into(),
                created_host_time_us: n,
            });
        }
    }
    *r.inner.emitter.write().unwrap() = Some(sink.clone());
    let first = r.set_party_uplink_bps(Some(2_000_000));
    r.lock().chat.last_mut().unwrap().body.push_str(" next");
    let second = r.set_party_uplink_bps(Some(3_000_000));
    let seen = sink.0.lock().unwrap();
    assert_eq!(seen.len(), 2, "no dropped, added or reordered dispatch");
    for (v, s) in seen.iter().zip([&first, &second]) {
        assert_eq!(s.chat.len(), MAX_CHAT_HISTORY);
        assert_eq!(s.call_signals.len(), CALL_SIGNAL_UI_LIMIT);
        assert!(
            v.2 == serde_json::to_vec(s).unwrap(),
            "the complete serialized snapshot must match"
        );
        assert!(
            v.0 == s.chat.as_ptr() as usize && v.1 == s.call_signals.as_ptr() as usize,
            "emitter deep-copied the history before returning the same observation"
        );
    }
    assert!(
        seen[0].2 != seen[1].2,
        "second action is a distinct observable event"
    );
}

/// Compare the former explicit clone-before-emit with borrowed delivery in the
/// same executable; durations are observations, not correctness thresholds.
#[test]
#[ignore = "local matched full-history timing exercise; not a CI time threshold"]
fn m41k_compare_full_history_event_cost() {
    struct SerializeProbe(std::sync::atomic::AtomicUsize);
    impl SnapshotSink for SerializeProbe {
        fn emit(&self, s: &AppSnapshot) {
            std::hint::black_box(serde_json::to_vec(s).unwrap());
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let r = make_probe(480);
    {
        let mut st = r.lock();
        while st.chat.len() < MAX_CHAT_HISTORY {
            let n = st.chat.len() as u64;
            st.chat.push(ChatSnapshot {
                id: format!("chat-{n}"),
                sender: "fixture-seat".into(),
                body: "Matching synthetic full chat history.".into(),
                created_host_time_us: n,
            });
        }
    }
    let snapshot = r.snapshot();
    assert_eq!(snapshot.chat.len(), MAX_CHAT_HISTORY);
    assert_eq!(snapshot.call_signals.len(), CALL_SIGNAL_UI_LIMIT);
    const BATCH: usize = 64;
    for serialize in [false, true] {
        let counter = Arc::new(SerializeProbe(std::sync::atomic::AtomicUsize::new(0)));
        let emitter: Arc<dyn SnapshotSink> = if serialize {
            counter.clone()
        } else {
            Arc::new(NullSink)
        };
        *r.inner.emitter.write().unwrap() = Some(emitter);
        let timed = |borrow: bool| {
            let started = Instant::now();
            for _ in 0..BATCH {
                if borrow {
                    r.inner.emit_ref(std::hint::black_box(&snapshot));
                } else {
                    r.inner.emit(std::hint::black_box(&snapshot).clone());
                }
            }
            started.elapsed().as_nanos()
        };
        let mut old = Vec::new();
        let mut new = Vec::new();
        for n in 0..8 {
            if n % 2 == 0 {
                old.push(timed(false));
                new.push(timed(true));
            } else {
                new.push(timed(true));
                old.push(timed(false));
            }
        }
        if serialize {
            assert_eq!(
                counter.0.load(std::sync::atomic::Ordering::Relaxed),
                BATCH * 16
            );
        }
        old.sort_unstable();
        new.sort_unstable();
        println!("M41K snapshot profile: serialize={serialize}, batches=8x{BATCH}, chat={}, call={}, bytes={}, median old ns/op={}, borrowed ns/op={}",
            snapshot.chat.len(),snapshot.call_signals.len(),serde_json::to_vec(&snapshot).unwrap().len(),
            (old[3]+old[4])/(2*BATCH as u128),(new[3]+new[4])/(2*BATCH as u128));
    }
}
