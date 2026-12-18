//! Jellyfin Desktop shell: WebView2 (jellyfin-web) over libmpv (D3D11).

mod artwork;
mod cli;
mod connectivity;
mod display;
mod display_match;
mod input;
mod logging;
mod media_keys;
mod player;
mod power;
mod gpu;
mod profiles;
mod settings;
mod shell;
mod system;
mod tray;
mod urls;
mod video_host;
mod window;

use anyhow::{anyhow, Context, Result};
use parking_lot::Mutex;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::json;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tauri::webview::{Color, WebviewWindowBuilder};
use tauri::{Manager, RunEvent, WebviewUrl, WindowEvent};
use tracing::{error, info};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{
    LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST};

const SETTINGS_DESCRIPTION: &str = include_str!("../settings_description.json");
const APP_ORIGIN: &str = "http://tauri.localhost";
const LIBMPV: &str = "libmpv-2.dll";

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Blocks the calling thread until the user closes the message. Topmost because
/// the main window may be shown after it.
fn show_error(text: &str) {
    let (text, title) = (wide(text), wide("Jellyfin Desktop"));
    let style = MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST;
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), style) };
}

fn libmpv_path() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe().context("locate the executable")?;
    Ok(exe.with_file_name(LIBMPV))
}

/// Loads libmpv from the executable's directory, and from nowhere else.
///
/// The import is delay-loaded (see build.rs), so this must succeed before the
/// first mpv call: the delay-load helper then finds the module by name instead
/// of searching for it (which would include the current directory and PATH).
fn load_libmpv() -> Result<()> {
    let path = libmpv_path()?;
    let name = wide(&path);
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    if unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), flags) }.is_null() {
        let e = std::io::Error::last_os_error();
        return Err(anyhow!("could not load {}: {e}", path.display()));
    }
    Ok(())
}

/// Creates the player on its own thread and publishes it in `PlayerState`, so
/// that showing the first page does not wait for mpv.
///
/// The main thread must never wait for this: mpv's window is a child of
/// `video`, which the main thread owns, and creating it can need that thread to
/// process messages. If it fails the app stays usable for browsing.
fn start_player(app: tauri::AppHandle, settings: Arc<Mutex<settings::Settings>>, video: HWND, parent: HWND) -> Result<()> {
    let (video, parent) = (video as isize, parent as isize);
    std::thread::Builder::new()
        .name("player-init".into())
        .spawn(move || {
            let t0 = std::time::Instant::now();
            let result = load_libmpv().and_then(|_| {
                info!("libmpv loaded in {:?}", t0.elapsed());
                player::Player::new(app.clone(), settings, video as HWND, parent as HWND)
            });
            match result {
                Ok(player) => {
                    *app.state::<player::commands::PlayerState>().write() = Some(player);
                    info!("mpv initialized (video host {video:#x}) in {:?}", t0.elapsed());
                }
                Err(e) => {
                    error!("player initialization failed: {e:#}");
                    show_error(&format!("Playback is not available.\n\n{e:#}"));
                }
            }
        })
        .context("start the player thread")?;
    Ok(())
}

fn hwnd_of(window: &tauri::WebviewWindow) -> Result<HWND> {
    let handle = window.window_handle().context("window handle")?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Ok(h.hwnd.get() as HWND),
        _ => Err(anyhow!("not a Win32 window")),
    }
}

static WINDOW_REVEALED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Shows the main window exactly once (first page load, or the fallback timer).
fn reveal_window(window: &tauri::WebviewWindow) {
    if WINDOW_REVEALED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let _ = window.show();
    let _ = window.set_focus();
    info!("window shown");
}

struct Boot {
    cli: cli::Cli,
    profile: profiles::Profile,
    settings: Arc<Mutex<settings::Settings>>,
}

