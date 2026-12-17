use super::*;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{json, Value};

struct Sample {
    _tmp: tempfile::TempDir,
    store: Store,
    key: Ed25519KeyPair,
    json: Value,
    zip: Vec<u8>,
}

fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

impl Sample {
    fn new() -> Self {
        Self::with_worker_hashes(true)
    }

    fn with_worker_hashes(matching: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap();
        let policy = Policy {
            version: [0, 1, 0],
            revision: 767,
            beta: true,
            target: "Linux-x86_64",
            key: Some(key.public_key().as_ref().try_into().unwrap()),
        };
        let store = Store {
            root: tmp.path().join("store"),
            policy,
        };
        store.ensure().unwrap();
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let mut files = Vec::new();
        for path in [
            "sparkline-studio",
            "sparkline-pdf-worker",
            "sparkline-python-worker",
            "licenses/license.txt",
            "python-worker.json",
            "pdf-worker.json",
            "build-info.json",
            "SHA256SUMS.txt",
            "licenses/product/LICENSE",
            "licenses/index.json",
            "licenses/THIRD-PARTY-NOTICES.txt",
        ] {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            archive.start_file(path, options).unwrap();
            let contents = match path.strip_suffix("-worker.json") {
                Some(kind) => {
                    let name = format!("sparkline-{kind}-worker");
                    let digest = if matching {
                        sha(name.as_bytes())
                    } else {
                        sha(b"stale")
                    };
                    json!({"identity":format!("SparkLine {kind} worker future"),"sha256":digest})
                        .to_string()
                }
                None => path.to_owned(),
            };
            let bytes = contents.as_bytes();
            archive.write_all(bytes).unwrap();
            files.push(json!({"path":path,"size":bytes.len(),"sha256":sha(bytes),"executable":path.starts_with("sparkline-")}));
        }
        let zip = archive.finish().unwrap().into_inner();
        let json = json!({"product":"sparkline-studio-update-v1","target":store.policy.target,
            "tag":"v0.1.0-beta.768","revision":768,
            "expires":SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()+3600,
            "bytes":zip.len(),"sha256":sha(&zip),"files":files});
        Self {
            _tmp: tmp,
            store,
            key,
            json,
            zip,
        }
    }

    fn envelope(&self, value: &Value) -> Vec<u8> {
        let bytes = serde_json::to_vec(value).unwrap();
        let sig = self.key.sign(&bytes);
        serde_json::to_vec(
            &json!({"payload":STANDARD.encode(bytes),"signature":STANDARD.encode(sig)}),
        )
        .unwrap()
    }

    fn unpack(&self, p: &Progress) -> Result<Ready> {
        let mut file = tempfile::tempfile_in(&self.store.root)?;
        file.write_all(&self.zip)?;
        let envelope = self.envelope(&self.json);
        let offer = Offer {
            tag: "v0.1.0-beta.768".into(),
            revision: 768,
            automatic: true,
            stem: String::new(),
        };
        let m = validate(&envelope, &self.store.policy, Phase::Download(&offer))?;
        self.store.unpack(file, m, &envelope, p)
    }
}

#[test]
fn signed_lists_require_support_files_in_the_expected_role() {
    let sample = Sample::new();
    let entries = sample.json["files"].as_array().unwrap();
    for (i, entry) in entries.iter().enumerate().skip(4) {
        for change in ["missing", "empty", "executable"] {
            let mut altered = sample.json.clone();
            match change {
                "missing" => {
                    altered["files"].as_array_mut().unwrap().remove(i);
                }
                "empty" => altered["files"][i]["size"] = json!(0),
                _ => altered["files"][i]["executable"] = json!(true),
            }
            assert!(
                matches!(
                    validate(
                        &sample.envelope(&altered),
                        &sample.store.policy,
                        Phase::Restart
                    ),
                    Err(Error::Incompatible)
                ),
                "{change} {entry}"
            );
        }
    }
}

#[test]
fn signed_stale_worker_metadata_never_reaches_a_version_slot() {
    let sample = Sample::with_worker_hashes(false);
    let active = sample.store.root.join("active");
    fs::write(&active, "b".repeat(64)).unwrap();
    assert_eq!(
        sample.unpack(&Progress::default()).unwrap_err(),
        Error::Incompatible
    );
    assert_eq!(fs::read_to_string(active).unwrap(), "b".repeat(64));
    assert_eq!(fs::read_dir(&sample.store.root).unwrap().count(), 1);
}

