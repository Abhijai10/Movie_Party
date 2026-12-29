pub mod app_runtime;
pub mod call;
pub mod capture;
pub mod chat;
pub mod companion;
pub mod continue_watching;
mod deep_link_queue;
pub mod encode;
pub mod friends;
pub mod identity;
pub mod media;
mod manual_panel;
mod manual_panel_policy;
pub mod mobile;
pub mod network;
pub mod notifications;
pub mod onboarding;
pub mod playback;
pub mod privacy;
pub mod process;
pub mod protocol;
pub mod providers;
pub mod resilience;
pub mod room;
pub mod scheduling;
pub mod secure;
pub mod social;
pub mod storage;
pub mod sync;
pub mod tailscale_access;
pub mod telemetry;
pub mod watchlist;

pub const APP_NAME: &str = "Movie Party";
pub const PROTOCOL_MAJOR: u16 = 1;
pub const PROTOCOL_MINOR: u16 = 0;

use deep_link_queue::{PendingDeepLinks, PendingInviteView};
use std::sync::Mutex;
use tauri::{Emitter, Manager};
use tauri_plugin_deep_link::DeepLinkExt;

const DEEP_LINK_OPENED_EVENT: &str = "deep_link_opened";

#[derive(serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum TailscaleSetupAction {
    Install,
    OpenApp,
    PartnerHelp,
}

#[derive(Default)]
struct ChromeOperations(Mutex<()>);

// Remains closed until the real persisted identity is ready. This is a
// process-local bootstrap barrier, not a renderer-controlled setting.
#[derive(Default)]
struct VerifiedLocalProfile(std::sync::atomic::AtomicBool);
impl VerifiedLocalProfile {
    fn ready(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
    fn finish(
        &self,
        result: Result<(), app_runtime::LocalProfileIssue>,
    ) -> Result<(), app_runtime::LocalProfileIssue> {
        self.0
            .store(result.is_ok(), std::sync::atomic::Ordering::Release);
        result
    }
}
fn verified_profile_commands(
    commands: impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static,
) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    move |request| {
        if !request
            .message
            .webview_ref()
            .state::<VerifiedLocalProfile>()
            .ready()
        {
            request
                .resolver
                .reject("Movie Party has not opened the original local profile.");
            return true;
        }
        commands(request)
    }
}

fn queue_opened_invite(app: &tauri::AppHandle, raw: &str) {
    if !app.state::<PendingDeepLinks>().push(raw) || !app.state::<VerifiedLocalProfile>().ready() {
        return;
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit(DEEP_LINK_OPENED_EVENT, ());
    }
}

fn finish_desktop_process_shutdown(_app: &tauri::AppHandle) {
    if !crate::providers::chrome::wait_for_session_shutdown(std::time::Duration::from_secs(25)) {
        #[cfg(unix)]
        crate::providers::chrome::kill_live_chrome_tree();
    }
}

pub fn run() {
    // MASTER_PRD §87: structured logs at INFO by default, local stdout only.
    // RUST_LOG overrides; nothing is ever sent to a cloud service.
    telemetry::init_local_logging();
    let result = tauri::Builder::default()
        // Single-instance must be registered before other plugins so a second
        // process cannot initialize the database or launch a second window.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _| {
            for arg in argv.iter().skip(1) {
                queue_opened_invite(app, arg);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .manage(app_runtime::AppRuntime::new_without_emitter())
        .manage(PendingDeepLinks::default())
        .manage(VerifiedLocalProfile::default())
        .manage(ChromeOperations::default())
        .manage(manual_panel::ManualPanel::default())
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Resized(_)) {
                manual_panel::retire_for_native_mode(window);
            }
        })
        .manage(media::player::native_surface::NativeVideoSurfaceState::default())
        .manage(playback::commands::PlaybackAdvancedState::new())
        .setup(|app| {
            // M4: Initialize the SQLite database on startup, restore identity,
            // detect overdue preloads (notification-only — never consumes
            // status), install the real preload executor, and start the
            // scheduler worker.
            let runtime = app.state::<app_runtime::AppRuntime>();
            if let Err(issue) = app
                .state::<VerifiedLocalProfile>()
                .finish(runtime.init_db())
            {
                // Keep the webview hidden and all app IPC closed. We have not
                // started network listeners, background workers or providers.
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
                rfd::MessageDialog::new()
                    .set_title("Movie Party: profile needs attention")
                    .set_description(issue.message())
                    .set_level(rfd::MessageLevel::Warning)
                    .set_buttons(rfd::MessageButtons::Ok)
                    .show();
                app.handle().exit(0);
                return Ok(());
            }
            if let Ok(directory) = app.path().app_local_data_dir() {
                runtime.load_browser_preferences(directory.join("browser-preferences.json"));
            }
            let provider_app = app.handle().clone();
            runtime.set_scoped_room_browser_launcher(std::sync::Arc::new(
                move |provider, url, permit| {
                    let permit = permit
                        .ok_or("This separate browser requires a fresh local confirmation.")?;
                    crate::providers::sync::require_authorized_provider_session(provider)?;
                    let operations = provider_app.state::<ChromeOperations>();
                    let _operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
                    use crate::providers::chrome::{
                        build_launch_plan, default_chrome_candidates, find_chrome,
                        launch_confirmed_room, ManagedChromeError,
                    };
                    let root = prepare_managed_profile(&provider_app, provider)?;
                    let executable =
                        find_chrome(&default_chrome_candidates()).map_err(|e| e.to_string())?;
                    let plan = build_launch_plan(executable, &root, provider, url)
                        .map_err(|e| e.to_string())?;
                    launch_confirmed_room(plan, |spawn| {
                        permit
                            .dispatch(spawn)
                            .map_err(ManagedChromeError::Process)?
                    })
                    .map(crate::providers::session::managed)
                    .map_err(|e| e.to_string())
                },
            ));

            runtime.check_overdue_schedules();
            runtime.setup_real_preload_executor();
            runtime.spawn_scheduler_worker();
            runtime.spawn_power_watch();
            // The reciprocal friend exchange: the listener is what lets another
            // device's acceptance become a friendship instead of a local claim.
            runtime.spawn_friend_exchange_listener();

            let app_handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    queue_opened_invite(&app_handle, url.as_str());
                }
            });
            // Linux/Windows can pass a cold-start link as the only argument;
            // macOS delivers opened URLs through its application event.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    queue_opened_invite(app.handle(), url.as_str());
                }
            }
            for arg in std::env::args().skip(1) {
                queue_opened_invite(app.handle(), &arg);
            }

            #[cfg(windows)]
            if app.deep_link().register_all().is_err() {
                tracing::warn!("Movie Party could not register the Windows invite protocol");
            }

            Ok(())
        })
        .invoke_handler(verified_profile_commands(tauri::generate_handler![
            playback::commands::playback_advanced_snapshot,
            playback::commands::note_playback_advanced_source,
            playback::commands::sample_playback_quality,
            playback::commands::set_playback_quality_mode,
            playback::commands::set_playback_quality_tier,
            playback::commands::set_playback_subtitle_style,
            playback::commands::set_playback_device_options,
            playback::commands::playback_tracks,
            playback::commands::select_playback_track,
            playback::commands::add_external_subtitle,
            pick_subtitle_file,
            playback::commands::set_playback_picture_in_picture,
            playback::commands::grant_playback_share,
            playback::commands::revoke_playback_share,
            playback::commands::run_playback_measurement,
            playback::commands::cancel_playback_transcode,
            playback::commands::playback_picture_in_picture_state,
            app_metadata,
            get_prerequisite_statuses,
            list_pending_deep_links,
            acknowledge_pending_deep_link,
            get_app_snapshot,
            get_tailscale_readiness,
            open_tailscale_setup,
            tailnet_peers,
            remove_friend,
            list_friends,
            verify_friend,
            refresh_friend_states,
            rename_friend,
            show_home,
            show_join_party,
            show_join_party_for_invite,
            request_end_party,
            init_listener,
            create_local_party,
            create_owned_party,
            supply_direct_video,
            cancel_direct_check,
            open_manual_website,
            manual_panel::manual_companion_window,
            complete_owned_party,
            cancel_owned_party,
            get_provider_capabilities,
            resolve_link_capability,
            open_official_provider_site,
            open_room_official,
            open_saved_provider_site,
            manual_provider_handoff,
            manual_provider_connection,
            join_party,
            mark_ready,
            retry_guest_canonical_media,
            set_display_name,
            back_to_lobby,
            enter_cinema,
            request_play_countdown,
            continue_without_guest,
            run_provider_shared_diagnostic,
            list_provider_diagnostics,
            set_provider_manual_sync,
            pause_playback,
            resume_playback,
            seek_relative,
            handle_failure_event,
            leave_party,
            leave_party_for_invite,
            send_chat_message,
            send_reaction,
            set_shared_controls,
            set_party_uplink_bps,
            remove_party_member,
            report_buffer_status,
            set_call_mode,
            set_call_ducking,
            submit_call_signal,
            observed_call_connection,
            authorize_call_capture,
            set_microphone_enabled,
            set_camera_enabled,
            set_privacy_mode,
            set_ghost_mode,
            attach_native_video_surface,
            resize_native_video_surface,
            detach_native_video_surface,
            pick_media_file,
            pick_save_folder,
            launch_provider,
            launch_generic_link,
            discover_generic_media,
            select_generic_media,
            approve_generic_source,
            open_generic_source_locally,
            confirm_generic_source,
            publish_generic_source,
            open_provider_browser,
            check_provider_status,
            navigate_provider_title,
            get_provider_content,
            confirm_provider_content,
            prepare_provider_content,
            create_prepared_provider_party,
            provider_resume_candidate,
            browse_provider_content,
            validate_provider_content,
            youtube_driver,
            open_managed_youtube_fallback,
            youtube_attach,
            youtube_detach,
            youtube_event,
            youtube_preflight_event,
            browser_preferences,
            save_browser_preferences,
            requested_sites,
            requested_site_statuses,
            browser_availability,
            companion_status,
            companion_start,
            companion_stop,
            companion_new_code,
            companion_unlink,
            companion_install_chosen_host,
            companion_remove_host,
            mobile_start,
            mobile_status,
            mobile_stop,
            mobile_new_code,
            mobile_revoke_device,
            mobile_set_device_capabilities,
            mobile_pairing_qr,
            friend_invite_signed,
            preview_friend_invite,
            accept_friend_invitation,
            retry_friend_acceptance,
            friendship_states,
            pending_friend_invites,
            outgoing_friend_invites,
            revoke_friend_invite,
            decline_friend_invitation,
            block_friend,
            unblock_friend,
            remove_friend_trust,
            friendship_state,
            onboarding_begin,
            onboarding_cancel,
            onboarding_view,
            onboarding_set_side,
            onboarding_choose_method,
            onboarding_open_admin,
            onboarding_paste_share_link,
            onboarding_open_share_link,
            onboarding_report_link_expired,
            onboarding_refresh,
            onboarding_check_reachability,
            onboarding_invitation_package,
            tailscale_access_matrix,
            tailscale_share_plan,
            tailscale_revocation_state,
            tailscale_open_console,
            focus_provider_playback,
            reset_provider_session,
            create_schedule,
            create_and_broadcast_schedule,
            update_and_broadcast_schedule,
            cancel_and_broadcast_schedule,
            guest_accept_schedule,
            invite_qr_svg,
            list_schedules,
            list_watchlist,
            record_continue_watching,
            refresh_continue_watching,
            dismiss_continue_watching,
            clear_continue_watching,
            add_watchlist_entry,
            pick_watchlist_file,
            resolve_watchlist_file,
            set_watchlist_priority,
            move_watchlist_entry,
            move_watchlist_proposed_entry,
            set_watchlist_watched,
            remove_watchlist_entry,
            get_social_view,
            search_social,
            add_recommendation,
            vote_recommendation,
            remove_recommendation,
            record_watch_history,
            clear_watch_history,
            set_social_share_policy,
            create_episode_playlist,
            add_playlist_episode,
            remove_playlist_episode,
            delete_episode_playlist,
            advance_episode,
            push_local_social_to_host,
            update_schedule_media,
            update_schedule_preload,
            delete_schedule,
            retention_keep,
            retention_remove,
            retention_save_as,
        ]))
        .build(tauri::generate_context!());

    // MP-23: Chrome cleanup used to run only from `RunEvent::Exit`, so a signal
    // or a panic could orphan a whole Chrome tree — and on macOS there is no
    // kernel-level parent-death signal to fall back on. Installing the hardening
    // before the event loop starts gives every shutdown path a way to find and
    // kill the live tree; on Windows the kill-on-close job object covers it
    // instead, so this is a no-op there.
    crate::providers::chrome::install_shutdown_hardening();

    match result {
        Ok(app) => app.run(|app_handle, event| {
            if !app_handle.state::<VerifiedLocalProfile>().ready() {
                return;
            }
            // One native shutdown owner. Window close (including Alt+F4),
            // application Quit (including Cmd+Q) and exit fallback all use
            // the same actual room/decoder/network/history retirement.
            use app_runtime::DesktopClose;
            let runtime = app_handle
                .state::<app_runtime::AppRuntime>()
                .inner()
                .clone();
            let requested = match event {
                tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::CloseRequested { api, .. },
                    ..
                } if label == "main" && !runtime.desktop_shutdown_finished() => {
                    api.prevent_close();
                    Some((DesktopClose::Window, 0))
                }
                tauri::RunEvent::ExitRequested { api, code, .. }
                    if !runtime.desktop_shutdown_finished() =>
                {
                    api.prevent_exit();
                    Some((DesktopClose::Quit, code.unwrap_or(0)))
                }
                tauri::RunEvent::Exit if !runtime.desktop_shutdown_finished() => {
                    // OS-directed final fallback may not grant time for a
                    // deferred close. Best effort, never duplicate ownership.
                    let owns = runtime.begin_desktop_shutdown();
                    if owns {
                        app_handle
                            .state::<playback::commands::PlaybackAdvancedState>()
                            .forget_room();
                    }
                    tauri::async_runtime::block_on(
                        runtime.finish_desktop_shutdown(DesktopClose::ExitFallback),
                    );
                    if owns {
                        finish_desktop_process_shutdown(app_handle);
                    }
                    None
                }
                _ => None,
            };
            if let Some((reason, code)) = requested {
                if runtime.begin_desktop_shutdown() {
                    app_handle
                        .state::<playback::commands::PlaybackAdvancedState>()
                        .forget_room();
                    let handle = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        runtime.finish_desktop_shutdown(reason).await;
                        let process = handle.clone();
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            finish_desktop_process_shutdown(&process);
                        })
                        .await;
                        handle.exit(code);
                    });
                }
            }
        }),
        Err(error) => {
            eprintln!("Movie Party failed to start: {error}");
            std::process::exit(1);
        }
    }
}