fn setup(app: &mut tauri::App, boot: &Boot) -> Result<()> {
    let t0 = std::time::Instant::now();
    let user_agent = app.state::<system::SystemState>().user_agent.clone();
    let (init_script, allow_zoom) = {
        let s = boot.settings.lock();
        (
            shell::build_init_script(&s, APP_ORIGIN, &user_agent),
            s.bool(settings::SECTION_MAIN, "allowBrowserZoom"),
        )
    };

    let mut browser_args = String::from(
        "--autoplay-policy=no-user-gesture-required --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection",
    );
    if !allow_zoom {
        browser_args.push_str(" --disable-pinch");
    }
    if boot.cli.ignore_certificate_errors {
        browser_args.push_str(" --ignore-certificate-errors");
    }
    if let Some(port) = &boot.cli.remote_debugging_port {
        browser_args.push_str(&format!(" --remote-debugging-port={port}"));
    }

    let window = WebviewWindowBuilder::new(app, window::MAIN_LABEL, WebviewUrl::App("index.html".into()))
        .title("Jellyfin Desktop")
        .inner_size(1280.0, 720.0)
        .min_inner_size(213.0, 120.0)
        .visible(false)
        .background_color(Color(0, 0, 0, 0))
        .zoom_hotkeys_enabled(allow_zoom)
        .disable_drag_drop_handler()
        .additional_browser_args(&browser_args)
        .user_agent(&user_agent)
        .data_directory(boot.profile.data_dir().join("WebView2"))
        .initialization_script(init_script)
        // Stay hidden until the first page has painted, so launch shows the
        // connect screen directly instead of a black frame.
        .on_page_load(|window, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                reveal_window(&window);
            }
        })
        .build()
        .context("create main window")?;
    info!("window + webview created in {:?}", t0.elapsed());

    let handle = app.handle().clone();
    window::restore_geometry(&window, &app.state::<window::WindowState>());
    window::install_handlers(&handle, &window);
    // Before the video host exists, so that mpv starts at the final size.
    window::apply_settings(&handle);

    // Video host child + mpv.
    let parent = hwnd_of(&window)?;
    video_host::apply_dark_title_bar(parent);
    let video = video_host::create(parent)?;
    let child = video as isize;
    let parent_i = parent as isize;
    window.on_window_event(move |event| {
        if let WindowEvent::Resized(_) = event {
            video_host::resize_to_parent(child as HWND, parent_i as HWND);
        }
    });

    start_player(handle.clone(), boot.settings.clone(), video, parent)?;

    info!("setup done at {:?}; waiting for first page load to show", t0.elapsed());
    // Safety net: never leave the user without a window if the page never loads.
    let fallback = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(4));
        reveal_window(&fallback);
    });

    *app.state::<media_keys::MediaKeysState>().lock() = media_keys::start(&handle, parent as isize);
    if let Err(e) = tray::install(&handle) {
        error!("tray icon failed: {e:#}");
    }
    Ok(())
}

