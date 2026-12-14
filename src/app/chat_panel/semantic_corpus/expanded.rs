//! Ordinary intent fixtures and independent outcome checks for six native families.
use super::{Case, ContentSource, Document, Geometry};
use kurbo::Shape;
use std::sync::atomic::AtomicBool;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-7
}

pub(super) fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "layer_state",
            prompts: [
                "In un'unica operazione annullabile rendi attivo il livello Program target, disabilita la sua lavorazione e nascondilo nel disegno. Non modificare programmi, oggetti, colori, pagine o altri livelli.",
                "In one undoable operation activate Program target, disable its processing output and hide that layer in the drawing. Preserve programs, objects, colors, Pages and every other layer.",
            ],
            verify: crate::assistant::application::layer_state_tests::outcome,
        },
        Case {
            name: "native_actions",
            prompts: [
                "Fai queste modifiche in un'unica operazione annullabile: togli l'assegnazione alla lavorazione da Workpiece, lasciandolo visibile; converti Polyline in una curva morbida interpolante con il comando nativo; copia il programma completo di Program source su Program target, conservando tutti gli stadi e i passaggi globali. Preserva gli altri oggetti, le posizioni, i colori e le identità dei livelli. Non creare copie di oggetti.",
                "Make these changes as one undoable operation: remove the processing assignment from Workpiece while leaving it visible; convert Polyline to a smooth interpolating curve with the native command; copy the complete program from Program source to Program target, retaining every stage and global pass. Preserve other objects, positions, layer colors and identities. Do not create artwork copies.",
            ],
            verify: crate::assistant::application::completion_tests::outcome,
        },
        Case {
            name: "editable_polyline",
            prompts: [
                "Usa lo strumento nativo di disegno polilinea, conservandone la definizione e i vertici modificabili. Crea una polilinea chiusa con vertici (60,20), (80,20), (70,35) mm nella pagina attiva. Conserva gli oggetti esistenti.",
                "Use the native polyline drawing tool, retaining its editable source definition and vertices. Create a closed polyline with vertices (60,20), (80,20), (70,35) mm on the active Page. Preserve existing objects.",
            ],
            verify: polyline,
        },
        Case {
            name: "native_qr",
            prompts: [
                "Crea un codice QR modificabile con testo SPARKLINE-405, larghezza totale 25 mm inclusa zona silenziosa di 4 moduli, correzione media, senza didascalia. Usa il livello Fill presente. Lascia intatti gli altri oggetti.",
                "Create an editable QR code containing SPARKLINE-405, overall width 25 mm including a 4-module quiet zone, medium correction, no caption. Use the existing Fill layer. Preserve other objects.",
            ],
            verify: qr,
        },
        Case {
            name: "linked_linear",
            prompts: [
                "Dal rettangolo selezionato crea una nuova serie lineare collegata di tre istanze, una riga, passo orizzontale 40 mm. La prima istanza deve avere origine (10,80) mm. Conserva il rettangolo originale e l'ellisse.",
                "From the selected rectangle create a new linked linear array of three instances in one row, horizontal pitch 40 mm. The first instance must have origin (10,80) mm. Preserve the original rectangle and ellipse.",
            ],
            verify: copies,
        },
        Case {
            name: "editable_effect",
            prompts: [
                "Applica al rettangolo selezionato un effetto affine non distruttivo che lo trasli di 4 mm a destra. Mantieni la sorgente originale nello stack effetti modificabile, senza duplicare e senza cambiare l'ellisse.",
                "Apply a nondestructive affine effect to the selected rectangle translating it 4 mm right. Retain its original source in the editable effect stack, without duplicating or changing the ellipse.",
            ],
            verify: effect,
        },
        Case {
            name: "native_box",
            prompts: [
                "Genera una scatola parametrica nativa larga 80 mm, profonda 60 mm, alta 35 mm, materiale spesso 3 mm, senza divisori interni. Usa le altre impostazioni standard; lascia al generatore la creazione delle pagine dei pezzi e raggruppa per pannello, senza tavola di riferimento. Non modificare gli oggetti esistenti.",
                "Generate a native parametric box 80 mm wide, 60 mm deep, 35 mm high, material thickness 3 mm, without internal dividers. Use other standard settings; let the generator create its parts Pages and group by panel, without a reference sheet. Preserve existing objects.",
            ],
            verify: box_family,
        },
        Case {
            name: "native_box_existing_page",
            prompts: [
                "Genera una scatola parametrica nativa larga 80 mm, profonda 60 mm, alta 35 mm, materiale spesso 3 mm, senza divisori interni. Usa le altre impostazioni standard e raggruppa per pannello, senza tavola di riferimento. Voglio tutti i pezzi sulla pagina attuale, senza aggiungere altre pagine alla fine. Non modificare gli oggetti esistenti né le dimensioni della pagina.",
                "Generate a native parametric box 80 mm wide, 60 mm deep, 35 mm high, material thickness 3 mm, without internal dividers. Use other standard settings and group by panel, without a reference sheet. Put all parts on the current Page, with no additional Pages remaining. Preserve existing objects and Page dimensions.",
            ],
            verify: box_existing_page,
        },
        Case {
            name: "native_nesting",
            prompts: [
                "Disponi i due rettangoli selezionati con il nesting nativo sulla pagina attuale, spostandoli senza creare copie. Distanza minima 2 mm, margine pagina 3 mm, nessuna rotazione, una copia per pezzo. Usa ricerca personalizzata di 1 secondo. Non cambiare dimensioni, forme o ellisse.",
                "Nest the two selected rectangles natively on the current Page, moving them without copies. Minimum spacing 2 mm, Page margin 3 mm, no rotation, one instance per part. Use a custom 1-second search. Preserve dimensions, shapes and the ellipse.",
            ],
            verify: nesting,
        },
    ]
}