#[tauri::command]
fn init_listener(app: tauri::AppHandle, runtime: tauri::State<'_, app_runtime::AppRuntime>) {
    let sink = app_runtime::TauriSink::new(app);
    runtime.swap_emitter(Some(std::sync::Arc::new(sink)));
}

#[tauri::command]
fn app_metadata() -> AppMetadata {
    AppMetadata {
        app_name: APP_NAME,
        app_version: env!("CARGO_PKG_VERSION"),
        git_sha: option_env!("MOVIE_PARTY_GIT_SHA").unwrap_or("unknown"),
        source_sha: env!("MOVIE_PARTY_FULL_GIT_SHA"),
        build_identity: env!("MOVIE_PARTY_BUILD_IDENTITY"),
        build_qualification: env!("MOVIE_PARTY_BUILD_QUALIFICATION"),
        target_os: std::env::consts::OS,
        target_arch: std::env::consts::ARCH,
        protocol_major: PROTOCOL_MAJOR,
        protocol_minor: PROTOCOL_MINOR,
    }
}

#[tauri::command]
fn list_pending_deep_links(
    window: tauri::WebviewWindow,
    pending_links: tauri::State<'_, PendingDeepLinks>,
) -> Result<PendingInviteView, &'static str> {
    if window.label() != "main" {
        return Err("Only the Movie Party window can view invitations.");
    }
    Ok(pending_links.view())
}

#[tauri::command]
fn acknowledge_pending_deep_link(
    window: tauri::WebviewWindow,
    pending_links: tauri::State<'_, PendingDeepLinks>,
    id: u32,
) -> Result<PendingInviteView, &'static str> {
    if window.label() != "main" {
        return Err("Only the Movie Party window can acknowledge invitations.");
    }
    Ok(pending_links.acknowledge(id))
}

#[tauri::command]
fn get_app_snapshot(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    runtime.snapshot()
}

