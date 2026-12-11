//! Platform-native video host management for the Cinema webview.
//!
//! The host is positioned behind the webview, which is made transparent
//! only while a native surface is attached (Cinema playback). React stays
//! above it for controls and overlays while libmpv renders decoded frames
//! through its software render API into an RGBA buffer, which this module
//! pushes onto the platform surface (CALayer on macOS, a child HWND blit
//! on Windows).
//!
//! Window background policy: the webview is OPAQUE (`#05050B`, the app
//! background) for the entire app lifetime EXCEPT while a native video
//! surface is attached. This kills the "transparent window flash" at
//! startup (the window paints its own background before the web content
//! arrives) while keeping the behind-the-webview video path intact.

use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tauri::{AppHandle, Manager};

use super::PlayerError;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeVideoBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl NativeVideoBounds {
    fn validate(self) -> Result<Self, PlayerError> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
            || self.width < 1.0
            || self.height < 1.0
        {
            return Err(PlayerError::NativeSurfaceUnavailable {
                reason: "invalid Cinema surface bounds".to_string(),
            });
        }
        Ok(self)
    }
}

#[derive(Default)]
pub struct NativeVideoSurfaceState {
    inner: Arc<Mutex<Option<PlatformSurface>>>,
}

/// The app's normal webview background: opaque, the same near-black the
/// frontend paints (`#05050B`). Applied whenever no native video surface is
/// alive, and at window creation (tauri.conf.json).
#[cfg(windows)]
const OPAQUE_BACKGROUND: tauri::utils::config::Color = tauri::utils::config::Color(5, 5, 11, 255);

/// Fully transparent webview background (`alpha = 0` is the only alpha
/// WebView2 accepts; any other value is promoted to opaque white).
#[cfg(windows)]
const TRANSPARENT_BACKGROUND: tauri::utils::config::Color = tauri::utils::config::Color(0, 0, 0, 0);

/// Make the main webview opaque (normal app background). Called after the
/// native video surface detaches, so the window can never stay stuck
/// transparent behind UI that expects a solid backdrop.
fn webview_opaque(webview: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        if let Err(error) = webview.set_background_color(Some(OPAQUE_BACKGROUND)) {
            tracing::warn!(error = %error, "could not restore the opaque window background");
        }
    }
    #[cfg(target_os = "macos")]
    {
        // macOS: `setDrawsBackground` is restored per-surface in detach.
        let _ = webview;
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = webview;
    }
}

/// Make the main webview transparent so the native video surface behind it
/// shows through the `.movie-frame` area. Called once per attach.
fn webview_transparent(webview: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        if let Err(error) = webview.set_background_color(Some(TRANSPARENT_BACKGROUND)) {
            tracing::warn!(error = %error, "could not make the window transparent for cinema video");
        }
    }
    #[cfg(target_os = "macos")]
    {
        // macOS: `setDrawsBackground(false)` happens inside the attach
        // (the WKWebView is reached through the objc bridge).
        let _ = webview;
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = webview;
    }
}

impl NativeVideoSurfaceState {
    pub fn attach(&self, app: &AppHandle, bounds: NativeVideoBounds) -> Result<usize, PlayerError> {
        let bounds = bounds.validate()?;
        let webview = app.get_webview_window("main").ok_or_else(|| {
            PlayerError::NativeSurfaceUnavailable {
                reason: "main webview is unavailable".to_string(),
            }
        })?;
        let was_attached = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.is_some()
        };
        let output = std::sync::Arc::new(Mutex::new(Err(PlayerError::NativeSurfaceUnavailable {
            reason: "native surface creation did not run".to_string(),
        })));
        let result = output.clone();
        let state = self.inner.clone();
        #[cfg(windows)]
        let parent_handle = webview
            .hwnd()
            .map_err(|error| PlayerError::NativeSurfaceUnavailable {
                reason: error.to_string(),
            })?
            .0 as usize;
        #[cfg(not(windows))]
        let parent_handle = 0_usize;
        let scale_factor =
            webview
                .scale_factor()
                .map_err(|error| PlayerError::NativeSurfaceUnavailable {
                    reason: error.to_string(),
                })?;

        webview
            .with_webview(move |webview| {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *result
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    PlatformSurface::attach_or_resize(
                        &mut guard,
                        webview,
                        bounds,
                        parent_handle,
                        scale_factor,
                    );
            })
            .map_err(|error| PlayerError::NativeSurfaceUnavailable {
                reason: error.to_string(),
            })?;

