//! Adapter registry and capability matrix (M3A).
//!
//! The registry answers two questions and nothing else:
//!
//! 1. *What can this technology actually do?* — [`descriptor`] returns the
//!    declared capabilities, availability and presentation of each adapter.
//!    The matrix is deliberately conservative: it follows what the existing
//!    code and docs already promise (the companion extension is report-only
//!    per `app_runtime/companion.rs::GRANTED_CAPABILITIES`; provider pages
//!    have never been observed obeying rate control).
//! 2. *Which adapter backs the current room?* — [`adapter_for_runtime`] maps
//!    the existing `provider.mode` / `provider.provider_id` strings onto a
//!    kind, so the contract can be observed in production without moving a
//!    single command.
//!
//! Adapters are installed as their players come up; the registry never
//! fabricates a player.

use super::adapter::{LibMpvAdapter, PlaybackAdapter, RemoteAdapter};
use super::contract::{AdapterKind, CapabilitySet, PlaybackCapability};
use crate::media::player::LocalPlayer;

/// Whether the adapter behind a kind exists today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterAvailability {
    /// Shipped and used by the current playback path.
    Available,
    /// Contract + scaffolding exist; real plumbing lands in M3B/M3C.
    Scaffolding,
    /// Declared for the contract, not built at all.
    Unavailable(&'static str),
}

/// Declared contract surface of one adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterDescriptor {
    pub kind: AdapterKind,
    pub capabilities: CapabilitySet,
    pub availability: AdapterAvailability,
    /// Where the media is presented (diagnostics/docs only).
    pub presentation: &'static str,
}

/// Capabilities this technology can honestly promise.
///
/// The source of truth is the existing implementation, not ambition:
/// * libmpv (`media/player`) drives a local file end to end — everything.
/// * The YouTube iframe API exposes rate, buffered fraction and state, but
///   no real seekable ranges (only "loaded fraction").
/// * Managed Chromium providers expose position/duration/buffer from their
///   own player UI; rate control is unverified, so it is not claimed.
/// * The companion extension can report position/duration/buffer/readiness and
///   now applies play/pause/seek on the tab's own media element
///   (`GRANTED_CAPABILITIES`), acking by id. It still cannot load a title, set a
///   rate or expose seekable ranges, and a page that refuses is reported as a
///   failed command rather than a delivered one.
/// * A generic HTML5 `<video>` exposes all HTMLMediaElement features, driven by
///   the generic provider adapter over CDP (M3B wired it for generic-link
///   rooms, so it is no longer scaffolding).
pub fn capabilities_for(kind: AdapterKind) -> CapabilitySet {
    use PlaybackCapability as C;
    let capabilities: &[C] = match kind {
        AdapterKind::NativeLibmpv => &C::ALL,
        AdapterKind::YoutubeEmbed => &[
            C::Load,
            C::Unload,
            C::Play,
            C::Pause,
            C::Seek,
            C::SetRate,
            C::ReportPosition,
            C::ReportDuration,
            C::ReportBuffer,
            C::ReportReadiness,
            C::ReportEndOfMedia,
            C::ReportErrors,
        ],
        AdapterKind::ManagedChromium => &[
            C::Load,
            C::Unload,
            C::Play,
            C::Pause,
            C::Seek,
            C::ReportPosition,
            C::ReportDuration,
            C::ReportBuffer,
            C::ReportReadiness,
            C::ReportEndOfMedia,
            C::ReportErrors,
        ],
        AdapterKind::CompanionBrowser => &[
            C::Play,
            C::Pause,
            C::Seek,
            C::ReportPosition,
            C::ReportDuration,
            C::ReportBuffer,
            C::ReportReadiness,
            C::ReportEndOfMedia,
            C::ReportErrors,
        ],
        AdapterKind::GenericWeb => &C::ALL,
        AdapterKind::SafariCompanion => &[
            C::Play,
            C::Pause,
            C::Seek,
            C::ReportPosition,
            C::ReportDuration,
            C::ReportBuffer,
            C::ReportReadiness,
            C::ReportEndOfMedia,
            C::ReportErrors,
        ],
    };
    CapabilitySet::new(capabilities.iter().copied())
}

pub fn descriptor(kind: AdapterKind) -> AdapterDescriptor {
    let (availability, presentation) = match kind {
        AdapterKind::NativeLibmpv => (AdapterAvailability::Available, "native video surface"),
        AdapterKind::YoutubeEmbed => (AdapterAvailability::Available, "embedded iframe player"),
        AdapterKind::ManagedChromium => (AdapterAvailability::Available, "managed Chromium window"),
        AdapterKind::CompanionBrowser => (
            AdapterAvailability::Scaffolding,
            "user's own browser tab via extension",
        ),
        AdapterKind::GenericWeb => (AdapterAvailability::Available, "web <video> element"),
        AdapterKind::SafariCompanion => (
            AdapterAvailability::Scaffolding,
            "Safari companion (packaged web extension)",
        ),
    };
    AdapterDescriptor {
        kind,
        capabilities: capabilities_for(kind),
        availability,
        presentation,
    }
}

