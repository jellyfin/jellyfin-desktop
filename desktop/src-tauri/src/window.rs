//! Window management: fullscreen, always-on-top, cursor, and geometry
//! persistence compatible with the Qt `WindowManager` keys in `storage.json`.

use crate::settings::{self, Settings};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, Emitter, Manager, Monitor, PhysicalPosition, PhysicalSize, Resource, State, WebviewWindow, WindowEvent,
};
use tracing::{debug, info};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic, IsZoomed};

pub const MAIN_LABEL: &str = "main";
const DEFAULT_SIZE: (u32, u32) = (1280, 720);
const MIN_SIZE: (u32, u32) = (213, 120);
/// Geometry is stored once the window has stopped moving for this long ...
const GEOMETRY_SETTLE: Duration = Duration::from_millis(500);
/// ... or has been moving for this long without a pause.
const GEOMETRY_MAX_DELAY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Maximized,
    Minimized,
    Fullscreen,
}

/// What move and resize events leave behind for the (much slower) step that
/// stores the geometry. It remembers the last normal size and position, so
/// they survive the window being maximized before they were stored.
#[derive(Debug, Default)]
struct GeometryTracker {
    normal: Option<(PhysicalSize<u32>, PhysicalPosition<i32>)>,
    maximized: Option<bool>,
    /// First and latest event since the geometry was last stored.
    pending: Option<(Instant, Instant)>,
    timer_running: bool,
}

impl GeometryTracker {
    /// Records the window's current state. Minimized and fullscreen windows
    /// say nothing about the geometry to restore, so they change nothing.
    fn observe(&mut self, mode: Mode, size: PhysicalSize<u32>, pos: PhysicalPosition<i32>) {
        match mode {
            Mode::Normal => {
                self.normal = Some((size, pos));
                self.maximized = Some(false);
            }
            Mode::Maximized => self.maximized = Some(true),
            Mode::Minimized | Mode::Fullscreen => {}
        }
    }

    /// Notes an event; true when the caller has to start the store timer.
    fn touch(&mut self, now: Instant) -> bool {
        let first = self.pending.map_or(now, |(first, _)| first);
        self.pending = Some((first, now));
        !std::mem::replace(&mut self.timer_running, true)
    }

    /// How long the timer still has to wait. None ends the timer: the geometry
    /// is due now or, when nothing is pending, was already stored.
    fn remaining(&mut self, now: Instant) -> Option<Duration> {
        let wait = self.pending.and_then(|(first, last)| {
            let due = (last + GEOMETRY_SETTLE).min(first + GEOMETRY_MAX_DELAY);
            due.checked_duration_since(now).filter(|d| !d.is_zero())
        });
        self.timer_running = wait.is_some();
        wait
    }
}

pub struct WindowState {
    pub settings: Arc<Mutex<Settings>>,
    geometry: Mutex<GeometryTracker>,
    initial_size: Mutex<Option<PhysicalSize<u32>>>,
}

impl WindowState {
    pub fn new(settings: Arc<Mutex<Settings>>) -> Self {
        Self {
            settings,
            geometry: Mutex::default(),
            initial_size: Mutex::new(None),
        }
    }
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(MAIN_LABEL)
}

/// Per-screen-configuration key prefix, identical to the Qt implementation.
fn key_prefix(monitors: &[Monitor]) -> String {
    match monitors {
        [only] => format!("{}x{} screen: ", only.size().width, only.size().height),
        _ => format!("{} screens: ", monitors.len()),
    }
}