fn polyline(before: &Document, after: &Document) -> bool {
    after.objects.len() == before.objects.len() + 1
        && after.objects.iter().skip(before.objects.len()).any(|o| {
            let Some(ContentSource::Drawing(source)) = &o.content_source else {
                return false;
            };
            source.kind == crate::drawing::DrawingKind::Polyline
                && source.closed
                && source.points == vec![[60., 20.], [80., 20.], [70., 35.]]
                && source.handles.is_empty()
                && close(o.path().area().abs(), 150.)
                && close(o.bounds().x0, 60.)
                && close(o.bounds().y0, 20.)
                && close(o.bounds().width(), 20.)
                && close(o.bounds().height(), 15.)
                && o.location.is_page(before.active_page)
        })
}

fn qr(before: &Document, after: &Document) -> bool {
    if after.objects.len() != before.objects.len() + 1 {
        return false;
    }
    let Some(o) = after.objects.last() else {
        return false;
    };
    let Some(ContentSource::Code(source)) = &o.content_source else {
        return false;
    };
    let expected = crate::generators::StoredCode {
        sizing: crate::generators::CodeSizing::OverallWidthMm(25.),
        ..crate::generators::StoredCode::qr("SPARKLINE-405")
    };
    let Ok(result) = crate::generators::generate(&expected, &AtomicBool::new(false)) else {
        return false;
    };
    let Ok(geometry) = crate::commands::code::normalized_geometry(&result) else {
        return false;
    };
    source.kind == expected.kind
        && source.content == expected.content
        && source.sizing == expected.sizing
        && source.qr == expected.qr
        && !source.caption.enabled
        && o.geometry == geometry
        && o.size == [25., 25.]
        && o.location.is_page(before.active_page)
        && before
            .layers
            .iter()
            .any(|layer| layer.name == "Fill" && layer.id == o.layer_id)
        && o.fill.is_some()
        && o.stroke_width_mm == 0.
}

fn copies(before: &Document, after: &Document) -> bool {
    if after.objects.len() != before.objects.len() + 1 || after.linked_artwork.len() != 1 {
        return false;
    }
    let link = &after.linked_artwork[0];
    let Some(output) = after.objects.iter().find(|o| o.id == link.output_id) else {
        return false;
    };
    matches!(&link.kind, crate::linked_artwork::LinkKind::LinearArray(spec)
        if spec.columns==3 && spec.rows==1 && spec.pitch_mm==[40.,0.])
        && link.source_id == before.objects[0].id
        && link.additional_source_ids.is_empty()
        && close(output.bounds().x0, 10.)
        && close(output.bounds().y0, 80.)
        && close(output.bounds().width(), 110.)
        && close(output.bounds().height(), 40.)
        && output.location == before.objects[0].location
        && crate::linked_artwork::require_document_fresh(after).is_ok()
}

fn effect(before: &Document, after: &Document) -> bool {
    if after.objects.len() != before.objects.len() {
        return false;
    }
    let original = &before.objects[0];
    let Some(o) = after.objects.iter().find(|o| o.id == original.id) else {
        return false;
    };
    let Some(ContentSource::Effects(source)) = &o.content_source else {
        return false;
    };
    source.enabled
        && source.stages.len() == 1
        && source.stages[0].enabled
        && matches!(source.stages[0].effect, crate::effect_stack::StoredEffect::Affine { coefficients }
            if coefficients==[1.,0.,0.,1.,4.,0.])
        && source.source_geometry == original.geometry
        && source.source_origin == original.origin
        && source.source_size == original.size
        && o.placement == original.placement
        && o.location == original.location
        && o.layer_id == original.layer_id
        && o.name == original.name
        && close(o.bounds().x0, 14.)
        && close(o.bounds().y0, 20.)
        && close(o.bounds().width(), 30.)
        && close(o.bounds().height(), 40.)
}