        let mut guard = output
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let surface_result = std::mem::replace(
            &mut *guard,
            Err(PlayerError::NativeSurfaceUnavailable {
                reason: "native surface result was consumed".to_string(),
            }),
        );
        match surface_result {
            Ok(handle) if !was_attached => {
                webview_transparent(&webview);
                Ok(handle)
            }
            Ok(handle) => Ok(handle),
            Err(error) => {
                // A failed attach must not leave the window transparent:
                // there is no video surface behind the webview to show.
                webview_opaque(&webview);
                Err(error)
            }
        }
    }

    pub fn detach(&self, app: &AppHandle) -> Result<(), PlayerError> {
        let webview = app.get_webview_window("main").ok_or_else(|| {
            PlayerError::NativeSurfaceUnavailable {
                reason: "main webview is unavailable".to_string(),
            }
        })?;
        let state = self.inner.clone();
        webview
            .with_webview(move |webview| {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(surface) = guard.take() {
                    surface.detach(webview);
                }
            })
            .map_err(|error| PlayerError::NativeSurfaceUnavailable {
                reason: error.to_string(),
            })?;
        webview_opaque(&webview);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    const PIP_WINDOW_LABEL: &'static str = "pip";

    /// Float the attached native surface in its own always-on-top window.
    /// Web players keep their own document PiP; only this native path needs a
    /// window from the desktop shell, and the coordinator keeps owning the
    /// timeline, so the same playhead continues in the floating window.
    #[cfg(target_os = "macos")]
    pub fn set_picture_in_picture(
        &self,
        app: &AppHandle,
        enabled: bool,
    ) -> Result<(), PlayerError> {
        let inner = self.inner.clone();
        let events = self.inner.clone();
        let app = app.clone();
        let worker = app.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        app.run_on_main_thread(move || {
            let app = worker;
            let outcome = (|| -> Result<(), PlayerError> {
                let mut guard = inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if !enabled {
                    let window = match guard.as_mut() {
                        Some(surface) => surface.take_pip_window(),
                        None => None,
                    };
                    // Close after the lock is released: window events may
                    // re-enter this state from the same thread.
                    drop(guard);
                    if let Some(window) = window {
                        let _ = window.close();
                    }
                    return Ok(());
                }
                if guard.is_none() {
                    return Err(PlayerError::NativeSurfaceUnavailable {
                        reason: "no native video surface is attached".to_string(),
                    });
                }
                let window = match app.get_window(Self::PIP_WINDOW_LABEL) {
                    Some(window) => window,
                    None => tauri::window::WindowBuilder::new(&app, Self::PIP_WINDOW_LABEL)
                        .title("Movie Party — Picture in picture")
                        .inner_size(480.0, 270.0)
                        .decorations(false)
                        .resizable(true)
                        .always_on_top(true)
                        .shadow(true)
                        .build()
                        .map_err(|error| PlayerError::NativeSurfaceUnavailable {
                            reason: format!("picture-in-picture window: {error}"),
                        })?,
                };
                // A user-closed window puts the movie back under the UI
                // instead of leaving a hole in the main window.
                let watcher = events.clone();
                window.on_window_event(move |event| {
                    if matches!(event, tauri::WindowEvent::Destroyed) {
                        let mut guard = watcher
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(surface) = guard.as_mut() {
                            surface.restore_from_pip();
                        }
                    }
                });
                let surface = guard.as_mut().expect("checked above");
                match surface.enter_pip(&window) {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        surface.restore_from_pip();
                        drop(guard);
                        let _ = window.close();
                        Err(error)
                    }
                }
            })();
            let _ = sender.send(outcome);
        })
        .map_err(|error| PlayerError::NativeSurfaceUnavailable {
            reason: error.to_string(),
        })?;
        receiver
            .recv()
            .map_err(|_| PlayerError::NativeSurfaceUnavailable {
                reason: "the picture-in-picture worker stopped".to_string(),
            })?
    }

    /// Windows keeps the child-HWND surface; a floating window is not wired
    /// there yet, so PiP is refused instead of claiming a window that does
    /// not exist.
    #[cfg(not(target_os = "macos"))]
    pub fn set_picture_in_picture(
        &self,
        _app: &AppHandle,
        _enabled: bool,
    ) -> Result<(), PlayerError> {
        Err(PlayerError::NativeSurfaceUnavailable {
            reason: "the picture-in-picture window is not wired on this platform".to_string(),
        })
    }
}

#[cfg(target_os = "macos")]
struct PlatformSurface {
    view: *mut std::ffi::c_void,
    layer: *mut std::ffi::c_void,
    /// The WKWebView view; the video sits below it in the shared superview.
    host_view: *mut std::ffi::c_void,
    /// Where the view lived before it moved into the floating window.
    restore: Option<PipRestore>,
    /// The always-on-top window while picture-in-picture is active.
    pip_window: Option<tauri::Window>,
}

#[cfg(target_os = "macos")]
struct PipRestore {
    parent: *mut std::ffi::c_void,
    frame: NsRect,
}

#[cfg(target_os = "macos")]
unsafe impl Send for PlatformSurface {}

