//! Offline desktop update checks use disposable synthetic packages.
use super::*;
use serde_json::{json, Value};

fn policy(target: &'static str) -> Policy {
    Policy {
        target,
        version: [0, 1, 0],
        revision: 764,
        beta: true,
        key: None,
    }
}

fn release(target: &str, rev: u64) -> Value {
    let ext = if target.starts_with("Linux-") {
        "tar.gz"
    } else if target.starts_with("macOS-") {
        "dmg"
    } else {
        "zip"
    };
    json!({
        "tag_name":format!("v0.1.0-beta.{rev}"),"prerelease":true,"draft":false,
        "assets":[
            {"name": format!("SparkLine-Studio-{target}-{rev}.{ext}"), "browser_download_url":"https://unrelated.invalid/"},
            {"name": format!("SparkLine-Update-{target}-{rev}.json")},
            {"name": format!("SparkLine-Update-{target}-{rev}.zip")}
        ]
    })
}

fn choose(policy: &Policy, input: Value) -> Result<Option<Offer>> {
    policy
        .select(&serde_json::to_vec(&input).unwrap())
        .map(|result| result.offer)
}

#[test]
fn discovery_uses_only_the_matching_desktop_and_builds_official_urls() {
    let mut list = Vec::new();
    let platforms = [
        "Linux-aarch64",
        "Linux-x86_64",
        "macOS-x86_64",
        "macOS-arm64",
        "Windows-x64",
    ];
    for (n, target) in platforms.iter().enumerate() {
        list.push(release(target, 765 + n as u64));
    }
    for (n, target) in platforms.into_iter().enumerate() {
        let v = 765 + n as u64;
        let mut p = policy(target);
        let offer = choose(&p, json!(list)).unwrap().unwrap();
        assert_eq!(offer.revision, v);
        assert!(!offer.automatic);
        assert_eq!(offer.page(), format!("{RELEASES}/tag/v0.1.0-beta.{v}"));
        p.key = Some([1; 32]);
        let signed = choose(&p, json!(list)).unwrap().unwrap();
        assert!(signed.automatic);
        assert_eq!(
            signed.url("zip"),
            format!("{RELEASES}/download/v0.1.0-beta.{v}/SparkLine-Update-{target}-{v}.zip")
        );
        let mut manual = release(target, v);
        manual["assets"].as_array_mut().unwrap().pop();
        assert!(!choose(&p, json!([manual])).unwrap().unwrap().automatic);
    }
    if target().is_some() {
        let p = Policy::current().unwrap();
        assert_eq!(p.revision.to_string(), crate::BUILD_REVISION.trim());
    }
}

#[test]
fn discovery_requires_order_channel_exact_tag_and_one_unambiguous_build() {
    let mut p = policy("macOS-arm64");
    let item = |rev| release("macOS-arm64", rev);
    let mut draft = item(900);
    draft["draft"] = json!(true);
    let mut stable = item(766);
    stable["prerelease"] = json!(false);
    stable["tag_name"] = json!("v0.1.1");
    assert_eq!(
        choose(&p, json!([draft, item(768), stable, item(767)]))
            .unwrap()
            .unwrap()
            .revision,
        768
    );
    assert!(choose(&p, json!([item(764), item(763)])).unwrap().is_none());
    for name in [
        "v0.1.0-beta.780",
        "v0.1.0-beta.0777",
        "v0.1.0",
        "v0.0.9-beta.777",
        "v0.1.0-beta.777/x",
        "v0.1.0-beta.777?x=3",
        "v0.1-beta.777",
        "v0.1.0-rc.777",
        "v0.1.0-beta.+777",
    ] {
        let mut wrong = item(777);
        wrong["tag_name"] = json!(name);
        assert!(choose(&p, json!([wrong])).unwrap().is_none(), "{name}");
    }
    p.beta = false;
    assert_eq!(
        choose(&p, json!([item(790), stable]))
            .unwrap()
            .unwrap()
            .revision,
        766
    );
    p.beta = true;
    let mut duplicate = item(790);
    duplicate["assets"]
        .as_array_mut()
        .unwrap()
        .push(item(770)["assets"][0].clone());
    for response in [
        json!([duplicate]),
        json!([item(766), item(766)]),
        json!(vec![item(1); 31]),
        json!({}),
    ] {
        assert_eq!(choose(&p, response).unwrap_err(), Error::Invalid);
    }
    assert_eq!(p.select(b"[").unwrap_err(), Error::Invalid);
}

#[test]
fn transfers_are_bounded_cancelable_and_exact() {
    let p = Progress::default();
    let mut out = Vec::new();
    transfer(&mut &b"1234"[..], &mut out, 4, Some(4), &p).unwrap();
    assert_eq!(p.received.load(Ordering::Relaxed), 4);
    assert_eq!(out, b"1234");
    assert_eq!(
        transfer(&mut &b"1234"[..], &mut out, 3, None, &p),
        Err(Error::Invalid)
    );
    assert_eq!(
        transfer(&mut &b"1234"[..], &mut out, 5, Some(5), &p),
        Err(Error::Invalid)
    );
    struct Disconnected;
    impl Read for Disconnected {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::TimedOut.into())
        }
    }
    assert_eq!(
        transfer(&mut Disconnected, &mut out, 1, None, &p),
        Err(Error::Network)
    );
    assert_eq!(
        transfer(&mut &b"12"[..], &mut &mut [0u8; 1][..], 3, None, &p),
        Err(Error::Storage)
    );
    p.cancel.store(true, Ordering::Release);
    assert_eq!(
        policy("Linux-x86_64").check(&p).unwrap_err(),
        Error::Cancelled
    );
    assert_eq!(
        transfer(&mut &b"1"[..], &mut out, 1, None, &p),
        Err(Error::Cancelled)
    );
}

