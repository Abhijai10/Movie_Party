//! Real libmpv backend using dynamic loading (dlopen/dlsym) with the
//! software renderer (`mpv_render_context` / `MPV_RENDER_API_TYPE_SW`).
//!
//! This module is only compiled when the `mpv` feature is enabled.
//! At runtime, the bundled libmpv shared library must be present in the
//! `.app` bundle at `Contents/Resources/mpv_runtime/`.
//!
//! GPU context embedding (`wid`) is NOT supported by this LGPL build of
//! libmpv (the `gpu`/`gpu-next` VOs have no macOS GPU context).  Instead
//! we use the `mpv_render_context` API with software rendering, which
//! produces an RGBA buffer that the host pushes onto the native NSView's
//! backing layer via `native_surface::display_frame`.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use crate::media::direct::{DirectError, DirectFormat, DirectMedia};

use super::tracks::{assemble_tracks, external_subtitle_flags, RawTrack};
use super::{
    is_streaming_media_source, presentation, LocalPlayer, PlayerError, PlayerSnapshot, PlayerState,
    PlayerTracks,
};

type MpvHandle = *mut c_void;
type MpvEvent = *const c_void;
const DIRECT_PROTOCOL: &CStr = c"moviepartydirect";
const DIRECT_RESOURCE: &CStr = c"moviepartydirect://movie";
const MPV_ERROR_LOADING_FAILED: c_int = -13;

type StreamOpen = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamCallbacks) -> c_int;
#[repr(C)]
struct StreamCallbacks {
    cookie: *mut c_void,
    read: Option<unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64>,
    seek: Option<unsafe extern "C" fn(*mut c_void, i64) -> i64>,
    size: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
}
// libmpv before 1.106 has only the stable prefix above.
#[repr(C)]
struct CancellableStreamCallbacks {
    base: StreamCallbacks,
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}
struct DirectRegistration {
    source: Arc<DirectMedia>,
    cancellable: bool,
}
struct DirectCursor {
    source: Arc<DirectMedia>,
    offset: u64, // only accessed by the serial mpv demux callbacks
    cancelled: AtomicBool,
}
unsafe extern "C" fn direct_open(
    data: *mut c_void,
    uri: *mut c_char,
    info: *mut StreamCallbacks,
) -> c_int {
    if CStr::from_ptr(uri) != DIRECT_RESOURCE {
        return MPV_ERROR_LOADING_FAILED;
    }
    let registration = &*(data.cast::<DirectRegistration>());
    let cursor = Box::new(DirectCursor {
        source: registration.source.clone(),
        offset: 0,
        cancelled: AtomicBool::new(false),
    });
    info.write(StreamCallbacks {
        cookie: Box::into_raw(cursor).cast(),
        read: Some(direct_read),
        seek: Some(direct_seek),
        size: Some(direct_size),
        close: Some(direct_close),
    });
    if registration.cancellable {
        ptr::addr_of_mut!((*info.cast::<CancellableStreamCallbacks>()).cancel)
            .write(Some(direct_cancel));
    }
    0
}

unsafe extern "C" fn direct_read(cookie: *mut c_void, out: *mut c_char, max: u64) -> i64 {
    // The cancel callback accesses only the atomic flag. Do not take an
    // exclusive reference to the entire cursor on the demux thread.
    let cursor = cookie.cast::<DirectCursor>();
    let cancelled = &*ptr::addr_of!((*cursor).cancelled);
    if cancelled.load(Ordering::Relaxed) {
        return -1;
    }
    let source = &*ptr::addr_of!((*cursor).source);
    let offset = &mut *ptr::addr_of_mut!((*cursor).offset);
    let buffer = std::slice::from_raw_parts_mut(out.cast::<u8>(), max.min(1024 * 1024) as usize);
    match source.read(*offset, buffer, cancelled) {
        Ok(count) => {
            *offset += count as u64;
            count as i64
        }
        Err(_) => -1,
    }
}
unsafe extern "C" fn direct_seek(cookie: *mut c_void, position: i64) -> i64 {
    let cursor = cookie.cast::<DirectCursor>();
    if position < 0
        || position as u64 > (*cursor).source.length()
        || (*cursor).cancelled.load(Ordering::Relaxed)
    {
        return -1;
    }
    (*cursor).offset = position as u64;
    position
}
unsafe extern "C" fn direct_size(cookie: *mut c_void) -> i64 {
    (*cookie.cast::<DirectCursor>()).source.length() as i64
}
unsafe extern "C" fn direct_cancel(cookie: *mut c_void) {
    (*cookie.cast::<DirectCursor>())
        .cancelled
        .store(true, Ordering::Relaxed);
}
unsafe extern "C" fn direct_close(cookie: *mut c_void) {
    drop(Box::from_raw(cookie.cast::<DirectCursor>()));
}