fn get_i64(settings: &Settings, key: &str) -> i64 {
    match settings.value_opt(settings::SECTION_STATE, key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn get_bool(settings: &Settings, key: &str) -> bool {
    settings
        .value_opt(settings::SECTION_STATE, key)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn get_string(settings: &Settings, key: &str) -> String {
    match settings.value_opt(settings::SECTION_STATE, key) {
        Some(Value::String(s)) => s,
        _ => String::new(),
    }
}

/// Applies the saved size/position/maximized state before the window shows.
pub fn restore_geometry(window: &WebviewWindow, state: &WindowState) {
    let monitors = window.available_monitors().unwrap_or_default();
    let prefix = key_prefix(&monitors);
    let (mut width, mut height, x, y, maximized, legacy) = {
        let s = state.settings.lock();
        let legacy = get_string(&s, "geometry");
        (
            get_i64(&s, &format!("{prefix}Width")),
            get_i64(&s, &format!("{prefix}Height")),
            get_i64(&s, &format!("{prefix}XPosition")),
            get_i64(&s, &format!("{prefix}YPosition")),
            get_bool(&s, &format!("{prefix}Window-Maximized")) || get_bool(&s, "maximized"),
            legacy,
        )
    };
    let mut pos = (x, y);
    let mut have_rect = width > 0 && height > 0;
    if !have_rect && !legacy.is_empty() {
        let parts: Vec<i64> = legacy.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if parts.len() == 4 {
            pos = (parts[0], parts[1]);
            width = parts[2];
            height = parts[3];
            have_rect = width > 0 && height > 0;
        }
    }

    let scale = window.scale_factor().unwrap_or(1.0);
    if have_rect {
        let width = (width.max(MIN_SIZE.0 as i64)) as u32;
        let height = (height.max(MIN_SIZE.1 as i64)) as u32;
        // Saved values are physical pixels (Qt saved logical, but both start as
        // defaults on first run of this shell, so just treat them as physical).
        let size = PhysicalSize::new(width, height);
        // Not recorded as the initial size: an unchanged initial size is stored
        // as "use the default", which would drop the size the user chose.
        let _ = window.set_size(size);

        // Only restore the position if it intersects a monitor.
        let fits = monitors.iter().any(|m| {
            let p = m.position();
            let s = m.size();
            let (mx, my, mw, mh) = (p.x as i64, p.y as i64, s.width as i64, s.height as i64);
            pos.0 < mx + mw && pos.0 + width as i64 > mx && pos.1 < my + mh && pos.1 + height as i64 > my
        });
        if fits {
            let _ = window.set_position(PhysicalPosition::new(pos.0 as i32, pos.1 as i32));
        } else {
            let _ = window.center();
        }
    } else {
        let size = PhysicalSize::new((DEFAULT_SIZE.0 as f64 * scale) as u32, (DEFAULT_SIZE.1 as f64 * scale) as u32);
        let _ = window.set_size(size);
        let _ = window.center();
        *state.initial_size.lock() = Some(size);
    }
    if maximized {
        let _ = window.maximize();
    }
    debug!("restored geometry: rect={have_rect} maximized={maximized} prefix={prefix:?}");
}

/// The window's current mode, client size and outer position, or None when the
/// window is gone. Runs for every move and resize step, so it only makes a few
/// cheap calls.
fn read_window(window: &WebviewWindow) -> Option<(Mode, PhysicalSize<u32>, PhysicalPosition<i32>)> {
    let fullscreen = window.is_fullscreen().ok()?;
    let hwnd = window.hwnd().ok()?;
    let hwnd = hwnd.0 as HWND;
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut outer = client;
    let mode = unsafe {
        if GetClientRect(hwnd, &mut client) == 0 || GetWindowRect(hwnd, &mut outer) == 0 {
            return None;
        }
        if IsIconic(hwnd) != 0 {
            Mode::Minimized
        } else if fullscreen {
            Mode::Fullscreen
        } else if IsZoomed(hwnd) != 0 {
            // Already true when the move event of a maximize arrives, unlike
            // Tauri's is_maximized, which only changes with the resize event.
            Mode::Maximized
        } else {
            Mode::Normal
        }
    };
    let size = PhysicalSize::new((client.right - client.left) as u32, (client.bottom - client.top) as u32);
    Some((mode, size, PhysicalPosition::new(outer.left, outer.top)))
}

/// Puts the tracked geometry into the settings (in memory) under the keys of
/// the current screen configuration.
fn store_geometry(window: &WebviewWindow, state: &WindowState) {
    let Some((mode, size, pos)) = read_window(window) else { return };
    let (normal, maximized) = {
        let mut tracker = state.geometry.lock();
        tracker.observe(mode, size, pos);
        tracker.pending = None;
        (tracker.normal.take(), tracker.maximized.take())
    };
    let monitors = window.available_monitors().unwrap_or_default();
    if monitors.is_empty() {
        return;
    }
    let prefix = key_prefix(&monitors);
    let initial_size = *state.initial_size.lock();

    let mut s = state.settings.lock();
    let mut set = |name: &str, value: Value| {
        s.set_value_no_save(settings::SECTION_STATE, &format!("{prefix}{name}"), value);
    };
    if let Some((size, pos)) = normal {
        let unchanged = initial_size == Some(size);
        set("Width", if unchanged { Value::Null } else { json!(size.width) });
        set("Height", if unchanged { Value::Null } else { json!(size.height) });
        set("XPosition", json!(pos.x));
        set("YPosition", json!(pos.y));
    }
    if let Some(maximized) = maximized {
        set("Window-Maximized", json!(maximized));
    }
}

/// Stores the geometry and queues it for writing. Main thread only.
fn save_geometry(app: &AppHandle) {
    let Some(window) = main_window(app) else { return };
    let state = app.state::<WindowState>();
    store_geometry(&window, &state);
    state.settings.lock().save_storage();
}

/// Stores the geometry and returns once every pending settings change,
/// geometry or not, is on disk. Called when the window closes and on exit.
pub fn flush_geometry(app: &AppHandle) {
    save_geometry(app);
    let flusher = app.state::<WindowState>().settings.lock().flusher();
    flusher.flush();
}

/// `AppHandle::restart` on the main thread ends the process without an
/// `ExitRequested` event, but drops the app's resources first, while the
/// window still exists. The regular exit path drops them too.
struct FlushOnExit(AppHandle);

impl Resource for FlushOnExit {}

impl Drop for FlushOnExit {
    fn drop(&mut self) {
        flush_geometry(&self.0);
    }
}

/// Called for every move and resize step: notes the new geometry and leaves
/// storing it to a timer that fires once the window has settled.
fn on_geometry_event(app: &AppHandle, window: &WebviewWindow) {
    let Some((mode, size, pos)) = read_window(window) else { return };
    let start_timer = {
        let state = app.state::<WindowState>();
        let mut tracker = state.geometry.lock();
        tracker.observe(mode, size, pos);
        tracker.touch(Instant::now())
    };
    if start_timer {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let wait = app.state::<WindowState>().geometry.lock().remaining(Instant::now());
                let Some(wait) = wait else { break };
                tokio::time::sleep(wait).await;
            }
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || save_geometry(&handle));
        });
    }
}

