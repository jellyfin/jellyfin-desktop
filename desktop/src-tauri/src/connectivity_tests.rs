use super::*;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn user_agent_strings() {
    let ua = user_agent_for(Some("157.0.3456.1"));
    assert_eq!(ua, format!("JellyfinDesktop/{} (Windows; x86_64) Chrome/157.0.0.0", env!("CARGO_PKG_VERSION")));
    assert!(user_agent_for(None).ends_with("Chrome/120.0.0.0"));
    assert!(user_agent_for(Some("")).ends_with("Chrome/120.0.0.0"));
    assert!(user_agent().starts_with("JellyfinDesktop/"));
}

#[test]
fn capabilities_follow_audio_settings() {
    assert!(capabilities_string("2.0", false, false).contains("dts{bitrate:800000&channels:2},ac3{bitrate:800000&channels:2}"));
    assert!(capabilities_string("2.0", true, false).contains("dts{bitrate:800000&channels:8},ac3{bitrate:800000&channels:2}"));
    assert!(capabilities_string("2.0", false, true).contains("dts{bitrate:800000&channels:2},ac3{bitrate:800000&channels:8}"));
    assert!(capabilities_string("5.1", false, false).contains("dts{bitrate:800000&channels:8},ac3{bitrate:800000&channels:8}"));
}

#[test]
fn public_info_classification() {
    assert_eq!(classify_public_info(Ok(json!({"Id": "abc"}))), Ok(()));
    assert!(classify_public_info(Ok(json!({"Id": ""}))).unwrap_err().contains("isn't a Jellyfin server"));
    assert!(classify_public_info(Ok(json!({"hello": 1}))).unwrap_err().contains("isn't a Jellyfin server"));
    assert!(classify_public_info(Err("boom".into())).unwrap_err().contains("invalid response: boom"));
}

/// A one-request-at-a-time HTTP server answering by path.
fn serve(responses: Vec<(&'static str, &'static str)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for (_, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let is_head = request.starts_with("HEAD");
            let payload = if is_head { "" } else { body };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                payload
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    format!("http://{addr}")
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

#[test]
fn probe_accepts_a_jellyfin_server() {
    let base = serve(vec![("HEAD", r#"{"Id":"srv"}"#), ("GET", r#"{"Id":"srv","ServerName":"B"}"#)]);
    let client = http_client(false, 2000);
    let url = format!("{base}/web/index.html");
    let resolved = block_on(probe(&client, &url)).unwrap();
    assert_eq!(resolved, url);
}

#[test]
fn probe_rejects_a_non_jellyfin_answer() {
    let base = serve(vec![("HEAD", "{}"), ("GET", r#"{"hello":"world"}"#)]);
    let client = http_client(false, 2000);
    let err = block_on(probe(&client, &base)).unwrap_err();
    assert!(err.contains("isn't a Jellyfin server"), "{err}");
}

#[test]
fn probe_reports_unreachable_servers() {
    // Nothing listens here; connection refused.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = http_client(true, 1500);
    let err = block_on(probe(&client, &format!("http://{addr}"))).unwrap_err();
    assert!(!err.is_empty());
    // resolve_url falls back to the input when the HEAD fails
    assert_eq!(block_on(resolve_url(&client, "http://127.0.0.1:1/x")), "http://127.0.0.1:1/x");
}

#[test]
fn saved_server_is_normalized_like_the_connect_page() {
    assert_eq!(auto_connect_url(" https://media.example.com// ").as_deref(), Some("https://media.example.com"));
    assert_eq!(auto_connect_url("HTTP://nas:8096/web/").as_deref(), Some("HTTP://nas:8096/web"));
    // No scheme: the page decides between http and https.
    assert_eq!(auto_connect_url("media.example.com"), None);
    assert_eq!(auto_connect_url(""), None);
}

const OK_BODY: &str = r#"{"Id":"srv"}"#;

/// Waits until the probe has finished, so tests can tell "done" from "running".
fn wait_finished(probe: &EarlyProbe) {
    for _ in 0..500 {
        if probe.task.inner().is_finished() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("early probe did not finish");
}

fn outcome(probe: EarlyProbe, url: &str, ignore_ssl: bool, max_age: Duration) -> Option<Result<String, String>> {
    tauri::async_runtime::block_on(probe.outcome_for(url, ignore_ssl, max_age))
}

#[test]
fn early_probe_success_is_reused_while_fresh() {
    let base = serve(vec![("HEAD", OK_BODY), ("GET", OK_BODY)]);
    let probe = EarlyProbe::start(base.clone(), false);
    wait_finished(&probe);
    let resolved = outcome(probe, &base, false, EARLY_PROBE_MAX_AGE).unwrap().unwrap();
    assert_eq!(resolved.trim_end_matches('/'), base);

    let base = serve(vec![("HEAD", OK_BODY), ("GET", OK_BODY)]);
    let probe = EarlyProbe::start(base.clone(), false);
    wait_finished(&probe);
    std::thread::sleep(Duration::from_millis(5));
    assert_eq!(outcome(probe, &base, false, Duration::ZERO), None);
}

#[test]
fn early_probe_is_ignored_for_another_server_or_tls_setting() {
    for (url_matches, ignore_ssl) in [(false, false), (true, true)] {
        let base = serve(vec![("HEAD", OK_BODY), ("GET", OK_BODY)]);
        let probe = EarlyProbe::start(base.clone(), false);
        let url = if url_matches { base } else { "http://other.invalid".to_string() };
        assert_eq!(outcome(probe, &url, ignore_ssl, EARLY_PROBE_MAX_AGE), None);
    }
}

#[test]
fn early_probe_failure_counts_only_when_it_was_still_running() {
    // Accepts connections but holds them until told to go on.
    let held = || {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _ = rx.recv();
            drop(listener);
        });
        (url, tx)
    };
    let (url, release) = held();
    let probe = EarlyProbe::start(url.clone(), false);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(release);
    });
    assert!(matches!(outcome(probe, &url, false, EARLY_PROBE_MAX_AGE), Some(Err(_))));

    let (url, release) = held();
    let probe = EarlyProbe::start(url.clone(), false);
    drop(release);
    wait_finished(&probe);
    assert_eq!(outcome(probe, &url, false, EARLY_PROBE_MAX_AGE), None);
}
