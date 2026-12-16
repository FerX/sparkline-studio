use super::*;
use std::sync::atomic::AtomicBool;

fn labels() -> host::Labels {
    host::Labels {
        title: "Solid".into(),
        prototype: "Prototype".into(),
        cut: "Cut".into(),
        fold: "Crease".into(),
    }
}
fn proposal(d: &Design, doc: &Document, size: [f64; 2]) -> Result<Proposal, String> {
    let token = CancellationToken::new();
    let m = d.build(&token).unwrap();
    let layout = host::layout(&m, size).unwrap();
    host::propose(doc, &m, &layout, labels(), &token)
}
#[test]
fn polyhedron_preserves_old_artwork_and_reopens_a_fresh_copy() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let temp = tempfile::tempdir().unwrap();
    for solid in Solid::ALL {
        for wood in [false, true] {
            let d = Design {
                solid,
                wood,
                sample: Sample::Pair,
                edge: if wood { 100. } else { 50. },
                ..Design::default()
            };
            let before = app.doc.clone();
            let p = proposal(
                &d,
                &before,
                if wood { [172., 172.] } else { [1000., 1000.] },
            )
            .unwrap();
            app.adopt_artwork_proposal(p);
            let after = app.doc.clone();
            assert!(after.pages.len() > before.pages.len());
            if wood && solid == Solid::Dodecahedron {
                let model = d.build(&CancellationToken::new()).unwrap();
                let [width, height] = host::layout(&model, [112., 112.]).unwrap_err().size;
                assert!(width > 157. && height > 149.);
                assert!(after.pages.len() >= before.pages.len() + 2);
            }
            assert_eq!(
                after.active_page_record().unwrap().polyhedron.as_ref(),
                Some(&d)
            );
            assert!(after.active_objects().all(|o| !o.processing_assigned));
            let path = temp.path().join(format!("{solid:?}-{wood}.spark"));
            let cancel = AtomicBool::new(false);
            crate::project_storage::save(&after, &path, None, &cancel).unwrap();
            let saved = crate::project_storage::load(&path, &cancel)
                .unwrap()
                .document;
            assert_eq!(
                saved.active_page_record().unwrap().polyhedron.as_ref(),
                Some(&d)
            );
            let svg = crate::svg_io::export(&saved).unwrap();
            let xml = roxmltree::Document::parse(&svg).unwrap();
            let paths: Vec<_> = xml
                .descendants()
                .filter(|n| n.has_tag_name("path"))
                .collect();
            assert!(!paths.is_empty());
            assert!(xml
                .root_element()
                .attribute("width")
                .unwrap()
                .ends_with("mm"));
            if !wood {
                assert_eq!(paths.len(), 2);
                assert_ne!(
                    paths[0].attribute("data-layer-id"),
                    paths[1].attribute("data-layer-id")
                );
                assert!(paths[0].attribute("d").unwrap().ends_with('Z'));
                let folded = kurbo::BezPath::from_svg(paths[1].attribute("d").unwrap()).unwrap();
                let len: f64 = folded
                    .segments()
                    .map(|s| {
                        use kurbo::ParamCurve;
                        s.start().distance(s.end())
                    })
                    .sum();
                let edge_count = match solid {
                    Solid::Cube => 12,
                    Solid::Tetrahedron => 6,
                    Solid::Octahedron => 12,
                    Solid::Dodecahedron | Solid::Icosahedron => 30,
                };
                assert!((len - 50. * f64::from(edge_count)).abs() < 1e-5);
            }
            let mut changed = saved.clone();
            changed.objects.last_mut().unwrap().name = "Manual edit".into();
            let copy = proposal(&d, &changed, [1000., 1000.]).unwrap();
            assert_eq!(
                copy.document.objects[..changed.objects.len()],
                changed.objects
            );
            app.undo_action();
            assert_eq!(app.doc, before);
            app.redo_action();
            assert_eq!(app.doc, after);
            app.undo_action();
        }
    }
}
#[test]
fn polyhedron_limits_and_schema_guards() {
    let doc = Document::default();
    let d = Design::default();
    let token = CancellationToken::new();
    let m = d.build(&token).unwrap();
    assert!(host::layout(&m, [30., 25.]).is_err());
    let mut old = doc.clone();
    old.version = 39;
    assert!(old.validate().is_ok());
    assert!(proposal(&d, &old, [600., 600.]).is_err());
    old.pages[0].polyhedron = Some(d.clone());
    assert!(old.validate().is_err());
    let w = Design { wood: true, ..d };
    let full = w.build(&token).unwrap();
    let sheets = host::layout(&full, [600., 600.]).unwrap();
    let mut missing = labels();
    missing.prototype.clear();
    assert!(host::propose(&doc, &full, &sheets, missing, &token).is_err());
    old.pages[0].polyhedron = None;
    assert!(host::propose(&old, &full, &sheets, labels(), &token).is_err());
    assert!(host::sheet_svg(&full, &sheets, sheets.pages).is_err());
    let layout = host::layout(&m, [600., 600.]).unwrap();
    token.cancel();
    assert!(host::propose(&doc, &full, &sheets, labels(), &token).is_err());
    assert!(host::propose(&doc, &m, &layout, labels(), &token).is_err());
}
#[test]
fn polyhedron_draft_switch_drops_obsolete_results() {
    let ctx = egui::Context::default();
    let mut ed = PolyEditor::new(0, Design::default(), [600., 600.], 1.);
    for solid in Solid::ALL {
        ed.draft.solid = solid;
        ed.refresh(&ctx);
    }
    for _ in 0..500 {
        ed.poll(&ctx);
        if ed.review.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(ed.review.as_ref().unwrap().design.solid, Solid::Icosahedron);
}
#[test]
fn polyhedron_samples_and_didactic_drawings_are_separate_from_production() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = if let Some(path) = std::env::var_os("SPARKLINE_POLYHEDRON_EXAMPLES") {
        let path = std::path::PathBuf::from(path);
        assert!(path.is_absolute());
        std::fs::create_dir(&path).unwrap();
        path
    } else {
        tmp.path().to_owned()
    };
    let cancel = AtomicBool::new(false);
    let mut doc = Document::default();
    doc.set_page_size([420., 297.]).unwrap();
    crate::project_storage::save(&doc, &dir.join("start.spark"), None, &cancel).unwrap();
    let token = CancellationToken::new();
    for solid in Solid::ALL {
        let mut cases = vec![(Sample::Full, false, 3., Joint::Brace)];
        for joint in [Joint::Fingers, Joint::Brace, Joint::Key] {
            for sample in [Sample::Pair, Sample::Vertex, Sample::Full] {
                for t in [2., 3.] {
                    cases.push((sample, true, t, joint));
                }
            }
        }
        for (sample, wood, t, joint) in cases {
            let mut d = Design {
                solid,
                wood,
                edge: if wood { 100. } else { 50. },
                sample,
                thickness: t,
                ..Design::default()
            };
            if wood {
                d.set_joint(joint);
            }
            let m = d.build(&token).unwrap();
            let size = if wood {
                [600., 420.]
            } else if matches!(solid, Solid::Cube | Solid::Tetrahedron) {
                [210., 297.]
            } else if matches!(solid, Solid::Dodecahedron | Solid::Icosahedron) {
                if solid == Solid::Dodecahedron {
                    let [w, h] = host::layout(&m, [420., 297.]).unwrap_err().size;
                    assert!(w > 319. && h > 402.);
                }
                [420., 594.]
            } else {
                [420., 297.]
            };
            let sheets = host::layout(&m, size).unwrap();
            let base = if wood {
                let joint = match joint {
                    Joint::Key => "-Key",
                    Joint::Fingers if solid != Solid::Cube => "-Fingers",
                    Joint::Brace if solid == Solid::Cube => "-Brace",
                    _ => "",
                };
                format!("{solid:?}{joint}-{sample:?}-{t}mm")
            } else {
                format!("{solid:?}-paper")
            };
            let title = host::Labels {
                title: base.clone(),
                ..labels()
            };
            let generated = host::propose(&doc, &m, &sheets, title, &token)
                .unwrap()
                .document;
            let file = dir.join(format!("{base}.spark"));
            crate::project_storage::save(&generated, &file, None, &cancel).unwrap();
            let mut artifact = crate::project_storage::load(&file, &cancel)
                .unwrap()
                .document;
            assert_eq!(
                artifact.active_page_record().unwrap().polyhedron.as_ref(),
                Some(&d)
            );
            let prototype = wood && sample == Sample::Full;
            let pieces = m.panels.as_ref().map_or(1, |p| p.parts.len());
            assert_eq!(artifact.groups.len(), pieces);
            assert_eq!(artifact.objects.len(), pieces + usize::from(!wood));
            for obj in &artifact.objects {
                assert!(!obj.processing_assigned);
                assert_eq!(
                    obj.processing_policy,
                    crate::document::ArtworkProcessingPolicy::LineOnly
                );
                assert_eq!(obj.name.starts_with("Prototype · "), prototype);
            }
            assert!(artifact
                .groups
                .iter()
                .all(|g| g.name.starts_with("Prototype · ") == prototype));
            for page in artifact.pages.iter().filter(|p| p.polyhedron.is_some()) {
                assert_eq!(page.polyhedron.as_ref(), Some(&d));
                assert_eq!(page.name.starts_with("Prototype · "), prototype);
            }
            if let Some(p) = &m.panels {
                check_steps(&m, p);
                if prototype {
                    assert_eq!(p.order.len(), m.mesh.faces.len());
                    assert_eq!(p.joints.len(), m.mesh.edges.len());
                    assert_eq!(
                        pieces,
                        p.order.len()
                            + if joint == Joint::Fingers {
                                0
                            } else {
                                p.joints.len()
                            }
                    );
                }
            }
            let ids: Vec<_> = artifact
                .pages
                .iter()
                .filter(|p| p.polyhedron.is_some())
                .map(|p| p.id)
                .collect();
            assert_eq!(ids.len(), sheets.pages);
            for (page, id) in ids.into_iter().enumerate() {
                artifact.set_active_page(id).unwrap();
                let print = host::sheet_svg(&m, &sheets, page).unwrap();
                let print_xml = roxmltree::Document::parse(&print).unwrap();
                assert_eq!(print.contains("unverified-prototype"), prototype);
                assert_eq!(print.contains("<title>Prototype"), prototype);
                let texts: Vec<_> = print_xml
                    .descendants()
                    .filter(|n| n.has_tag_name("text"))
                    .collect();
                assert!(!texts.is_empty());
                if !wood {
                    assert_eq!(
                        texts.len(),
                        m.mesh.faces.len() + 2 * (m.mesh.edges.len() + 1 - m.mesh.faces.len())
                    );
                    assert!(print.contains("stroke-dasharray"));
                }
                let name = dir.join(format!("{base}-{}-print.svg", page + 1));
                let review = crate::source_export::SvgExportReview::new(1, name.clone()).unwrap();
                let dest =
                    crate::plan_export::DestinationReview::capture(name.clone(), false).unwrap();
                crate::source_export::stage_illustration(&print, review.clone(), &cancel)
                    .unwrap()
                    .verify_for_publication(&cancel)
                    .unwrap()
                    .publish_reviewed(&review, &dest, &cancel)
                    .unwrap();
                assert_eq!(std::fs::read_to_string(name).unwrap(), print);
                let normal = crate::svg_io::export(&artifact).unwrap();
                assert_eq!(normal.contains("Prototype · "), prototype);
                assert!(!normal.contains("<text") && !normal.contains("stroke-dasharray"));
                std::fs::write(dir.join(format!("{base}-{}-vectors.svg", page + 1)), normal)
                    .unwrap();
            }
            let copy = artifact
                .copy_page(
                    artifact.active_page,
                    artifact.active_job,
                    "Copy",
                    crate::job_layers::LayerTransferPolicy::PreserveRecipes,
                )
                .unwrap();
            assert_eq!(
                artifact
                    .pages
                    .iter()
                    .find(|p| p.id == copy)
                    .unwrap()
                    .polyhedron
                    .as_ref(),
                Some(&d)
            );
        }
    }
}
#[test]
fn polyhedron_grain_rejects_an_implicit_quarter_turn() {
    let mut d = Design {
        solid: Solid::Tetrahedron,
        wood: true,
        sample: Sample::Pair,
        edge: 100.,
        ..Design::default()
    };
    let token = CancellationToken::new();
    let m = d.build(&token).unwrap();
    let rotated = host::layout(&m, [90., 100.]).unwrap();
    assert!(rotated.placed[0].rotate);
    d.grain = true;
    let fixed = d.build(&token).unwrap();
    let reason = host::layout(&fixed, [90., 100.]).unwrap_err();
    assert!(reason.grain_prevents_rotation);
    assert_eq!(host::piece_name(&fixed, reason.part), "F1");
    assert!(
        !host::layout(&fixed, [30., 30.])
            .unwrap_err()
            .grain_prevents_rotation
    );
}

