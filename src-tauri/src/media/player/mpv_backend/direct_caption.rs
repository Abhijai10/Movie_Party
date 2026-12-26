//! An explicitly picked local subtitle is a separate demux from the fixed
//! guarded direct movie, even though both share the same libmpv core. Keep
//! every nested IO guard intact. Temporarily select only a known caption
//! demuxer for one synchronous `sub-add`, under the current player's mutex;
//! restore the exact original format before any other decoder operation.
use super::{
    mpv_get_flag, mpv_get_int64, mpv_get_string, mpv_set_string, DirectFormat, LocalPlayer,
    MpvPlayer, PlayerError, PlayerState, DIRECT_RESOURCE,
};
use std::{
    ffi::{c_int, CStr},
    path::Path,
    ptr,
};

const FORMAT: &str = "demuxer-lavf-format";
const FORMAT_OBSERVED: &str = "options/demuxer-lavf-format";
const GUARD_OBSERVED: &str = "options/demuxer-lavf-o";

pub(super) fn direct_demux_profile(format: DirectFormat) -> (&'static str, &'static str) {
    match format {
        DirectFormat::Mp4 => (
            "mov",
            "enable_drefs=0,use_absolute_path=0,protocol_whitelist=moviepartydirect",
        ),
        DirectFormat::WebM => ("matroska", "protocol_whitelist=moviepartydirect"),
    }
}

fn caption_format(path: &Path) -> Result<&'static str, PlayerError> {
    super::super::tracks::validate_external_subtitle(path)?;
    // No content-derived URL, container autodetection, arbitrary demuxer or
    // ambiguous .sub/.sup path here. Ordinary local-file support is unchanged.
    match path.extension().and_then(|v|v.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("srt") => Ok("srt"),
        Some("ass" | "ssa") => Ok("ass"),
        Some("vtt") => Ok("webvtt"),
        _ => Err(refuse("Direct video accepts explicitly selected local SRT, ASS, SSA and VTT subtitle files; other subtitle formats are not verified on this route.")),
    }
}
fn refuse(reason: &str) -> PlayerError {
    PlayerError::ExternalSubtitle {
        reason: reason.into(),
    }
}
#[derive(Debug, PartialEq, Eq)]
enum ScopeFailure {
    Refused,
    Restoration,
}

// Pure transaction: this single synchronous command may not run unless both
// initial and changed-format readbacks are exact. Restore even after refused
// writes or an invalid/cancelled command. Every result is gated by restoration.
fn transaction(
    original: &str,
    caption: &str,
    mut write: impl FnMut(&str) -> bool,
    mut read: impl FnMut() -> Option<String>,
    mut exact_scope: impl FnMut() -> bool,
    mut usable: impl FnMut() -> bool,
    command: impl FnOnce() -> c_int,
) -> Result<c_int, ScopeFailure> {
    if read().as_deref() != Some(original) || !exact_scope() || !usable() {
        return Err(ScopeFailure::Refused);
    }
    let changed = write(caption);
    let result = if changed && read().as_deref() == Some(caption) && exact_scope() && usable() {
        Some(command())
    } else {
        None
    };
    let restored = write(original);
    if !restored || read().as_deref() != Some(original) || !exact_scope() {
        return Err(ScopeFailure::Restoration);
    }
    if !usable() {
        return Err(ScopeFailure::Refused);
    }
    result.ok_or(ScopeFailure::Refused)
}