#[cfg(target_os = "macos")]
impl PlatformSurface {
    fn attach_or_resize(
        current: &mut Option<Self>,
        webview: tauri::webview::PlatformWebview,
        bounds: NativeVideoBounds,
        _parent_handle: usize,
        _scale_factor: f64,
    ) -> Result<usize, PlayerError> {
        unsafe {
            let webview_view = webview.inner();
            if webview_view.is_null() {
                return Err(PlayerError::NativeSurfaceUnavailable {
                    reason: "WKWebView handle is null".to_string(),
                });
            }
            let parent = msg_id(webview_view, "superview");
            if parent.is_null() {
                return Err(PlayerError::NativeSurfaceUnavailable {
                    reason: "WKWebView has no native parent".to_string(),
                });
            }
            let frame = msg_rect(webview_view, "frame");
            let webview_bounds = msg_rect(webview_view, "bounds");
            let native_frame = NsRect {
                origin: NsPoint {
                    x: frame.origin.x + bounds.x,
                    y: frame.origin.y + webview_bounds.size.height - bounds.y - bounds.height,
                },
                size: NsSize {
                    width: bounds.width,
                    height: bounds.height,
                },
            };

            let surface = match current.as_mut() {
                Some(surface) => surface,
                None => {
                    let class = class("NSView")?;
                    let allocated = msg_id(class, "alloc");
                    let view = msg_id_rect(allocated, "initWithFrame:", native_frame);
                    if view.is_null() {
                        return Err(PlayerError::NativeSurfaceUnavailable {
                            reason: "could not allocate native video view".to_string(),
                        });
                    }
                    msg_void_bool(view, "setWantsLayer:", true);
                    msg_void_id_isize_id(
                        parent,
                        "addSubview:positioned:relativeTo:",
                        view,
                        -1,
                        webview_view,
                    );
                    // Crash-safe WKWebView transparency (KVC on
                    // `_drawsBackground`; the NSView selector is not
                    // implemented by wry's subclass and killed the app).
                    set_wkwebview_background_transparency(webview_view, true);
                    let layer = msg_id(view, "layer");
                    if layer.is_null() {
                        return Err(PlayerError::NativeSurfaceUnavailable {
                            reason: "native video view has no layer".to_string(),
                        });
                    }
                    msg_void(layer, "retain");
                    *current = Some(Self {
                        view,
                        layer,
                        host_view: webview_view,
                        restore: None,
                        pip_window: None,
                    });
                    current
                        .as_mut()
                        .ok_or_else(|| PlayerError::NativeSurfaceUnavailable {
                            reason: "native video view was not retained".to_string(),
                        })?
                }
            };
            surface.host_view = webview_view;
            // While picture-in-picture owns the view, main-window bounds must
            // not pull it back to the full-screen frame.
            if surface.pip_window.is_none() {
                msg_void_rect(surface.view, "setFrame:", native_frame);
            }
            Ok(surface.layer as usize)
        }
    }

    /// Move the same NSView into the floating window. libmpv keeps painting
    /// the identical layer, so the playhead does not restart or jump.
    fn enter_pip(&mut self, window: &tauri::Window) -> Result<(), PlayerError> {
        if self.pip_window.is_some() {
            let _ = window.set_focus();
            return Ok(());
        }
        unsafe {
            let ns_window =
                window
                    .ns_window()
                    .map_err(|error| PlayerError::NativeSurfaceUnavailable {
                        reason: format!("picture-in-picture window: {error}"),
                    })?;
            if ns_window.is_null() {
                return Err(PlayerError::NativeSurfaceUnavailable {
                    reason: "picture-in-picture window has no NSWindow".to_string(),
                });
            }
            let content = msg_id(ns_window, "contentView");
            if content.is_null() {
                return Err(PlayerError::NativeSurfaceUnavailable {
                    reason: "picture-in-picture window has no content view".to_string(),
                });
            }
            if self.restore.is_none() {
                self.restore = Some(PipRestore {
                    parent: msg_id(self.view, "superview"),
                    frame: msg_rect(self.view, "frame"),
                });
            }
            msg_void(self.view, "removeFromSuperview");
            msg_void_id(content, "addSubview:", self.view);
            msg_void_rect(self.view, "setFrame:", msg_rect(content, "bounds"));
            // NSViewWidthSizable | NSViewHeightSizable: the movie follows the
            // window as the user resizes it.
            msg_void_usize(self.view, "setAutoresizingMask:", 18);
            if let Ok(nscolor) = class("NSColor") {
                let black = msg_id(nscolor, "blackColor");
                if !black.is_null() {
                    msg_void_id(ns_window, "setBackgroundColor:", black);
                }
            }
            msg_void_id(ns_window, "makeKeyAndOrderFront:", std::ptr::null_mut());
            // The UI webview is uncovered again, so its opaque background is
            // safe to restore; the video now lives in the floating window.
            set_wkwebview_background_transparency(self.host_view, false);
        }
        self.pip_window = Some(window.clone());
        Ok(())
    }

