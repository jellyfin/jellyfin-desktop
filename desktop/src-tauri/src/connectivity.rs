//! Server connectivity probing (the HTTP half of `SystemComponent`): resolve
//! redirects, find the server root and check `/System/Info/Public`. The retry
//! loop and the Tauri events around it live in `system.rs`.

use serde_json::Value;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::async_runtime::JoinHandle;
use tracing::warn;

pub const CONNECTIVITY_RETRY_INTERVAL_MS: u64 = 5000;
pub const CONNECTIVITY_TIMEOUT_MS: u64 = 10000;
/// How long the result of the launch-time probe may be reused.
pub const EARLY_PROBE_MAX_AGE: Duration = Duration::from_secs(5);

/// "JellyfinDesktop/<version> (Windows; x86_64) Chrome/<major>.0.0.0"
///
/// Resolved once: asking for the WebView2 version goes through the registry.
pub fn user_agent() -> String {
    static USER_AGENT: OnceLock<String> = OnceLock::new();
    USER_AGENT
        .get_or_init(|| user_agent_for(tauri::webview_version().ok().as_deref()))
        .clone()
}

pub fn user_agent_for(webview_version: Option<&str>) -> String {
    let chrome_major = webview_version
        .and_then(|v| v.split('.').next().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "120".into());
    format!("JellyfinDesktop/{} (Windows; x86_64) Chrome/{}.0.0.0", env!("CARGO_PKG_VERSION"), chrome_major)
}

pub fn http_client(ignore_ssl_errors: bool, timeout_ms: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(user_agent())
        .timeout(Duration::from_millis(timeout_ms))
        .danger_accept_invalid_certs(ignore_ssl_errors)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("reqwest client")
}

/// Follows redirects with a HEAD request and returns the final URL (the
/// original one when the request fails).
pub async fn resolve_url(client: &reqwest::Client, url: &str) -> String {
    match client.head(url).send().await {
        Ok(resp) => resp.url().to_string(),
        Err(e) => {
            warn!("resolveUrl: {e}");
            url.to_string()
        }
    }
}

/// Interprets the body of `/System/Info/Public`.
pub fn classify_public_info(body: Result<Value, String>) -> Result<(), String> {
    match body {
        Ok(json) if json.get("Id").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false) => Ok(()),
        Ok(_) => Err("Something answered at this address, but it isn't a Jellyfin server.".to_string()),
        Err(e) => Err(format!("invalid response: {e}")),
    }
}

/// One connectivity attempt. Ok carries the resolved URL the web client
/// should use; Err carries the reason shown to the user.
pub async fn probe(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let resolved = resolve_url(client, url).await;
    let base = crate::urls::extract_base_url(&resolved);
    let check_url = format!("{base}/System/Info/Public");
    tracing::info!("checking connectivity: {check_url}");
    match client.get(&check_url).header("Cache-Control", "no-cache").send().await {
        Ok(resp) => classify_public_info(resp.json::<Value>().await.map_err(|e| e.to_string())).map(|_| resolved),
        Err(e) if e.is_timeout() => Err("no response from the server".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// The URL the connect page will check for a saved server, or None when there
/// is nothing to connect to. Addresses saved without a scheme are left to the
/// page, which guesses one (`normalizeServerAddress` in find-webclient.js).
pub fn auto_connect_url(saved: &str) -> Option<String> {
    let url = saved.trim().trim_end_matches('/');
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")).then(|| url.to_string())
}

/// A probe of the saved server started at launch, while the window and webview
/// are still being created, for the connect page's first check to pick up.
pub struct EarlyProbe {
    url: String,
    ignore_ssl_errors: bool,
    task: JoinHandle<(Result<String, String>, Instant)>,
}

impl EarlyProbe {
    pub fn start(url: String, ignore_ssl_errors: bool) -> Self {
        let target = url.clone();
        let task = tauri::async_runtime::spawn(async move {
            let client = http_client(ignore_ssl_errors, CONNECTIVITY_TIMEOUT_MS);
            let outcome = probe(&client, &target).await;
            (outcome, Instant::now())
        });
        Self { url, ignore_ssl_errors, task }
    }

    /// The outcome to use for a check of `url`, waiting for a probe that is
    /// still running. None means the caller has to probe by itself: the check
    /// is for something else, the success is too old, or the probe had already
    /// failed before anyone asked (the network may have come up since).
    pub async fn outcome_for(self, url: &str, ignore_ssl_errors: bool, max_age: Duration) -> Option<Result<String, String>> {
        if self.url != url || self.ignore_ssl_errors != ignore_ssl_errors {
            self.task.abort();
            return None;
        }
        let was_running = !self.task.inner().is_finished();
        let (outcome, finished_at) = self.task.await.ok()?;
        let usable = was_running || (outcome.is_ok() && finished_at.elapsed() <= max_age);
        usable.then_some(outcome)
    }
}

/// The `X-Emby-Capabilities`-style string the web client reports for this device.
pub fn capabilities_string(channels: &str, dts_passthrough: bool, ac3_passthrough: bool) -> String {
    let (mut dts_ch, mut ac3_ch) = (2, 2);
    if channels != "2.0" {
        dts_ch = 8;
        ac3_ch = 8;
    } else if dts_passthrough {
        dts_ch = 8;
    } else if ac3_passthrough {
        ac3_ch = 8;
    }
    format!(
        "protocols=shoutcast,http-video;videoDecoders=h264{{profile:high&resolution:2160&level:52}};audioDecoders=mp3,aac,dts{{bitrate:800000&channels:{dts_ch}}},ac3{{bitrate:800000&channels:{ac3_ch}}}"
    )
}

#[cfg(test)]
#[path = "connectivity_tests.rs"]
mod tests;