#[test]
fn signed_tree_can_only_be_activated_by_the_matching_verified_child() {
    let sample = Sample::new();
    let progress = Progress::default();
    let ready = sample.unpack(&progress).unwrap();
    assert!(progress.verifying.load(Ordering::Acquire));
    let active = sample.store.root.join("active");
    assert!(!active.exists());
    assert_eq!(sample.unpack(&Progress::default()).unwrap().id, ready.id);
    assert_eq!(
        sample.store.confirm(&ready.id, &ready.exe),
        Err(Error::Incompatible)
    );
    let mut child = sample.store.clone();
    child.policy.revision = ready.revision;
    child.policy.beta = false;
    assert_eq!(
        child.confirm(&ready.id, &ready.exe),
        Err(Error::Incompatible)
    );
    child.policy.beta = true;
    child.policy.version = [0, 0, 9];
    assert_eq!(
        child.confirm(&ready.id, &ready.exe),
        Err(Error::Incompatible)
    );
    child.policy.version = [0, 1, 0];
    assert_eq!(
        child.confirm(&ready.id, &std::env::current_exe().unwrap()),
        Err(Error::Incompatible)
    );
    assert!(!active.exists());
    child.confirm(&ready.id, &ready.exe).unwrap();
    assert_eq!(fs::read_to_string(&active).unwrap(), ready.id);
    assert_eq!(
        sample
            .store
            .verified(&ready.id, Phase::Active, &progress)
            .unwrap()
            .exe,
        ready.exe
    );
    assert_eq!(child.use_base(), Err(Error::Incompatible));
    assert_eq!(child.rollback(&"a".repeat(64)), Err(Error::Incompatible));
    child.rollback(&ready.id).unwrap();
    assert!(!active.exists());
    assert!(ready.exe.is_file());
}

#[test]
fn signatures_pin_the_release_and_do_not_allow_unverified_fallback() {
    let sample = Sample::new();
    let bytes = sample.envelope(&sample.json);
    let mut policy = sample.store.policy.clone();
    let offer = Offer {
        tag: "v0.1.1".into(),
        revision: 768,
        automatic: true,
        stem: String::new(),
    };
    assert!(matches!(
        validate(&bytes, &policy, Phase::Download(&offer)),
        Err(Error::Incompatible)
    ));
    let mut tampered: Value = serde_json::from_slice(&bytes).unwrap();
    tampered["payload"] = json!(STANDARD.encode(b"{}"));
    assert!(matches!(
        validate(
            &serde_json::to_vec(&tampered).unwrap(),
            &policy,
            Phase::Restart
        ),
        Err(Error::Untrusted)
    ));
    for key in [None, Some([1; 32])] {
        policy.key = key;
        assert!(matches!(
            validate(&bytes, &policy, Phase::Restart),
            Err(Error::Untrusted)
        ));
    }
    let store = Store {
        policy,
        ..sample.store.clone()
    };
    let manual = Offer {
        automatic: false,
        ..offer
    };
    assert_eq!(
        store.prepare(&manual, &Progress::default()).unwrap_err(),
        Error::Untrusted
    );
    for (field, val, reason) in [
        ("expires", json!(0), Error::Expired),
        ("expires", json!(u64::MAX), Error::Expired),
        ("revision", json!(767), Error::Incompatible),
        ("tag", json!("v0.0.1"), Error::Incompatible),
        ("target", json!("macOS-arm64"), Error::Incompatible),
        ("product", json!("other"), Error::Incompatible),
        ("bytes", json!(MAX_ARCHIVE + 1), Error::Invalid),
        ("bytes", json!(1), Error::Invalid),
        ("sha256", json!("abc"), Error::Invalid),
        ("new_field", json!(true), Error::Invalid),
    ] {
        let mut value = sample.json.clone();
        value[field] = val;
        assert_eq!(
            validate(
                &sample.envelope(&value),
                &sample.store.policy,
                Phase::Restart
            )
            .err(),
            Some(reason),
            "{field}"
        );
    }
}

