//! The updates the DAW's two feeds offer are ours, and unpack to exactly what we signed.
//!
//! The updater signing key changed with v0.266.47 (incident 2026-11-12), so there are two
//! feeds (scripts/updater_feeds.py writes and checks them for every release):
//! - `latest.json`, read by every DAW up to v0.266.46. Those trust only the old key, so this
//!   feed always offers an update signed with it: the newest release up to v0.266.47, and
//!   v0.266.47 itself from then on.
//! - `latest-v2.json`, the endpoint in tauri.conf.json, read by builds that carry the new key:
//!   v0.266.47 and later, and test builds and release candidates made from the same code. Its
//!   update is signed with the key in tauri.conf.json, apart from v0.266.47's own feed, which
//!   was published before the signing secret switched and carries the old key. A release
//!   reading it is not offered v0.266.47 (it already runs v0.266.47 or later), but a test
//!   build or release candidate numbered below v0.266.47 is, and refuses its signature: such
//!   a build stays where it is until v0.266.48 (new key) is out, or is reinstalled by hand.
//!
//! For each feed this takes the update it offers through the same steps the updater does.
//! On Windows the updater downloads the `.nsis.zip` named in the feed when the running build
//! does not know it was installed with NSIS, checks it against its minisign key, and unpacks
//! it with `zip::ZipArchive::extract` (tauri-plugin-updater 2.14.1, zip 9). This does the
//! same signature check (including the version the signature was made for), the same
//! extract call on the same zip crate, and then checks the installer that came out of the
//! archive against the signature published for the bare installer, which only passes if the
//! unpacked file is byte for byte the one we signed.
//!
//! It downloads about 15 MB per feed, so it only runs when asked:
//! `hw-daw-cargo test -j 1 -p hardwave-daw --lib update_archive -- --ignored --nocapture`.
//! With `HW_UPDATE_FIXTURES` set to a folder holding the feeds and the files they name, it
//! reads them from there instead. Each test prints one line saying which feed it verified
//! and where from ("live" or the fixtures folder), or that it skipped the feed and why;
//! switch-secret.sh (HQ) reads those lines, so a skip can never pass for a check.
//!
//! The last two tests need no network and always run: they check that the launch check asks
//! the feeds in tauri.conf.json's order, and that a first feed answering a page or nothing at
//! all does not keep the second from being asked (feeds served on 127.0.0.1).

use std::io::Cursor;
use std::path::PathBuf;

use tauri::test::{mock_builder, MockRuntime};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The feed every DAW up to v0.266.46 reads.
const OLD_FEED: &str =
    "https://github.com/Dishairano/hardwave-daw/releases/latest/download/latest.json";

/// The key every DAW up to v0.266.46 trusts, and the one v0.266.47 is signed with.
const OLD_PUBKEY: &str = include_str!("../updater-key-until-v0.266.47.pub");

/// The last release signed with the old key, and the first to read `latest-v2.json`.
const BRIDGE: (u64, u64, u64) = (0, 266, 47);

fn app() -> tauri::App<MockRuntime> {
    mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(tauri::generate_context!())
        .expect("the app builds on the mock runtime")
}

/// The update endpoints the shipped app asks, in order, from tauri.conf.json:
/// our own site first, the GitHub release second. Both serve the same feed.
fn endpoints(app: &tauri::App<MockRuntime>) -> Vec<String> {
    app.config().plugins.0["updater"]["endpoints"]
        .as_array()
        .expect("tauri.conf.json names its update endpoints")
        .iter()
        .map(|e| e.as_str().expect("an endpoint is a string").to_string())
        .collect()
}

/// Where the feeds and archives come from: "live" (GitHub) or the fixtures folder.
fn source() -> String {
    match std::env::var("HW_UPDATE_FIXTURES") {
        Ok(dir) => format!("fixtures {dir}"),
        Err(_) => "live".to_string(),
    }
}

async fn fetch(url: &str) -> Vec<u8> {
    if let Ok(dir) = std::env::var("HW_UPDATE_FIXTURES") {
        let name = url.rsplit('/').next().unwrap().replace("%20", " ");
        let path = PathBuf::from(dir).join(name);
        return std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }
    reqwest::get(url)
        .await
        .and_then(|r| r.error_for_status())
        .unwrap_or_else(|e| panic!("{url}: {e}"))
        .bytes()
        .await
        .unwrap_or_else(|e| panic!("{url}: {e}"))
        .to_vec()
}