pub(super) fn add(
    p: &mut MpvPlayer,
    path: &Path,
    filename: &CStr,
    flags: &CStr,
) -> Result<c_int, PlayerError> {
    let caption = caption_format(path)?;
    if filename.to_str().ok() != path.to_str() {
        return Err(PlayerError::NotReady);
    }
    // Current verified owner only. Caller already holds the player mutex for
    // the entire native operation, including the subsequent track selection.
    if !p.native_frame_proven() || p.hls_reopen.pending.is_some() {
        return Err(PlayerError::NotReady);
    }
    let (handle, fns) = p.handle.zip(p.fns).ok_or(PlayerError::NotReady)?;
    let source = p
        .direct
        .as_ref()
        .ok_or(PlayerError::NotReady)?
        .source
        .clone();
    let (original, expected_guard) = direct_demux_profile(source.format());
    let entry = unsafe { mpv_get_int64(handle, &fns, "playlist/0/id") }
        .filter(|v| *v >= 0)
        .ok_or(PlayerError::NotReady)?;
    let exact_scope = || unsafe {
        // mpv 0.41 key/value option printer (options/m_option.c:1687)
        // emits the actual comma-separated list; require exact entire guard,
        // not a substring or one permitted protocol among broader ones.
        mpv_get_string(handle, &fns, GUARD_OBSERVED).as_deref() == Some(expected_guard)
            && mpv_get_int64(handle, &fns, "playlist-count") == Some(1)
            && mpv_get_int64(handle, &fns, "playlist/0/id") == Some(entry)
            && mpv_get_string(handle, &fns, "path").as_deref() == DIRECT_RESOURCE.to_str().ok()
            && [
                "options/load-unsafe-playlists",
                "options/autoload-files",
                "options/ordered-chapters",
            ]
            .iter()
            .all(|name| mpv_get_string(handle, &fns, name).as_deref() == Some("no"))
    };
    let read = || unsafe { mpv_get_string(handle, &fns, FORMAT_OBSERVED) };
    let write = |value: &str| unsafe { mpv_set_string(handle, &fns, FORMAT, value).is_ok() };
    let usable = || source.failure().is_none();
    // No pending native seek or unowned/preloaded playlist. Do not change
    // play/pause, initiate a seek or hand any network URI to the decoder.
    if unsafe { mpv_get_flag(handle, &fns, "seeking") } != Some(false) {
        return Err(PlayerError::NotReady);
    }
    let args = [
        c"sub-add".as_ptr(),
        filename.as_ptr(),
        flags.as_ptr(),
        ptr::null(),
    ];
    let result = transaction(
        original,
        caption,
        write,
        read,
        exact_scope,
        usable,
        || unsafe { (fns.mpv_command)(handle, args.as_ptr()) },
    );
    match result {
        Ok(code)=>Ok(code),
        Err(ScopeFailure::Refused)=>Err(refuse("The current direct decoder could not safely import this local subtitle. Retry after the movie is ready.")),
        Err(ScopeFailure::Restoration)=>{
            // Only this exact player can have been mutated. Retire the whole
            // owned core instead of allowing a later source/seek to reuse an
            // unverified format or guard. No retry/fallback/other owner.
            let message="The direct decoder could not restore its safe media format. Reopen the current movie.";
            p.close();
            p.snapshot.state=PlayerState::Error;
            p.snapshot.error_message=Some(message.into());
            Err(refuse(message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    #[test]
    fn exact_caption_transaction_restores_refusal_cancellation_and_never_calls_stale() {
        for scenario in 0..8 {
            let format = RefCell::new("mov".to_string());
            let calls = Cell::new(0);
            let writes = Cell::new(0);
            let cancelled = Cell::new(false);
            let result = transaction(
                "mov",
                "srt",
                |value| {
                    writes.set(writes.get() + 1);
                    if scenario == 3 && value == "mov" {
                        return false;
                    }
                    *format.borrow_mut() = value.into();
                    if scenario == 6 && value == "srt" {
                        cancelled.set(true);
                    }
                    !(scenario == 2 && value == "srt")
                },
                || Some(format.borrow().clone()),
                || scenario != 4 && !(scenario == 7 && calls.get() > 0),
                || !cancelled.get(),
                || {
                    calls.set(calls.get() + 1);
                    if scenario == 5 {
                        cancelled.set(true);
                    }
                    if scenario == 1 {
                        -12
                    } else {
                        0
                    }
                },
            );
            match scenario {
                0 => {
                    assert_eq!(result, Ok(0));
                    assert_eq!(calls.get(), 1);
                }
                1 => {
                    assert_eq!(result, Ok(-12));
                    assert_eq!(calls.get(), 1);
                }
                2 => {
                    assert_eq!(result, Err(ScopeFailure::Refused));
                    assert_eq!(calls.get(), 0);
                }
                3 => {
                    assert_eq!(result, Err(ScopeFailure::Restoration));
                    assert_eq!(calls.get(), 1);
                }
                4 => {
                    assert_eq!(result, Err(ScopeFailure::Refused));
                    assert_eq!(calls.get(), 0);
                    assert_eq!(writes.get(), 0);
                }
                5 => {
                    assert_eq!(result, Err(ScopeFailure::Refused));
                    assert_eq!(calls.get(), 1);
                }
                6 => {
                    assert_eq!(result, Err(ScopeFailure::Refused));
                    assert_eq!(calls.get(), 0);
                    assert_eq!(writes.get(), 2);
                }
                7 => {
                    assert_eq!(result, Err(ScopeFailure::Restoration));
                    assert_eq!(calls.get(), 1);
                }
                _ => unreachable!(),
            }
            if scenario != 3 {
                assert_eq!(*format.borrow(), "mov");
            }
        }
    }
    #[test]
    fn wrong_format_or_guard_never_mutates_current_owner() {
        for original in ["other", "mov"] {
            let writes = Cell::new(0);
            assert_eq!(
                transaction(
                    "mov",
                    "srt",
                    |_| {
                        writes.set(writes.get() + 1);
                        true
                    },
                    || Some(original.into()),
                    || false,
                    || true,
                    || panic!("no stale command")
                ),
                Err(ScopeFailure::Refused)
            );
            assert_eq!(writes.get(), 0);
        }
    }
}
