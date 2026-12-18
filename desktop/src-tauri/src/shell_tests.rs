use super::*;
use base64::Engine;
use serde_json::Value;

const DESCRIPTION: &str = include_str!("../settings_description.json");

#[test]
fn init_script_embeds_the_client_info_and_every_bridge_script() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::load(DESCRIPTION, dir.path()).unwrap();
    settings.set_value_no_save(settings::SECTION_MAIN, "layout", serde_json::json!("tv"));
    settings.set_value_no_save(settings::SECTION_SYSTEM, "systemname", serde_json::json!("Den"));

    let script = build_init_script(&settings, "http://tauri.localhost", "JellyfinDesktop/2.0.0 Test");
    let prefix = "const jmpInfo = JSON.parse(window.atob(\"";
    assert!(script.starts_with(prefix));
    let encoded_end = script[prefix.len()..].find('"').unwrap();
    let encoded = &script[prefix.len()..prefix.len() + encoded_end];
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
    let info: Value = serde_json::from_slice(&decoded).unwrap();
    assert_eq!(info["deviceName"], "Den");
    assert_eq!(info["mode"], "tv");
    assert_eq!(info["userAgent"], "JellyfinDesktop/2.0.0 Test");
    assert_eq!(info["scriptPath"], "http://tauri.localhost");
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["settings"]["main"]["layout"], "tv");
    assert!(info["settingsDescriptions"]["video"].is_array());
    assert!(info["sections"].as_array().unwrap().iter().any(|s| s["key"] == "main"));

    assert!(script.contains("window.jmpInfo = jmpInfo;"));
    for part in [API_JS, HOST_KEYS_JS, THEME_JS, LAZY_IMAGES_JS, DEFERRED_CARDS_JS, HOME_WARMUP_JS, BITRATE_TEST_JS, PLAYER_PRELOAD_JS, PLUGIN_FIXES_JS, MPV_VIDEO_PLAYER_JS, MPV_AUDIO_PLAYER_JS, INPUT_PLUGIN_JS, CONNECTIVITY_HELPER_JS, NATIVESHELL_JS] {
        assert!(script.contains(part));
    }
    // Scripts are separated so a missing trailing newline cannot merge two files.
    assert!(script.ends_with('\n'));
}

/// The remote capability uses a single URL pattern because Tauri compiles every
/// pattern once per allowed command at startup (about 1.5 ms each). It must
/// grant access to exactly the pages the original, longer list did.
#[test]
fn remote_capability_pattern_matches_the_same_pages_as_the_explicit_list() {
    use tauri::utils::acl::RemoteUrlPattern;

    let capability: serde_json::Value = serde_json::from_str(include_str!("../capabilities/remote.json")).unwrap();
    let parse = |p: &str| p.parse::<RemoteUrlPattern>().unwrap();
    let current: Vec<_> =
        capability["remote"]["urls"].as_array().unwrap().iter().map(|u| parse(u.as_str().unwrap())).collect();
    let explicit: Vec<_> = ["http://*:*/*", "https://*:*/*", "http://*/*", "https://*/*"].map(parse).into();
    let allowed = |patterns: &[RemoteUrlPattern], url: &str| {
        let url = url.parse().unwrap_or_else(|e| panic!("{url}: {e}"));
        patterns.iter().any(|p| p.test(&url))
    };

    let hosts = [
        "localhost", "nas", "nas.local", "media.example.com", "a.b.c.example.co.uk", "192.168.1.50", "[::1]",
        "[fe80::1:2]", "user:pass@media.example.com", "user@nas", "xn--bcher-kva.example", "tauri.localhost",
    ];
    let ports = ["", ":80", ":443", ":8096", ":8920", ":65535"];
    let paths = [
        "", "/", "/web/", "/web/index.html", "/a/b/c/d/e.html", "/jellyfin/web/index.html?x=1&y=/%20#!/home?id=2",
        "/?q=http://evil/", "/#frag", "//double", "/with%2Fescape",
    ];
    let cases = |schemes: &[&str]| -> Vec<String> {
        let mut out = Vec::new();
        for s in schemes {
            for h in hosts {
                for port in ports {
                    out.extend(paths.map(|path| format!("{s}://{h}{port}{path}")));
                }
            }
        }
        out
    };
    for url in cases(&["http", "https", "HTTPS"]) {
        assert!(allowed(&explicit, &url), "explicit list rejects {url}");
        assert!(allowed(&current, &url), "remote.json rejects {url}");
    }

    let mut rejected = cases(&["ftp", "ws", "wss", "tauri", "httpss", "httpx", "xhttp", "custom"]);
    rejected.extend(
        [
            "file:///C:/Windows/win.ini", "file://server/share/x.html", "data:text/html,hi", "about:blank",
            "about:srcdoc", "javascript:alert(1)", "blob:https://media.example.com/1234", "ipc://localhost/cmd",
            "asset://localhost/x", "chrome://settings/", "edge://settings/", "view-source:https://media.example.com/",
        ]
        .map(String::from),
    );
    for url in rejected {
        assert!(!allowed(&explicit, &url), "explicit list accepts {url}");
        assert!(!allowed(&current, &url), "remote.json accepts {url}");
    }
}