#[tauri::command]
async fn get_tailscale_readiness(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::network::tailscale::TailscaleReadiness, String> {
    Ok(runtime.read_private_readiness().await)
}

#[tauri::command]
async fn open_tailscale_setup(action: TailscaleSetupAction) -> Result<(), String> {
    match action {
        TailscaleSetupAction::OpenApp => {
            crate::network::tailscale::open_tailscale_app().map_err(|error| error.to_string())
        }
        TailscaleSetupAction::Install => open_external_url("https://tailscale.com/download"),
        TailscaleSetupAction::PartnerHelp => {
            open_external_url("https://tailscale.com/kb/1084/sharing")
        }
    }
}

/// Add Friend: tailnet peers (candidates) + saved friends with cached
/// verification results. Errors carry the stable MP-NET-TS codes so the UI
/// can show the appropriate Tailscale setup state.
#[tauri::command]
async fn tailnet_peers(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::network::tailscale::TailnetPeersView, String> {
    runtime.tailnet_peers().await
}

/// Refresh saved friends against the live tailnet status: INVITED
/// friends whose device has since joined the tailnet are promoted to
/// TAILSCALE_JOINED (never demoting MOVIE_PARTY_VERIFIED).
#[tauri::command]
async fn refresh_friend_states(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<crate::storage::sqlite::StoredFriend>, String> {
    Ok(runtime.refresh_friend_states().await)
}

/// Rename a saved friend (friendly names over tailnet jargon).
#[tauri::command]
fn rename_friend(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
    display_name: String,
) -> Result<crate::storage::sqlite::StoredFriend, String> {
    runtime.rename_friend(&peer_key, &display_name)
}

/// Remove a saved friend.
#[tauri::command]
fn remove_friend(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Result<(), String> {
    runtime.remove_friend(&peer_key)
}

/// Saved friends with cached verification results.
#[tauri::command]
fn list_friends(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Vec<crate::storage::sqlite::StoredFriend> {
    runtime.list_friends()
}

/// Verify the real tunnel connection to a saved friend via tailscale ping
/// and persist the result. Returns the friend + the raw probe.
#[tauri::command]
async fn verify_friend(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Result<crate::network::tailscale::FriendVerification, String> {
    runtime.verify_friend(&peer_key).await
}

fn open_external_url(url: &str) -> Result<(), String> {
    use crate::providers::link_capability::{origin_kind, OriginKind, SITE_UNAPPROVED};
    if url::Url::parse(url).is_ok_and(|u| origin_kind(&u) == OriginKind::Blocked) {
        return Err(SITE_UNAPPROVED.into());
    }
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let result = crate::process::quiet_command("explorer.exe")
        .arg(url)
        .spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result: Result<std::process::Child, std::io::Error> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "external setup actions are unsupported on this platform",
    ));
    result
        .map(|mut child| {
            // F47: reap the launcher. Dropping a `Child` does not wait for it,
            // so the process stayed a zombie for the life of the app. The wait
            // runs on a detached thread so the IPC call never blocks on a slow
            // handler (a browser or the Tailscale app can take seconds to
            // start), and only the child we spawned is ever waited on.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|error| format!("MP-NET-TS-003 could not open Tailscale setup: {error}"))
}

#[tauri::command]
fn show_home(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    let snapshot = runtime.return_home();
    manual_panel::retire_for_snapshot(&app, &snapshot);
    snapshot
}

#[tauri::command]
fn show_join_party(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    let snapshot = runtime.show_join_party();
    manual_panel::retire_for_snapshot(&app, &snapshot);
    snapshot
}

#[tauri::command]
fn show_join_party_for_invite(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime.show_join_party_for_invite()?;
    manual_panel::retire_for_snapshot(&app, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
fn request_end_party(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    let snapshot = runtime.request_end_party();
    manual_panel::retire_for_snapshot(&app, &snapshot);
    snapshot
}

#[tauri::command]
async fn create_local_party(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    advanced: tauri::State<'_, playback::commands::PlaybackAdvancedState>,
    media_path: Option<String>,
    // Optional so an older frontend build keeps working; absent means `false`,
    // which is the original tear-everything-down behaviour.
    keep_provider_session: Option<bool>,
    // M9B: resuming an interrupted party reopens the movie at this position.
    start_position_ms: Option<u64>,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime
        .create_local_party_at(
            media_path,
            keep_provider_session.unwrap_or(false),
            start_position_ms,
        )
        .await?;
    advanced.forget_room();
    Ok(snapshot)
}

#[tauri::command]
async fn create_owned_party(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    request_id: String,
    request: app_runtime::creation_tx::PartyCreationRequest,
) -> Result<app_runtime::AppSnapshot, String> {
    use app_runtime::creation_tx::PartyCreationRequest;
    let attempt = runtime.begin_owned_creation(&request_id)?;
    let result = match request {
        PartyCreationRequest::Local {
            media_path,
            start_position_ms,
        } => {
            runtime
                .create_owned_local(&attempt, media_path, start_position_ms)
                .await
        }
        PartyCreationRequest::LocalResume { session_id } => {
            runtime
                .create_owned_local_resume(&attempt, &session_id)
                .await
        }
        PartyCreationRequest::Provider {
            provider_id,
            url,
            selection_key,
            resume_id,
        } => {
            let authorized =
                crate::providers::link_capability::authorize_provider(&provider_id, &url);
            if authorized.is_err() {
                runtime.cancel_owned_creation(&request_id);
            }
            authorized?;
            runtime
                .create_provider_party_checked(
                    &provider_id,
                    &selection_key,
                    &url,
                    resume_id.as_deref(),
                    Some(&attempt),
                )
                .await
        }
        PartyCreationRequest::Link { url, resume_id } => {
            runtime.create_owned_direct(&attempt, url, resume_id).await
        }
        PartyCreationRequest::Youtube { url } => runtime.create_owned_youtube(&attempt, &url).await,
        PartyCreationRequest::ManualWebsite => runtime.create_manual_website_party(&attempt).await,
    };
    if result.is_err() {
        runtime.cancel_owned_creation(&request_id);
    }
    result
}

#[tauri::command]
async fn supply_direct_video(
    url: String,
    scope: crate::providers::link_capability::RoomLinkScope,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party window can check a video link.".into());
    }
    runtime.supply_direct_video(url, &scope).await
}

#[tauri::command]
fn cancel_direct_check(
    check_id: String,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party window can cancel a video check.".into());
    }
    runtime.cancel_direct_check(&check_id)
}

#[tauri::command]
async fn open_manual_website(
    url: String,
    scope: crate::providers::link_capability::RoomLinkScope,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party window can open this page.".into());
    }
    runtime
        .open_manual_website(
            url,
            &scope,
            |shown| confirm_official_title(&window, shown),
            |page| open_external_url(page.as_str()),
        )
        .await
}

#[tauri::command]
fn complete_owned_party(
    request_id: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    advanced: tauri::State<'_, playback::commands::PlaybackAdvancedState>,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime.complete_owned_creation(&request_id)?;
    advanced.forget_room();
    Ok(snapshot)
}

#[tauri::command]
fn cancel_owned_party(request_id: String, runtime: tauri::State<'_, app_runtime::AppRuntime>) {
    runtime.cancel_owned_creation(&request_id);
}

async fn confirm_official_title(window: &tauri::WebviewWindow, canonical: String) -> bool {
    confirm_local_playback_window(
        window,
        canonical,
        "Playback in the browser is not synchronized with Cinema.",
    )
    .await
}

async fn confirm_local_playback_window(
    window: &tauri::WebviewWindow,
    canonical: String,
    explanation: &str,
) -> bool {
    // Standard Yes/No maps consistently across NSAlert and both Windows backends.
    let decision = rfd::AsyncMessageDialog::new()
        .set_parent(window)
        .set_title("Open this site outside Cinema?")
        .set_description(format!("{canonical}\n\n{explanation}"))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        .await;
    matches!(decision, rfd::MessageDialogResult::Yes)
}

async fn open_confirmed_official(
    runtime: &app_runtime::AppRuntime,
    window: &tauri::WebviewWindow,
    request: app_runtime::youtube::OfficialRequest<'_>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the main window can request a title.".into());
    }
    runtime
        .open_confirmed_official(
            request,
            |url| confirm_official_title(window, url),
            |url| open_external_url(url).map_err(|_| "Could not open the official site.".into()),
        )
        .await
}

// All inputs are local navigation hints. An ordinary website supplies no
// authentication or entitlement callback. Returning does not launch anything.
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum ManualProviderStep {
    Discovery {
        provider: String,
        title: Option<String>,
    },
    Saved {
        session: String,
    },
    Return {
        ticket: String,
    },
}

#[tauri::command]
async fn manual_provider_handoff(
    step: ManualProviderStep,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Option<String>, String> {
    use app_runtime::youtube::OfficialRequest;
    if window.label() != "main" {
        return Err("Only the main window can continue this step.".into());
    }
    let request = match &step {
        ManualProviderStep::Discovery { provider, title } => OfficialRequest::Discovery {
            provider,
            title: title.as_deref(),
        },
        ManualProviderStep::Saved { session } => OfficialRequest::Saved(session),
        ManualProviderStep::Return { ticket } => {
            runtime.finish_manual_provider_return(ticket)?;
            return Ok(None);
        }
    };
    runtime
        .open_official_with_return(
            request,
            true,
            |url| confirm_official_title(&window, url),
            |url| open_external_url(url).map_err(|_| "Could not open the official site.".into()),
        )
        .await
}

/// Additive typed local website lifecycle, retaining the old IPC for an older
/// renderer. There is no provider authentication callback or token exchange.
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum ManualProviderConnectionStep {
    Discovery {
        provider: String,
        title: Option<String>,
    },
    Saved {
        session: String,
    },
    Status {
        ticket: String,
    },
    Cancel {
        ticket: String,
    },
    Return {
        ticket: String,
    },
}

#[tauri::command]
async fn manual_provider_connection(
    step: ManualProviderConnectionStep,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::provider_connection::ManualConnectionView, String> {
    use app_runtime::{
        provider_connection::ManualConnectionView as View, youtube::OfficialRequest,
    };
    if window.label() != "main" {
        return Err("Only the main window can continue this step.".into());
    }
    let request = match &step {
        ManualProviderConnectionStep::Discovery { provider, title } => OfficialRequest::Discovery {
            provider,
            title: title.as_deref(),
        },
        ManualProviderConnectionStep::Saved { session } => OfficialRequest::Saved(session),
        ManualProviderConnectionStep::Status { ticket } => {
            return Ok(runtime.manual_provider_connection_status(ticket))
        }
        ManualProviderConnectionStep::Cancel { ticket } => {
            return Ok(runtime.cancel_manual_provider_connection(ticket))
        }
        ManualProviderConnectionStep::Return { ticket } => {
            return Ok(runtime.complete_manual_provider_connection(ticket))
        }
    };
    // Do not expose raw launcher errors, provider URLs, credentials or account
    // status. A successful nonblocking browser spawn is unverified only.
    match runtime
        .open_official_with_return(
            request,
            true,
            |url| confirm_official_title(&window, url),
            |url| open_external_url(url).map_err(|_| "Could not open the official site.".into()),
        )
        .await
    {
        Ok(Some(ticket)) => Ok(runtime.manual_provider_connection_status(&ticket)),
        Ok(None) => Ok(View::cancelled()),
        Err(_) => Ok(View::unavailable()),
    }
}

#[tauri::command]
async fn open_room_official(
    scope: app_runtime::youtube::YoutubeScope,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<(), String> {
    open_confirmed_official(
        &runtime,
        &window,
        app_runtime::youtube::OfficialRequest::Room(&scope),
    )
    .await
}

#[tauri::command]
async fn open_official_provider_site(
    provider_id: String,
    video_url: Option<String>,
    discovery: Option<bool>,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<(), String> {
    if video_url.is_some() || discovery == Some(true) {
        return open_confirmed_official(
            &runtime,
            &window,
            app_runtime::youtube::OfficialRequest::Discovery {
                provider: &provider_id,
                title: video_url.as_deref(),
            },
        )
        .await;
    }
    // The only action that does not require external-playback opt-in is
    // account setup on a fixed native-known home page, never a supplied title.
    if window.label() != "main" {
        return Err("Only the main window can request provider setup.".into());
    }
    let url = crate::providers::sync::official_provider_site(&provider_id)?;
    use crate::providers::link_capability::{decide, LinkAction, LinkIntent};
    decide(url, LinkIntent::OfficialExternal, None).require(LinkAction::OpenExternal)?;
    runtime.with_official_browsing(false, || {
        open_external_url(url).map_err(|_| "Could not open the provider in your browser.".into())
    })
}

#[tauri::command]
async fn open_saved_provider_site(
    session_id: String,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<(), String> {
    open_confirmed_official(
        &runtime,
        &window,
        app_runtime::youtube::OfficialRequest::Saved(&session_id),
    )
    .await
}

#[tauri::command]
fn resolve_link_capability(
    url: String,
    intent: crate::providers::link_capability::LinkIntent,
    scope: Option<crate::providers::link_capability::RoomLinkScope>,
    context: Option<String>,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::providers::link_capability::LinkDecision, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party screen can check a link.".into());
    }
    Ok(runtime.resolve_link_capability(&url, intent, scope.as_ref(), context.as_deref()))
}

#[tauri::command]
fn get_provider_capabilities() -> Vec<crate::providers::sync::ProviderCapability> {
    crate::providers::sync::provider_capabilities()
}

#[tauri::command]
async fn join_party(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    advanced: tauri::State<'_, playback::commands::PlaybackAdvancedState>,
    invite_code: String,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime.join_party(invite_code).await?;
    advanced.forget_room();
    Ok(snapshot)
}

#[tauri::command]
async fn retry_guest_canonical_media(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.retry_guest_canonical_media().await
}

#[tauri::command]
fn mark_ready(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> app_runtime::AppSnapshot {
    runtime.set_ready()
}

/// Settings › General: rename this device's participant. Persists to the
/// existing identity row (device id + signing key untouched) so the peer
/// trust chain survives the rename.
#[tauri::command]
fn set_display_name(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    display_name: String,
) -> app_runtime::AppSnapshot {
    runtime.set_display_name(&display_name)
}

#[tauri::command]
fn back_to_lobby(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> app_runtime::AppSnapshot {
    runtime.back_to_lobby()
}

#[tauri::command]
fn request_play_countdown(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    runtime.request_play_countdown()
}

#[tauri::command]
fn continue_without_guest(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    runtime.continue_without_guest()
}

/// Compatibility IPC only: the old display-wide sampler did not validate a
/// user-authorized window or title. Refuse before any runtime or OS access.
#[tauri::command]
fn run_provider_shared_diagnostic(
    provider_id: String,
) -> Result<crate::storage::sqlite::StoredProviderDiagnostic, String> {
    if !crate::providers::sync::provider_capabilities()
        .iter()
        .any(|capability| capability.id == provider_id)
    {
        return Err("MP-PROVIDER-002 unsupported provider".into());
    }
    Err("MP-DIAG-004 The old display diagnostic is no longer available. Shared website playback is unavailable.".into())
}

#[tauri::command]
fn list_provider_diagnostics(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Vec<crate::storage::sqlite::StoredProviderDiagnostic> {
    runtime.list_provider_diagnostics()
}

#[tauri::command]
fn enter_cinema(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> app_runtime::AppSnapshot {
    runtime.enter_cinema()
}

#[tauri::command]
fn attach_native_video_surface(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    surface: tauri::State<'_, media::player::native_surface::NativeVideoSurfaceState>,
    bounds: media::player::native_surface::NativeVideoBounds,
) -> Result<app_runtime::AppSnapshot, String> {
    let handle = surface
        .attach(&app, bounds)
        .map_err(|error| error.to_string())?;
    Ok(runtime.attach_native_video_surface(handle))
}

#[tauri::command]
fn resize_native_video_surface(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    surface: tauri::State<'_, media::player::native_surface::NativeVideoSurfaceState>,
    bounds: media::player::native_surface::NativeVideoBounds,
) -> Result<app_runtime::AppSnapshot, String> {
    let handle = surface
        .attach(&app, bounds)
        .map_err(|error| error.to_string())?;
    Ok(runtime.attach_native_video_surface(handle))
}

#[tauri::command]
fn detach_native_video_surface(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    surface: tauri::State<'_, media::player::native_surface::NativeVideoSurfaceState>,
) -> Result<app_runtime::AppSnapshot, String> {
    // Order matters: the player must drop its mpv/render contexts BEFORE
    // the surface releases the NSView, and the runtime call also refreshes
    // the snapshot the frontend receives.
    runtime.detach_native_video_surface();
    surface.detach(&app).map_err(|error| error.to_string())?;
    Ok(runtime.snapshot())
}

#[tauri::command]
fn pause_playback(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> app_runtime::AppSnapshot {
    runtime.pause_playback()
}

#[tauri::command]
fn resume_playback(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> app_runtime::AppSnapshot {
    runtime.resume_playback()
}

#[tauri::command]
fn seek_relative(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    delta_ms: i64,
) -> app_runtime::AppSnapshot {
    runtime.seek_relative(delta_ms)
}

#[tauri::command]
fn handle_failure_event(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    event: resilience::FailureEvent,
) -> app_runtime::AppSnapshot {
    // A renderer visibility/network event is not native suspension or
    // authenticated transport evidence, nor can an old page retarget it.
    match event {
        resilience::FailureEvent::SleepWake
        | resilience::FailureEvent::NetworkChange
        | resilience::FailureEvent::WifiDisconnect
        | resilience::FailureEvent::TailscaleDisconnect
        | resilience::FailureEvent::TailscaleReconnect => runtime.snapshot(),
        _ => runtime.handle_failure_event(event),
    }
}

#[tauri::command]
fn leave_party(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    advanced: tauri::State<'_, playback::commands::PlaybackAdvancedState>,
) -> app_runtime::AppSnapshot {
    let snapshot = runtime.leave_party();
    manual_panel::retire_for_snapshot(&app, &snapshot);
    advanced.forget_room();
    snapshot
}

#[tauri::command]
fn leave_party_for_invite(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    advanced: tauri::State<'_, playback::commands::PlaybackAdvancedState>,
    room_id: String,
    room_generation: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime.leave_party_if_current(Some((&room_id, room_generation)))?;
    manual_panel::retire_for_snapshot(&app, &snapshot);
    advanced.forget_room();
    Ok(snapshot)
}

#[tauri::command]
async fn send_chat_message(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    body: String,
    message_id: uuid::Uuid,
    room_id: String,
    room_generation: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime
        .send_chat_message_for_room(message_id, body, &room_id, room_generation)
        .await
}

#[tauri::command]
async fn send_reaction(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    reaction: String,
    room_id: String,
    room_generation: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime
        .send_reaction_for_room(reaction, &room_id, room_generation)
        .await
}

#[tauri::command]
fn set_shared_controls(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
    room_id: String,
    room_generation: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.set_shared_controls_for_room(enabled, &room_id, room_generation)
}

/// M13: the host's uplink budget, in bits per second. Absent means "not
/// configured", which the core treats as the conservative default rather than a
/// guess.
#[tauri::command]
fn set_party_uplink_bps(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    bits_per_second: Option<u64>,
) -> app_runtime::AppSnapshot {
    runtime.set_party_uplink_bps(bits_per_second)
}

/// M13: remove a member from a party this device hosts.
#[tauri::command]
fn remove_party_member(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    device_id: String,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.remove_party_member(device_id)
}

#[tauri::command]
fn report_buffer_status(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    position_ms: u64,
    buffer_ahead_ms: u64,
    stalled: bool,
) -> app_runtime::AppSnapshot {
    runtime.report_buffer_status(position_ms, buffer_ahead_ms, stalled)
}

#[tauri::command]
fn set_call_mode(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    mode: call::CallMode,
) -> app_runtime::AppSnapshot {
    runtime.set_call_mode(mode)
}

/// M8A: enable/disable movie-volume ducking while a conversation is audible.
#[tauri::command]
fn set_call_ducking(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
) -> app_runtime::AppSnapshot {
    runtime.set_call_ducking(enabled)
}

#[tauri::command]
fn authorize_call_capture(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    kind: String,
    session_generation: u64,
    capture_revision: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.authorize_call_capture(&kind, session_generation, capture_revision)
}
#[tauri::command]
fn observed_call_connection(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    session_generation: u64,
    capture_revision: u64,
    connected: bool,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.observed_call_connection(session_generation, capture_revision, connected)
}
#[tauri::command]
fn submit_call_signal(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    signal: call::CallSignal,
    to_device_id: Option<String>,
    session_generation: u64,
    capture_revision: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.submit_call_signal_for_scope(
        signal,
        to_device_id,
        Some(session_generation),
        Some(capture_revision),
    )
}

#[tauri::command]
fn set_microphone_enabled(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
    session_generation: u64,
    capture_revision: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.set_microphone_enabled_for_session(
        enabled,
        Some(session_generation),
        Some(capture_revision),
    )
}

#[tauri::command]
fn set_camera_enabled(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
    session_generation: u64,
    capture_revision: u64,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.set_camera_enabled_for_session(
        enabled,
        Some(session_generation),
        Some(capture_revision),
    )
}

#[tauri::command]
fn set_privacy_mode(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
    session_generation: Option<u64>,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime.set_privacy_mode_for_session(enabled, session_generation)?;
    manual_panel::retire_for_snapshot(&app, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
fn set_ghost_mode(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
    session_generation: Option<u64>,
) -> Result<app_runtime::AppSnapshot, String> {
    let snapshot = runtime.set_ghost_mode_for_session(enabled, session_generation)?;
    manual_panel::retire_for_snapshot(&app, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
fn pick_media_file() -> Result<String, String> {
    let dialog = rfd::FileDialog::new()
        .set_title("Choose a movie file")
        .add_filter(
            "Media Files",
            &["mp4", "mkv", "webm", "avi", "mov", "m4v", "ts", "flv"],
        );

    match dialog.pick_file() {
        Some(path) => path
            .to_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "Path is not valid UTF-8".to_string()),
        None => Err("File selection was cancelled".to_string()),
    }
}

#[tauri::command]
fn pick_subtitle_file() -> Result<String, String> {
    let dialog = rfd::FileDialog::new()
        .set_title("Choose a subtitle file")
        .add_filter(
            "Subtitle Files",
            crate::media::player::tracks::EXTERNAL_SUBTITLE_EXTENSIONS,
        );

    match dialog.pick_file() {
        Some(path) => path
            .to_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "Path is not valid UTF-8".to_string()),
        None => Err("File selection was cancelled".to_string()),
    }
}

/// §52 Save As: pick the destination FOLDER for the exported movie.
/// The retention layer builds the final file path from the cached
/// filename — the picker returns a directory, never a file overwrite
/// decision made blind.
#[tauri::command]
fn pick_save_folder() -> Result<String, String> {
    let dialog = rfd::FileDialog::new().set_title("Choose where to save the movie");
    match dialog.pick_folder() {
        Some(path) => path
            .to_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "Path is not valid UTF-8".to_string()),
        None => Err("Folder selection was cancelled".to_string()),
    }
}

fn compatibility_window(
    window: &tauri::WebviewWindow,
    offer: app_runtime::legacy_window_consent::PendingWindow,
) -> Result<Option<app_runtime::legacy_window_consent::ConfirmedWindow>, String> {
    offer.confirm(|dest| tauri::async_runtime::block_on(confirm_local_playback_window(window,dest.into(),
        "This compatibility action opens a separate browser. It does not establish sign-in or playback readiness.")))
}

#[tauri::command]
async fn launch_provider(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    provider_id: String,
    selection_key: Option<String>,
    url: String,
    mode: String,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party window can request a browser.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let operations = app.state::<ChromeOperations>();
        let runtime = app.state::<app_runtime::AppRuntime>();
        launch_provider_compat(
            &app,
            &window,
            &operations,
            &runtime,
            provider_id,
            (selection_key, url, mode),
        )
    })
    .await
    .map_err(|_| "The browser request did not complete.".to_owned())?
}
fn launch_provider_compat(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
    operations: &ChromeOperations,
    runtime: &app_runtime::AppRuntime,
    provider_id: String,
    selection: (Option<String>, String, String),
) -> Result<app_runtime::AppSnapshot, String> {
    let (selection_key, url, mode) = selection;
    crate::providers::sync::require_authorized_provider_session(&provider_id)?;
    let operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
    use crate::providers::sync::{provider_id_from_str, provider_mode_gate, ProviderModeGate};

    // F56/F57: the mode gate stays doubly enforced. The diagnostic is only
    // consulted for PROVIDER_SHARED (as before), and even a verified device is
    // then refused by the second check — the experimental path is unreachable
    // from a stable build.
    let shared_verified = mode == "PROVIDER_SHARED"
        && runtime
            .list_provider_diagnostics()
            .into_iter()
            .any(|record| record.provider_id == provider_id && record.shared_available);
    match provider_mode_gate(&mode, shared_verified) {
        ProviderModeGate::Stable => {}
        ProviderModeGate::SharedUnverified => {
            return Err(
                "MP-CAPTURE-001 This build does not share provider video. Start a manual room for separate website playback."
                    .to_string(),
            );
        }
        ProviderModeGate::Unsupported => {
            return Err("MP-PROVIDER-002 unsupported provider mode".to_string());
        }
    }

    let provider = provider_id_from_str(&provider_id)
        .ok_or_else(|| "MP-PROVIDER-002 unsupported provider".to_string())?;

    let key = selection_key
        .as_deref()
        .ok_or("Preview and confirm content before creating a provider party.")?;
    runtime.validate_confirmed_provider_content(&provider_id, key)?;
    // Treat the observed canonical identity as authoritative, including for
    // direct IPC callers with a valid key but a different or unsafe URL.
    let url = runtime.confirmed_provider_url(&provider_id, key, &url)?;

    if runtime.existing_provider_route(&provider_id).is_some() {
        runtime.validate_provider_ready_for_room()?;
        return Ok(runtime.attach_launched_provider(provider_id, url));
    }

    // Reuse an existing managed session for the same provider when the
    // browser is already open and ready; otherwise launch a fresh one.
    if runtime.session_matches_provider(&provider_id) {
        runtime.validate_provider_ready_for_room()?;
        let snapshot = runtime.attach_launched_provider(provider_id.clone(), url);
        return Ok(snapshot);
    }

    // The UI's copy of the page URL can be stale or empty by the time the user
    // presses "Create party" — see `resolve_provider_launch_url`. Fall back to
    // the page the backend itself opened for this provider rather than rejecting
    // a flow that is actually valid.
    let snapshot = runtime.snapshot();
    let url = crate::providers::sync::resolve_provider_launch_url(
        provider,
        &url,
        snapshot.provider.provider_id.as_deref(),
        snapshot.provider.url.as_deref(),
        &provider_id,
    )
    .ok_or_else(|| "MP-PROVIDER-002 provider URL mismatch".to_string())?;
    let pending = app_runtime::legacy_window_consent::PendingWindow::prepare(
        runtime,
        &provider_id,
        &url,
        Some(key),
    )?;
    drop(operation);
    let Some(approval) = compatibility_window(window, pending)? else {
        return Ok(runtime.snapshot());
    };
    let _operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
    let (session, owner) = launch_provider_chrome(app, &provider_id, &url, approval)?;
    runtime.adopt_compat_browser(provider_id, Some(url), session, owner)
}

/// Finds Chrome, allocates a local CDP port, and launches a fresh managed
/// browser session for a provider URL. Closes any previous provider session.
fn launch_provider_chrome(
    app: &tauri::AppHandle,
    provider_id: &str,
    url: &str,
    mut approval: app_runtime::legacy_window_consent::ConfirmedWindow,
) -> Result<
    (
        crate::providers::chrome::ManagedChromeSession,
        app_runtime::legacy_window_consent::Completion,
    ),
    String,
> {
    use crate::providers::chrome::{
        build_launch_plan, default_chrome_candidates, find_chrome, launch_confirmed_room,
        ManagedChromeError,
    };

    let chrome_path = find_chrome(&default_chrome_candidates()).map_err(|e| e.to_string())?;
    let profiles_root = prepare_managed_profile(app, provider_id)?;
    let plan = build_launch_plan(chrome_path, &profiles_root, provider_id, url)
        .map_err(|e| e.to_string())?;
    approval.retire_previous()?;
    let owner = approval.completion();
    launch_confirmed_room(plan, |spawn| {
        approval
            .dispatch(spawn)
            .map_err(ManagedChromeError::Process)?
    })
    .map(|s| (s, owner))
    .map_err(|e| e.to_string())
}

/// Stable across app updates; Chrome owns all credential encryption in this
/// dedicated non-default user-data directory. Never migrate ordinary profiles.
fn managed_profiles_root(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|path| path.join("managed-chrome").join("profiles"))
        .map_err(|e| format!("MP-PROVIDER-006 could not locate application data: {e}"))
}

fn prepare_managed_profile(
    app: &tauri::AppHandle,
    provider: &str,
) -> Result<std::path::PathBuf, String> {
    let root = managed_profiles_root(app)?;
    crate::providers::chrome::profile::migrate_legacy_profile(
        &root,
        &std::env::temp_dir().join("MoviePartyProfiles"),
        provider,
    )
    .map_err(|error| error.to_string())?;
    Ok(root)
}

#[tauri::command]
fn reset_provider_session(
    app: tauri::AppHandle,
    operations: tauri::State<'_, ChromeOperations>,
    provider_id: String,
    confirmed: bool,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    window: tauri::WebviewWindow,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" || runtime.snapshot().privacy_mode {
        return Err("The app's provider profile cannot be cleared here.".into());
    }
    let _operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
    if !confirmed {
        return Err(crate::providers::chrome::ManagedChromeError::ConfirmationRequired.to_string());
    }
    if crate::providers::sync::provider_id_from_str(&provider_id).is_none() {
        return Err("MP-PROVIDER-002 unsupported provider".into());
    }
    runtime.prepare_provider_reset(&provider_id)?;
    crate::providers::chrome::profile::reset_profile(
        &managed_profiles_root(&app)?,
        &provider_id,
        confirmed,
    )
    .map_err(|e| e.to_string())?;
    Ok(runtime.provider_session_was_reset(&provider_id))
}

#[tauri::command]
async fn prepare_provider_content(
    provider_id: String,
    target_id: String,
    selection_key: String,
    resume_id: Option<String>,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::providers::content::ChooserSnapshot, String> {
    runtime
        .prepare_provider_content(
            &provider_id,
            &target_id,
            &selection_key,
            resume_id.as_deref(),
        )
        .await
}

#[tauri::command]
async fn create_prepared_provider_party(
    provider_id: String,
    selection_key: String,
    url: String,
    resume_id: Option<String>,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    crate::providers::sync::require_authorized_provider_session(&provider_id)?;
    runtime
        .create_prepared_provider_party(&provider_id, &selection_key, &url, resume_id.as_deref())
        .await
}

#[tauri::command]
fn provider_resume_candidate(
    session_id: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::continue_watching::ProviderResume, String> {
    runtime.provider_resume_candidate(&session_id)
}

/// Opens the selected provider's home page in the managed browser so the user
/// can authenticate on the provider's own page. Reuses an existing session
/// for the same provider instead of spawning a duplicate browser process.
#[tauri::command]
async fn open_provider_browser(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    provider_id: String,
    title: Option<String>,
    direct_url: Option<String>,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party window can request a browser.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let operations = app.state::<ChromeOperations>();
        let runtime = app.state::<app_runtime::AppRuntime>();
        open_provider_browser_compat(
            &app,
            &window,
            &operations,
            &runtime,
            provider_id,
            title,
            direct_url,
        )
    })
    .await
    .map_err(|_| "The browser request did not complete.".to_owned())?
}
fn open_provider_browser_compat(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
    operations: &ChromeOperations,
    runtime: &app_runtime::AppRuntime,
    provider_id: String,
    title: Option<String>,
    direct_url: Option<String>,
) -> Result<app_runtime::AppSnapshot, String> {
    crate::providers::sync::require_authorized_provider_session(&provider_id)?;
    let operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
    use crate::providers::sync::{provider_home_url, provider_id_from_str};

    let provider = provider_id_from_str(&provider_id)
        .ok_or_else(|| "MP-PROVIDER-002 unsupported provider".to_string())?;
    let recovery = runtime.active_provider_browser(&provider_id)?;
    let explicit = recovery.is_some() || title.is_some() || direct_url.is_some();
    let url = if let Some((_, canonical)) = recovery.as_ref() {
        canonical.clone()
    } else if let Some(direct) = direct_url {
        crate::providers::content::destination(&provider_id, &direct)?
    } else if let Some(search) = title {
        crate::providers::sync::provider_search_url(provider, &search)
            .filter(|_| search.chars().count() <= 180)
            .ok_or("Enter a short title for provider search.")?
    } else {
        provider_home_url(provider).to_string()
    };

    let choice = if let Some((route, _)) = recovery {
        route
    } else if provider_id == "youtube" {
        // YouTube's official player route remains the supported path.
        app_runtime::browser_preferences::BrowserChoice::Managed
    } else {
        runtime.browser_preferences().choice(&provider_id)
    };
    if choice.existing() {
        let pending = app_runtime::legacy_window_consent::PendingWindow::prepare(
            runtime,
            &provider_id,
            &url,
            None,
        )?;
        drop(operation);
        let Some(approval) = compatibility_window(window, pending)? else {
            return Ok(runtime.snapshot());
        };
        let _operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
        return runtime.begin_existing_provider(provider_id, choice, &url, approval);
    }

    // Reuse the existing session when the browser is already running for this
    // provider; never spawn a duplicate browser process for the same session.
    if runtime.session_matches_provider(&provider_id) {
        if explicit {
            runtime.navigate_provider_to(&provider_id, &url)?;
            return Ok(runtime
                .update_provider_readiness(crate::providers::sync::ProviderReadiness::Navigating));
        }
        let (login_required, media_detected, access) =
            runtime.detect_provider_session_status(&provider_id)?;
        let readiness = crate::providers::sync::readiness_from_detection_with_access(
            login_required,
            access,
            media_detected,
        );
        return Ok(runtime.update_provider_readiness(readiness));
    }

    let pending = app_runtime::legacy_window_consent::PendingWindow::prepare(
        runtime,
        &provider_id,
        &url,
        None,
    )?;
    drop(operation);
    let Some(approval) = compatibility_window(window, pending)? else {
        return Ok(runtime.snapshot());
    };
    let _operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
    let (session, owner) = launch_provider_chrome(app, &provider_id, &url, approval)?;
    runtime.adopt_compat_browser(provider_id, None, session, owner)
}

/// Checks the current provider session's login and media state over CDP and
/// updates the truthful readiness. Never inspects or exposes credentials.
#[tauri::command]
fn check_provider_status(
    provider_id: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    if runtime.existing_provider_route(&provider_id).is_some() {
        runtime.refresh_provider_content(&provider_id)?;
        return Ok(runtime.snapshot());
    }
    if !runtime.session_matches_provider(&provider_id) {
        return Ok(runtime
            .update_provider_readiness(crate::providers::sync::ProviderReadiness::NotStarted));
    }
    let (login_required, media_detected, access) =
        runtime.detect_provider_session_status(&provider_id)?;
    let readiness = crate::providers::sync::readiness_from_detection_with_access(
        login_required,
        access,
        media_detected,
    );
    Ok(runtime.update_provider_readiness(readiness))
}

/// Navigates the managed provider browser to the provider's own search page
/// for a user-entered title. The provider remains authoritative for catalogue
/// results; Movie Party never scrapes the catalogue.
#[tauri::command]
fn navigate_provider_title(
    provider_id: String,
    title: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    use crate::providers::sync::{provider_id_from_str, provider_search_url};

    let provider = provider_id_from_str(&provider_id)
        .ok_or_else(|| "MP-PROVIDER-002 unsupported provider".to_string())?;
    if !runtime.session_matches_provider(&provider_id) {
        return Err(
            "MP-PROVIDER-003 open the provider browser before choosing a title".to_string(),
        );
    }
    let url = provider_search_url(provider, &title)
        .ok_or_else(|| "MP-PROVIDER-003 enter a movie or show title".to_string())?;

    runtime.navigate_provider_to(&provider_id, &url)?;
    Ok(runtime.update_provider_readiness(crate::providers::sync::ProviderReadiness::Navigating))
}

#[tauri::command]
async fn youtube_driver(
    scope: app_runtime::youtube::YoutubeScope,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("The YouTube player belongs to the main Movie Party window.".into());
    }
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let operations = app.state::<ChromeOperations>();
        let _operation = operations.0.lock().unwrap_or_else(|e| e.into_inner());
        runtime.youtube_driver_for(&scope)
    })
    .await
    .map_err(|_| "Player handoff failed".to_string())?
}

#[tauri::command]
async fn open_managed_youtube_fallback(
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    scope: app_runtime::youtube::YoutubeScope,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("Only the main Movie Party window can open the optional browser.".into());
    }
    runtime.confirm_managed_youtube(scope, |url| async {
        confirm_local_playback_window(&window, url, "Movie Party will open a separate managed Chromium window. Sync resumes only if the current title and player are verified.").await
    }).await
}
#[tauri::command]
fn youtube_attach(
    scope: app_runtime::youtube::YoutubeScope,
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::youtube::EmbedAttachment, String> {
    if window.label() != "main" {
        return Err("Only the main window can attach the YouTube player.".into());
    }
    runtime.youtube_attach_for(&scope)
}
#[tauri::command]
fn youtube_detach(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    lease: String,
) -> Result<(), String> {
    runtime.youtube_detach(&lease)
}
#[tauri::command]
async fn friend_invite_signed(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::friendship::SentInvite, String> {
    runtime.friend_invite_signed().await
}

/// Read an invitation without acting on it. Nothing is committed until the user
/// accepts, so a deep link arriving from the OS cannot create a friendship.
#[tauri::command]
fn preview_friend_invite(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    link: String,
) -> Result<app_runtime::friendship::IncomingInvite, String> {
    runtime.preview_friend_invite(&link)
}

#[tauri::command]
async fn accept_friend_invitation(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    nonce: String,
) -> Result<app_runtime::friendship::AcceptanceResult, String> {
    runtime.accept_friend_invitation(nonce).await
}

/// Ask the invitation's issuer again about an acceptance it has not confirmed.
#[tauri::command]
async fn retry_friend_acceptance(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    nonce: String,
) -> Result<app_runtime::friendship::AcceptanceResult, String> {
    runtime.retry_friend_acceptance(nonce).await
}

/// Invitations addressed to this device that still await a decision, including
/// ones received before a restart.
#[tauri::command]
fn pending_friend_invites(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Vec<app_runtime::friendship::IncomingInvite> {
    runtime.pending_friend_invites()
}

/// Invitation links this device issued that nobody has accepted yet.
#[tauri::command]
fn outgoing_friend_invites(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Vec<app_runtime::friendship::OutgoingInvite> {
    runtime.outgoing_friend_invites()
}

/// Withdraw a pending invitation link this device issued.
#[tauri::command]
fn revoke_friend_invite(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    nonce: String,
) -> Result<(), String> {
    runtime.revoke_friend_invite(&nonce)
}

#[tauri::command]
fn decline_friend_invitation(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    nonce: String,
) -> Result<(), String> {
    runtime.decline_friend_invitation(nonce)
}

#[tauri::command]
fn block_friend(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Result<String, String> {
    runtime
        .block_friend(&peer_key)
        .map(|state| state.as_str().to_string())
}

#[tauri::command]
fn unblock_friend(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Result<String, String> {
    runtime
        .unblock_friend(&peer_key)
        .map(|state| state.as_str().to_string())
}

/// Removal records a position rather than deleting the record, so the revocation
/// outlives the link that created it.
#[tauri::command]
fn remove_friend_trust(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Result<String, String> {
    runtime
        .remove_friend_trust(&peer_key)
        .map(|state| state.as_str().to_string())
}

/// Every saved friend's trust position, in one call.
#[tauri::command]
fn friendship_states(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> Vec<(String, String)> {
    runtime
        .friendship_states()
        .into_iter()
        .map(|(key, state)| (key, state.as_str().to_string()))
        .collect()
}

#[tauri::command]
fn friendship_state(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Option<String> {
    runtime
        .friendship_state(&peer_key)
        .map(|state| state.as_str().to_string())
}

// ── Batch 9: guided friend + Tailscale onboarding ──────────────────────

/// Start the wizard for one peer. `my_side` decides which direction the
/// connection runs, so the sharing advice can be correct.
#[tauri::command]
fn onboarding_begin(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
    my_side: String,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    runtime.onboarding_begin(&peer_key, &my_side)
}

#[tauri::command]
fn onboarding_cancel(runtime: tauri::State<'_, app_runtime::AppRuntime>) {
    runtime.onboarding_cancel();
}

/// The current wizard state. Never fails: with no session it returns the idle
/// shape so the shell can route normally.
#[tauri::command]
fn onboarding_view(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::onboarding::OnboardingView {
    runtime
        .onboarding_view()
        .unwrap_or_else(|_| runtime.onboarding_idle_view())
}

#[tauri::command]
fn onboarding_set_side(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    my_side: String,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    runtime.onboarding_set_side(&my_side)
}

#[tauri::command]
fn onboarding_choose_method(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    method: String,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    runtime.onboarding_choose_method(&method)
}

/// Opens the official Tailscale admin page for the chosen method. Nothing is
/// created, installed or changed here — the user does that in Tailscale.
#[tauri::command]
fn onboarding_open_admin(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    let url = runtime.onboarding_admin_url()?;
    open_external_url(&url)?;
    runtime.onboarding_view()
}

/// Pastes a share/invite link. Movie Party keeps it in memory only, returns its
/// fingerprint, and never stores or logs the token.
#[tauri::command]
fn onboarding_paste_share_link(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    link: String,
) -> Result<crate::onboarding::ShareLinkSummary, String> {
    runtime.onboarding_paste_share_link(&link)
}

/// Opens the pasted link in the user's own browser, on their explicit request.
#[tauri::command]
fn onboarding_open_share_link(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<(), String> {
    let url = runtime.onboarding_share_link_url()?;
    open_external_url(&url)
}

/// The user reports their partner's link never worked. Movie Party cannot see
/// another tailnet's shares, so this is the only honest source of that state.
#[tauri::command]
fn onboarding_report_link_expired(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    runtime.onboarding_report_link_expired()
}

/// Re-reads the local Tailscale CLI and recomputes the wizard.
#[tauri::command]
async fn onboarding_refresh(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    runtime.onboarding_refresh().await
}

/// A real `tailscale ping` toward the peer. Proves reachability only; "Connected"
/// still waits for a transport handshake.
#[tauri::command]
async fn onboarding_check_reachability(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::onboarding::OnboardingView, String> {
    runtime.onboarding_check_reachability().await
}

/// The copyable invitation: signed Movie Party invite + Tailscale steps. Never
/// carries the pasted share link.
#[tauri::command]
async fn onboarding_invitation_package(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::onboarding::InvitationPackage, String> {
    runtime.onboarding_invitation_package().await
}

// ── Batch 10: what may be automated on Tailscale's control plane ────────

/// The documented capability matrix. Every row quotes the page it came from,
/// and no row claims automation without a named, narrow scope.
#[tauri::command]
fn tailscale_access_matrix(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::tailscale_access::AccessMatrixView {
    runtime.tailscale_access_matrix()
}

/// Plans a share of **this** machine with exactly one person. Reads local status
/// only; refuses an unreported role rather than guessing, and changes nothing.
#[tauri::command]
async fn tailscale_share_plan(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    recipient: String,
    lifetime_days: u32,
) -> Result<app_runtime::tailscale_access::SharePlanView, String> {
    runtime
        .tailscale_share_plan(&recipient, lifetime_days)
        .await
}

/// Whether a share still looks live from here. "No longer visible" is only said
/// when this device saw the node arrive through a share.
#[tauri::command]
async fn tailscale_revocation_state(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    peer_key: String,
) -> Result<app_runtime::tailscale_access::RevocationView, String> {
    runtime.tailscale_revocation_state(&peer_key).await
}

/// Opens the admin page for one of the two console actions, chosen by id so the
/// UI cannot send this path to an arbitrary URL.
#[tauri::command]
fn tailscale_open_console(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    action: String,
) -> Result<(), String> {
    let url = runtime.tailscale_console_url(&action)?;
    open_external_url(url)
}

#[tauri::command]
fn browser_preferences(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::browser_preferences::BrowserPreferences {
    runtime.browser_preferences()
}

#[tauri::command]
fn save_browser_preferences(
    settings: app_runtime::browser_preferences::BrowserPreferences,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::browser_preferences::BrowserPreferences, String> {
    runtime.save_browser_preferences(settings)
}

#[tauri::command]
fn requested_sites(
    window: tauri::WebviewWindow,
    edit: app_runtime::browser_preferences::requested_sites::RequestedSiteEdit,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<String>, String> {
    if window.label() != "main" {
        return Err("Only the main window can edit requested sites.".into());
    }
    runtime.requested_sites(edit)
}

/// Additive typed local site registry and static status. Registration grants
/// no DNS, player, external launch or authorization. Older renderer IPC stays.
#[tauri::command]
fn requested_site_statuses(
    window: tauri::WebviewWindow,
    edit: app_runtime::browser_preferences::requested_sites::RequestedSiteEdit,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<app_runtime::browser_preferences::requested_sites::RequestedSiteView>, String> {
    if window.label() != "main" {
        return Err("Only the main window can edit requested sites.".into());
    }
    runtime.requested_site_statuses(edit)
}

#[tauri::command]
fn browser_availability() -> Vec<app_runtime::browser_preferences::BrowserAvailability> {
    app_runtime::browser_preferences::browser_availability()
}

/// The opt-in existing-browser companion. Starting it writes the loopback
/// endpoint the native host reads, and nothing at all is installed here.
#[tauri::command]
fn companion_start(
    app: tauri::AppHandle,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::companion::CompanionStatus, String> {
    let directory = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Could not locate Movie Party's data directory".to_string())?;
    runtime.companion_start_at(&directory.join("companion-endpoint.json"))?;
    Ok(runtime.companion_status())
}

#[tauri::command]
fn companion_status(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::companion::CompanionStatus {
    runtime.companion_status()
}

#[tauri::command]
fn companion_stop(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::companion::CompanionStatus, String> {
    runtime.companion_stop();
    Ok(runtime.companion_status())
}

#[tauri::command]
fn companion_new_code(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::companion::CompanionStatus, String> {
    runtime.companion_new_code()?;
    Ok(runtime.companion_status())
}

#[tauri::command]
fn companion_unlink(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::companion::CompanionStatus {
    runtime.companion_unlink()
}

#[tauri::command]
fn companion_install_chosen_host(
    browser: app_runtime::browser_preferences::BrowserChoice,
    extension_id: String,
) -> Result<String, String> {
    app_runtime::AppRuntime::companion_install_chosen_host(browser, &extension_id)
}

/// M14: the opt-in phone remote. It serves one page on this machine's Tailscale
/// address, so the phone reaches it over the private tailnet and nothing is
/// hosted anywhere. Turning it on is an explicit action; it is off on every
/// launch until asked for.
#[tauri::command]
async fn mobile_start(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::mobile::MobileStatus, String> {
    runtime.mobile_start().await
}

#[tauri::command]
fn mobile_status(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> crate::mobile::MobileStatus {
    runtime.mobile_status()
}

#[tauri::command]
fn mobile_stop(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> crate::mobile::MobileStatus {
    runtime.mobile_stop();
    runtime.mobile_status()
}

/// A new six-digit code, single use and valid for five minutes. Issuing one
/// closes the previous code immediately.
#[tauri::command]
fn mobile_new_code(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::mobile::MobileStatus, String> {
    runtime.mobile_new_code()
}

#[tauri::command]
fn mobile_revoke_device(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    device_id: String,
) -> Result<crate::mobile::MobileStatus, String> {
    runtime.mobile_revoke_device(&device_id)
}

#[tauri::command]
fn mobile_set_device_capabilities(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    device_id: String,
    capabilities: Vec<crate::mobile::Capability>,
) -> Result<crate::mobile::MobileStatus, String> {
    runtime.mobile_set_device_capabilities(&device_id, capabilities)
}

/// The page's address as a QR code, so the phone opens it in one scan instead of
/// a person copying an IP address. Renderer only: no secret is encoded.
#[tauri::command]
fn mobile_pairing_qr(runtime: tauri::State<'_, app_runtime::AppRuntime>) -> Result<String, String> {
    let url = runtime
        .mobile_status()
        .url
        .ok_or_else(|| "MP-MOB-001 the phone remote is not running".to_string())?;
    let code = qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::M)
        .map_err(|e| format!("MP-MOB-010 could not encode the remote address: {e}"))?;
    Ok(code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(200, 200)
        .build())
}

#[tauri::command]
fn companion_remove_host(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    browser: app_runtime::browser_preferences::BrowserChoice,
) -> Result<(), String> {
    runtime.companion_remove_host(browser)
}

#[tauri::command]
fn youtube_preflight_event(
    window: tauri::WebviewWindow,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    event: crate::app_runtime::youtube::EmbedEvent,
) -> Result<app_runtime::AppSnapshot, String> {
    if window.label() != "main" {
        return Err("The YouTube player belongs to the main Movie Party window.".into());
    }
    runtime.youtube_preflight_event(event)
}

#[tauri::command]
fn youtube_event(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    context: providers::selection::SelectionContext,
    event: app_runtime::youtube::EmbedEvent,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.youtube_event(context, event)
}

#[tauri::command]
async fn focus_provider_playback(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::AppSnapshot, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.focus_provider_playback())
        .await
        .map_err(|_| "Could not focus managed Chrome".to_string())?
}

#[tauri::command]
fn set_provider_manual_sync(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    enabled: bool,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime.set_provider_manual_sync(enabled)
}

#[tauri::command]
async fn get_provider_content(
    provider_id: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::providers::content::ChooserSnapshot, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.refresh_provider_content(&provider_id))
        .await
        .map_err(|_| "Browser observation failed. Refresh the chooser.".to_string())?
}

#[tauri::command]
async fn confirm_provider_content(
    provider_id: String,
    target_id: String,
    selection_key: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::providers::content::ChooserSnapshot, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.confirm_provider_content(&provider_id, &target_id, &selection_key)
    })
    .await
    .map_err(|_| "Content confirmation failed. Refresh the chooser.".to_string())?
}

#[tauri::command]
async fn browse_provider_content(
    provider_id: String,
    input: String,
    direct: bool,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<crate::providers::content::ChooserSnapshot, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.browse_provider_content(&provider_id, &input, direct)
    })
    .await
    .map_err(|_| "Browser navigation failed. Retry in Chrome.".to_string())?
}

#[tauri::command]
async fn validate_provider_content(
    provider_id: String,
    selection_key: String,
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<(), String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.validate_confirmed_provider_content(&provider_id, &selection_key)
    })
    .await
    .map_err(|_| "Content verification failed. Refresh the chooser.".to_string())?
}

/// Compatibility receipt for old local IPC callers. Arbitrary managed remote
/// pages did not pass the native isolation gate. The production Paste Link
/// route is guarded native media or an explicit manual website handoff.
#[tauri::command]
fn launch_generic_link(url: String) -> Result<app_runtime::AppSnapshot, String> {
    drop(url);
    Err("MP-WEB-007 Arbitrary managed website playback is unavailable. Use a supported HTTPS video or a manual website room.".into())
}

/// M6A: ask the launched generic page which media elements it exposes. The
/// page is only made playback-ready when the choice is unambiguous.
#[tauri::command]
fn discover_generic_media(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    runtime.discover_generic_media()
}

/// M6A: the user's explicit choice among ambiguous candidates. Only tokens the
/// last discovery pass surfaced are accepted.
#[tauri::command]
fn select_generic_media(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    token: String,
) -> app_runtime::AppSnapshot {
    runtime.select_generic_media(token)
}

/// M18A: the guest agrees to open the host's page and to follow it. Nothing on
/// the guest's page is driven before this call.
///
/// `intent` is `shared` (open the address the host was able to share) or
/// `local` (the guest already has the page open itself).
#[tauri::command]
fn approve_generic_source(
    generation: u64,
    intent: String,
) -> Result<app_runtime::AppSnapshot, String> {
    let _ = generation;
    drop(intent);
    Err("MP-WEB-007 Arbitrary managed website playback is unavailable. Use a supported HTTPS video or a manual website room.".into())
}

/// Compatibility receipt only: never navigate an existing managed YouTube
/// session or a replacement room to a renderer-supplied arbitrary URL.
#[tauri::command]
fn open_generic_source_locally(url: String) -> Result<app_runtime::AppSnapshot, String> {
    drop(url);
    Err("MP-WEB-007 Arbitrary managed website playback is unavailable. Use a supported HTTPS video or a manual website room.".into())
}

#[cfg(test)]
mod legacy_web_cinema_ipc_tests {
    use super::*;

    #[test]
    fn launch_and_navigation_are_pure_unsupported_receipts() {
        // No browser/runtime state is accepted or created by any of the real
        // registered handlers. Deliberately do not resolve or fetch a URL.
        for input in [
            "https://example.invalid/film",
            "http://127.0.0.1/",
            "https://subscriber.invalid/film?token=fixture",
            "file:///tmp/fixture",
        ] {
            for err in [
                launch_generic_link(input.into()).unwrap_err(),
                open_generic_source_locally(input.into()).unwrap_err(),
            ] {
                assert!(err.starts_with("MP-WEB-007"), "{err}");
                assert!(!err.contains(input));
            }
        }
        for intent in ["shared", "local", "invalid"] {
            assert!(approve_generic_source(7, intent.into())
                .unwrap_err()
                .starts_with("MP-WEB-007"));
        }
    }
}

/// M18A: the guest answers a metadata-match prompt. A known mismatch is refused
/// in the state machine, not only in the UI.
#[tauri::command]
fn confirm_generic_source(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    generation: u64,
) -> app_runtime::AppSnapshot {
    runtime.confirm_generic_source(generation)
}

/// M18A: the host republishes its page descriptor (after a reload, a navigation
/// or an element swap) with a new generation.
#[tauri::command]
fn publish_generic_source(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::AppSnapshot {
    runtime.publish_generic_source();
    runtime.snapshot()
}

#[tauri::command]
fn create_schedule(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    room_id: String,
    media_id: String,
    scheduled_start_utc_ms: i64,
    planned_preload_utc_ms: i64,
    guest_device_id: String,
) -> Result<String, String> {
    runtime.create_schedule(
        &room_id,
        &media_id,
        scheduled_start_utc_ms,
        planned_preload_utc_ms,
        &guest_device_id,
    )
}

#[tauri::command]
fn create_and_broadcast_schedule(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    room_id: String,
    media_id: String,
    scheduled_start_utc_ms: i64,
    planned_preload_utc_ms: i64,
    guest_device_id: String,
    call_mode: String,
) -> Result<String, String> {
    runtime.create_and_broadcast_schedule(
        &room_id,
        &media_id,
        scheduled_start_utc_ms,
        planned_preload_utc_ms,
        &guest_device_id,
        &call_mode,
    )
}

#[tauri::command]
fn update_and_broadcast_schedule(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    schedule_id: String,
    media_id: String,
    planned_preload_utc_ms: i64,
    scheduled_start_utc_ms: i64,
) -> Result<(), String> {
    runtime.update_and_broadcast_schedule_media(
        &schedule_id,
        &media_id,
        planned_preload_utc_ms,
        scheduled_start_utc_ms,
    )
}

#[tauri::command]
fn cancel_and_broadcast_schedule(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    schedule_id: String,
) -> Result<(), String> {
    runtime.cancel_and_broadcast_schedule(&schedule_id)
}

/// §16 invitation: render the invite link as a QR code (SVG string) so
/// it can be shown in-app and scanned across devices. The command is a
/// renderer only — it never generates or validates invite secrets; the
/// caller passes the host's canonical movieparty:// link.
#[tauri::command]
fn invite_qr_svg(invite_url: String) -> Result<String, String> {
    let code =
        qrcode::QrCode::with_error_correction_level(invite_url.as_bytes(), qrcode::EcLevel::M)
            .map_err(|e| format!("MP-ROOM-001 could not encode invite link: {e}"))?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .build();
    Ok(svg)
}

#[tauri::command]
async fn guest_accept_schedule(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    schedule_id: String,
    accepted: bool,
    revision: Option<u64>,
) -> Result<app_runtime::AppSnapshot, String> {
    runtime
        .guest_accept_schedule_revision(&schedule_id, accepted, revision)
        .await
}

/// (UI_UX_SPEC §11): truthful prerequisite statuses for First Run.
/// Detection lives in Rust (§6 — native detection is backend work);
/// permissions are reported as NOT_REQUESTED unless the call-mode has
/// already exercised them (no premature prompts, §11 rule).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrerequisiteStatus {
    pub id: String,
    pub label: String,
    pub state: String, // "OK" | "NOT_REQUESTED" | "MISSING" | "OPTIONAL"
    pub detail: String,
}

#[tauri::command]
fn get_prerequisite_statuses() -> Vec<PrerequisiteStatus> {
    let libmpv = crate::media::player::detect_libmpv();
    let chrome = crate::providers::chrome::find_chrome(
        &crate::providers::chrome::default_chrome_candidates(),
    );
    vec![
        PrerequisiteStatus {
            id: "libmpv".to_string(),
            label: "Movie player (libmpv)".to_string(),
            state: if libmpv.available {
                "OK".into()
            } else {
                "MISSING".into()
            },
            detail: if libmpv.available {
                "Player runtime found".to_string()
            } else {
                "Bundled player runtime not found — local playback needs it".to_string()
            },
        },
        PrerequisiteStatus {
            id: "chrome".to_string(),
            label: "Google Chrome".to_string(),
            state: if chrome.is_ok() {
                "OK".into()
            } else {
                "MISSING".into()
            },
            detail: if chrome.is_ok() {
                "Provider browser found".to_string()
            } else {
                "Needed for Netflix/Prime/Hotstar sync mode".to_string()
            },
        },
        PrerequisiteStatus {
            id: "camera".to_string(),
            label: "Camera".to_string(),
            state: "NOT_REQUESTED".to_string(),
            detail: "Requested when you enable the video call".to_string(),
        },
        PrerequisiteStatus {
            id: "microphone".to_string(),
            label: "Microphone".to_string(),
            state: "NOT_REQUESTED".to_string(),
            detail: "Requested when you enable the call".to_string(),
        },
        PrerequisiteStatus {
            id: "notifications".to_string(),
            label: "Notifications".to_string(),
            state: "NOT_REQUESTED".to_string(),
            detail: "Enable for preload reminders".to_string(),
        },
        PrerequisiteStatus {
            id: "screen".to_string(),
            label: "Screen Recording".to_string(),
            state: "OPTIONAL".to_string(),
            detail: "Only needed for Shared Mode".to_string(),
        },
    ]
}

#[tauri::command]
fn list_schedules(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<crate::storage::sqlite::StoredSchedule>, String> {
    runtime.list_schedules()
}

#[tauri::command]
fn list_watchlist(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    runtime.list_watchlist()
}

#[tauri::command]
async fn add_watchlist_entry(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    input: crate::watchlist::WatchlistInput,
    file_choice: Option<String>,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.add_watchlist_entry_with_choice(input, file_choice)
    })
    .await
    .map_err(|_| "MP-STORE-001 Could not finish saving watchlist.".to_owned())?
}

#[tauri::command]
async fn pick_watchlist_file(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Option<crate::watchlist::FileChoice>, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || match pick_media_file() {
        Ok(path) => runtime
            .register_watchlist_file_choice(path.into())
            .map(Some),
        Err(error) if error == "File selection was cancelled" => Ok(None),
        Err(error) => Err(error),
    })
    .await
    .map_err(|_| "Could not select the movie file.".to_owned())?
}

#[tauri::command]
async fn resolve_watchlist_file(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    entry_id: String,
) -> Result<Option<String>, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.resolve_watchlist_file(&entry_id))
        .await
        .map_err(|_| "Movie file could not be checked.".to_owned())?
}

#[tauri::command]
fn set_watchlist_priority(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    entry_id: String,
    priority: u32,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    runtime.set_watchlist_priority(&entry_id, priority)
}

#[tauri::command]
fn move_watchlist_entry(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    entry_id: String,
    delta: i32,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    runtime.move_watchlist_entry(&entry_id, delta)
}

#[tauri::command]
fn move_watchlist_proposed_entry(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    scope: crate::watchlist::VisibleWatchlistMove,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    runtime.move_watchlist_proposed_entry(&scope)
}

#[tauri::command]
fn set_watchlist_watched(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    entry_id: String,
    watched: bool,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    runtime.set_watchlist_watched(&entry_id, watched)
}

#[tauri::command]
fn remove_watchlist_entry(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    entry_id: String,
) -> Result<Vec<crate::watchlist::WatchlistEntry>, String> {
    runtime.remove_watchlist_entry(&entry_id)
}

#[tauri::command]
fn get_social_view(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> app_runtime::social::SocialView {
    runtime.get_social_view()
}

#[tauri::command]
fn search_social(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    query: String,
    kinds: Option<Vec<String>>,
    limit: Option<u32>,
) -> Result<Vec<crate::social::search::SearchHit>, String> {
    runtime.search_social(query, kinds.unwrap_or_default(), limit)
}

#[tauri::command]
fn add_recommendation(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    input: crate::social::RecommendationInput,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.add_recommendation(input)
}

#[tauri::command]
fn vote_recommendation(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    recommendation_id: String,
    value: i8,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.vote_recommendation(&recommendation_id, value)
}

#[tauri::command]
fn remove_recommendation(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    recommendation_id: String,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.remove_recommendation(&recommendation_id)
}

#[tauri::command]
fn record_watch_history(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    input: crate::social::WatchHistoryInput,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.record_watch_history(input)
}

#[tauri::command]
fn clear_watch_history(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.clear_watch_history()
}

#[tauri::command]
fn set_social_share_policy(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    policy: crate::social::SharePolicy,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.set_social_share_policy(policy)
}

#[tauri::command]
fn create_episode_playlist(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    title: String,
    episodes: Vec<crate::social::episodes::EpisodeInput>,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.create_episode_playlist(&title, episodes)
}

#[tauri::command]
fn add_playlist_episode(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    playlist_id: String,
    input: crate::social::episodes::EpisodeInput,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.add_playlist_episode(&playlist_id, input)
}

#[tauri::command]
fn remove_playlist_episode(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    playlist_id: String,
    episode_id: String,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.remove_playlist_episode(&playlist_id, &episode_id)
}

#[tauri::command]
fn delete_episode_playlist(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    playlist_id: String,
) -> Result<app_runtime::social::SocialView, String> {
    runtime.delete_episode_playlist(&playlist_id)
}

/// M12: the wire shape of an episode transition.
///
/// The Rust enum stays typed (it is matched in the runtime); this flat view is
/// what the UI reads, with the user-facing sentence attached so the copy lives
/// next to the rule that produced it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct EpisodeTransitionView {
    kind: &'static str,
    playlist_id: Option<String>,
    episode_id: Option<String>,
    ordinal: Option<u32>,
    from_episode_id: Option<String>,
    hold: Option<&'static str>,
    message: String,
}

impl EpisodeTransitionView {
    fn from_transition(transition: crate::social::episodes::EpisodeTransition) -> Self {
        use crate::social::episodes::{EpisodeTransition, TransitionHold};
        match transition {
            EpisodeTransition::Advance {
                playlist_id,
                episode_id,
                ordinal,
                from_episode_id,
            } => Self {
                kind: "advance",
                playlist_id: Some(playlist_id),
                episode_id: Some(episode_id),
                ordinal: Some(ordinal),
                from_episode_id,
                hold: None,
                message: "Loading the next episode for everyone.".to_string(),
            },
            EpisodeTransition::Hold(reason) => Self {
                kind: "hold",
                playlist_id: None,
                episode_id: None,
                ordinal: None,
                from_episode_id: None,
                hold: Some(match reason {
                    TransitionHold::NotEveryoneReady => "notEveryoneReady",
                    TransitionHold::PartyInactive => "partyInactive",
                    TransitionHold::CurrentEpisodeUnknown => "currentEpisodeUnknown",
                    TransitionHold::NoFurtherEpisodes => "noFurtherEpisodes",
                }),
                message: reason.message().to_string(),
            },
            EpisodeTransition::Complete { playlist_id } => Self {
                kind: "complete",
                playlist_id: Some(playlist_id),
                episode_id: None,
                ordinal: None,
                from_episode_id: None,
                hold: None,
                message: "That was the last episode.".to_string(),
            },
        }
    }
}

#[tauri::command]
async fn advance_episode(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    playlist_id: String,
    current_episode_id: Option<String>,
) -> Result<EpisodeTransitionView, String> {
    let transition = runtime.advance_episode(&playlist_id, current_episode_id.as_deref())?;
    let advance_target = match &transition {
        crate::social::episodes::EpisodeTransition::Advance { episode_id, .. } => {
            Some(episode_id.clone())
        }
        _ => None,
    };
    // M19A: the announcement is not the transition. The host loads the episode
    // it just named, then the room collects readiness and playback starts
    // through the same coordinator every other start uses.
    if let Some(episode_id) = advance_target {
        runtime
            .start_owned_episode_playback(&playlist_id, &episode_id)
            .await?;
    }
    Ok(EpisodeTransitionView::from_transition(transition))
}

#[tauri::command]
fn push_local_social_to_host(runtime: tauri::State<'_, app_runtime::AppRuntime>) {
    runtime.push_local_social_to_host();
}

#[tauri::command]
fn record_continue_watching(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    input: crate::continue_watching::RecordInput,
) -> Result<Vec<crate::continue_watching::ResumeView>, String> {
    runtime.record_continue_watching(input)
}

#[tauri::command]
fn refresh_continue_watching(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<crate::continue_watching::ResumeView>, String> {
    runtime.refresh_continue_watching()
}

#[tauri::command]
fn dismiss_continue_watching(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    session_id: String,
) -> Result<Vec<crate::continue_watching::ResumeView>, String> {
    runtime.dismiss_continue_watching(&session_id)
}

#[tauri::command]
fn clear_continue_watching(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
) -> Result<Vec<crate::continue_watching::ResumeView>, String> {
    runtime.clear_continue_watching()
}

#[tauri::command]
fn update_schedule_media(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    schedule_id: String,
    media_id: String,
) -> Result<(), String> {
    runtime.update_schedule_media(&schedule_id, &media_id)
}

#[tauri::command]
fn update_schedule_preload(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    schedule_id: String,
    planned_preload_utc_ms: i64,
) -> Result<(), String> {
    runtime.update_schedule_preload(&schedule_id, planned_preload_utc_ms)
}

#[tauri::command]
fn delete_schedule(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    schedule_id: String,
) -> Result<(), String> {
    runtime.delete_and_broadcast_schedule(&schedule_id)
}

#[tauri::command]
fn retention_keep(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    media_id: String,
) -> Result<(), String> {
    runtime.retention_keep(&media_id)
}

#[tauri::command]
fn retention_remove(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    media_id: String,
) -> Result<(), String> {
    runtime.retention_remove(&media_id)
}

#[tauri::command]
fn retention_save_as(
    runtime: tauri::State<'_, app_runtime::AppRuntime>,
    media_id: String,
    destination: String,
) -> Result<std::path::PathBuf, String> {
    runtime.retention_save_as(&media_id, std::path::Path::new(&destination))
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AppMetadata {
    app_name: &'static str,
    /// The application version, taken from the crate's own package metadata
    /// (`src-tauri/Cargo.toml`). This is deliberately NOT a second hardcoded
    /// literal: `CARGO_PKG_VERSION` is the compile-time value of the same
    /// declaration the version-consistency gate compares against
    /// `package.json`, `tauri.conf.json` and `Cargo.lock`, so there is exactly
    /// one place to bump and no way for this field to drift from the others.
    app_version: &'static str,
    /// The commit the binary was built from, captured by `build.rs`. Diagnostics
    /// shows it beside the version so a bug report names an exact build.
    git_sha: &'static str,
    /// Full source and unambiguous binary marker are used by release
    /// verification without launching an installed GUI or exposing any secret.
    source_sha: &'static str,
    build_identity: &'static str,
    /// Additive package-qualification marker; older consumers may ignore it.
    build_qualification: &'static str,
    target_os: &'static str,
    target_arch: &'static str,
    protocol_major: u16,
    protocol_minor: u16,
}

#[cfg(test)]
mod tests {
    #[test]
    fn profile_startup_admits_no_commands_before_recovery() {
        use super::app_runtime::LocalProfileIssue;
        let gate = super::VerifiedLocalProfile::default();
        assert!(!gate.ready());
        for failure in [LocalProfileIssue::Storage, LocalProfileIssue::Identity] {
            assert_eq!(gate.finish(Err(failure)), Err(failure));
            assert!(!gate.ready());
            assert!(failure.message().contains("Quit"));
        }
        assert!(gate.finish(Ok(())).is_ok() && gate.ready());
        assert!(gate.finish(Err(LocalProfileIssue::Identity)).is_err() && !gate.ready());
    }

    use super::*;

    #[test]
    fn b4_retired_display_diagnostic_rejects_all_registered_providers() {
        let known = crate::providers::sync::provider_capabilities();
        assert!(!known.is_empty());
        for provider in known {
            for _ in 0..2 {
                assert_eq!(
                    run_provider_shared_diagnostic(provider.id.clone()).unwrap_err(),
                    "MP-DIAG-004 The old display diagnostic is no longer available. Shared website playback is unavailable."
                );
            }
        }
        assert_eq!(
            run_provider_shared_diagnostic("unsupported-fixture".into()).unwrap_err(),
            "MP-PROVIDER-002 unsupported provider"
        );
    }

    #[test]
    fn metadata_matches_protocol_v1() {
        let metadata = app_metadata();

        assert_eq!(metadata.app_name, APP_NAME);
        assert_eq!(
            metadata.build_identity,
            format!(
                "MP_BUILD_IDENTITY_V1|{}|{}|{}.{}|",
                metadata.source_sha, metadata.app_version, PROTOCOL_MAJOR, PROTOCOL_MINOR
            )
        );
        assert!(metadata.build_qualification.starts_with(&format!(
            "MP_BUILD_QUALIFICATION_V1|{}|{}|",
            metadata.source_sha, metadata.app_version
        )));
        let fields: Vec<_> = metadata.build_qualification.split('|').collect();
        assert_eq!(fields.len(), 7);
        assert!(matches!(fields[3], "release" | "developer"));
        assert!(matches!(
            fields[4],
            "system-curl" | "legacy-cli" | "w2-developer-candidate" | "unsupported"
        ));
        assert!(matches!(
            fields[5],
            "tracked-clean-source" | "unattested-source"
        ));
        assert!(
            metadata.source_sha == "unknown"
                || (metadata.source_sha.len() == 40
                    && metadata.source_sha.bytes().all(|b| b.is_ascii_hexdigit()))
        );

        assert_eq!(metadata.protocol_major, 1);
        assert_eq!(metadata.protocol_minor, 0);
    }

    /// The Settings "App version" row used to render the app *name*, because
    /// `app_metadata()` carried no version field at all and the frontend fell
    /// back to `info.appName`. These two assertions are the regression guard
    /// for that defect: the reported version must be the crate's real package
    /// version, and it must never be the app name.
    #[test]
    fn metadata_reports_the_package_version_not_the_app_name() {
        let metadata = app_metadata();

        assert_eq!(metadata.app_version, env!("CARGO_PKG_VERSION"));
        assert!(
            !metadata.app_version.is_empty(),
            "the version reported to the UI must never be empty"
        );
        assert_ne!(
            metadata.app_version, metadata.app_name,
            "the version field must not echo the app name"
        );
        // A real semver-shaped version, not a placeholder.
        let parts: Vec<&str> = metadata.app_version.split('.').collect();
        assert_eq!(
            parts.len(),
            3,
            "expected a three-part version, got {:?}",
            metadata.app_version
        );
        for part in parts {
            assert!(
                !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()),
                "every version component must be numeric, got {:?}",
                metadata.app_version
            );
        }
    }

    /// The wire format, not the struct: `AppMetadata` serialises for the
    /// frontend, which reads `appName`, `appVersion`, `gitSha` and
    /// `protocolMajor`. It went out as snake_case for a while because the
    /// struct had no rename attribute, so every row read `undefined` even
    /// though the pure mapping test passed.
    #[test]
    fn metadata_serialises_the_camel_case_keys_the_frontend_reads() {
        let json = serde_json::to_value(app_metadata()).expect("metadata serialises");

        for key in [
            "appName",
            "appVersion",
            "gitSha",
            "sourceSha",
            "buildIdentity",
            "buildQualification",
            "targetOs",
            "targetArch",
            "protocolMajor",
            "protocolMinor",
        ] {
            assert!(json.get(key).is_some(), "missing {key} in {json}");
        }

        // The build script always writes something: a 7–40 character hex commit
        // or the literal "unknown". Never an empty string that renders blank.
        assert_eq!(json["targetOs"], std::env::consts::OS);
        assert_eq!(json["targetArch"], std::env::consts::ARCH);
        let sha = json["gitSha"].as_str().expect("gitSha is a string");
        assert!(!sha.is_empty(), "gitSha must not be empty");
        assert!(
            sha == "unknown" || sha.chars().all(|c| c.is_ascii_hexdigit()),
            "gitSha must be a hex commit or \"unknown\", got {sha:?}"
        );
    }

    /// §16: the invite QR renderer produces a real scannable SVG for a
    /// canonical invite link — and rejects nothing it should accept (the
    /// renderer is content-agnostic; link validation lives in join_party).
    #[test]
    fn invite_qr_svg_renders_a_scannable_matrix() {
        let link = "movieparty://join/v1.1/EXAMPLE ROOM/abc123";
        let svg = invite_qr_svg(link.to_string()).expect("qr renders");

        assert!(svg.contains("<svg"), "must be an SVG document: {svg}");
        // A QR carries finder squares + the encoded payload — a real
        // render is hundreds of bytes, never a stub.
        assert!(svg.len() > 300, "rendered QR too small: {svg}");
        assert!(svg.contains("width="), "rendered at 240px scale");
        // Deterministic: same link, same render (stable UI, no flicker).
        let again = invite_qr_svg(link.to_string()).expect("qr renders again");
        assert_eq!(svg, again);
    }

    /// §16: the renderer accepts a real invite link at v1 size and
    /// produces the full finder/timing/data matrix — the QR is genuinely
    /// scannable, not a decorative stub.
    #[test]
    fn invite_qr_svg_encodes_a_real_invite_payload() {
        let link = "movieparty://join/v1.1/MOVIE ROOM 42/abcdefghij";
        let svg = invite_qr_svg(link.to_string()).expect("qr renders");
        // Structural guarantees of a real QR render (any version/size):
        // the module-carrying path element and the encoded viewBox.
        assert!(svg.contains("<path"), "module path present");
        assert!(svg.contains("viewBox="), "scaled viewBox present");
        // The payload length must be encoded — a longer link produces a
        // denser matrix (more path commands than a short one).
        let short = invite_qr_svg("movieparty://join/x".to_string()).expect("short link renders");
        assert!(svg.len() > short.len(), "longer invite → denser matrix");
    }
}