#[test]
fn automatic_preference_is_persistent_and_separate_from_user_data() {
    let dir = tempfile::tempdir().unwrap();
    let preferences = dir.path().join("preferences.json");
    std::fs::write(&preferences, b"untouched").unwrap();
    let store = Store {
        root: dir.path().join("updates"),
        policy: policy("Linux-x86_64"),
    };
    assert!(store.automatic().unwrap());
    store.set_automatic(false).unwrap();
    assert!(!store.clone().automatic().unwrap());
    store.set_automatic(true).unwrap();
    assert!(store.automatic().unwrap());
    std::fs::write(store.root.join("automatic"), b"bad").unwrap();
    assert_eq!(store.automatic(), Err(Error::Storage));
    let blocked = Store {
        root: preferences.clone(),
        ..store
    };
    assert_eq!(blocked.set_automatic(false), Err(Error::Storage));
    assert_eq!(std::fs::read(&preferences).unwrap(), b"untouched");
    assert!(!redirect(&[
        "studio".into(),
        "--automation-dir".into(),
        "qa".into()
    ]));
}

#[test]
fn launch_errors_cross_restart_without_paths_or_vendor_guesses() {
    for (code, expected) in [
        (5, Error::AccessDenied),
        (32, Error::FileBusy),
        (33, Error::FileBusy),
        (225, Error::Protection),
        (226, Error::Protection),
        (2, Error::Startup),
    ] {
        let error = Error::launch_failure(Some(code));
        assert_eq!(error, expected);
        assert_eq!(Error::from_failure_flag(error.failure_flag()), Some(error));
    }
    assert_eq!(Error::launch_failure(None), Error::Startup);
    assert_eq!(Error::from_failure_flag("--update-failed=unknown"), None);
    assert_eq!(Error::Storage.failure_flag(), "--update-failed");
}

#[test]
fn same_version_stable_requires_newer_build_and_stops_beta_offers() {
    let mut p = policy("Windows-x64");
    p.version = [0, 2, 0];
    p.revision = 795;
    let stable = |rev| {
        let mut item = release(p.target, rev);
        item["tag_name"] = json!("v0.2.0");
        item["prerelease"] = json!(false);
        item
    };
    assert!(choose(&p, json!([stable(793), stable(795)]))
        .unwrap()
        .is_none());
    let offer = choose(&p, json!([stable(796)])).unwrap().unwrap();
    assert_eq!(offer.revision, 796);
    assert!(!p.identifies_current_build(&offer.tag, offer.revision));
    p.revision = offer.revision;
    p.beta = false;
    assert!(p.identifies_current_build(&offer.tag, offer.revision));
    let mut beta = release(p.target, 797);
    beta["tag_name"] = json!("v0.2.0-beta.797");
    assert!(choose(&p, json!([beta])).unwrap().is_none());
}

#[test]
fn notes_follow_the_selected_build_and_keep_upcoming_separate() {
    let target = "macOS-arm64";
    let p = policy(target);
    let mut latest = release(target, 770);
    latest["body"] = json!(
        "# Release\r\n\r\n- Grid\r\n### Coming soon\n- Boxes\n## Italiano\n- Griglia\n### In arrivo\n- Scatole\n### Crediti\n- Autore"
    );
    let mut draft = release(target, 771);
    draft["draft"] = json!(true);
    draft["body"] = json!("- Never show this");
    let mut older = release(target, 765);
    older["body"] = json!("- Older");
    let mut other = release("Windows-x64", 790);
    other["body"] = json!("- Wrong platform");
    let result = p
        .select(&serde_json::to_vec(&json!([older, latest, other, draft])).unwrap())
        .unwrap();
    let notes = result.notes.unwrap();
    assert_eq!(notes.revision, result.offer.unwrap().revision);
    assert_eq!(notes.page(), format!("{RELEASES}/tag/v0.1.0-beta.770"));
    assert_eq!(notes.summary(false).released, ["Grid"]);
    assert_eq!(notes.summary(false).upcoming, ["Boxes"]);
    assert_eq!(notes.summary(true).released, ["Griglia"]);
    assert_eq!(notes.summary(true).upcoming, ["Scatole"]);
}

#[test]
fn notes_of_current_stable_do_not_offer_an_update_or_invent_news() {
    let target = "Linux-x86_64";
    let mut p = policy(target);
    p.beta = false;
    let mut installed = release(target, 764);
    installed["prerelease"] = json!(false);
    installed["tag_name"] = json!("v0.1.0");
    installed["body"] = json!(format!(
        "- {}\n- A\n- B\n- C\n- D\n- E\n- F",
        "è".repeat(900)
    ));
    let result = p
        .select(&serde_json::to_vec(&json!([installed, release(target, 799)])).unwrap())
        .unwrap();
    assert!(result.offer.is_none());
    let notes = result.notes.unwrap();
    assert!(notes.summary(true).upcoming.is_empty());
    assert_eq!(notes.summary(true).released.len(), 6);
    assert_eq!(notes.summary(false).released[0].chars().count(), 241);
}

#[test]
fn unified_release_upgrades_previous_versions() {
    let mut p = policy("Windows-x64");
    for (version, revision, beta) in [
        ([0, 2, 0], 796, false),
        ([0, 2, 1], 837, true),
        ([0, 3, 0], 838, false),
    ] {
        p.version = version;
        p.revision = revision;
        p.beta = beta;
        let mut item = release(p.target, 840);
        item["tag_name"] = json!("v0.4.0");
        item["prerelease"] = json!(false);
        assert_eq!(choose(&p, json!([item])).unwrap().unwrap().revision, 840);
        assert!(!p.accepts("v0.4.0", revision));
    }
}