pub fn descriptors() -> Vec<AdapterDescriptor> {
    AdapterKind::ALL.into_iter().map(descriptor).collect()
}

/// Map the existing runtime strings onto an adapter kind.
///
/// `provider.mode` is `LOCAL_PERFECT` or `PROVIDER_SYNC`
/// (`app_runtime.rs`); provider ids are the content-module strings
/// (`providers/content.rs`): `youtube`, `netflix`, `prime`, `jiohotstar`.
/// Unknown provider ids stay on the managed browser, which is the only
/// surface that can open them.
pub fn adapter_for_runtime(provider_mode: &str, provider_id: Option<&str>) -> AdapterKind {
    match provider_mode {
        "PROVIDER_SYNC" => match provider_id {
            Some("youtube") => AdapterKind::YoutubeEmbed,
            _ => AdapterKind::ManagedChromium,
        },
        // M3C: a generic link is its own adapter, not a local file and not a
        // subscription provider — it must never fall back to the native view.
        "GENERIC_LINK" => AdapterKind::GenericWeb,
        _ => AdapterKind::NativeLibmpv,
    }
}

/// Live adapters owned by the runtime. One entry per kind; adapters are
/// installed as their players come up, so an uninstalled native slot is
/// simply absent rather than a fake player.
pub struct AdapterRegistry {
    native: Option<Box<dyn PlaybackAdapter + Send>>,
    youtube: RemoteAdapter,
    chromium: RemoteAdapter,
    companion: RemoteAdapter,
    generic_web: RemoteAdapter,
    safari: RemoteAdapter,
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new(|| 0)
    }
}

impl AdapterRegistry {
    pub fn new(now_us: fn() -> u64) -> Self {
        Self {
            native: None,
            youtube: RemoteAdapter::new(AdapterKind::YoutubeEmbed, now_us),
            chromium: RemoteAdapter::new(AdapterKind::ManagedChromium, now_us),
            companion: RemoteAdapter::new(AdapterKind::CompanionBrowser, now_us),
            generic_web: RemoteAdapter::new(AdapterKind::GenericWeb, now_us),
            safari: RemoteAdapter::new(AdapterKind::SafariCompanion, now_us),
        }
    }

    /// Install the libmpv-backed adapter once the runtime has a player
    /// instance (M3B wiring; until then the native slot stays empty).
    pub fn install_native<P>(&mut self, adapter: LibMpvAdapter<P>)
    where
        P: LocalPlayer + Send + Sync + 'static,
    {
        self.native = Some(Box::new(adapter));
    }

    pub fn native_installed(&self) -> bool {
        self.native.is_some()
    }

    pub fn youtube(&mut self) -> &mut RemoteAdapter {
        &mut self.youtube
    }

    pub fn chromium(&mut self) -> &mut RemoteAdapter {
        &mut self.chromium
    }

    pub fn companion(&mut self) -> &mut RemoteAdapter {
        &mut self.companion
    }

    pub fn generic_web(&mut self) -> &mut RemoteAdapter {
        &mut self.generic_web
    }

    pub fn safari(&mut self) -> &mut RemoteAdapter {
        &mut self.safari
    }