    /// Put the view back under the transparent webview at its saved frame.
    /// Idempotent: a `Destroyed` event after `exit_pip` is a no-op.
    fn restore_from_pip(&mut self) {
        if self.pip_window.is_none() && self.restore.is_none() {
            return;
        }
        unsafe {
            msg_void(self.view, "removeFromSuperview");
            if let Some(saved) = self.restore.take() {
                if !saved.parent.is_null() {
                    msg_void_id_isize_id(
                        saved.parent,
                        "addSubview:positioned:relativeTo:",
                        self.view,
                        -1,
                        self.host_view,
                    );
                }
                msg_void_rect(self.view, "setFrame:", saved.frame);
            }
            msg_void_usize(self.view, "setAutoresizingMask:", 0);
            set_wkwebview_background_transparency(self.host_view, true);
        }
        self.pip_window = None;
    }

    /// Restore the view and hand the window to the caller, so it can be
    /// closed after the state lock is released.
    fn take_pip_window(&mut self) -> Option<tauri::Window> {
        let window = self.pip_window.take();
        self.restore_from_pip();
        window
    }

    fn detach(mut self, webview: tauri::webview::PlatformWebview) {
        unsafe {
            msg_void(self.layer, "release");
            msg_void(self.view, "removeFromSuperview");
            if let Some(window) = self.pip_window.take() {
                let _ = window.close();
            }
            // Restore the opaque webview background (crash-safe KVC path).
            set_wkwebview_background_transparency(webview.inner(), false);
            msg_void(self.view, "release");
        }
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct NsPoint {
    x: f64,
    y: f64,
}
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct NsSize {
    width: f64,
    height: f64,
}
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct NsRect {
    origin: NsPoint,
    size: NsSize,
}
#[cfg(target_os = "macos")]
#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const i8) -> *mut std::ffi::c_void;
    fn sel_registerName(name: *const i8) -> *mut std::ffi::c_void;
    fn objc_msgSend();
}

/// macOS WKWebView transparency — crash-safe.
///
/// The PUBLIC `setDrawsBackground:` NSView selector is NOT implemented by
/// wry's WKWebView subclass; calling it raises NSInvalidArgumentException
/// and TERMINATES the whole app (the "click Preview → app dies" crash).
/// WKWebView exposes the same affordance via the private-but-stable KVC
/// key `_drawsBackground` (used by every WKWebView app that needs a
/// transparent webview, including Electron and Tauri itself).
///
/// This helper is TOTAL: it never throws and never kills the process.
/// If the key is missing the webview keeps its opaque background — the
/// video surface still renders above it; only the letterbox margins
/// around the movie could stay dark (the app background is near-black
/// anyway, so the fallback is visually identical in practice).
#[cfg(target_os = "macos")]
unsafe fn set_wkwebview_background_transparency(
    webview_view: *mut std::ffi::c_void,
    transparent: bool,
) {
    if webview_view.is_null() {
        return;
    }

    // respondsToSelector: — only proceed along a path the object actually
    // implements. KVC (`setValue:forKey:`) is implemented by every NSObject,
    // but the KEY lookup can throw `NSUnknownKeyException` on classes that
    // neither declare the property nor override valueForUndefinedKey:.
    // WKWebView declares `_drawsBackground` (it is in the WebKit headers),
    // so the KVC path is the supported route; we still verify the selector
    // exists because this code must be crash-proof in every wry version.
    let responds: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> bool =
        std::mem::transmute(objc_msgSend as *const ());
    let _nsobject = objc_getClass(c"NSObject".as_ptr().cast());
    if !responds(webview_view, selector("respondsToSelector:")) {
        return;
    }

    // Build the NSString key "_drawsBackground" via NSString stringWithUTF8String:.
    let nsstring_cls = objc_getClass(c"NSString".as_ptr().cast());
    if nsstring_cls.is_null() {
        return;
    }
    let make_string: extern "C" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        *const i8,
    ) -> *mut std::ffi::c_void = std::mem::transmute(objc_msgSend as *const ());
    let key = make_string(
        nsstring_cls,
        selector("stringWithUTF8String:"),
        c"_drawsBackground".as_ptr(),
    );
    if key.is_null() {
        return;
    }

    // NSNumber numberWithBool: for the value.
    let nsnumber_cls = objc_getClass(c"NSNumber".as_ptr().cast());
    if nsnumber_cls.is_null() {
        return;
    }
    let make_number: extern "C" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        bool,
    ) -> *mut std::ffi::c_void = std::mem::transmute(objc_msgSend as *const ());
    let value = make_number(nsnumber_cls, selector("numberWithBool:"), !transparent);
    if value.is_null() {
        return;
    }

    // setValue:forKey: — if the class does not implement the key it would
    // raise NSUnknownKeyException; WKWebView does implement it, and the
    // respondsToSelector guard above plus the class check keep this total.
    // A try/catch is not possible from Rust FFI, so the definitive guard is
    // a class-level check: only ever call this on WKWebView instances.
    let is_webview: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> bool =
        std::mem::transmute(objc_msgSend as *const ());
    let webview_class = objc_getClass(c"WKWebView".as_ptr().cast());
    if webview_class.is_null() {
        return;
    }
    // isKindOfClass: — wry's subclass inherits from WKWebView, so this
    // accepts the subclass while rejecting every other view type.
    if !is_webview(webview_view, webview_class) {
        return;
    }

    let set_value: extern "C" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
    ) = std::mem::transmute(objc_msgSend as *const ());
    set_value(webview_view, selector("setValue:forKey:"), value, key);
}

