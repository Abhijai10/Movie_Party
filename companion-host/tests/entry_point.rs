//! The browser starts this exact executable as a native messaging host, so the
//! only thing worth proving here is that the shipped binary itself starts,
//! answers one frame on its length-prefixed pipe and exits when the browser
//! closes the port. The protocol logic lives in the library and is tested there.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn frame(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + text.len());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    out
}

#[test]
fn the_host_binary_refuses_an_unknown_kind_and_exits_when_the_port_closes() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_movie-party-companion-host"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the companion host binary must start");

    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(&frame(r#"{"kind":"nope"}"#))
        .expect("one frame reaches the host");
    // The handle is dropped here: closing stdin is what the browser does when
    // the tab goes away, and the host must answer and then stop.

    let mut out = Vec::new();
    child
        .stdout
        .take()
        .expect("stdout is piped")
        .read_to_end(&mut out)
        .expect("the reply is readable");
    let status = child.wait().expect("the host exits");
    assert!(status.success(), "host exited with {status}");

    assert!(out.len() > 4, "no frame came back: {out:?}");
    let len = u32::from_le_bytes([out[0], out[1], out[2], out[3]]) as usize;
    assert_eq!(len, out.len() - 4, "the frame length must match its body");
    let reply: serde_json::Value = serde_json::from_slice(&out[4..]).expect("the reply is JSON");
    assert_eq!(reply["kind"], "nope");
    assert_eq!(reply["ok"], false);
    assert_eq!(
        reply["error"], "MalformedFrame",
        "an unknown kind must be refused by the bridge, never forwarded to the app"
    );
}