#[test]
fn polyhedron_keys_keep_both_edge_codes_across_sheets_and_compensation() {
    let token = CancellationToken::new();
    let mut d = Design {
        solid: Solid::Tetrahedron,
        wood: true,
        sample: Sample::Pair,
        edge: 100.,
        keyed: true,
        kerf: 0.12,
        ..Design::default()
    };
    let m = d.build(&token).unwrap();
    let layout = host::layout(&m, [90., 100.]).unwrap();
    assert!(layout.placed[0].rotate && layout.placed[1].rotate);
    assert_ne!(layout.placed[0].page, layout.placed[1].page);
    let id = m.panels.as_ref().unwrap().joints[0] + 1;
    let mut labels_seen = Vec::new();
    for page in 0..layout.pages {
        let sheet = host::sheet_svg(&m, &layout, page).unwrap();
        let xml = roxmltree::Document::parse(&sheet).unwrap();
        labels_seen.extend(
            xml.descendants()
                .filter(|n| n.has_tag_name("text"))
                .map(|n| n.text().unwrap().to_string()),
        );
    }
    assert_eq!(
        labels_seen
            .iter()
            .filter(|t| *t == &format!("E{id}"))
            .count(),
        2
    );
    assert_eq!(
        labels_seen
            .iter()
            .filter(|t| *t == &format!("K{id}"))
            .count(),
        1
    );
    let doc = Document::default();
    let q = host::propose(&doc, &m, &layout, labels(), &token).unwrap();
    assert_eq!(q.document.pages.len(), doc.pages.len() + layout.pages);
    assert!(q
        .document
        .objects
        .iter()
        .all(|obj| !obj.processing_assigned));
    d.sample = Sample::Full;
    let whole = d.build(&token).unwrap();
    let sheets = host::layout(&whole, [90., 100.]).unwrap();
    assert!(sheets.pages >= 4);
    assert!(host::sheet_svg(&whole, &sheets, 0)
        .unwrap()
        .contains("unverified-prototype"));
    let p = host::propose(&doc, &whole, &sheets, labels(), &token).unwrap();
    assert_eq!(p.document.objects.len(), 10);
    assert_eq!(p.document.pages.len(), doc.pages.len() + sheets.pages);
}
fn check_steps(m: &Model, p: &sparkline_box_design::polyhedron::Panels) {
    let count = p.order.len();
    let mut visits = vec![[0, 0]; m.mesh.edges.len()];
    for (i, &face) in p.order.iter().enumerate() {
        assert_eq!(p.parts[i].face, Some(face));
        assert_eq!(p.parts[i].step, i);
        for at in [0.5, 1.] {
            assert_eq!(
                assembly::current_step((i as f64 + at) / count as f64, count),
                i
            );
        }
        let rows = assembly::connections(m, p, i);
        assert!(!rows.is_empty());
        assert_eq!(rows.iter().any(|r| r.closing), i != 0);
        if i + 1 == count {
            assert!(rows.iter().all(|r| r.closing));
        }
        for r in rows {
            visits[r.edge][usize::from(r.closing)] += 1;
            assert_eq!(
                p.parts[r.mate].face,
                Some(m.mesh.edges[r.edge].other(face).face)
            );
            assert_ne!(r.mate, i);
            assert_eq!(r.closing, r.mate < i);
            assert_eq!(r.connector.is_none(), p.fingers);
            if let Some(connector) = r.connector {
                assert_eq!(p.parts[connector].brace, Some(r.edge));
                assert_eq!(p.parts[connector].step, i.min(r.mate));
            }
        }
    }
    for (edge, times) in visits.into_iter().enumerate() {
        assert_eq!(
            times,
            if p.joints.contains(&edge) {
                [1, 1]
            } else {
                [0, 0]
            }
        );
    }
}