async fn feed(url: &str) -> serde_json::Value {
    serde_json::from_slice(&fetch(url).await).unwrap_or_else(|e| panic!("{url} is JSON: {e}"))
}

/// The version a feed offers, as (major, minor, patch).
fn offered(feed: &serde_json::Value) -> (u64, u64, u64) {
    let version = feed["version"].as_str().expect("the feed names a version");
    let mut parts = version.trim_start_matches('v').split(['.', '-']).map(|p| {
        p.parse::<u64>()
            .unwrap_or_else(|_| panic!("version {version}"))
    });
    let mut next = || parts.next().unwrap_or_else(|| panic!("version {version}"));
    (next(), next(), next())
}

/// The update a feed announces for one platform entry, as an updater trusting `pubkey`
/// (the key in tauri.conf.json when None) sees it. Restoring a manifest makes the updater
/// require the signed version to match the announced one.
fn update_for(
    app: &tauri::App<MockRuntime>,
    manifest: &serde_json::Value,
    target: &str,
    pubkey: Option<&str>,
) -> Update {
    let mut builder = app
        .updater_builder()
        .target(target)
        .version_comparator(|_, _| true);
    if let Some(pubkey) = pubkey {
        builder = builder.pubkey(pubkey.trim());
    }
    builder
        .build()
        .expect("the updater builds from tauri.conf.json")
        .restore_update(manifest.clone())
        .expect("the feed reads")
        .unwrap_or_else(|| panic!("the feed has no {target} entry"))
}

/// The feed's Windows update is signed with `pubkey` and unpacks to the installer we signed.
async fn check_update(
    app: &tauri::App<MockRuntime>,
    manifest: &serde_json::Value,
    pubkey: Option<&str>,
) {
    let zipped = update_for(app, manifest, "windows-x86_64", pubkey);
    assert!(
        zipped.download_url.path().ends_with(".nsis.zip"),
        "{}",
        zipped.download_url
    );
    let archive = fetch(zipped.download_url.as_str()).await;
    zipped
        .verify(&archive)
        .expect("the archive carries our signature, made for the version announced");

    // One flipped bit anywhere and the updater refuses it.
    let mut tampered = archive.clone();
    let middle = tampered.len() / 2;
    tampered[middle] ^= 1;
    assert!(zipped.verify(&tampered).is_err());

    // Unpacked exactly as the updater does on Windows.
    let dir = tempfile::tempdir().unwrap();
    zip::ZipArchive::new(Cursor::new(&archive))
        .expect("the archive opens with zip 9")
        .extract(dir.path())
        .expect("the archive unpacks with zip 9");
    let installers: Vec<PathBuf> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "exe"))
        .collect();
    assert_eq!(installers.len(), 1, "{installers:?}");
    let installer = std::fs::read(&installers[0]).unwrap();
    assert_eq!(
        &installer[..2],
        b"MZ",
        "the unpacked file is a Windows program"
    );

    update_for(app, manifest, "windows-x86_64-nsis", pubkey)
        .verify(&installer)
        .expect("the unpacked installer is byte for byte the installer we signed");
}

#[test]
#[ignore = "downloads the latest release (about 15 MB); run with --ignored"]
fn the_old_feed_offers_an_update_old_installs_accept() {
    tauri::async_runtime::block_on(async {
        let app = app();
        let manifest = feed(OLD_FEED).await;
        assert!(
            offered(&manifest) <= BRIDGE,
            "latest.json offers {}: DAWs up to v0.266.46 cannot verify anything after v0.266.47",
            manifest["version"]
        );
        check_update(&app, &manifest, Some(OLD_PUBKEY)).await;
        println!(
            "update_archive: verified latest.json ({}): offers {}, signed with the old key, \
             unpacks to the installer we signed",
            source(),
            manifest["version"].as_str().unwrap_or_default()
        );
    });
}