#[derive(Clone, Copy)]
struct MpvFns {
    mpv_create: unsafe extern "C" fn() -> MpvHandle,
    mpv_initialize: unsafe extern "C" fn(MpvHandle) -> c_int,
    mpv_terminate_destroy: unsafe extern "C" fn(MpvHandle),
    mpv_command: unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int,
    mpv_get_property: unsafe extern "C" fn(MpvHandle, *const c_char, u64, *mut c_void) -> c_int,
    mpv_set_property: unsafe extern "C" fn(MpvHandle, *const c_char, u64, *const c_void) -> c_int,
    /// String-valued property write. libmpv's own C string helpers, used for
    /// subtitle presentation and `aid`/`sid` selection (M16).
    mpv_set_property_string: unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int,
    /// Borrowed string read; the returned buffer must be released with
    /// [`MpvFns::mpv_free`].
    mpv_get_property_string: unsafe extern "C" fn(MpvHandle, *const c_char) -> *mut c_char,
    mpv_free: unsafe extern "C" fn(*mut c_void),
    mpv_set_option_string: unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int,
    mpv_wait_event: unsafe extern "C" fn(MpvHandle, f64) -> MpvEvent,
    mpv_error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    mpv_render_context_create:
        unsafe extern "C" fn(*mut *mut c_void, MpvHandle, *const MpvRenderParam) -> c_int,
    mpv_render_context_render: unsafe extern "C" fn(*mut c_void, *const MpvRenderParam) -> c_int,
    /// Optional: present since mpv 0.29. Without it the renderer always
    /// renders, exactly as before this was introduced.
    mpv_render_context_update: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
    mpv_render_context_free: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MpvRenderParam {
    type_: i32,
    data: *mut c_void,
}

const MPV_FORMAT_FLAG: u64 = 3;
const MPV_FORMAT_DOUBLE: u64 = 5;
const MPV_FORMAT_INT64: u64 = 4;
const MPV_ERROR_SUCCESS: c_int = 0;
/// libmpv's `MPV_ERROR_COMMAND`: the command was refused or failed to run.
const MPV_ERROR_COMMAND: c_int = -12;

unsafe fn mpv_get_double(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<f64> {
    let c_name = CString::new(name).ok()?;
    let mut out: f64 = 0.0;
    let result = (fns.mpv_get_property)(
        mpv,
        c_name.as_ptr(),
        MPV_FORMAT_DOUBLE,
        &mut out as *mut _ as *mut c_void,
    );
    if result == MPV_ERROR_SUCCESS {
        Some(out)
    } else {
        None
    }
}

unsafe fn mpv_get_int64(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<i64> {
    let c_name = CString::new(name).ok()?;
    let mut out: i64 = 0;
    let result = (fns.mpv_get_property)(
        mpv,
        c_name.as_ptr(),
        MPV_FORMAT_INT64,
        &mut out as *mut _ as *mut c_void,
    );
    if result == MPV_ERROR_SUCCESS {
        Some(out)
    } else {
        None
    }
}

unsafe fn mpv_get_flag(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<bool> {
    let c_name = CString::new(name).ok()?;
    // mpv's MPV_FORMAT_FLAG is an `int` that reads back as 0/1.
    let mut out: c_int = 0;
    let result = (fns.mpv_get_property)(
        mpv,
        c_name.as_ptr(),
        MPV_FORMAT_FLAG,
        &mut out as *mut _ as *mut c_void,
    );
    if result == MPV_ERROR_SUCCESS {
        Some(out != 0)
    } else {
        None
    }
}

/// Read a string-valued property. libmpv owns the buffer it returns, so it is
/// released with `mpv_free` before this function returns.
unsafe fn mpv_get_string(mpv: MpvHandle, fns: &MpvFns, name: &str) -> Option<String> {
    let c_name = CString::new(name).ok()?;
    let value = (fns.mpv_get_property_string)(mpv, c_name.as_ptr());
    if value.is_null() {
        return None;
    }
    let text = CStr::from_ptr(value).to_string_lossy().into_owned();
    (fns.mpv_free)(value as *mut c_void);
    Some(text)
}

/// Write one string property and report libmpv's own error text on refusal.
unsafe fn mpv_set_string(
    mpv: MpvHandle,
    fns: &MpvFns,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let c_name = CString::new(name).map_err(|e| format!("property name {name}: {e}"))?;
    let c_value = CString::new(value).map_err(|e| format!("property {name} value: {e}"))?;
    let result = (fns.mpv_set_property_string)(mpv, c_name.as_ptr(), c_value.as_ptr());
    if result == MPV_ERROR_SUCCESS {
        return Ok(());
    }
    let reason = (fns.mpv_error_string)(result);
    let message = if reason.is_null() {
        format!("libmpv refused {name}={value}")
    } else {
        CStr::from_ptr(reason).to_string_lossy().into_owned()
    };
    Err(format!("{name}={value}: {message}"))
}

/// Read libmpv's `track-list` into the app's track snapshot.
///
/// libmpv exposes the list only through indices and scalar properties, so the
/// rows are read one property at a time and handed to the pure assembler.
unsafe fn read_tracks(mpv: MpvHandle, fns: &MpvFns) -> PlayerTracks {
    let count = mpv_get_int64(mpv, fns, "track-list/count")
        .unwrap_or(0)
        .max(0);
    // Which track is actually playing is `current-tracks/*/id`, not the
    // `selected` flag on the list row: the row flag stays false until libmpv
    // activates the file, and `aid=auto` resolves only then.
    let current_audio = mpv_get_int64(mpv, fns, "current-tracks/audio/id");
    let current_sub = mpv_get_int64(mpv, fns, "current-tracks/sub/id");
    let mut raw = Vec::with_capacity(count as usize);
    for index in 0..count {
        let prefix = format!("track-list/{index}");
        let id = mpv_get_int64(mpv, fns, &format!("{prefix}/id"));
        let kind = mpv_get_string(mpv, fns, &format!("{prefix}/type"));
        let selected = match (kind.as_deref(), id) {
            (Some("audio"), Some(id)) => current_audio == Some(id),
            (Some("sub"), Some(id)) => current_sub == Some(id),
            _ => false,
        };
        raw.push(RawTrack {
            id,
            kind,
            language: mpv_get_string(mpv, fns, &format!("{prefix}/lang")),
            title: mpv_get_string(mpv, fns, &format!("{prefix}/title")),
            codec: mpv_get_string(mpv, fns, &format!("{prefix}/codec")),
            selected,
        });
    }
    assemble_tracks(&raw)
}

/// The mpv options this player sets at initialisation, as `(name, value)`.
///
/// Kept as a pure function so the configuration is assertable without a
/// libmpv handle or a loaded file — the audio decision in particular
/// (AUD-06) was previously invisible to every test.
fn player_init_options() -> Vec<(&'static str, &'static str)> {
    vec![
        ("msg-level", "all=status"),
        ("quiet", "yes"),
        ("terminal", "no"),
        // This backend owns a software render context; never select a separate OS window.
        ("vo", "libmpv"),
        // AUD-03: hold the last frame at end of file instead of dropping into
        // mpv's idle state. Without this the file is unloaded at EOF,
        // `time-pos`/`duration` stop resolving, and "the movie finished" is
        // indistinguishable from "the player broke" — there is nothing stable
        // left to detect. With it, `eof-reached` stays yes, the final frame
        // remains on screen, and `snapshot()` can report a real `Completed`.
        ("keep-open", "yes"),
        // AUD-06: audio is enabled *explicitly* rather than by omission.
        //
        // These are mpv's documented defaults, so this is not a behaviour
        // change — it is the decision made visible. Nothing in this repository
        // had ever produced a sound, and a silent default is not a decision
        // anyone can review. `ao=auto` lets mpv pick the platform's audio
        // output (CoreAudio on macOS, WASAPI on Windows) rather than pinning
        // one that may not exist.
        //
        // This does NOT prove audio works. It proves the player asks for it.
        // End-to-end audio and A-V sync remain unverified — see the AUD-06
        // entry in the remediation report.
        ("audio", "auto"),
        ("aid", "auto"),
        ("ao", "auto"),
    ]
}

unsafe fn mpv_set_option(
    mpv: MpvHandle,
    fns: &MpvFns,
    name: &str,
    value: &str,
) -> Result<(), PlayerError> {
    let c_name = CString::new(name).map_err(|_| PlayerError::PlaybackError {
        message: "invalid option name".to_string(),
    })?;
    let c_value = CString::new(value).map_err(|_| PlayerError::PlaybackError {
        message: "invalid option value".to_string(),
    })?;
    let result = (fns.mpv_set_option_string)(mpv, c_name.as_ptr(), c_value.as_ptr());
    if result == MPV_ERROR_SUCCESS {
        Ok(())
    } else {
        mpv_result(result, fns, "option failed")
    }
}

unsafe fn mpv_result(result: c_int, fns: &MpvFns, fallback: &str) -> Result<(), PlayerError> {
    if result == MPV_ERROR_SUCCESS {
        return Ok(());
    }
    let error_str = (fns.mpv_error_string)(result);
    let message = if error_str.is_null() {
        fallback.to_string()
    } else {
        CStr::from_ptr(error_str).to_string_lossy().into_owned()
    };
    Err(PlayerError::PlaybackError { message })
}

fn direct_player_error(error: PlayerError) -> DirectError {
    // This helper only wraps static setup failures; never report curl
    // stderr or a private remote input from the decoder.
    tracing::debug!(%error, "native direct media setup did not complete");
    #[cfg(test)]
    eprintln!("P1 native setup: {error}");
    DirectError::Unsupported
}

pub struct MpvPlayer {
    handle: Option<MpvHandle>,
    fns: Option<MpvFns>,
    loaded_path: Option<std::path::PathBuf>,
    direct: Option<Box<DirectRegistration>>,
    first_direct_frame: bool,
    frame_decoded: bool,
    #[cfg(any(test, debug_assertions))]
    decoder_generation: u64,
    snapshot: PlayerSnapshot,
    surface_handle: Option<usize>,
    unavailable: bool,
    render_ctx: Option<*mut c_void>,
    render_w: usize,
    render_h: usize,
    render_stride: usize,
    render_buf: Vec<u8>,
}

impl MpvPlayer {
    pub fn new() -> Self {
        Self {
            handle: None,
            fns: None,
            loaded_path: None,
            direct: None,
            first_direct_frame: false,
            frame_decoded: false,
            #[cfg(any(test, debug_assertions))]
            decoder_generation: 0,
            snapshot: PlayerSnapshot::default(),
            surface_handle: None,
            unavailable: false,
            render_ctx: None,
            render_w: 640,
            render_h: 480,
            render_stride: 0,
            render_buf: Vec::new(),
        }
    }

    fn load_library(
        _surface_handle: usize,
    ) -> Result<(MpvHandle, MpvFns, *mut c_void), PlayerError> {
        let lib = Self::open_mpv_library()?;
        let fns = MpvFns {
            mpv_create: unsafe {
                *lib.get::<unsafe extern "C" fn() -> MpvHandle>(b"mpv_create\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_create symbol: {e}"),
                    })?
            },
            mpv_initialize: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle) -> c_int>(b"mpv_initialize\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_initialize symbol: {e}"),
                    })?
            },
            mpv_terminate_destroy: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle)>(b"mpv_terminate_destroy\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_terminate_destroy symbol: {e}"),
                    })?
            },
            mpv_command: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int>(
                    b"mpv_command\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_command symbol: {e}"),
                })?
            },
            mpv_get_property: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, u64, *mut c_void) -> c_int>(b"mpv_get_property\0").map_err(|e| PlayerError::InitFailed { reason: format!("mpv_get_property symbol: {e}") })?
            },
            mpv_set_property: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, u64, *const c_void) -> c_int>(b"mpv_set_property\0").map_err(|e| PlayerError::InitFailed { reason: format!("mpv_set_property symbol: {e}") })?
            },
            mpv_set_option_string: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int>(
                    b"mpv_set_option_string\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_set_option_string symbol: {e}"),
                })?
            },
            mpv_set_property_string: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int>(
                    b"mpv_set_property_string\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_set_property_string symbol: {e}"),
                })?
            },
            mpv_get_property_string: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, *const c_char) -> *mut c_char>(
                    b"mpv_get_property_string\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_get_property_string symbol: {e}"),
                })?
            },
            mpv_free: unsafe {
                *lib.get::<unsafe extern "C" fn(*mut c_void)>(b"mpv_free\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_free symbol: {e}"),
                    })?
            },
            mpv_wait_event: unsafe {
                *lib.get::<unsafe extern "C" fn(MpvHandle, f64) -> MpvEvent>(b"mpv_wait_event\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_wait_event symbol: {e}"),
                    })?
            },
            mpv_error_string: unsafe {
                *lib.get::<unsafe extern "C" fn(c_int) -> *const c_char>(b"mpv_error_string\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_error_string symbol: {e}"),
                    })?
            },
            mpv_render_context_create: unsafe {
                *lib.get::<unsafe extern "C" fn(
                    *mut *mut c_void,
                    MpvHandle,
                    *const MpvRenderParam,
                ) -> c_int>(b"mpv_render_context_create\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_render_context_create symbol: {e}"),
                    })?
            },
            mpv_render_context_render: unsafe {
                *lib.get::<unsafe extern "C" fn(*mut c_void, *const MpvRenderParam) -> c_int>(
                    b"mpv_render_context_render\0",
                )
                .map_err(|e| PlayerError::InitFailed {
                    reason: format!("mpv_render_context_render symbol: {e}"),
                })?
            },
            mpv_render_context_update: unsafe {
                lib.get::<unsafe extern "C" fn(*mut c_void) -> u64>(b"mpv_render_context_update\0")
                    .ok()
                    .map(|symbol| *symbol)
            },
            mpv_render_context_free: unsafe {
                *lib.get::<unsafe extern "C" fn(*mut c_void)>(b"mpv_render_context_free\0")
                    .map_err(|e| PlayerError::InitFailed {
                        reason: format!("mpv_render_context_free symbol: {e}"),
                    })?
            },
        };
        let mpv = unsafe { (fns.mpv_create)() };
        if mpv.is_null() {
            return Err(PlayerError::InitFailed {
                reason: "mpv_create returned null".to_string(),
            });
        }
        // Every early return below destroys the handle it created. This loop
        // used to `?` straight out of the function and leak it.
        for (name, value) in player_init_options() {
            if let Err(error) = unsafe { mpv_set_option(mpv, &fns, name, value) } {
                unsafe { (fns.mpv_terminate_destroy)(mpv) };
                return Err(error);
            }
        }
        let result = unsafe { (fns.mpv_initialize)(mpv) };
        if result != MPV_ERROR_SUCCESS {
            let err_str = unsafe { (fns.mpv_error_string)(result) };
            let msg = if err_str.is_null() {
                "mpv_initialize failed".to_string()
            } else {
                unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
            };
            unsafe { (fns.mpv_terminate_destroy)(mpv) };
            return Err(PlayerError::InitFailed { reason: msg });
        }
        let sw_api = CString::new("sw").unwrap();
        let mut render_ctx: *mut c_void = ptr::null_mut();
        let create_params = [
            MpvRenderParam {
                type_: 1,
                data: sw_api.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                type_: 0,
                data: ptr::null_mut(),
            },
        ];
        let rc_create = unsafe {
            (fns.mpv_render_context_create)(&mut render_ctx, mpv, create_params.as_ptr())
        };
        if rc_create != 0 {
            let err_str = unsafe { (fns.mpv_error_string)(rc_create) };
            unsafe { (fns.mpv_terminate_destroy)(mpv) };
            return Err(PlayerError::InitFailed {
                reason: if err_str.is_null() {
                    "render context creation failed".to_string()
                } else {
                    unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
                },
            });
        }
        if render_ctx.is_null() {
            unsafe { (fns.mpv_terminate_destroy)(mpv) };
            return Err(PlayerError::InitFailed {
                reason: "render context is null".to_string(),
            });
        }
        let _lib = std::mem::ManuallyDrop::new(lib);
        Ok((mpv, fns, render_ctx))
    }

    /// Register a file-like source, not a URL supplied to the decoder. mpv
    /// sees only our fixed internal URI; it cannot address any other origin.
    fn register_direct(&mut self) -> Result<(), PlayerError> {
        let (handle, fns) = self.ensure_ready()?;
        let registration = self.direct.as_mut().ok_or(PlayerError::NotReady)?;
        let library = Self::open_mpv_library()?;
        unsafe {
            let version = library
                .get::<unsafe extern "C" fn() -> std::ffi::c_ulong>(b"mpv_client_api_version\0")
                .map_err(|_| PlayerError::LibMpvUnavailable)?;
            registration.cancellable = version() >= ((1 << 16) | 106);
            let add = library.get::<unsafe extern "C" fn(
                MpvHandle, *const c_char, *mut c_void, StreamOpen
            ) -> c_int>(b"mpv_stream_cb_add_ro\0").map_err(|_| PlayerError::LibMpvUnavailable)?;
            mpv_result(
                add(
                    handle,
                    DIRECT_PROTOCOL.as_ptr(),
                    (&mut **registration as *mut DirectRegistration).cast(),
                    direct_open,
                ),
                &fns,
                "direct stream registration failed",
            )?;
            // Apply before load and fail if mpv refuses any isolation setting.
            // Bundled macOS disables the ytdl script at build time (its
            // property is absent). Compatible builds that include it must
            // switch it off for this route.
            if mpv_get_string(handle, &fns, "ytdl").is_some() {
                mpv_set_string(handle, &fns, "ytdl", "no")
                    .map_err(|message| PlayerError::InitFailed { reason: message })?;
            }
            let (demuxer, options) = match registration.source.format() {
                DirectFormat::Mp4 => (
                    "mov",
                    "enable_drefs=0,use_absolute_path=0,protocol_whitelist=moviepartydirect",
                ),
                DirectFormat::WebM => ("matroska", "protocol_whitelist=moviepartydirect"),
            };
            for (name, value) in [
                ("demuxer-lavf-format", demuxer),
                ("demuxer-lavf-o", options),
                ("load-unsafe-playlists", "no"),
                // Never resolve neighboring segments, captions, audio or
                // cover art on behalf of a remote source.
                ("ordered-chapters", "no"),
                ("autoload-files", "no"),
                ("cache", "yes"),
                ("demuxer-max-bytes", "16MiB"),
                ("demuxer-max-back-bytes", "8MiB"),
            ] {
                mpv_set_string(handle, &fns, name, value).map_err(|message| {
                    PlayerError::InitFailed {
                        reason: format!("direct player option {name}: {message}"),
                    }
                })?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn prepare_direct(source: Arc<DirectMedia>) -> Result<Self, DirectError> {
        Self::prepare_direct_cancellable(source, &AtomicBool::new(false))
    }

    pub fn prepare_direct_cancellable(
        source: Arc<DirectMedia>,
        cancelled: &AtomicBool,
    ) -> Result<Self, DirectError> {
        if cancelled.load(Ordering::Relaxed) {
            return Err(DirectError::Superseded);
        }
        let mut player = Self::new();
        player.direct = Some(Box::new(DirectRegistration {
            source: source.clone(),
            cancellable: false,
        }));
        player.snapshot.state = PlayerState::Ready;
        let (handle, fns, render) = Self::load_library(0).map_err(direct_player_error)?;
        player.handle = Some(handle);
        #[cfg(any(test, debug_assertions))]
        {
            player.decoder_generation += 1;
        }
        player.fns = Some(fns);
        player.render_ctx = Some(render);
        player.register_direct().map_err(direct_player_error)?;
        player.load_current_media().map_err(direct_player_error)?;
        // Unlike local placeholder readiness, a direct URL must have opened,
        // discovered its actual timeline, and decoded a picture while paused.
        let began = Instant::now();
        let mut sought_first_frame = false;
        let deadline = began + Duration::from_secs(12);
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(DirectError::Superseded);
            }
            if let Some(error) = source.failure() {
                return Err(error);
            }
            let snapshot = player.snapshot();
            let seekable = unsafe { mpv_get_flag(handle, &fns, "seekable") == Some(true) };
            if let Some(duration) = snapshot.duration_ms.filter(|value| *value > 0) {
                if seekable
                    && player.video_height().is_some()
                    && player.render_next_frame().is_some()
                {
                    player.snapshot.duration_ms = Some(duration);
                    player.snapshot.state = PlayerState::Paused;
                    player.first_direct_frame = true;
                    return Ok(player);
                }
            }
            if source.is_hls()
                && !sought_first_frame
                && seekable
                && snapshot.duration_ms.is_some()
                && player.video_height().is_some()
                && began.elapsed() > Duration::from_millis(250)
            {
                // Starting with a paused reordered fragment can leave libmpv with
                // a configured VO but no presentation update. Seek once at the origin;
                // a genuinely rendered frame is still required before admission.
                player.seek(0).map_err(direct_player_error)?;
                sought_first_frame = true;
            }
            if Instant::now() >= deadline {
                return Err(DirectError::Unsupported);
            }
            unsafe {
                (fns.mpv_wait_event)(handle, 0.05);
            }
        }
    }

    /// Confirm a saved/recovery position against the live seekable decoder
    /// before publishing a room at that time. Keeps the preview frame too.
    pub fn verify_direct_seek(&mut self, position_ms: u64) -> Result<(), DirectError> {
        self.first_direct_frame = false;
        self.seek(position_ms)
            .map_err(|_| DirectError::NotSeekable)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut frame_seen = false;
        while Instant::now() < deadline {
            if let Some(error) = self
                .direct
                .as_ref()
                .and_then(|direct| direct.source.failure())
            {
                return Err(error);
            }
            frame_seen |= self.render_next_frame().is_some();
            let snapshot = self.snapshot();
            if frame_seen
                && snapshot.state != PlayerState::Seeking
                && snapshot.position_ms.abs_diff(position_ms) <= 150
            {
                self.pause().map_err(|_| DirectError::NotSeekable)?;
                self.first_direct_frame = true;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err(DirectError::NotSeekable)
    }

    fn open_mpv_library() -> Result<libloading::Library, PlayerError> {
        let candidates = super::candidate_libmpv_paths();
        for candidate in &candidates {
            if let Ok(lib) = unsafe { libloading::Library::new(candidate) } {
                return Ok(lib);
            }
        }
        Err(PlayerError::LibMpvUnavailable)
    }

    fn ensure_ready(&self) -> Result<(MpvHandle, MpvFns), PlayerError> {
        match (self.handle, self.fns) {
            (Some(h), Some(fns)) => Ok((h, fns)),
            _ => Err(PlayerError::LibMpvUnavailable),
        }
    }

    fn load_current_media(&mut self) -> Result<(), PlayerError> {
        self.frame_decoded = false;
        let (handle, fns) = self.ensure_ready()?;
        let c_path = if self.direct.is_some() {
            DIRECT_RESOURCE.to_owned()
        } else {
            let local_path = self.loaded_path.as_ref().ok_or(PlayerError::NotReady)?;
            let path_str = local_path.to_str().ok_or_else(|| PlayerError::LoadFailed {
                reason: "path contains invalid UTF-8".to_string(),
            })?;
            CString::new(path_str).map_err(|_| PlayerError::LoadFailed {
                reason: "path contains null byte".to_string(),
            })?
        };
        // A remembered position set before a reload must be applied by mpv
        // itself (`start` option): a separate `seek` command races the demuxer
        // while the file is still loading, and ranged/network sources fail it.
        if self.snapshot.position_ms > 0 {
            let start_name = CString::new("start").unwrap();
            let start_value =
                CString::new(format!("{:.3}", self.snapshot.position_ms as f64 / 1_000.0)).unwrap();
            unsafe {
                (fns.mpv_set_property_string)(handle, start_name.as_ptr(), start_value.as_ptr());
            }
        }
        let pause_true: i32 = 1;
        let pause_name = CString::new("pause").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    pause_name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &pause_true as *const i32 as *const c_void,
                ),
                &fns,
                "failed to prepare media paused",
            )?;
        }
        let loadfile_cmd = CString::new("loadfile").unwrap();
        let replace_arg = CString::new("replace").unwrap();
        let args = [
            loadfile_cmd.as_ptr(),
            c_path.as_ptr(),
            replace_arg.as_ptr(),
            ptr::null(),
        ];
        let result = unsafe { (fns.mpv_command)(handle, args.as_ptr()) };
        if result != MPV_ERROR_SUCCESS {
            let err_str = unsafe { (fns.mpv_error_string)(result) };
            let reason = if err_str.is_null() {
                "loadfile failed".to_string()
            } else {
                unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
            };
            return Err(PlayerError::LoadFailed { reason });
        }
        for _ in 0..10 {
            unsafe { (fns.mpv_wait_event)(handle, 0.1) };
        }
        if let Some(duration) = unsafe { mpv_get_double(handle, &fns, "duration") } {
            self.snapshot.duration_ms = Some((duration * 1000.0) as u64);
        }
        if let Some(w) = unsafe { mpv_get_int64(handle, &fns, "video-params/w") } {
            if let Some(h) = unsafe { mpv_get_int64(handle, &fns, "video-params/h") } {
                self.render_w = w as usize;
                self.render_h = h as usize;
            }
        }
        Ok(())
    }

    /// Size the software render buffer from the *live* video parameters.
    ///
    /// This used to run only when the buffer was empty, so a resolution change
    /// (or the first parameters arriving after a file open) left a buffer that
    /// no longer matched `video-params`. Reading it every frame costs two
    /// property lookups and keeps the buffer the same size the renderer is told
    /// to write.
    fn ensure_render_buf(&mut self, handle: MpvHandle, fns: &MpvFns) {
        unsafe {
            let w = mpv_get_int64(handle, fns, "video-params/w").unwrap_or(self.render_w as i64);
            let h = mpv_get_int64(handle, fns, "video-params/h").unwrap_or(self.render_h as i64);
            let w = w.max(16) as usize;
            let h = h.max(16) as usize;
            let stride = (w * 4).div_ceil(64) * 64;
            if w != self.render_w || h != self.render_h || stride * h != self.render_buf.len() {
                self.render_w = w;
                self.render_h = h;
                self.render_stride = stride;
                self.render_buf.resize(stride * h, 0);
            }
        }
    }

    /// Read one libmpv property as text.
    ///
    /// Diagnostics and the real-player tests use this to confirm that a value
    /// actually reached libmpv instead of only being built into a map.
    pub fn property_text(&self, name: &str) -> Option<String> {
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return None;
        };
        unsafe { mpv_get_string(handle, &fns, name) }
    }
}