pub fn run() {
    let cli = cli::parse_cli();

    if let Err(e) = profiles::init_paths(cli.config_dir.clone()) {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
    match cli::handle_profile_commands(&cli, profiles::paths()) {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    }

    match libmpv_path() {
        Ok(path) if !path.exists() => {
            show_error(&format!("{} is missing. Reinstalling Jellyfin Desktop may fix this.", path.display()));
            std::process::exit(1);
        }
        _ => {}
    }

    // The generated context parses every remote URL pattern of the capability
    // files once per allowed command, which is slow; let it overlap with the
    // work below that does not need it.
    let context = std::thread::spawn(|| -> tauri::Context<tauri::Wry> { tauri::generate_context!() });

    let (profile, profile_how) = match profiles::resolve_active_profile(profiles::paths(), cli.profile.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    };

    let mut settings = match settings::Settings::load(SETTINGS_DESCRIPTION, &profile.data_dir()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load settings: {e:#}");
            std::process::exit(1);
        }
    };

    let level = cli
        .log_level
        .clone()
        .unwrap_or_else(|| settings.string(settings::SECTION_MAIN, "logLevel"));
    let level = match level.as_str() {
        "debug" | "info" | "warn" | "error" => level,
        "fatal" | "disable" => "error".to_string(),
        _ => "info".to_string(),
    };
    let log_path = logging::init(&profile.log_dir(), &level);
    info!(
        "Starting Jellyfin Desktop {} (profile {:?}, log {})",
        env!("CARGO_PKG_VERSION"),
        profile.name(),
        log_path.display()
    );
    info!("Config directory: {} ({profile_how})", profile.data_dir().display());
    info!(
        "command line: {:?}; cwd {:?}",
        std::env::args().collect::<Vec<_>>(),
        std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default()
    );
    settings.log_summary();

    if let Some(fs) = cli.fullscreen {
        settings.set_value_no_save(settings::SECTION_MAIN, "fullscreen", json!(fs));
    }
    if let Some(layout) = &cli.layout {
        settings.set_value_no_save(settings::SECTION_MAIN, "layout", json!(layout));
    }
    if cli.ignore_certificate_errors {
        settings.set_value_no_save(settings::SECTION_MAIN, "ignoreSSLErrors", json!(true));
    }

    // The connect page checks the saved server before opening it; have the
    // answer ready by the time it asks.
    let early = connectivity::auto_connect_url(&settings.user_web_client())
        .map(|url| connectivity::EarlyProbe::start(url, settings.bool(settings::SECTION_MAIN, "ignoreSSLErrors")));

    let settings = Arc::new(Mutex::new(settings));
    let boot = Boot { cli, profile: profile.clone(), settings: settings.clone() };
    let t_ua = std::time::Instant::now();
    let user_agent = system::user_agent();
    info!("user agent {user_agent:?} resolved in {:?}", t_ua.elapsed());
    let t_build = std::time::Instant::now();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage::<settings::commands::SettingsState>(settings.clone())
        .manage::<player::commands::PlayerState>(parking_lot::RwLock::new(None))
        .manage(system::SystemState {
            settings: settings.clone(),
            profile: profile.clone(),
            web_client_version: Mutex::new(String::new()),
            connectivity_generation: AtomicU64::new(0),
            user_agent: user_agent.clone(),
        })
        .manage(Arc::new(system::ConnectivityCtx {
            settings: settings.clone(),
            generation: AtomicU64::new(0),
            early: Mutex::new(early),
        }))
        .manage(window::WindowState::new(settings.clone()))
        .manage::<media_keys::MediaKeysState>(parking_lot::Mutex::new(None))
        .invoke_handler(tauri::generate_handler![
            player::commands::player_load,
            player::commands::player_queue_media,
            player::commands::player_clear_queue,
            player::commands::player_play,
            player::commands::player_pause,
            player::commands::player_stop,
            player::commands::player_seek_to,
            player::commands::player_stream_switch,
            player::commands::player_get_position,
            player::commands::player_get_duration,
            player::commands::player_set_volume,
            player::commands::player_volume,
            player::commands::player_set_muted,
            player::commands::player_muted,
            player::commands::player_set_playback_rate,
            player::commands::player_set_audio_stream,
            player::commands::player_set_subtitle_stream,
            player::commands::player_set_audio_delay,
            player::commands::player_set_subtitle_delay,
            player::commands::player_set_video_rectangle,
            player::commands::player_set_video_only_mode,
            player::commands::player_get_audio_device_list,
            player::commands::player_set_audio_device,
            player::commands::player_user_command,
            player::commands::player_get_property,
            player::commands::player_set_web_playlist,
            player::commands::player_get_web_playlist,
            player::commands::player_get_current_web_playlist_item_id,
            player::commands::player_notify_shuffle_change,
            player::commands::player_notify_repeat_change,
            player::commands::player_notify_fullscreen_change,
            player::commands::player_notify_rate_change,
            player::commands::player_notify_queue_change,
            player::commands::player_notify_playback_stop,
            player::commands::player_notify_duration_change,
            player::commands::player_notify_playback_state,
            player::commands::player_notify_position,
            player::commands::player_notify_seek,
            player::commands::player_notify_metadata,
            player::commands::player_notify_volume_change,
            settings::commands::settings_set_value,
            settings::commands::settings_set_values,
            settings::commands::settings_value,
            settings::commands::settings_all_values,
            settings::commands::settings_remove_value,
            settings::commands::settings_reset_to_default,
            settings::commands::settings_descriptions,
            settings::commands::settings_ordered_sections,
            system::system_exit,
            system::system_restart,
            system::system_hello,
            system::system_open_external_url,
            system::system_check_server_connectivity,
            system::system_cancel_server_connectivity,
            system::system_get_capabilities_string,
            system::system_network_addresses,
            system::system_run_user_script,
            system::system_fetch_page_for_csp_workaround,
            input::input_execute_actions,
            input::input_set_volume,
            input::input_seek_to,
            input::input_set_rate,
            window::window_set_fullscreen,
            window::window_is_fullscreen,
            window::window_toggle_fullscreen,
            window::window_set_always_on_top,
            window::window_is_always_on_top,
            window::window_toggle_always_on_top,
            window::window_set_cursor_visibility,
            window::window_raise,
        ])
        .setup(move |app| {
            info!("tauri builder ready in {:?}", t_build.elapsed());
            if let Err(e) = setup(app, &boot) {
                error!("setup failed: {e:#}");
                return Err(Box::new(std::io::Error::other(e.to_string())));
            }
            Ok(())
        })
        .build(context.join().expect("tauri context"))
        .expect("error while building tauri application");

    app.run(|app, event| {
        if let RunEvent::ExitRequested { .. } = event {
            window::flush_geometry(app);
            display::restore_previous_mode();
            if let Some(p) = player::commands::player_from(app) {
                p.stop();
            }
        }
    });
}