fn box_family(before: &Document, after: &Document) -> bool {
    if after.box_families.len() != 1 || after.objects.len() <= before.objects.len() {
        return false;
    }
    let family = &after.box_families[0];
    let definition = &family.definition;
    close(definition.width, 80.)
        && close(definition.depth, 60.)
        && close(definition.height, 35.)
        && close(definition.thickness, 3.)
        && !definition.compartments
        && family.members.len() == after.objects.len() - before.objects.len()
        && family.members.iter().all(|member| {
            after.objects.iter().any(|o| {
                o.id == member.object_id
                    && o.location.is_page(after.active_page)
                    && !o.path().elements().is_empty()
            })
        })
        && after.reference_sheets == before.reference_sheets
        && family.group_panels
        && after.groups.len() > before.groups.len()
        && {
            let mut grouped = after
                .groups
                .iter()
                .skip(before.groups.len())
                .flat_map(|group| group.member_ids.iter().copied())
                .collect::<Vec<_>>();
            let mut members = family
                .members
                .iter()
                .map(|member| member.object_id)
                .collect::<Vec<_>>();
            grouped.sort_unstable();
            members.sort_unstable();
            grouped == members
        }
}

fn nesting(before: &Document, after: &Document) -> bool {
    if before.objects.len() != 3 || after.objects.len() != 3 || before.pages != after.pages {
        return false;
    }
    let mut bounds = Vec::new();
    for original in [&before.objects[0], &before.objects[2]] {
        let Some(o) = after.objects.iter().find(|o| o.id == original.id) else {
            return false;
        };
        let [a, b, c, d, _, _] = o.placement.matrix;
        if o.geometry != original.geometry
            || o.size != original.size
            || o.content_source != original.content_source
            || o.location != original.location
            || o.layer_id != original.layer_id
            || [a, b, c, d] != [1., 0., 0., 1.]
        {
            return false;
        }
        let rect = o.bounds();
        if rect.x0 < 3. - 1e-7
            || rect.y0 < 3. - 1e-7
            || rect.x1 > 297. + 1e-7
            || rect.y1 > 217. + 1e-7
        {
            return false;
        }
        bounds.push(rect);
    }
    let [a, b] = [bounds[0], bounds[1]];
    let dx = (a.x0 - b.x1).max(b.x0 - a.x1).max(0.);
    let dy = (a.y0 - b.y1).max(b.y0 - a.y1).max(0.);
    dx.hypot(dy) >= 2. - 1e-6 && after != before
}

#[test]
fn unchanged_or_wrong_content_cannot_satisfy_expanded_intents() {
    for case in cases() {
        let (before, _, _, _) = super::fixture_document(case.name);
        assert!(
            !(case.verify)(&before, &before),
            "{} accepted unchanged input",
            case.name
        );
        let mut wrong = before.clone();
        wrong.add(
            "Wrong generic artwork",
            Geometry::Rectangle,
            [60., 20.],
            [25., 25.],
        );
        assert!(
            !(case.verify)(&before, &wrong),
            "{} accepted unrelated artwork",
            case.name
        );
    }
}

#[test]
#[ignore = "Explicit reevaluation of retained QR evidence with corrected active-field checker"]
fn recheck_recorded_qr_outcomes_without_new_provider_calls() {
    let root = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_AI_QR_RECHECK_DIR")
            .expect("Explicit synthetic evidence path required"),
    );
    let mut results = Vec::new();
    for language in ["it", "en"] {
        let path = root.join(format!("native_qr-{language}/result.json"));
        let result: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let after: Document = serde_json::from_value(result["document"].clone()).unwrap();
        let (before, _, _, _) = super::fixture_document("native_qr");
        assert!(qr(&before, &after));
        assert!(before.objects.iter().all(|o| after.objects.contains(o)));
        assert_eq!(result["exact_undo"], true);
        assert_eq!(result["exact_redo"], true);
        let mut wrong = after.clone();
        wrong.objects.last_mut().unwrap().size[0] = 24.;
        assert!(!qr(&before, &wrong));
        let mut wrong = after.clone();
        if let Some(ContentSource::Code(code)) =
            &mut wrong.objects.last_mut().unwrap().content_source
        {
            code.content = "WRONG".into();
        }
        assert!(!qr(&before, &wrong));
        results.push(serde_json::json!({"language":language,"corrected_active_field_outcome":true,"recorded_undo_redo":true,"new_provider_calls":0}));
    }
    std::fs::write(
        root.parent().unwrap().join("qr-recheck.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}

fn box_existing_page(before: &Document, after: &Document) -> bool {
    box_family(before, after)
        && after.active_page == before.active_page
        && after.pages == before.pages
        && crate::box_family_host::validate_editable(after, &after.box_families[0]).is_ok()
        && after
            .objects
            .iter()
            .skip(before.objects.len())
            .all(|object| {
                let bounds = object.bounds();
                let page = after.active_page_record().unwrap();
                bounds.x0 >= -0.001
                    && bounds.y0 >= -0.001
                    && bounds.x1 <= page.size[0] + 0.001
                    && bounds.y1 <= page.size[1] + 0.001
            })
}