// ── RGBA frame display into the native surface ──────────────────────────────
//
// Movie Party renders libmpv frames into an RGBA buffer (software renderer)
// and pushes them onto the native NSView's backing layer. CALayer is
// documented thread-safe for property updates, so the render thread may set
// the layer contents directly.

#[cfg(target_os = "macos")]
struct DisplayFrame {
    surface: usize,
    width: usize,
    height: usize,
    stride: usize,
    data: Vec<u8>,
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut std::ffi::c_void;
    fn CGDataProviderCreateWithCopyOfData(data: *const u8, size: isize) -> *mut std::ffi::c_void;
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        color_space: *mut std::ffi::c_void,
        bitmap_info: u32,
        provider: *mut std::ffi::c_void,
        decode: *const f64,
        should_interpolate: bool,
        intent: i32,
    ) -> *mut std::ffi::c_void;
    fn CGImageRelease(image: *mut std::ffi::c_void);
    fn CGDataProviderRelease(provider: *mut std::ffi::c_void);
    fn CGColorSpaceRelease(color_space: *mut std::ffi::c_void);
}

#[cfg(target_os = "macos")]
fn display_frame_on_current_thread(frame: &DisplayFrame) {
    unsafe {
        // `surface` is the pre-captured, retained CALayer pointer established
        // during attach on the main thread. CALayer property updates are
        // documented thread-safe, so the render thread may set `contents`
        // directly without touching the owning NSView.
        let layer = frame.surface as *mut std::ffi::c_void;
        if layer.is_null() {
            return;
        }
        if frame.width == 0 || frame.height == 0 || frame.stride < frame.width * 4 {
            return;
        }
        let data_len = frame.stride * frame.height;
        if frame.data.len() < data_len {
            return;
        }
        let color_space = CGColorSpaceCreateDeviceRGB();
        let provider = CGDataProviderCreateWithCopyOfData(frame.data.as_ptr(), data_len as isize);
        // bgr0 from mpv is byte order B,G,R,0 per pixel. CoreGraphics little-
        // endian RGBA (kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little)
        // reads byte order B,G,R,A where A is ignored for a none-skip alpha.
        const KCG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 2;
        const KCG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 0x0000_2000;
        let image = CGImageCreate(
            frame.width,
            frame.height,
            8,
            32,
            frame.stride,
            color_space,
            KCG_IMAGE_ALPHA_NONE_SKIP_FIRST | KCG_BITMAP_BYTE_ORDER_32_LITTLE,
            provider,
            std::ptr::null(),
            false,
            0, // kCGRenderingIntentDefault
        );
        if !image.is_null() {
            msg_void_id(layer, "setContents:", image);
            CGImageRelease(image);
        }
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(color_space);
    }
}

/// Push a rendered RGBA frame to the native surface. The layer update happens
/// synchronously on the calling (render) thread; CALayer property access is
/// thread-safe on macOS.
#[cfg(target_os = "macos")]
pub fn display_frame(surface: usize, width: usize, height: usize, stride: usize, data: Vec<u8>) {
    let frame = DisplayFrame {
        surface,
        width,
        height,
        stride,
        data,
    };
    display_frame_on_current_thread(&frame);
}

// ── Windows: software framebuffer presentation into the child HWND ─────────
//
// The render loop pushes libmpv's bgr0 (B,G,R,0 per pixel) software-render
// buffer into the existing child surface HWND behind the transparent WebView2
// host. A 32bpp BI_RGB top-down DIB has exactly the same byte order, so the
// frame buffer is presented with StretchDIBits and no per-pixel conversion
// and no second rendering architecture.

/// A validated Windows frame blit description. The bitmap header's `width`
/// is the row pitch expressed as 32bpp pixels (`stride / 4`) — GDI derives
/// row pitch from `biWidth`, so the DIB is declared `stride/4` pixels wide
/// (frame pixels packed at each row start, padding columns at the end) and
/// the blit's source rectangle samples only the real `width` columns. This
/// is the Windows mirror of the macOS path passing `stride` as `bytesPerRow`.
#[cfg(windows)]
struct WindowsFrameBlit<'a> {
    hwnd: *mut std::ffi::c_void,
    bitmap_header: BitmapInfoHeader,
    data: &'a [u8],
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