#[test]
fn polyhedron_complete_shell_is_one_reversible_edit_with_existing_layers() {
    let mut app = Studio::initialize(&egui::Context::default(), false, None);
    let mut d = Design {
        wood: true,
        solid: Solid::Dodecahedron,
        edge: 100.,
        sample: Sample::Full,
        base: 8,
        kerf: 0.12,
        keyed: true,
        ..Design::default()
    };
    let layer = app
        .doc
        .resolve_palette_layer(crate::box_host::CUT_PALETTE_KEY)
        .unwrap();
    app.doc
        .layers
        .iter_mut()
        .find(|l| l.id == layer)
        .unwrap()
        .name = "Existing layer".into();
    let before = app.doc.clone();
    let m = d.build(&CancellationToken::new()).unwrap();
    check_steps(&m, m.panels.as_ref().unwrap());
    let p = proposal(&d, &before, [175., 175.]).unwrap();
    assert!(p.document.pages.len() >= before.pages.len() + 12);
    assert_eq!(p.document.objects.len(), 42);
    assert_eq!(p.document.layers, before.layers);
    assert!(p.document.objects.iter().all(|o| !o.processing_assigned));
    app.adopt_artwork_proposal(p);
    let after = app.doc.clone();
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    assert_eq!(app.doc, after);
    let mut manual = after.clone();
    manual.objects[0].name = "Edited panel".into();
    d.set_joint(Joint::Fingers);
    let copy = proposal(&d, &manual, [600., 420.]).unwrap().document;
    assert_eq!(copy.objects[..manual.objects.len()], manual.objects);
    assert_eq!(copy.pages[..manual.pages.len()], manual.pages);
    assert_eq!(copy.objects.len(), manual.objects.len() + 12);
    assert_eq!(
        copy.active_page_record().unwrap().polyhedron.as_ref(),
        Some(&d)
    );
}