/// Hooks window events: geometry tracking, and hiding to the tray on close.
pub fn install_handlers(app: &AppHandle, window: &WebviewWindow) {
    app.resources_table().add(FlushOnExit(app.clone()));
    let handle = app.clone();
    let tracked = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(_) | WindowEvent::Moved(_) => on_geometry_event(&handle, &tracked),
        WindowEvent::CloseRequested { api, .. } => {
            flush_geometry(&handle);
            if crate::tray::enabled(&handle) {
                // Minimize to tray instead of quitting.
                api.prevent_close();
                if let Some(w) = main_window(&handle) {
                    let _ = w.hide();
                }
            }
        }
        _ => {}
    });
}

/// Applies the main-section settings that affect the window.
pub fn apply_settings(app: &AppHandle) {
    let Some(window) = main_window(app) else { return };
    let state = app.state::<WindowState>();
    let (fullscreen, on_top, always_fs) = {
        let s = state.settings.lock();
        (
            s.bool(settings::SECTION_MAIN, "fullscreen"),
            s.bool(settings::SECTION_MAIN, "alwaysOnTop"),
            s.bool(settings::SECTION_MAIN, "forceAlwaysFS"),
        )
    };
    if fullscreen || always_fs {
        let _ = window.set_fullscreen(true);
    }
    if on_top {
        let _ = window.set_always_on_top(true);
    }
}

pub fn set_fullscreen(app: &AppHandle, enable: bool) {
    if let Some(window) = main_window(app) {
        info!("fullscreen: {enable}");
        let _ = window.set_fullscreen(enable);
        if let Some(state) = app.try_state::<WindowState>() {
            let updates = state
                .settings
                .lock()
                .set_value_no_save(settings::SECTION_MAIN, "fullscreen", json!(enable));
            settings::commands::emit_updates(app, &updates);
        }
        let _ = app.emit("window:fullScreenSwitched", ());
    }
}

pub fn is_fullscreen(app: &AppHandle) -> bool {
    main_window(app).and_then(|w| w.is_fullscreen().ok()).unwrap_or(false)
}

#[tauri::command]
pub fn window_set_fullscreen(app: AppHandle, enable: bool) {
    set_fullscreen(&app, enable);
}

#[tauri::command]
pub fn window_is_fullscreen(app: AppHandle) -> bool {
    is_fullscreen(&app)
}