#[test]
#[ignore = "downloads the latest release (about 15 MB); run with --ignored"]
fn the_new_feed_offers_an_update_signed_with_the_key_its_readers_trust() {
    tauri::async_runtime::block_on(async {
        let app = app();
        let endpoints = endpoints(&app);
        assert!(!endpoints.is_empty(), "the app asks at least one endpoint");
        for endpoint in &endpoints {
            assert!(
                endpoint.ends_with("/latest-v2.json"),
                "from v0.266.47 on the app reads latest-v2.json, not {endpoint}"
            );
        }
        let newest = offered(&feed(OLD_FEED).await);
        if newest < BRIDGE {
            println!(
                "update_archive: SKIPPED latest-v2.json ({}): NOT VERIFIED. The newest release is \
                 {newest:?}, older than v0.266.47, the first release that publishes latest-v2.json",
                source()
            );
            return;
        }
        // Every endpoint, each through the whole update: its own feed, the
        // archive at the address that feed gives, the signature, the unpack.
        for endpoint in &endpoints {
            let manifest = feed(endpoint).await;
            let bridge = offered(&manifest) == BRIDGE;
            let pubkey = bridge.then_some(OLD_PUBKEY);
            check_update(&app, &manifest, pubkey).await;
            println!(
                "update_archive: verified latest-v2.json ({}, {endpoint}): offers {}, signed with {}, \
                 unpacks to the installer we signed",
                source(),
                manifest["version"].as_str().unwrap_or_default(),
                if bridge {
                    "the old key"
                } else {
                    "the key in tauri.conf.json"
                }
            );
        }
    });
}

/// A small HTTP server on this machine that answers every request with `response`, or takes
/// every request and never answers when `response` is None. Returns its feed address.
fn local_feed(response: Option<String>) -> url::Url {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free local port");
    let address = listener.local_addr().expect("the local address");
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            match &response {
                Some(answer) => {
                    let _ = stream.write_all(answer.as_bytes());
                }
                None => held.push(stream),
            }
        }
    });
    format!("http://{address}/latest-v2.json")
        .parse()
        .expect("a feed address")
}

fn answer_200(content_type: &str, body: &str) -> Option<String> {
    Some(format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    ))
}

/// A readable feed that offers nothing newer than the running build.
fn feed_with_nothing_newer() -> Option<String> {
    answer_200(
        "application/json",
        r#"{"version":"0.0.1","notes":"","pub_date":"2026-12-21T00:00:00Z","platforms":{"linux-x86_64":{"signature":"x","url":"https://hardwavestudios.com/x"},"windows-x86_64":{"signature":"x","url":"https://hardwavestudios.com/x"}}}"#,
    )
}

fn outcome(found: &Result<Option<Update>, String>) -> String {
    match found {
        Ok(Some(update)) => format!("offers v{}", update.version),
        Ok(None) => "nothing newer".to_string(),
        Err(e) => format!("failed: {e}"),
    }
}

/// Our own site answering with a page instead of the feed, or not answering at all, must not
/// keep the GitHub feed from being asked. The updater plugin on its own stops at a 200 whose
/// body is not JSON, and a feed that never answers would hold the whole launch check.
#[test]
fn a_first_feed_that_answers_a_page_or_nothing_does_not_stop_the_second() {
    use crate::frontend_updater::check_update_feeds;
    tauri::async_runtime::block_on(async {
        let app = app();
        let page = local_feed(answer_200("text/html", "<html>down for maintenance</html>"));
        let silent = local_feed(None);
        let readable = local_feed(feed_with_nothing_newer());
        let per_feed = std::time::Duration::from_millis(800);

        let found =
            check_update_feeds(app.handle(), vec![page.clone(), readable.clone()], per_feed).await;
        assert!(matches!(found, Ok(None)), "page first: {}", outcome(&found));

        let found = check_update_feeds(app.handle(), vec![silent, readable], per_feed).await;
        assert!(
            matches!(found, Ok(None)),
            "no answer first: {}",
            outcome(&found)
        );

        let found = check_update_feeds(app.handle(), vec![page], per_feed).await;
        assert!(
            found.is_err(),
            "a page and no other feed: {}",
            outcome(&found)
        );
    });
}

/// The launch check asks the feeds tauri.conf.json names, in that order: our own site first.
#[test]
fn the_launch_check_asks_the_configured_feeds_in_order() {
    let app = app();
    let asked: Vec<String> = crate::frontend_updater::update_feeds(app.handle())
        .iter()
        .map(|feed| feed.to_string())
        .collect();
    assert_eq!(asked, endpoints(&app));
    assert!(
        asked[0].starts_with("https://hardwavestudios.com/"),
        "our own site is asked first: {asked:?}"
    );
}