#[test]
fn polyhedron_previews_fit_the_remaining_rows_above_the_footer() {
    let design = Design {
        wood: true,
        edge: 40.,
        ..Design::default()
    };
    let model = design.build(&CancellationToken::new()).unwrap();
    let mut editor = PolyEditor::new(0, design, [300., 200.], 1.);
    for (width, height, expected) in [
        (600., 185., 185.),
        (720., 270., 270.),
        (720., 520., 520.),
        (720., 800., 650.),
        (720., 75., 150.),
        (420., 185., 300.),
        (420., 380., 380.),
    ] {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |parent| {
                let available =
                    egui::Rect::from_min_size(parent.cursor().min, Vec2::new(width, height));
                let mut ui = parent.new_child(egui::UiBuilder::new().max_rect(available));
                editor.views(&mut ui, &model);
                let [flat, spatial] = [false, true].map(|three| {
                    ctx.read_response(ui.id().with(("poly-view", three)))
                        .unwrap()
                        .rect
                });
                assert!(!flat.intersects(spatial));
                assert_eq!(flat.union(spatial).height(), expected);
                if expected <= height {
                    assert!(available.contains_rect(flat.union(spatial)));
                }
            });
        });
    }
}

#[test]
fn polyhedron_rotation_includes_release_and_respects_clicks_and_focus() {
    use egui::{Event, Pos2};
    let design = Design {
        wood: true,
        edge: 40.,
        ..Design::default()
    };
    let model = design.build(&CancellationToken::new()).unwrap();
    let mut editor = PolyEditor::new(0, design, [300., 200.], 1.);
    let ctx = egui::Context::default();
    let mut frame = |events| {
        let mut centers = [Pos2::ZERO; 2];
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(600.);
                    ui.set_height(185.);
                    editor.views(ui, &model);
                    centers = [false, true].map(|three| {
                        ctx.read_response(ui.id().with(("poly-view", three)))
                            .unwrap()
                            .rect
                            .center()
                    });
                });
            },
        );
        (editor.camera, centers)
    };
    let (start, [flat, p]) = frame(vec![]);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let delta = Vec2::new(65., 35.);
    let q = p + delta;
    let press = || button(p, true);
    let release = || button(q, false);
    assert_eq!(
        frame(vec![button(flat, true), Event::PointerMoved(q), release()]).0,
        start
    );
    assert_eq!(
        frame(vec![press(), button(p + Vec2::splat(1.), false)]).0,
        start
    );
    frame(vec![press()]);
    frame(vec![Event::WindowFocused(false)]);
    assert_eq!(frame(vec![release()]).0, start);
    let once = start + delta * 0.01;
    assert_eq!(
        frame(vec![press(), Event::PointerMoved(q), release()]).0,
        once
    );
    frame(vec![press()]);
    assert_eq!(
        frame(vec![Event::PointerMoved(q), release()]).0,
        once + delta * 0.01
    );
    frame(vec![press()]);
    frame(vec![Event::PointerMoved(p + delta * 0.5)]);
    assert_eq!(frame(vec![release()]).0, once + delta * 0.01 + delta * 0.01);
}