#[tauri::command]
pub fn window_toggle_fullscreen(app: AppHandle) {
    let now = is_fullscreen(&app);
    set_fullscreen(&app, !now);
}

#[tauri::command]
pub fn window_set_always_on_top(app: AppHandle, enable: bool) {
    if let Some(w) = main_window(&app) {
        let _ = w.set_always_on_top(enable);
    }
}

#[tauri::command]
pub fn window_is_always_on_top(app: AppHandle) -> bool {
    main_window(&app).and_then(|w| w.is_always_on_top().ok()).unwrap_or(false)
}

#[tauri::command]
pub fn window_toggle_always_on_top(app: AppHandle) {
    let now = window_is_always_on_top(app.clone());
    window_set_always_on_top(app, !now);
}

#[tauri::command]
pub fn window_set_cursor_visibility(app: AppHandle, visible: bool) {
    if let Some(w) = main_window(&app) {
        let _ = w.set_cursor_visible(visible);
    }
}

#[tauri::command]
pub fn window_raise(app: AppHandle) {
    if let Some(w) = main_window(&app) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[allow(dead_code)]
pub fn settings_of(state: &State<'_, WindowState>) -> Arc<Mutex<Settings>> {
    state.settings.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(w: u32, h: u32) -> PhysicalSize<u32> {
        PhysicalSize::new(w, h)
    }
    fn pos(x: i32, y: i32) -> PhysicalPosition<i32> {
        PhysicalPosition::new(x, y)
    }

    #[test]
    fn normal_geometry_survives_a_maximize_before_it_is_stored() {
        let mut t = GeometryTracker::default();
        t.observe(Mode::Normal, size(900, 600), pos(10, 20));
        t.observe(Mode::Normal, size(1000, 700), pos(10, 20));
        t.observe(Mode::Maximized, size(1920, 1017), pos(-8, -8));
        assert_eq!(t.normal, Some((size(1000, 700), pos(10, 20))));
        assert_eq!(t.maximized, Some(true));
        // and restoring it wins again
        t.observe(Mode::Normal, size(800, 500), pos(1, 2));
        assert_eq!(t.normal, Some((size(800, 500), pos(1, 2))));
        assert_eq!(t.maximized, Some(false));
    }

    #[test]
    fn minimized_and_fullscreen_change_nothing() {
        let mut t = GeometryTracker::default();
        t.observe(Mode::Fullscreen, size(1920, 1080), pos(0, 0));
        t.observe(Mode::Minimized, size(0, 0), pos(-32000, -32000));
        assert_eq!((t.normal, t.maximized), (None, None));
        t.observe(Mode::Maximized, size(1920, 1017), pos(-8, -8));
        t.observe(Mode::Minimized, size(0, 0), pos(-32000, -32000));
        assert_eq!((t.normal, t.maximized), (None, Some(true)));
    }

    #[test]
    fn one_timer_waits_for_the_window_to_settle() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut t = GeometryTracker::default();
        assert!(t.touch(t0), "the first event starts the timer");
        assert!(!t.touch(t0 + ms(400)), "later ones do not");
        assert_eq!(t.remaining(t0 + ms(500)), Some(ms(400)));
        assert!(!t.touch(t0 + ms(600)));
        assert_eq!(t.remaining(t0 + ms(900)), Some(ms(200)));
        assert_eq!(t.remaining(t0 + ms(1100)), None, "due");
        // an event before the geometry is stored starts a new timer
        assert!(t.touch(t0 + ms(1200)));
        // stored elsewhere in the meantime (window closed): the timer ends
        t.pending = None;
        assert_eq!(t.remaining(t0 + ms(1300)), None);
        assert!(t.touch(t0 + ms(1400)));
    }

    #[test]
    fn constant_movement_is_stored_at_the_latest_after_the_maximum_delay() {
        let t0 = Instant::now();
        let mut t = GeometryTracker::default();
        t.touch(t0);
        let almost = t0 + GEOMETRY_MAX_DELAY - Duration::from_millis(100);
        t.touch(almost);
        assert_eq!(t.remaining(almost), Some(Duration::from_millis(100)));
        assert_eq!(t.remaining(t0 + GEOMETRY_MAX_DELAY), None);
    }

    #[test]
    fn key_prefix_names_the_screen_setup() {
        assert_eq!(key_prefix(&[]), "0 screens: ");
    }
}