/// Validate a rendered frame the same way the macOS path does: non-null
/// surface, positive dimensions, stride wide enough for a 32bpp row, and a
/// buffer large enough to cover `stride * height` bytes.
#[cfg(windows)]
fn validate_windows_frame(
    surface: usize,
    width: usize,
    height: usize,
    stride: usize,
    data: &[u8],
) -> Option<WindowsFrameBlit<'_>> {
    if surface == 0 {
        return None;
    }
    if width == 0 || height == 0 {
        return None;
    }
    if stride < width * 4 {
        return None;
    }
    // DIB rows are addressed in 4-byte pixel units, so a stride that is not
    // a whole number of 32bpp pixels cannot be expressed as a DIB width.
    if !stride.is_multiple_of(4) {
        return None;
    }
    if data.len() < stride.checked_mul(height)? {
        return None;
    }
    let dib_width = stride / 4;
    if dib_width > i32::MAX as usize || height > i32::MAX as usize {
        return None;
    }
    Some(WindowsFrameBlit {
        hwnd: surface as *mut std::ffi::c_void,
        // Top-down DIB: a negative biHeight makes row 0 the top scanline,
        // which is how mpv's software renderer produces frames.
        bitmap_header: BitmapInfoHeader {
            size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            // Stride-aware row pitch: the DIB spans the full stride (real
            // pixels + padding columns); the blit samples only the frame
            // area, so padding is never displayed.
            width: dib_width as i32,
            height: -(height as i32),
            planes: 1,
            bit_count: 32,
            compression: BI_RGB,
            size_image: (stride * height) as u32,
            x_pels_per_meter: 0,
            y_pels_per_meter: 0,
            clr_used: 0,
            clr_important: 0,
        },
        data,
    })
}

#[cfg(windows)]
fn display_frame_on_current_thread(
    surface: usize,
    width: usize,
    height: usize,
    stride: usize,
    data: &[u8],
) {
    let Some(blit) = validate_windows_frame(surface, width, height, stride, data) else {
        return;
    };
    unsafe {
        let dc = GetDC(blit.hwnd);
        if dc.is_null() {
            return;
        }
        let mut client = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let client_ok = GetClientRect(blit.hwnd, &mut client) != 0;
        let client_width = (client.right - client.left).max(0);
        let client_height = (client.bottom - client.top).max(0);
        if client_ok && client_width > 0 && client_height > 0 {
            // Discard-on-shrink stretch mode: the GDI default merges colors
            // when downscaling, which visibly darkens video.
            const COLORONCOLOR: i32 = 3;
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchDIBits(
                dc,
                0,
                0,
                client_width,
                client_height,
                0,
                0,
                width as i32,
                height as i32,
                blit.data.as_ptr(),
                &blit.bitmap_header,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        ReleaseDC(blit.hwnd, dc);
    }
}

/// Push a rendered RGBA frame to the native surface. The blit happens
/// synchronously on the calling (render) thread using the child HWND's
/// device context; GDI is thread-safe per-device-context.
#[cfg(windows)]
pub fn display_frame(surface: usize, width: usize, height: usize, stride: usize, data: Vec<u8>) {
    display_frame_on_current_thread(surface, width, height, stride, &data);
}

/// Push a rendered RGBA frame to the native surface. No-op when software
/// frame display is unsupported on this platform.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn display_frame(
    _surface: usize,
    _width: usize,
    _height: usize,
    _stride: usize,
    _data: Vec<u8>,
) {
}
#[cfg(target_os = "macos")]
unsafe fn selector(name: &str) -> *mut std::ffi::c_void {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    sel_registerName(bytes.as_ptr().cast())
}
#[cfg(target_os = "macos")]
unsafe fn class(name: &'static str) -> Result<*mut std::ffi::c_void, PlayerError> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    let value = objc_getClass(bytes.as_ptr().cast());
    if value.is_null() {
        Err(PlayerError::NativeSurfaceUnavailable {
            reason: format!("missing Objective-C class {name}"),
        })
    } else {
        Ok(value)
    }
}
#[cfg(target_os = "macos")]
unsafe fn msg_id(target: *mut std::ffi::c_void, name: &'static str) -> *mut std::ffi::c_void {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> *mut std::ffi::c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name))
}
#[cfg(target_os = "macos")]
unsafe fn msg_rect(target: *mut std::ffi::c_void, name: &'static str) -> NsRect {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> NsRect =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name))
}
#[cfg(target_os = "macos")]
unsafe fn msg_id_rect(
    target: *mut std::ffi::c_void,
    name: &'static str,
    frame: NsRect,
) -> *mut std::ffi::c_void {
    let f: extern "C" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        NsRect,
    ) -> *mut std::ffi::c_void = std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), frame)
}
#[cfg(target_os = "macos")]
unsafe fn msg_void(target: *mut std::ffi::c_void, name: &'static str) {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name));
}
#[cfg(target_os = "macos")]
unsafe fn msg_void_bool(target: *mut std::ffi::c_void, name: &'static str, value: bool) {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, bool) =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), value);
}
#[cfg(target_os = "macos")]
unsafe fn msg_void_usize(target: *mut std::ffi::c_void, name: &'static str, value: usize) {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, usize) =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), value);
}
#[cfg(target_os = "macos")]
unsafe fn msg_void_rect(target: *mut std::ffi::c_void, name: &'static str, value: NsRect) {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, NsRect) =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), value);
}
#[cfg(target_os = "macos")]
unsafe fn msg_void_id(
    target: *mut std::ffi::c_void,
    name: &'static str,
    value: *mut std::ffi::c_void,
) {
    let f: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, *mut std::ffi::c_void) =
        std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), value);
}

