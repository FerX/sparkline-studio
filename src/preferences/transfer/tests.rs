use super::{
    archive::*,
    history::{self, History, Kind, Policy},
    merge::{Choice, Mode, Plan},
    snapshot::Snapshot,
    *,
};
use crate::machine::{CommandMacro, MachinePreferences, ProfileCatalog, SavedPosition};
use crate::materials::{LibraryId, MaterialLibraries, MaterialLibrary};
use serde_json::{json, Value};

fn admit(_: &str, value: &Value) -> Result<Value, String> {
    Ok(value.clone())
}

fn load(path: &Path) -> Snapshot {
    Snapshot::load(path, admit, &AtomicBool::new(false)).unwrap()
}

fn apply(path: &Path, file: &Path) {
    let stop = AtomicBool::new(false);
    let local = load(path);
    let mut plan = local.plan(Bundle::read(file, admit).unwrap());
    plan.mode = Mode::Replace;
    plan.selected = plan.incoming.included;
    local
        .apply(plan, admit, &stop, |b| history::protect(path, b, &stop))
        .unwrap();
}

#[test]
fn transfer_preserves_local_ports_consent_and_can_revert_all_portable_stores() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let path = src.path().join("preferences.json");
    let other = dst.path().join("preferences.json");
    let stop = AtomicBool::new(false);
    let mut p = Preferences::default();
    p.display.interface_zoom_percent = 95;
    p.debug_mode = true;
    p.save_preset("modifier-offset","Beech",&json!({"version":1,"distance":2.,"count":1,"step":1.0,"side":0,"close_contour":false,"cap":0,"join":0,"keep_original":true})).unwrap();
    save_preferences_atomic(&path, &p).unwrap();
    let mut d:MachineProfile=serde_json::from_value(json!({"id":"source-id","name":"Demo","serial_port":"COM99","baud":115200,"workspace_mm":[400.,320.],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"})).unwrap();
    let source = ProfileCatalog {
        profiles: vec![d.clone()],
        ..Default::default()
    };
    fs::write(
        src.path().join("machines.json"),
        serde_json::to_vec(&source).unwrap(),
    )
    .unwrap();
    let mut m = MachinePreferences::default();
    m.macros.push(CommandMacro {
        id: "macro1".into(),
        name: "Status".into(),
        source: "?".into(),
    });
    m.positions.push(SavedPosition {
        id: "P1".into(),
        profile_id: d.id.clone(),
        name: "Center".into(),
        xy_mm: [200., 160.],
    });
    let mut hook = crate::machine::automation::Hook::new(crate::machine::automation::Event::Start);
    hook.target = "http://127.0.0.1/private".into();
    m.automations.insert(
        d.id.clone(),
        crate::machine::automation::Settings {
            hooks: vec![hook],
            ..Default::default()
        },
    );
    fs::write(
        src.path().join("machine-preferences.json"),
        serde_json::to_vec(&m).unwrap(),
    )
    .unwrap();
    let l = MaterialLibrary::new(LibraryId::new("one").unwrap(), "Wood").unwrap();
    let libs = MaterialLibraries::default().with_library(l).unwrap();
    fs::write(
        src.path().join("materials.json"),
        crate::material_storage::encode_material_libraries(&libs).unwrap(),
    )
    .unwrap();
    fs::create_dir(src.path().join("stroke-fonts")).unwrap();
    fs::write(
        src.path().join("stroke-fonts/one.svg"),
        crate::text::BundledSingleLineFont::Sans.bytes(),
    )
    .unwrap();
    let mut pack = crate::symbols::pinned_packs()[0].admission.clone();
    let raw=json!({"prefix":pack.prefix,"icons":{"one":{"body":"<path d=\"M0 0L1 1\"/>"}},"aliases":{}}).to_string();
    pack.expected_sha256 = hash(raw.as_bytes());
    let data = json!([pack, raw]);
    let db =
        crate::symbols::profile::stage(None, std::iter::once((pack.prefix.as_str(), &data)), &stop)
            .unwrap();
    fs::create_dir(src.path().join("symbols")).unwrap();
    fs::write(src.path().join("symbols/libraries.sqlite"), db).unwrap();
    let file = src.path().join("transfer.sparkprofile");
    let current = load(&path);
    assert!(current.counts.iter().all(|n| *n > 0));
    let bytes = current.bundle.encode([true; COUNT]).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    for token in ["COM99", "source-id", "127.0.0.1", "debug_mode"] {
        assert!(!text.contains(token));
    }
    fs::write(&file, bytes).unwrap();
    d.serial_port = "/dev/tty.fixture".into();
    d.id = "local-id".into();
    let local = ProfileCatalog {
        profiles: vec![d.clone()],
        active_profile: Some(d.id.clone()),
        ..Default::default()
    };
    let devices = serde_json::to_vec(&local).unwrap();
    fs::write(dst.path().join("machines.json"), &devices).unwrap();
    let consent = dst.path().join("preferences.json.usage");
    fs::write(&consent, "local").unwrap();
    let before = load(&other).bundle;
    apply(&other, &file);
    let after = load(&other);
    assert_eq!(after.prefs.display.interface_zoom_percent, 95);
    assert!(!after.prefs.debug_mode);
    assert_eq!(after.bundle, current.bundle);
    let m: MachinePreferences =
        serde_json::from_slice(&fs::read(dst.path().join("machine-preferences.json")).unwrap())
            .unwrap();
    assert_eq!(m.positions[0].profile_id, "local-id");
    assert!(m.automations.is_empty());
    assert_eq!(m.pending_imports.len(), 1);
    let h = History::load(&other).unwrap();
    assert_eq!(h.copies.len(), 1);
    h.copies[0].verify().unwrap();
    apply(&other, &h.copies[0].path);
    assert_eq!(load(&other).bundle, before);
    assert_eq!(fs::read(dst.path().join("machines.json")).unwrap(), devices);
    assert_eq!(fs::read_to_string(consent).unwrap(), "local");
}

#[test]
fn nested_first_run_and_pre_update_copy_obey_local_policy() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("new/profile.json");
    let stop = AtomicBool::new(false);
    history::run(&p, admit, Kind::Update, &stop).unwrap();
    assert!(!p.parent().unwrap().exists());
    History::configure(
        &p,
        Policy {
            update: true,
            ..Default::default()
        },
    )
    .unwrap();
    history::run(&p, admit, Kind::Update, &stop).unwrap();
    let h = History::load(&p).unwrap();
    assert_eq!(h.copies[0].kind, Kind::Update);
    h.copies[0].verify().unwrap();
    let local = load(&p);
    let mut prefs = Preferences::default();
    prefs.display.interface_zoom_percent = 90;
    let mut plan = Plan::new(&local.bundle, Bundle::capture(&prefs, &[], admit).unwrap());
    plan.mode = Mode::Replace;
    save_preferences_atomic(&p, &prefs).unwrap();
    assert_eq!(
        local.apply(plan, admit, &stop, |_| panic!("stale profile")),
        Err("backup.changed")
    );
}

#[test]
fn skipping_a_new_library_also_skips_its_recipes() {
    let b = Bundle {
        included: [true; COUNT],
        items: vec![],
    };
    let mut i = b.clone();
    i.items = vec![
        Item::new(MATERIALS, "", "Wood", 1).unwrap(),
        Item::new(MATERIALS, "Wood", "Birch", 1).unwrap(),
    ];
    let mut plan = Plan::new(&b, i);
    plan.mode = Mode::Custom;
    plan.rows[0].choice = Choice::Local;
    assert_eq!(plan.stats()[MATERIALS].changes(), 0);
    assert_eq!(plan.result(&b).unwrap(), b);
}

#[test]
fn replace_keeps_paired_device_and_roundtrips_another_bed_with_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("prefs.json");
    let mut device: MachineProfile=serde_json::from_value(json!({"id":"paired","name":"Demo","serial_port":"COM9","baud":115200,"workspace_mm":[400.,320.],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"})).unwrap();
    let paired = ProfileCatalog {
        profiles: vec![device.clone()],
        ..Default::default()
    };
    fs::write(
        dir.path().join("machines.json"),
        serde_json::to_vec(&paired).unwrap(),
    )
    .unwrap();
    device.workspace_mm[0] = 300.;
    let incoming = Bundle::capture(&Preferences::default(), &[device], admit).unwrap();
    let local = load(&p);
    let mut plan = local.plan(incoming);
    plan.mode = Mode::Replace;
    assert_eq!(plan.stats()[DEVICES].remove, 0);
    assert_eq!(plan.stats()[DEVICES].add, 1);
    local
        .apply(plan, admit, &AtomicBool::new(false), |_| Ok(()))
        .unwrap();
    let fresh = load(&p);
    assert_eq!(fresh.counts[DEVICES], 2);
    assert_eq!(fresh.prefs.device_templates.len(), 1);
}

#[test]
fn quality869_macro_only_restore_keeps_local_ambiguous_positions() {
    for mode in [Mode::Replace, Mode::Custom, Mode::Merge] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let file = dir.path().join("machine-preferences.json");
        let mut d:MachineProfile=serde_json::from_value(json!({"id":"source-id","name":"Demo","serial_port":"COM99","baud":115200,"workspace_mm":[400.,320.],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"})).unwrap();
        let mut m = MachinePreferences::default();
        m.positions.push(SavedPosition {
            id: "P1".into(),
            profile_id: d.id.clone(),
            name: "Corner".into(),
            xy_mm: [2., 4.],
        });
        m.parking.push(crate::machine::Parking {
            profile_id: d.id.clone(),
            xy_mm: [2., 4.],
            after_job: true,
            after_homing: true,
        });
        let mut profiles = vec![d.clone()];
        d.id = "second".into();
        d.serial_port = "COM11".into();
        profiles.push(d);
        fs::write(
            dir.path().join("machines.json"),
            serde_json::to_vec(&ProfileCatalog {
                profiles: profiles.clone(),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        fs::write(&file, serde_json::to_vec(&m).unwrap()).unwrap();
        let local = load(&path);
        let mut incoming = Bundle {
            included: [false; COUNT],
            items: vec![],
        };
        let mut source = MachinePreferences::default();
        source.macros.push(CommandMacro {
            id: "M1".into(),
            name: "Status".into(),
            source: "?".into(),
        });
        incoming
            .add_operations(&profiles, &source, &Default::default())
            .unwrap();
        let mut plan = local.plan(incoming);
        plan.mode = mode;
        plan.selected = [false; COUNT];
        plan.selected[MACROS] = true;
        local
            .apply(plan, admit, &AtomicBool::new(false), |_| Ok(()))
            .unwrap();
        let saved: MachinePreferences = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(saved.macros.len(), 1);
        assert_eq!(saved.positions, m.positions);
        assert_eq!(saved.parking, m.parking);
        assert_eq!(saved.pending_imports, m.pending_imports);
    }
}
#[test]
fn quality869_unresolved_restore_blocks_preference_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preferences.json");
    let mut draft = Preferences::default();
    save_preferences_atomic(&path, &draft).unwrap();
    let before = fs::read(&path).unwrap();
    fs::write(path.with_extension("restore-journal"), b"unresolved").unwrap();
    draft.display.interface_zoom_percent = 95;
    assert!(save_preferences_atomic(&path, &draft).is_err());
    assert_eq!(fs::read(path).unwrap(), before);
}