#[test]
fn archive_paths_workers_contents_and_cancellation_are_enforced_before_selection() {
    let mut sample = Sample::new();
    let p = Progress::default();
    let active = sample.store.root.join("active");
    fs::write(&active, "b".repeat(64)).unwrap();
    for path in [
        "/absolute",
        "../other",
        "a/../b",
        "x//y",
        "a/.",
        "x./f",
        "c:bad",
        r"x\y",
        "LPT3.txt",
        "aux.1",
        "con .txt",
        "NUL",
        "folder/file ",
        "SPARKLINE-STUDIO",
    ] {
        sample.json["files"][3]["path"] = json!(path);
        assert_eq!(sample.unpack(&p).unwrap_err(), Error::Invalid, "{path}");
    }
    sample.json["files"][3]["path"] = json!("licenses/wrong.txt");
    assert_eq!(sample.unpack(&p).unwrap_err(), Error::Invalid);
    sample.json["files"][3]["path"] = json!("licenses/license.txt");
    sample.json["files"][0]["executable"] = json!(false);
    assert_eq!(sample.unpack(&p).unwrap_err(), Error::Incompatible);
    sample.json["files"][0]["executable"] = json!(true);
    sample.json["files"][0]["sha256"] = json!("0".repeat(64));
    assert_eq!(sample.unpack(&p).unwrap_err(), Error::Invalid);
    sample.json["files"][0]["sha256"] = json!(sha(b"sparkline-studio"));
    sample.zip[10] ^= 1;
    assert_eq!(sample.unpack(&p).unwrap_err(), Error::Invalid);
    sample.zip[10] ^= 1;
    p.cancel.store(true, Ordering::Release);
    assert_eq!(sample.unpack(&p).unwrap_err(), Error::Cancelled);
    assert_eq!(fs::read_to_string(&active).unwrap(), "b".repeat(64));
    assert_eq!(fs::read_dir(&sample.store.root).unwrap().count(), 1);
}

#[test]
fn a_modified_staged_tree_never_starts_or_replaces_the_selection() {
    let sample = Sample::new();
    let p = Progress::default();
    let ready = sample.unpack(&p).unwrap();
    let extra = ready.exe.with_file_name("added");
    fs::write(&extra, "alien").unwrap();
    assert_eq!(
        sample
            .store
            .verified(&ready.id, Phase::Restart, &p)
            .unwrap_err(),
        Error::Invalid
    );
    fs::remove_file(extra).unwrap();
    let resource = ready.exe.with_file_name("licenses").join("license.txt");
    #[cfg(unix)]
    {
        fs::remove_file(&resource).unwrap();
        std::os::unix::fs::symlink(&ready.exe, &resource).unwrap();
        assert_eq!(
            sample
                .store
                .verified(&ready.id, Phase::Restart, &p)
                .unwrap_err(),
            Error::Invalid
        );
        fs::remove_file(&resource).unwrap();
    }
    fs::write(&resource, b"tampered").unwrap();
    assert_eq!(sample.store.restart(&ready), Err(Error::Invalid));
    assert!(!sample.store.root.join("active").exists());
    assert!(sample.store.verified("../", Phase::Active, &p).is_err());
}

#[test]
fn retry_preserves_damaged_copy_and_confirms_only_the_fresh_one() {
    let sample = Sample::new();
    let p = Progress::default();
    let old = sample.unpack(&p).unwrap();
    let resource = |r: &Ready| r.exe.with_file_name("licenses").join("license.txt");
    fs::write(resource(&old), b"broken").unwrap();
    assert_eq!(
        sample
            .store
            .verified(&old.id, Phase::Restart, &p)
            .unwrap_err(),
        Error::Invalid
    );
    let restored = sample.unpack(&p).unwrap();
    assert_eq!(restored.id, format!("{}.1", old.id));
    assert_eq!(fs::read(resource(&old)).unwrap(), b"broken");
    assert_eq!(
        fs::read(resource(&restored)).unwrap(),
        b"licenses/license.txt"
    );
    assert_eq!(sample.unpack(&p).unwrap().id, restored.id);
    assert_eq!(sample.store.selected().unwrap(), None);
    let mut child = sample.store.clone();
    child.policy.revision = restored.revision;
    assert_eq!(
        child.confirm(&restored.id, &old.exe),
        Err(Error::Incompatible)
    );
    child.confirm(&restored.id, &restored.exe).unwrap();
    assert_eq!(child.selected().unwrap().as_ref(), Some(&restored.id));
    assert_eq!(
        sample
            .store
            .verified(&restored.id, Phase::Active, &p)
            .unwrap()
            .exe,
        restored.exe
    );
    child.rollback(&restored.id).unwrap();
    assert_eq!(child.selected().unwrap(), None);
}

