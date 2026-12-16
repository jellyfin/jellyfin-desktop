//! Downloads an item's primary image to a temp file so the Windows media
//! controls can show it (souvlaki wants a `file://` URL). Port of `AlbumArtProvider`.

use crate::settings::{self, commands::SettingsState};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use tracing::debug;

fn cache_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("jellyfin-desktop").join("artwork");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// One client per certificate policy, so connections and TLS state are reused.
/// The URLs carry the user's API key, so certificates are only ignored when the
/// user asked for that with `main.ignoreSSLErrors`.
fn client(ignore_ssl_errors: bool) -> Option<&'static reqwest::Client> {
    static CLIENTS: [OnceLock<Option<reqwest::Client>>; 2] = [OnceLock::new(), OnceLock::new()];
    CLIENTS[ignore_ssl_errors as usize]
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(crate::system::user_agent())
                .danger_accept_invalid_certs(ignore_ssl_errors)
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .ok()
        })
        .as_ref()
}

/// Shown for items without artwork: souvlaki cannot remove a cover, so the one
/// of the previous item would stay.
fn app_icon() -> Option<String> {
    let path = cache_dir().join("app-icon.png");
    if !path.exists() {
        std::fs::write(&path, include_bytes!("../icons/icon.png")).ok()?;
    }
    Some(crate::urls::file_url(&path))
}

/// Fetches the artwork in the background, then updates the media controls.
pub fn request(app: AppHandle, item: Value, stream_url: String, base_url: String) {
    // A slow download must not replace the details of an item started later.
    static NEWEST: AtomicU64 = AtomicU64::new(0);
    let number = NEWEST.fetch_add(1, Ordering::SeqCst) + 1;
    let Some((url, file_name)) = crate::urls::artwork_image(&item, &stream_url, &base_url) else {
        crate::media_keys::set_metadata(&app, &item, app_icon());
        return;
    };

    tauri::async_runtime::spawn(async move {
        let path = cache_dir().join(file_name);
        if !path.exists() {
            let ignore_ssl_errors = app
                .try_state::<SettingsState>()
                .is_some_and(|s| s.lock().bool(settings::SECTION_MAIN, "ignoreSSLErrors"));
            let Some(client) = client(ignore_ssl_errors) else { return };
            match client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(bytes) = resp.bytes().await {
                        let _ = std::fs::write(&path, &bytes);
                    }
                }
                Ok(resp) => debug!("artwork fetch {url}: status {}", resp.status()),
                Err(e) => debug!("artwork fetch failed: {e}"),
            }
        }
        if NEWEST.load(Ordering::SeqCst) != number {
            return;
        }
        let cover = if path.exists() { Some(crate::urls::file_url(&path)) } else { app_icon() };
        crate::media_keys::set_metadata(&app, &item, cover);
    });
}
