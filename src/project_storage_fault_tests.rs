//! Private filesystem/process fault probes; never touches operator projects.
use super::*;

fn drawing(name: &str) -> Document {
    {
        let mut document = Document::default();
        document.name = name.into();
        document
    }
}

#[test]
fn terminated_child_leaves_exact_old_or_new_project() {
    for phase in ["staged", "published"] {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("drawing.spark");
        let cancel = AtomicBool::new(false);
        save(&drawing("old"), &target, None, &cancel).unwrap();
        let original = fs::read(&target).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_storage::fault_bench::crash_child",
                "--ignored",
                "--nocapture",
            ])
            .env("SPARKLINE_STORAGE_CRASH_ROOT", root.path())
            .env("SPARKLINE_STORAGE_CRASH_PHASE", phase)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(73));
                break;
            }
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("child deadline");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let loaded = load(&target, &cancel).unwrap();
        assert_eq!(
            loaded.document,
            drawing(if phase == "staged" { "old" } else { "new" })
        );
        if phase == "staged" {
            assert_eq!(fs::read(&target).unwrap(), original);
        }
    }
}

#[test]
#[ignore = "private child entrypoint; parent supplies only a temporary directory"]
fn crash_child() {
    let root = PathBuf::from(
        std::env::var_os("SPARKLINE_STORAGE_CRASH_ROOT").expect("parent fixture required"),
    );
    let staged = stage_save(
        &drawing("new"),
        &root.join("drawing.spark"),
        None,
        &AtomicBool::new(false),
    )
    .unwrap();
    if std::env::var("SPARKLINE_STORAGE_CRASH_PHASE").unwrap() == "published" {
        staged.publish(&AtomicBool::new(false)).unwrap();
    }
    // Deliberately bypass Rust destructors without terminating a GUI or host.
    std::process::exit(73);
}

#[test]
fn truncation_after_verified_staging_never_damages_original() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("drawing.spark");
    let cancel = AtomicBool::new(false);
    save(&drawing("old"), &target, None, &cancel).unwrap();
    let original = fs::read(&target).unwrap();
    for prefix in [0, 1, 8, 47, 64, 128] {
        let staged = stage_save(&drawing("new"), &target, None, &cancel).unwrap();
        let bytes = fs::read(&staged.temporary).unwrap();
        fs::write(&staged.temporary, &bytes[..prefix.min(bytes.len() - 1)]).unwrap();
        assert!(staged.publish(&cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(), original);
    }
    assert_eq!(load(&target, &cancel).unwrap().document, drawing("old"));
}

struct FaultWriter {
    cursor: io::Cursor<Vec<u8>>,
    remaining: usize,
    flush_error: bool,
    seek_error: bool,
}
impl Write for FaultWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::other("injected disk-full/write failure"));
        }
        let count = bytes.len().min(self.remaining);
        self.remaining -= count;
        self.cursor.write(&bytes[..count])
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.flush_error {
            Err(io::Error::other("injected flush failure"))
        } else {
            Ok(())
        }
    }
}
impl Seek for FaultWriter {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        if self.seek_error {
            Err(io::Error::other("injected seek failure"))
        } else {
            self.cursor.seek(position)
        }
    }
}

#[test]
fn every_container_write_cut_and_flush_seek_failure_propagates() {
    let mut document = drawing("new");
    document.add(
        "image",
        Geometry::Image {
            width: 1,
            height: 1,
            rgba: Arc::new(vec![10, 20, 30, 255]),
        },
        [0., 0.],
        [1., 1.],
    );
    let (manifest, assets) = build_manifest(&document).unwrap();
    let manifest = serde_json::to_vec(&manifest).unwrap();
    let cancel = AtomicBool::new(false);
    let mut valid = FaultWriter {
        cursor: io::Cursor::new(Vec::new()),
        remaining: usize::MAX,
        flush_error: false,
        seek_error: false,
    };
    write_container_payload(&mut valid, &manifest, &assets, &cancel).unwrap();
    let written = usize::MAX - valid.remaining;
    for cut in 0..written {
        let mut broken = FaultWriter {
            cursor: io::Cursor::new(Vec::new()),
            remaining: cut,
            flush_error: false,
            seek_error: false,
        };
        assert!(
            write_container_payload(&mut broken, &manifest, &assets, &cancel).is_err(),
            "accepted write cut {cut}"
        );
    }
    for (flush_error, seek_error) in [(true, false), (false, true)] {
        let mut broken = FaultWriter {
            cursor: io::Cursor::new(Vec::new()),
            remaining: usize::MAX,
            flush_error,
            seek_error,
        };
        assert!(write_container_payload(&mut broken, &manifest, &assets, &cancel).is_err());
    }
}

#[test]
fn failed_final_file_sync_never_publishes_and_retry_is_exact() {
    for existing in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("drawing.spark");
        let cancel = AtomicBool::new(false);
        if existing {
            save(&drawing("old"), &target, None, &cancel).unwrap();
        }
        let original = fs::read(&target).ok();
        FAIL_CONTAINER_SYNC.with(|fault| fault.set(true));
        let error = save(&drawing("new"), &target, None, &cancel).unwrap_err();
        assert!(error.contains("sync failure"));
        assert_eq!(fs::read(&target).ok(), original);
        assert_eq!(
            fs::read_dir(root.path()).unwrap().count(),
            usize::from(existing)
        );
        let receipt = save(&drawing("new"), &target, None, &cancel).unwrap();
        assert_eq!(receipt.document, drawing("new"));
        assert_eq!(load(&target, &cancel).unwrap().document, drawing("new"));
    }
}