impl Default for MpvPlayer {
    fn default() -> Self {
        Self::new()
    }
}

unsafe impl Send for MpvPlayer {}
unsafe impl Sync for MpvPlayer {}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if let Some(ctx) = self.render_ctx.take() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.mpv_render_context_free)(ctx) };
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle.take(), self.fns.take()) {
            unsafe { (fns.mpv_terminate_destroy)(handle) };
        }
    }
}

impl LocalPlayer for MpvPlayer {
    fn prepare_native_decoder(&mut self, cancel: &AtomicBool) -> Result<(), PlayerError> {
        if self.loaded_path.is_none() {
            return Err(PlayerError::NotReady);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(PlayerError::NotReady);
        }
        let remembered = self.snapshot().position_ms;
        let was_headless = self.handle.is_none();
        let result = (|| {
            if was_headless {
                // Exactly the same software context Cinema later adopts;
                // no native window, no second video or audio authority.
                let (handle, fns, render) = Self::load_library(0)?;
                self.handle = Some(handle);
                #[cfg(any(test, debug_assertions))]
                {
                    self.decoder_generation += 1;
                }
                self.fns = Some(fns);
                self.render_ctx = Some(render);
                self.unavailable = false;
                self.snapshot.error_message = None;
                self.load_current_media()?;
            }
            let deadline = Instant::now() + Duration::from_secs(7);
            let mut seeked = false;
            let mut rendered = self.frame_decoded;
            while Instant::now() < deadline && !cancel.load(Ordering::Acquire) {
                let snap = self.snapshot();
                rendered |= self.render_next_frame().is_some();
                if rendered
                    && self.video_height().is_some()
                    && snap.duration_ms.is_some_and(|duration| duration > 0)
                    && snap.position_ms.abs_diff(remembered) <= 150
                    && matches!(snap.state, PlayerState::Ready | PlayerState::Paused)
                {
                    self.snapshot.duration_ms = snap.duration_ms;
                    self.snapshot.position_ms = snap.position_ms;
                    self.snapshot.state = PlayerState::Paused;
                    self.first_direct_frame = true; // retained software frame for attach
                    return Ok(());
                }
                if !seeked
                    && snap.duration_ms.is_some()
                    && self.video_height().is_some()
                    && !rendered
                {
                    // The paused decoder may require one accurate frame
                    // request, particularly after resuming at a nonzero time.
                    self.seek(remembered)?;
                    seeked = true;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(PlayerError::NotReady)
        })();
        if result.is_err() && was_headless {
            self.detach_native_surface();
            self.snapshot.position_ms = remembered;
            self.snapshot.state = PlayerState::Ready;
        }
        result
    }

    fn native_frame_proven(&self) -> bool {
        self.handle.is_some() && self.frame_decoded
    }

    fn release_surface_preserving_decoder(&mut self) {
        self.surface_handle = None;
        self.first_direct_frame = self.frame_decoded && !self.render_buf.is_empty();
    }

    #[cfg(any(test, debug_assertions))]
    fn native_decoder_generation_for_test(&self) -> Option<u64> {
        self.handle.map(|_| self.decoder_generation)
    }

    fn set_remembered_position(&mut self, position_ms: u64) {
        self.snapshot.position_ms = position_ms;
    }

    fn open(&mut self, path: &Path) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.direct.is_some() {
            // Destroy the core before releasing its registered userdata.
            self.close();
        }
        if !is_streaming_media_source(path) && !path.exists() {
            return Err(PlayerError::MissingMedia {
                path: path.display().to_string(),
            });
        }
        self.loaded_path = Some(path.to_path_buf());
        self.snapshot.state = PlayerState::Ready;
        self.snapshot.error_message = None;
        if self.handle.is_some() {
            self.load_current_media()?;
        }
        Ok(())
    }

    fn play(&mut self) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.handle.is_none() && self.loaded_path.is_some() {
            // Simulation window before the native surface attaches: libmpv
            // has not been loaded yet, so no real decode can start here.
            // Real production playback always attaches the surface first
            // (which loads libmpv and opens the media); the play protocol
            // gates on attach failure through the player error state.
            self.snapshot.state = PlayerState::Playing;
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        let pause_false: i32 = 0;
        let pause_name = CString::new("pause").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    pause_name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &pause_false as *const i32 as *const c_void,
                ),
                &fns,
                "failed to start playback",
            )?;
        }
        self.snapshot.state = PlayerState::Playing;
        Ok(())
    }

    fn pause(&mut self) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.handle.is_none() && self.loaded_path.is_some() {
            self.snapshot.state = PlayerState::Paused;
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        let pause_true: i32 = 1;
        let pause_name = CString::new("pause").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    pause_name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &pause_true as *const i32 as *const c_void,
                ),
                &fns,
                "failed to pause playback",
            )?;
        }
        self.snapshot.state = PlayerState::Paused;
        Ok(())
    }

    fn seek(&mut self, position_ms: u64) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        if self.handle.is_none() && self.loaded_path.is_some() {
            self.snapshot.position_ms = position_ms;
            return Ok(());
        }
        let (handle, fns) = self.ensure_ready()?;
        let seek_cmd = CString::new("seek").unwrap();
        let position_seconds = position_ms as f64 / 1_000.0;
        let pos_str = CString::new(format!("{position_seconds:.3}")).unwrap();
        // A keyframe-only seek can be seconds away from the requested
        // distributed timeline. Native PlayPrepare must observe the target
        // frame, not merely the preceding keyframe.
        let absolute = c"absolute+exact";
        let args = [
            seek_cmd.as_ptr(),
            pos_str.as_ptr(),
            absolute.as_ptr(),
            ptr::null(),
        ];
        unsafe {
            mpv_result(
                (fns.mpv_command)(handle, args.as_ptr()),
                &fns,
                "failed to seek playback",
            )?;
        }
        self.snapshot.position_ms = position_ms;
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) -> Result<(), PlayerError> {
        let (handle, fns) = self.ensure_ready()?;
        let clamped_volume = volume.clamp(0.0, 1.0);
        let vol_value: f64 = (clamped_volume * 100.0) as f64;
        let vol_name = CString::new("volume").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    vol_name.as_ptr(),
                    MPV_FORMAT_DOUBLE,
                    &vol_value as *const f64 as *const c_void,
                ),
                &fns,
                "failed to set volume",
            )?;
        }
        self.snapshot.volume = clamped_volume;
        Ok(())
    }

    fn set_playback_rate(&mut self, rate: f32) -> Result<(), PlayerError> {
        let (handle, fns) = self.ensure_ready()?;
        let rate = rate.clamp(0.25, 4.0);
        let rate_value: f64 = rate as f64;
        let speed_name = CString::new("speed").unwrap();
        unsafe {
            mpv_result(
                (fns.mpv_set_property)(
                    handle,
                    speed_name.as_ptr(),
                    MPV_FORMAT_DOUBLE,
                    &rate_value as *const f64 as *const c_void,
                ),
                &fns,
                "failed to set rate",
            )?;
        }
        self.snapshot.playback_rate = rate;
        Ok(())
    }

    fn snapshot(&self) -> PlayerSnapshot {
        let mut snap = self.snapshot.clone();
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            unsafe {
                if let Some(pos) = mpv_get_double(handle, fns, "time-pos") {
                    snap.position_ms = (pos * 1000.0) as u64;
                }
                if let Some(dur) = mpv_get_double(handle, fns, "duration") {
                    snap.duration_ms = Some((dur * 1000.0) as u64);
                }
                // AUD-03: end of file. `eof-reached` is mpv's own end-of-media
                // signal and the only reliable one — the last frame being held
                // (see `keep-open`) means position alone cannot distinguish
                // "finished" from "stalled". Report the terminal state and pin
                // the position to the duration so the clock reads the end
                // rather than stalling wherever the last poll happened to land.
                if mpv_get_flag(handle, fns, "eof-reached") == Some(true) {
                    snap.state = PlayerState::Completed;
                    if let Some(duration) = snap.duration_ms {
                        snap.position_ms = duration;
                    }
                }
                // This applies to every native decoder, including sparse
                // filesystem/range-server guests. A submitted seek is not a
                // frame observation and a cache stall is not actual playback.
                if snap.state != PlayerState::Completed {
                    if mpv_get_flag(handle, fns, "seeking") == Some(true) {
                        snap.state = PlayerState::Seeking;
                    } else if mpv_get_flag(handle, fns, "paused-for-cache") == Some(true)
                        && mpv_get_flag(handle, fns, "pause") != Some(true)
                    {
                        snap.state = PlayerState::Buffering;
                    }
                }
                // A freshly reopened player loads with mpv's own pause flag
                // set, but its snapshot still reports Ready. Read the flag so
                // callers (playback readiness, resume protocol) see the true
                // paused state instead of a permanently Ready player.
                if snap.state == PlayerState::Ready {
                    match mpv_get_flag(handle, fns, "pause") {
                        Some(true) => snap.state = PlayerState::Paused,
                        Some(false) => snap.state = PlayerState::Playing,
                        None => {}
                    }
                }
            }
        }
        if let Some(direct) = &self.direct {
            if let Some(error) = direct.source.failure() {
                snap.state = PlayerState::Error;
                snap.error_message = Some(error.to_string());
            } else if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
                unsafe {
                    snap.buffered_ahead_ms = mpv_get_double(handle, fns, "demuxer-cache-duration")
                        .filter(|duration| duration.is_finite() && *duration >= 0.0)
                        .map(|duration| (duration * 1000.0) as u64);
                }
            }
        }
        snap
    }

    fn duration(&self) -> Option<u64> {
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            unsafe {
                if let Some(dur) = mpv_get_double(handle, fns, "duration") {
                    return Some((dur * 1000.0) as u64);
                }
            }
        }
        self.snapshot.duration_ms
    }

    fn video_height(&self) -> Option<u32> {
        self.property_text("height")
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|height| *height > 0)
    }

    fn dropped_frames(&self) -> Option<u64> {
        self.property_text("frame-drop-count")
            .and_then(|value| value.trim().parse::<u64>().ok())
    }

    fn buffered_ahead_ms(&self) -> Option<u64> {
        if self.direct.is_some() {
            self.snapshot().buffered_ahead_ms
        } else {
            None
        }
    }
    fn error_message(&self) -> Option<String> {
        self.snapshot.error_message.clone()
    }

    fn close(&mut self) {
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            let stop_cmd = CString::new("stop").unwrap();
            let null_term = ptr::null();
            let args = [stop_cmd.as_ptr(), null_term];
            unsafe {
                (fns.mpv_command)(handle, args.as_ptr());
            }
        }
        if let Some(ctx) = self.render_ctx.take() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.mpv_render_context_free)(ctx) };
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle.take(), self.fns.take()) {
            unsafe { (fns.mpv_terminate_destroy)(handle) };
        }
        self.loaded_path = None;
        self.direct = None;
        self.first_direct_frame = false;
        self.frame_decoded = false;
        self.snapshot = PlayerSnapshot::default();
        self.surface_handle = None;
        self.render_w = 640;
        self.render_h = 480;
    }

    /// Detach from the native surface while REMEMBERING the media (see the
    /// trait docs). The mpv/render contexts are destroyed so the surface's
    /// NSView can be released; `loaded_path` and the snapshot (position,
    /// paused/playing state) survive for a clean re-attach.
    fn detach_native_surface(&mut self) {
        if let (Some(handle), Some(fns)) = (self.handle, &self.fns) {
            let stop_cmd = CString::new("stop").unwrap();
            let null_term = ptr::null();
            let args = [stop_cmd.as_ptr(), null_term];
            unsafe {
                (fns.mpv_command)(handle, args.as_ptr());
            }
        }
        if let Some(ctx) = self.render_ctx.take() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.mpv_render_context_free)(ctx) };
            }
        }
        if let (Some(handle), Some(fns)) = (self.handle.take(), self.fns.take()) {
            unsafe { (fns.mpv_terminate_destroy)(handle) };
        }
        self.surface_handle = None;
        self.first_direct_frame = false;
        self.frame_decoded = false;
        self.render_w = 640;
        self.render_h = 480;
        self.render_stride = 0;
        self.render_buf.clear();
        // loaded_path + snapshot intentionally survive.
    }

    fn attach_native_surface(&mut self, surface_handle: usize) -> Result<(), PlayerError> {
        if surface_handle == 0 {
            return Err(PlayerError::NativeSurfaceUnavailable {
                reason: "native surface handle is null".to_string(),
            });
        }
        if self.surface_handle == Some(surface_handle) && self.handle.is_some() {
            return Ok(());
        }
        if self.surface_handle.is_none() && self.handle.is_some() {
            // ReadyCheck/direct preparation already opened the exact
            // software context. Adopt the surface with no reload or second
            // timeline, including after a genuine offscreen Play commit.
            self.surface_handle = Some(surface_handle);
            return Ok(());
        }
        if self.handle.is_some() {
            // Move semantics: an attach to a NEW surface while mpv is live
            // (React StrictMode remount racing the unmount detach, or a
            // window rebuild) tears down the old contexts first and reattaches
            // — the media reloads at the remembered position. The previous
            // hard error here surfaced as a sticky "MP-MEDIA-003 playback
            // command failed" the moment Cinema was entered twice.
            self.detach_native_surface();
        }
        let desired = self.snapshot.clone();
        let (handle, fns, render_ctx) = match Self::load_library(surface_handle) {
            Ok(loaded) => loaded,
            Err(error) => {
                self.unavailable = true;
                self.snapshot.state = PlayerState::Error;
                self.snapshot.error_message = Some(error.to_string());
                return Err(error);
            }
        };
        self.handle = Some(handle);
        #[cfg(any(test, debug_assertions))]
        {
            self.decoder_generation += 1;
        }
        self.fns = Some(fns);
        self.surface_handle = Some(surface_handle);
        self.render_ctx = Some(render_ctx);
        // F34: a successful load clears the sticky unavailability. The flag was
        // only ever set, so ONE transient dylib failure made every later
        // open/play/pause/seek early-return `LibMpvUnavailable` for the rest of
        // the process — recovery was impossible even once libmpv was available
        // again. Clearing the recorded Error state with it lets the player
        // actually be used rather than sitting in a permanent failure.
        if self.unavailable {
            self.unavailable = false;
            if self.snapshot.state == PlayerState::Error {
                self.snapshot.state = PlayerState::Stopped;
                self.snapshot.error_message = None;
            }
        }
        let empty_stride = (self.render_w * 4).div_ceil(64) * 64;
        self.render_stride = empty_stride;
        self.render_buf.resize(empty_stride * self.render_h, 0);
        if self.loaded_path.is_some() || self.direct.is_some() {
            if self.direct.is_some() {
                self.register_direct()?;
            }
            self.load_current_media()?;
            if desired.state == PlayerState::Playing {
                self.play()?;
            }
        }
        Ok(())
    }

    fn presentation_status(&self) -> presentation::PlayerPresentationStatus {
        if self.handle.is_some() && self.surface_handle.is_some() {
            presentation::PlayerPresentationStatus::embedded_native(
                presentation::embedded_native_bridge(),
            )
        } else if self.handle.is_some() {
            presentation::PlayerPresentationStatus::native_render_host_required()
        } else {
            presentation::PlayerPresentationStatus::unavailable("libmpv is not initialized.")
        }
    }

    fn render_next_frame(&mut self) -> Option<(usize, Vec<u8>, usize, usize, usize)> {
        let (handle, fns) = match (self.handle, self.fns) {
            (Some(h), Some(f)) => (h, f),
            _ => return None,
        };
        let ctx = self.render_ctx?;
        if let Some(surface) = self.surface_handle {
            if std::mem::take(&mut self.first_direct_frame) && !self.render_buf.is_empty() {
                return Some((
                    surface,
                    self.render_buf.clone(),
                    self.render_w,
                    self.render_h,
                    self.render_stride,
                ));
            }
        }
        // Keep pumping events, but do not ask the core for frame dimensions
        // or touch the software buffer on a paused/buffering tick with no
        // new frame. The legacy API without an update signal still probes.
        unsafe { (fns.mpv_wait_event)(handle, 0.0) };
        if let Some(update) = fns.mpv_render_context_update {
            // MPV_RENDER_UPDATE_FRAME = 1.
            if unsafe { update(ctx) } & 1 == 0 {
                return None;
            }
        }
        self.ensure_render_buf(handle, &fns);
        let w = self.render_w;
        let h = self.render_h;
        let stride = self.render_stride;
        if stride == 0 || w == 0 || h == 0 || self.render_buf.is_empty() {
            return None;
        }
        let mut sw_size = [w as i32, h as i32];
        let mut stride_val = stride;
        let block_for_target: i32 = 0;
        let params = [
            MpvRenderParam {
                type_: 17,
                data: sw_size.as_mut_ptr() as *mut c_void,
            }, // SW_SIZE
            MpvRenderParam {
                type_: 18,
                data: c"bgr0".as_ptr() as *mut c_void,
            }, // SW_FORMAT
            MpvRenderParam {
                type_: 19,
                data: (&mut stride_val) as *mut usize as *mut c_void,
            }, // SW_STRIDE
            MpvRenderParam {
                type_: 20,
                data: self.render_buf.as_mut_ptr() as *mut c_void,
            }, // SW_POINTER
            MpvRenderParam {
                type_: 12,
                data: &block_for_target as *const i32 as *mut c_void,
            }, // BLOCK_FOR_TARGET_TIME=0
            MpvRenderParam {
                type_: 0,
                data: ptr::null_mut(),
            },
        ];
        let rc = unsafe { (fns.mpv_render_context_render)(ctx, params.as_ptr()) };
        if rc != 0 {
            return None;
        }
        // SW_SIZE/SW_STRIDE are in/out: the renderer may only shrink them, and
        // this code asks for exactly what the live `video-params` say the
        // buffer holds. Verify that rather than trust it — a renderer that
        // reported a larger surface than it was given would have written out of
        // bounds, and the correct response is to discard the frame and resize
        // instead of copying from an unknown region.
        let (reported_w, reported_stride) = (sw_size[0].max(0) as usize, stride_val);
        if reported_w > w || reported_stride > stride {
            self.render_buf.clear();
            self.render_stride = 0;
            return None;
        }
        if !self.frame_decoded && self.video_height().is_some() {
            self.frame_decoded = true;
        }
        let surface = self.surface_handle.unwrap_or(0);
        let data = self.render_buf.clone();
        Some((surface, data, w, h, stride))
    }

    // Trait-object runtime callers must query the actual libmpv property,
    // not LocalPlayer's deliberately unsupported default.
    fn property_text(&self, name: &str) -> Option<String> {
        MpvPlayer::property_text(self, name)
    }

    fn tracks(&mut self) -> Result<PlayerTracks, PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return Err(PlayerError::NotReady);
        };
        Ok(unsafe { read_tracks(handle, &fns) })
    }

    fn set_properties(&mut self, properties: &[(String, String)]) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return Err(PlayerError::NotReady);
        };
        // Apply in order and stop at the first refusal: a partially styled
        // subtitle is better reported as a failure than silently kept.
        for (name, value) in properties {
            unsafe { mpv_set_string(handle, &fns, name, value) }
                .map_err(|message| PlayerError::PlaybackError { message })?;
        }
        Ok(())
    }

    /// `sub-add <path> select|cached` — the one libmpv command that turns a
    /// file the participant chose into a real subtitle track.
    fn add_subtitle_file(&mut self, path: &Path, select: bool) -> Result<(), PlayerError> {
        if self.unavailable {
            return Err(PlayerError::LibMpvUnavailable);
        }
        let (Some(handle), Some(fns)) = (self.handle, self.fns) else {
            return Err(PlayerError::NotReady);
        };
        let path_str = path.to_str().ok_or_else(|| PlayerError::ExternalSubtitle {
            reason: "path contains invalid UTF-8".to_string(),
        })?;
        let command = CString::new("sub-add").expect("literal");
        let c_path = CString::new(path_str).map_err(|_| PlayerError::ExternalSubtitle {
            reason: "path contains a null byte".to_string(),
        })?;
        let flags = CString::new(external_subtitle_flags(select)).expect("literal");
        let before_tracks = unsafe { read_tracks(handle, &fns) };
        let selected_before = before_tracks.selected_subtitle;
        let before: Vec<i64> = before_tracks
            .subtitles
            .iter()
            .map(|track| track.id)
            .collect();
        let args = [
            command.as_ptr(),
            c_path.as_ptr(),
            flags.as_ptr(),
            ptr::null(),
        ];
        let result = unsafe { (fns.mpv_command)(handle, args.as_ptr()) };
        let result = if result == MPV_ERROR_COMMAND {
            // Some libmpv builds reject the flags argument even for commands
            // they support; the bare form still adds the file, and the
            // explicit `sid` write below makes the user's choice stick.
            let args = [command.as_ptr(), c_path.as_ptr(), ptr::null()];
            unsafe { (fns.mpv_command)(handle, args.as_ptr()) }
        } else {
            result
        };
        if result != MPV_ERROR_SUCCESS {
            let err_str = unsafe { (fns.mpv_error_string)(result) };
            let reason = if err_str.is_null() {
                "sub-add failed".to_string()
            } else {
                unsafe { CStr::from_ptr(err_str).to_string_lossy().into_owned() }
            };
            return Err(PlayerError::ExternalSubtitle {
                reason: format!("{reason} (mpv code {result})"),
            });
        }
        // Let the demuxer finish registering the file before the caller reads
        // the track list; a sub-add is asynchronous in libmpv.
        for _ in 0..10 {
            unsafe { (fns.mpv_wait_event)(handle, 0.05) };
        }
        if select {
            // Select the track that appeared, by id, so the choice does not
            // depend on the flags argument having been understood.
            let after = unsafe { read_tracks(handle, &fns) };
            if let Some(added) = after
                .subtitles
                .iter()
                .find(|track| !before.contains(&track.id))
            {
                unsafe { mpv_set_string(handle, &fns, "sid", &added.id.to_string()) }
                    .map_err(|message| PlayerError::ExternalSubtitle { reason: message })?;
            }
        } else {
            // `cached` is documented as "load the file without touching the
            // current selection", but the bundled libmpv still selects the
            // track it just added (measured in
            // `real_native_surface_e2e::bundled_libmpv_accepts_every_documented_subtitle_container`
            // before this write existed). Restore the previous choice by id
            // so the documented behaviour holds on every libmpv build.
            let previous = match selected_before {
                Some(id) => id.to_string(),
                None => "no".to_string(),
            };
            unsafe { mpv_set_string(handle, &fns, "sid", &previous) }
                .map_err(|message| PlayerError::ExternalSubtitle { reason: message })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MpvPlayer, PlayerError, PlayerState};
    use crate::media::player::LocalPlayer;
    // `Path` is only used by the macOS-gated test below. Without the gate this
    // is an unused import on Windows, which `clippy -D warnings` rejects — and
    // that failure happens BEFORE the test step, so Windows would run no tests
    // at all. macOS clippy cannot see it.
    #[cfg(target_os = "macos")]
    use std::path::Path;

    #[test]
    fn mpv_player_creation_does_not_panic() {
        let _player = MpvPlayer::new();
        // Creation should never panic even if mpv is unavailable
    }

    /// AUD-06 regression: the player must ask for audio, explicitly.
    ///
    /// The finding was that audio was enabled only by *omission* — mpv's
    /// default — so no reviewer and no test could see the decision. This pins
    /// the intent. It is a configuration test: it proves the player requests
    /// audio output, and says nothing about whether a sound is produced. The
    /// end-to-end audio check needs a real movie with a real audio track on
    /// two real devices, and is still outstanding.
    #[test]
    fn player_requests_audio_output_explicitly() {
        let options = super::player_init_options();
        let get = |name: &str| {
            options
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
        };
        assert_eq!(
            get("audio"),
            Some("auto"),
            "audio decoding must be requested explicitly, not left to mpv's default"
        );
        assert_eq!(
            get("aid"),
            Some("auto"),
            "the audio track must be selected explicitly"
        );
        assert_eq!(
            get("ao"),
            Some("auto"),
            "an audio output must be selected explicitly (platform default)"
        );
        // AUD-03 depends on this: without `keep-open` the file is unloaded at
        // EOF and `eof-reached` can never be observed.
        assert_eq!(
            get("keep-open"),
            Some("yes"),
            "the end-of-file hold is what makes end-of-media detectable (AUD-03)"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_libmpv_path_resolves_correctly_inside_app_bundle() {
        let exe_dir = Path::new("/Applications/Movie Party.app/Contents/MacOS");
        let bundled = crate::media::player::bundled_libmpv_path(exe_dir);
        // Normalize the `..` component so the comparison reflects what the
        // filesystem resolves to at runtime.
        let normalized: std::path::PathBuf =
            bundled
                .components()
                .fold(std::path::PathBuf::new(), |mut acc, comp| {
                    match comp {
                        std::path::Component::ParentDir => {
                            acc.pop();
                        }
                        _ => acc.push(comp.as_os_str()),
                    }
                    acc
                });
        assert_eq!(
            normalized,
            Path::new("/Applications/Movie Party.app/Contents/Resources/mpv_runtime/libmpv.dylib"),
            "bundled path must resolve to Contents/Resources/mpv_runtime/"
        );
    }

    #[test]
    fn candidate_paths_include_bundled_before_homebrew() {
        let candidates = crate::media::player::candidate_libmpv_paths();
        let bundled_idx = candidates
            .iter()
            .position(|c| c.to_string_lossy().contains("mpv_runtime"));
        let homebrew_idx = candidates
            .iter()
            .position(|c| c.to_string_lossy().contains("/opt/homebrew/"));
        let usrlocal_idx = candidates
            .iter()
            .position(|c| c.to_string_lossy().contains("/usr/local/"));
        if let (Some(b), Some(h)) = (bundled_idx, homebrew_idx) {
            assert!(b < h, "bundled path must be checked before Homebrew path");
        }
        if let (Some(b), Some(u)) = (bundled_idx, usrlocal_idx) {
            assert!(b < u, "bundled path must be checked before /usr/local path");
        }
    }

    // macOS-only: it loads `mpv_runtime/libmpv.dylib` by name. On Windows the
    // test simply does not exist (reported as zero tests) rather than
    // "passing" — the same treatment the macOS-only integration tests get.
    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_runtime_is_loadable() {
        // Verifies that the BUNDLED runtime (staged by the build script into
        // src-tauri/mpv_runtime/) opens via libloading and resolves the mpv
        // client API symbols.
        //
        // This used to `return` when the runtime was absent, which `cargo test`
        // reported as `ok` — a pass that asserted nothing. It now fails loudly,
        // matching the policy in `tests/common/mod.rs` (BATCH5_REPORT.md). CI
        // cannot stage the runtime, so CI skips this test explicitly by name.
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let bundled_path = manifest_dir.join("mpv_runtime/libmpv.dylib");
        assert!(
            bundled_path.exists(),
            "PREREQUISITE MISSING: the bundled libmpv runtime is absent at {bundled_path:?}.\n\
             It is a gitignored build artifact; stage it with\n\
             \n    ./scripts/stage-libmpv-macos.sh\n\
             \n\
             which needs a local libmpv build first (scripts/build-libmpv-macos.sh).\n\
             CI cannot do this, so CI skips this test explicitly rather than\n\
             letting it pass without executing."
        );
        let lib = unsafe { libloading::Library::new(&bundled_path) }
            .expect("bundled libmpv.dylib must be loadable via dlopen");
        let _fn: unsafe extern "C" fn() -> *mut std::ffi::c_void = unsafe {
            *lib.get::<unsafe extern "C" fn() -> *mut std::ffi::c_void>(b"mpv_create\0")
                .expect("mpv_create symbol must resolve from bundled libmpv")
        };
        // If we reach here, the library loaded and the symbol resolved.
        // (mpv_create itself requires a real process — we just verify the
        //  dylib object resolves correctly.)
    }

    #[test]
    fn unavailable_player_cannot_claim_playing() {
        // Simulate a failed native-surface attach: the player is marked
        // unavailable because libmpv could not be loaded. Every playback
        // command must fail loudly instead of silently claiming success.
        let mut player = MpvPlayer::new();
        player.unavailable = true;
        player.snapshot.state = PlayerState::Error;
        player.snapshot.error_message = Some("libmpv could not be loaded".to_string());
        player.loaded_path = Some(std::path::PathBuf::from("/fake/movie.mp4"));

        assert!(matches!(player.play(), Err(PlayerError::LibMpvUnavailable)));
        assert!(matches!(
            player.pause(),
            Err(PlayerError::LibMpvUnavailable)
        ));
        assert!(matches!(
            player.seek(10_000),
            Err(PlayerError::LibMpvUnavailable)
        ));
        assert!(matches!(
            player.open(std::path::Path::new("/fake/movie.mp4")),
            Err(PlayerError::LibMpvUnavailable)
        ));
        assert_eq!(player.snapshot().state, PlayerState::Error);
        assert_eq!(
            player.snapshot().error_message.as_deref(),
            Some("libmpv could not be loaded")
        );
    }
}