    pub fn get(&mut self, kind: AdapterKind) -> Option<&mut dyn PlaybackAdapter> {
        match kind {
            AdapterKind::NativeLibmpv => self
                .native
                .as_mut()
                .map(|adapter| adapter.as_mut() as &mut dyn PlaybackAdapter),
            AdapterKind::YoutubeEmbed => Some(&mut self.youtube),
            AdapterKind::ManagedChromium => Some(&mut self.chromium),
            AdapterKind::CompanionBrowser => Some(&mut self.companion),
            AdapterKind::GenericWeb => Some(&mut self.generic_web),
            AdapterKind::SafariCompanion => Some(&mut self.safari),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::player::{LocalPlayer, PlayerError, PlayerSnapshot};

    #[test]
    fn every_adapter_kind_has_exactly_one_descriptor() {
        let all = descriptors();
        assert_eq!(all.len(), AdapterKind::ALL.len());
        for kind in AdapterKind::ALL {
            assert_eq!(all.iter().filter(|d| d.kind == kind).count(), 1);
        }
    }

    #[test]
    fn capability_matrix_matches_what_the_code_promises() {
        let native = capabilities_for(AdapterKind::NativeLibmpv);
        assert_eq!(native, CapabilitySet::all(), "libmpv drives a local file");

        let youtube = capabilities_for(AdapterKind::YoutubeEmbed);
        assert!(youtube.supports(PlaybackCapability::SetRate));
        assert!(
            !youtube.supports(PlaybackCapability::ReportSeekableRanges),
            "the iframe exposes loaded fraction, not seekable ranges"
        );

        let chromium = capabilities_for(AdapterKind::ManagedChromium);
        assert!(
            !chromium.supports(PlaybackCapability::SetRate),
            "provider rate control has never been verified"
        );
        assert!(chromium.supports(PlaybackCapability::Seek));

        let companion = capabilities_for(AdapterKind::CompanionBrowser);
        assert_eq!(
            companion.iter().collect::<Vec<_>>(),
            vec![
                PlaybackCapability::Play,
                PlaybackCapability::Pause,
                PlaybackCapability::Seek,
                PlaybackCapability::ReportPosition,
                PlaybackCapability::ReportDuration,
                PlaybackCapability::ReportBuffer,
                PlaybackCapability::ReportReadiness,
                PlaybackCapability::ReportEndOfMedia,
                PlaybackCapability::ReportErrors,
            ],
            "the extension applies play/pause/seek on the tab's own media element"
        );
        // Still absent: the extension cannot open a title, change a rate or
        // enumerate seekable ranges, and a page that refuses says so.
        assert!(!companion.supports(PlaybackCapability::Load));
        assert!(!companion.supports(PlaybackCapability::SetRate));
        assert!(!companion.supports(PlaybackCapability::ReportSeekableRanges));

        let safari = capabilities_for(AdapterKind::SafariCompanion);
        assert_eq!(
            safari, companion,
            "Safari runs the same extension core, so it promises the same surface"
        );
    }

    #[test]
    fn availability_is_honest_about_scaffolding_and_future_adapters() {
        assert_eq!(
            descriptor(AdapterKind::NativeLibmpv).availability,
            AdapterAvailability::Available
        );
        // M3B wires generic links through the generic provider adapter, so the
        // route is in use rather than scaffolding.
        assert_eq!(
            descriptor(AdapterKind::GenericWeb).availability,
            AdapterAvailability::Available
        );
        assert_eq!(
            descriptor(AdapterKind::CompanionBrowser).availability,
            AdapterAvailability::Scaffolding
        );
        match descriptor(AdapterKind::SafariCompanion).availability {
            // M7A ships the Safari package and bridge; the pairing path is
            // exercised by tests, not yet by a real two-device run.
            AdapterAvailability::Scaffolding => {}
            other => panic!("Safari must be Scaffolding, got {other:?}"),
        }
    }

    #[test]
    fn runtime_strings_map_to_the_right_adapter() {
        assert_eq!(
            adapter_for_runtime("LOCAL_PERFECT", None),
            AdapterKind::NativeLibmpv
        );
        assert_eq!(
            adapter_for_runtime("PROVIDER_SYNC", Some("youtube")),
            AdapterKind::YoutubeEmbed
        );
        for provider in ["netflix", "prime", "jiohotstar"] {
            assert_eq!(
                adapter_for_runtime("PROVIDER_SYNC", Some(provider)),
                AdapterKind::ManagedChromium
            );
        }
        assert_eq!(
            adapter_for_runtime("PROVIDER_SYNC", None),
            AdapterKind::ManagedChromium
        );
        // M3C: generic playback has no subscription provider identity and must
        // still resolve to a real, commandable adapter.
        assert_eq!(
            adapter_for_runtime("GENERIC_LINK", None),
            AdapterKind::GenericWeb
        );
        assert_eq!(
            adapter_for_runtime("GENERIC_LINK", Some("ignored")),
            AdapterKind::GenericWeb
        );
    }

    #[test]
    fn registry_routes_adapters_by_kind_and_hides_uninstalled_native() {
        #[derive(Default)]
        struct FakePlayer;

        impl LocalPlayer for FakePlayer {
            fn open(&mut self, _path: &std::path::Path) -> Result<(), PlayerError> {
                Ok(())
            }
            fn play(&mut self) -> Result<(), PlayerError> {
                Ok(())
            }
            fn pause(&mut self) -> Result<(), PlayerError> {
                Ok(())
            }
            fn seek(&mut self, _position_ms: u64) -> Result<(), PlayerError> {
                Ok(())
            }
            fn set_volume(&mut self, _volume: f32) -> Result<(), PlayerError> {
                Ok(())
            }
            fn set_playback_rate(&mut self, _rate: f32) -> Result<(), PlayerError> {
                Ok(())
            }
            fn snapshot(&self) -> PlayerSnapshot {
                PlayerSnapshot::default()
            }
            fn duration(&self) -> Option<u64> {
                None
            }
            fn buffered_ahead_ms(&self) -> Option<u64> {
                None
            }
            fn error_message(&self) -> Option<String> {
                None
            }
            fn close(&mut self) {}
        }

        let mut registry = AdapterRegistry::new(|| 0);
        assert!(!registry.native_installed());
        assert!(registry.get(AdapterKind::NativeLibmpv).is_none());
        assert_eq!(
            registry
                .get(AdapterKind::YoutubeEmbed)
                .expect("remote")
                .kind(),
            AdapterKind::YoutubeEmbed
        );

        registry.install_native(LibMpvAdapter::new(FakePlayer, || 0));
        assert!(registry.native_installed());
        assert_eq!(
            registry
                .get(AdapterKind::NativeLibmpv)
                .expect("native")
                .kind(),
            AdapterKind::NativeLibmpv
        );
    }
}