#[test]
fn retry_uses_the_new_signature_even_if_the_old_one_is_still_valid() {
    let mut sample = Sample::new();
    let p = Progress::default();
    let old = sample.unpack(&p).unwrap();
    let proof = sample.store.root.join(&old.id).join("release.json");
    let original = fs::read(&proof).unwrap();
    sample.json["expires"] = json!(sample.json["expires"].as_u64().unwrap() + 3600);
    let fresh = sample.unpack(&p).unwrap();
    assert_ne!(old.id, fresh.id);
    assert_eq!(fs::read(&proof).unwrap(), original);
    let mut expired = sample.json.clone();
    expired["expires"] = json!(0);
    fs::write(&proof, sample.envelope(&expired)).unwrap();
    assert_eq!(
        sample
            .store
            .verified(&old.id, Phase::Restart, &p)
            .unwrap_err(),
        Error::Expired
    );
    assert!(sample.store.verified(&old.id, Phase::Active, &p).is_ok());
    assert_eq!(sample.unpack(&p).unwrap().id, fresh.id);
    assert_eq!(
        fs::read(sample.store.root.join(fresh.id).join("release.json")).unwrap(),
        sample.envelope(&sample.json)
    );
    assert_eq!(sample.store.selected().unwrap(), None);
}

#[test]
fn retries_leave_missing_active_copy_and_occupied_slots_untouched() {
    let sample = Sample::new();
    let p = Progress::default();
    let hash = sha(&sample.zip);
    let root = &sample.store.root;
    fs::write(root.join("active"), &hash).unwrap();
    fs::write(root.join(format!("{hash}.1")), b"occupied").unwrap();
    let empty = root.join(format!("{hash}.2"));
    fs::create_dir(&empty).unwrap();
    let ready = sample.unpack(&p).unwrap();
    assert_eq!(ready.id, format!("{hash}.3"));
    fs::remove_file(&ready.exe).unwrap();
    assert_eq!(sample.unpack(&p).unwrap_err(), Error::Storage);
    assert_eq!(sample.store.selected().unwrap(), Some(hash.clone()));
    assert!(!root.join(&hash).exists());
    assert_eq!(
        fs::read(root.join(format!("{hash}.1"))).unwrap(),
        b"occupied"
    );
    assert_eq!(fs::read_dir(empty).unwrap().count(), 0);
    assert_eq!(fs::read_dir(root).unwrap().count(), 4);
    for suffix in [".0", ".4", ".01", "..", "/1", "a", "-1", "\n"] {
        let id = format!("{hash}{suffix}");
        assert_eq!(archive_digest(&id), None);
        fs::write(root.join("active"), &id).unwrap();
        assert_eq!(sample.store.selected(), Err(Error::Invalid));
    }
    assert_eq!(archive_digest(&format!("{}é", "a".repeat(63))), None);
}

#[test]
fn signed_same_version_stable_is_confirmed_only_by_the_stable_child() {
    let mut sample = Sample::new();
    sample.store.policy.version = [0, 2, 0];
    sample.store.policy.revision = 793;
    sample.json["tag"] = json!("v0.2.0");
    sample.json["revision"] = json!(796);
    let envelope = sample.envelope(&sample.json);
    let offer = Offer {
        tag: "v0.2.0".into(),
        revision: 796,
        automatic: true,
        stem: String::new(),
    };
    let progress = Progress::default();
    let store = &sample.store;
    let manifest = validate(&envelope, &store.policy, Phase::Download(&offer)).unwrap();
    let mut file = tempfile::tempfile_in(&store.root).unwrap();
    file.write_all(&sample.zip).unwrap();
    let ready = store.unpack(file, manifest, &envelope, &progress).unwrap();
    store
        .verified(&ready.id, Phase::Restart, &progress)
        .unwrap();
    let mut child = store.clone();
    child.policy.revision = ready.revision;
    assert_eq!(
        child.confirm(&ready.id, &ready.exe),
        Err(Error::Incompatible)
    );
    assert!(!store.root.join("active").exists());
    child.policy.beta = false;
    child.confirm(&ready.id, &ready.exe).unwrap();
    store.verified(&ready.id, Phase::Active, &progress).unwrap();
    child.rollback(&ready.id).unwrap();
    assert!(!store.root.join("active").exists());
}