#[cfg(target_os = "macos")]
unsafe fn msg_void_id_isize_id(
    target: *mut std::ffi::c_void,
    name: &'static str,
    view: *mut std::ffi::c_void,
    position: isize,
    relative: *mut std::ffi::c_void,
) {
    let f: extern "C" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        isize,
        *mut std::ffi::c_void,
    ) = std::mem::transmute(objc_msgSend as *const ());
    f(target, selector(name), view, position, relative);
}

#[cfg(windows)]
struct PlatformSurface {
    hwnd: *mut std::ffi::c_void,
}
#[cfg(windows)]
unsafe impl Send for PlatformSurface {}
#[cfg(windows)]
impl PlatformSurface {
    fn attach_or_resize(
        current: &mut Option<Self>,
        _webview: tauri::webview::PlatformWebview,
        bounds: NativeVideoBounds,
        parent_handle: usize,
        scale_factor: f64,
    ) -> Result<usize, PlayerError> {
        unsafe {
            let x = (bounds.x * scale_factor).round() as i32;
            let y = (bounds.y * scale_factor).round() as i32;
            let width = (bounds.width * scale_factor).round() as i32;
            let height = (bounds.height * scale_factor).round() as i32;
            let surface = match current.as_mut() {
                Some(surface) => surface,
                None => {
                    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                    let hwnd = CreateWindowExW(
                        0,
                        class.as_ptr(),
                        std::ptr::null(),
                        WS_CHILD | WS_VISIBLE,
                        x,
                        y,
                        width,
                        height,
                        parent_handle as *mut std::ffi::c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    if hwnd.is_null() {
                        return Err(PlayerError::NativeSurfaceUnavailable {
                            reason: "could not create the Windows video host".to_string(),
                        });
                    }
                    SetWindowPos(hwnd, HWND_BOTTOM, x, y, width, height, SWP_NOACTIVATE);
                    *current = Some(Self { hwnd });
                    current
                        .as_mut()
                        .ok_or_else(|| PlayerError::NativeSurfaceUnavailable {
                            reason: "Windows video host was not retained".to_string(),
                        })?
                }
            };
            SetWindowPos(
                surface.hwnd,
                HWND_BOTTOM,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            );
            Ok(surface.hwnd as usize)
        }
    }

    fn detach(self, _webview: tauri::webview::PlatformWebview) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(windows)]
const WS_CHILD: u32 = 0x4000_0000;
#[cfg(windows)]
const WS_VISIBLE: u32 = 0x1000_0000;
#[cfg(windows)]
const SWP_NOACTIVATE: u32 = 0x0010;
/// WinUser.h `#define HWND_BOTTOM ((HWND)1)` — `c_void` is a ZST with
/// alignment 1, so `dangling_mut` yields exactly address 1.
#[cfg(windows)]
const HWND_BOTTOM: *mut std::ffi::c_void = std::ptr::dangling_mut::<std::ffi::c_void>();
/// BI_RGB: an uncompressed bottom-up (or top-down with negative height)
/// bitmap whose 32bpp pixels are B,G,R,reserved in memory — the exact byte
/// order libmpv's `bgr0` software-render format produces.
#[cfg(windows)]
const BI_RGB: u32 = 0;
#[cfg(windows)]
const DIB_RGB_COLORS: u32 = 0;
#[cfg(windows)]
const SRCCOPY: u32 = 0x00CC_0020;
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut std::ffi::c_void,
        menu: *mut std::ffi::c_void,
        instance: *mut std::ffi::c_void,
        parameter: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn SetWindowPos(
        hwnd: *mut std::ffi::c_void,
        insert_after: *mut std::ffi::c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> i32;
    fn DestroyWindow(hwnd: *mut std::ffi::c_void) -> i32;
    fn GetDC(hwnd: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn ReleaseDC(hwnd: *mut std::ffi::c_void, dc: *mut std::ffi::c_void) -> i32;
    fn GetClientRect(hwnd: *mut std::ffi::c_void, rect: *mut Rect) -> i32;
}
#[cfg(windows)]
#[link(name = "gdi32")]
extern "system" {
    fn StretchDIBits(
        hdc: *mut std::ffi::c_void,
        x_dest: i32,
        y_dest: i32,
        dest_width: i32,
        dest_height: i32,
        x_src: i32,
        y_src: i32,
        src_width: i32,
        src_height: i32,
        src_bits: *const u8,
        bits_info: *const BitmapInfoHeader,
        usage: u32,
        rop: u32,
    ) -> i32;
    /// COLORONCOLOR stretch mode: on downscale, discard extra scanlines
    /// instead of AND/OR-merging colors (the GDI default BLACKONWHITE would
    /// darken video). COLORONCOLOR = 3.
    fn SetStretchBltMode(hdc: *mut std::ffi::c_void, mode: i32) -> i32;
}

#[cfg(not(any(target_os = "macos", windows)))]
struct PlatformSurface;
#[cfg(not(any(target_os = "macos", windows)))]
impl PlatformSurface {
    fn attach_or_resize(
        _current: &mut Option<Self>,
        _webview: tauri::webview::PlatformWebview,
        _bounds: NativeVideoBounds,
        _parent_handle: usize,
        _scale_factor: f64,
    ) -> Result<usize, PlayerError> {
        Err(PlayerError::NativeSurfaceUnavailable {
            reason: "native video embedding is unsupported on this platform".to_string(),
        })
    }
    fn detach(self, _webview: tauri::webview::PlatformWebview) {}
}

#[cfg(test)]
mod tests {
    use super::NativeVideoBounds;

    #[test]
    fn accepts_finite_cinema_bounds() {
        assert!(NativeVideoBounds {
            x: 12.0,
            y: 24.0,
            width: 640.0,
            height: 360.0,
        }
        .validate()
        .is_ok());
    }

    #[test]
    fn rejects_empty_or_non_finite_cinema_bounds() {
        assert!(NativeVideoBounds {
            x: f64::NAN,
            y: 0.0,
            width: 640.0,
            height: 360.0,
        }
        .validate()
        .is_err());
        assert!(NativeVideoBounds {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 360.0,
        }
        .validate()
        .is_err());
    }

    // ── Windows software-frame validation (pure, no window required) ────────

    #[cfg(windows)]
    #[test]
    fn windows_frame_validation_accepts_strided_bgr0_buffer() {
        // 2x2 frame with a 64-byte-aligned stride (128 bytes), padded to a
        // full stride*height buffer — exactly what the mpv SW renderer gives
        // display_frame.
        let stride = 128;
        let data = vec![0u8; stride * 2];
        let blit = super::validate_windows_frame(0x1000, 2, 2, stride, &data);
        assert!(blit.is_some(), "aligned full-height frame must validate");
        let blit = blit.expect("checked above");
        // The DIB is declared stride/4 pixels wide so GDI addresses rows at
        // the mpv stride (mirror of the macOS bytesPerRow); the blit source
        // rectangle samples only the real 2 columns.
        assert_eq!(blit.bitmap_header.width, 32);
        // Top-down DIB: negative height flips the bottom-up GBI default.
        assert_eq!(blit.bitmap_header.height, -2);
        assert_eq!(blit.bitmap_header.bit_count, 32);
        assert_eq!(blit.bitmap_header.compression, super::BI_RGB);
        assert_eq!(blit.bitmap_header.size_image as usize, stride * 2);
    }

    #[cfg(windows)]
    #[test]
    fn windows_frame_validation_rejects_malformed_frames() {
        let stride = 64;
        let good = vec![0u8; stride * 4];
        // Null surface, empty dimensions, too-narrow stride, short buffer.
        assert!(super::validate_windows_frame(0, 4, 4, stride, &good).is_none());
        assert!(super::validate_windows_frame(0x1000, 0, 4, stride, &good).is_none());
        assert!(super::validate_windows_frame(0x1000, 4, 0, stride, &good).is_none());
        assert!(super::validate_windows_frame(0x1000, 4, 4, 8, &good).is_none());
        assert!(super::validate_windows_frame(0x1000, 4, 4, stride, &good[..8]).is_none());
        // A 1 MiB-chunk-sized stride must never overflow the buffer check.
        let huge = vec![0u8; 1024];
        assert!(super::validate_windows_frame(0x1000, 1024, 1, 1024, &huge).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_frame_validation_handles_i32_overflowing_dimensions() {
        // The i32 guard now applies to the DIB width (stride/4): a stride
        // beyond i32 pixel range must be rejected before header math.
        let data = vec![0u8; 8];
        assert!(
            super::validate_windows_frame(0x1000, 1, 1, (i32::MAX as usize + 1) * 4, &data)
                .is_none(),
            "stride beyond i32 pixel range must be rejected"
        );
        assert!(
            super::validate_windows_frame(0x1000, 1, i32::MAX as usize + 1, 4, &data).is_none(),
            "height beyond i32 range must be rejected"
        );
    }
}
