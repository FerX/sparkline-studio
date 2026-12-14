use super::{export, import, object_svg, propose, render, RasterPolicy};
use crate::document::{ArtworkNestingRole, ArtworkProcessingPolicy, Document, Geometry, Group, Op};
use std::collections::HashSet;

fn flat_svg(document: &Document) -> String {
    let [width, height] = document.page_size();
    let objects = document
        .active_objects()
        .map(object_svg)
        .collect::<String>();
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}mm\" height=\"{height}mm\" viewBox=\"0 0 {width} {height}\">{objects}</svg>")
}

fn group(document: &mut Document, parent_id: Option<u64>, name: &str, member_ids: &[u64]) -> u64 {
    let id = document.next_group_id;
    document.next_group_id += 1;
    document.groups.push(Group {
        id,
        parent_id,
        location: document.active_page.into(),
        name: name.into(),
        member_ids: member_ids.to_vec(),
        source: None,
    });
    id
}

#[test]
fn export_interleaved_nested_groups_preserves_paint_and_roundtrips_membership() {
    let mut document = Document::default();
    document.set_page_size([40., 30.]).unwrap();
    let colors = [
        [130, 0, 0],
        [0, 90, 0],
        [0, 0, 180],
        [60, 90, 0],
        [0, 90, 120],
    ];
    let leaves: Vec<_> = colors
        .into_iter()
        .enumerate()
        .map(|(index, color)| {
            let id = document.add(
                &format!("Artwork {index}"),
                Geometry::Rectangle,
                [1.234_567_890_123 + index as f64, 3.5],
                [16., 12.],
            );
            let object = document.objects.last_mut().unwrap();
            object.fill = Some(color);
            object.stroke_width_mm = 0.25;
            id
        })
        .collect();
    document.objects[0].geometry = Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::C([0.125, 0.], [0.875, 0.], [1., 0.]),
            Op::L([1., 1.]),
            Op::L([0., 1.]),
            Op::Z,
            Op::M([0.25, 0.25]),
            Op::L([0.75, 0.25]),
            Op::L([0.75, 0.75]),
            Op::L([0.25, 0.75]),
            Op::Z,
        ],
    };
    document.objects[0].source_fill_rule = Some(crate::fill::FillRule::EvenOdd);
    let name = "Segni & <taglio> \"Ω\"\t\r\n";
    let main = group(
        &mut document,
        None,
        name,
        &[leaves[4], leaves[3], leaves[2], leaves[0]],
    );
    group(
        &mut document,
        Some(main),
        "Detail",
        &[leaves[0], leaves[2], leaves[4]],
    );
    group(&mut document, Some(main), "Detail", &[leaves[3]]);
    let before = document.clone();

    let flat = flat_svg(&document);
    let exported = export(&document).unwrap();
    let xml = roxmltree::Document::parse(&exported).unwrap();
    let groups: Vec<_> = xml
        .descendants()
        .filter(|node| node.has_tag_name("g"))
        .collect();
    assert_eq!(groups.len(), 6);
    assert_eq!(
        groups
            .iter()
            .map(|node| node.attribute("id").unwrap())
            .collect::<HashSet<_>>()
            .len(),
        6
    );
    let ordered_markup = xml
        .descendants()
        .filter(|node| node.has_tag_name("path"))
        .map(|node| &exported[node.range()])
        .collect::<String>();
    assert_eq!(
        ordered_markup,
        document
            .active_objects()
            .map(object_svg)
            .collect::<String>()
    );
    assert_eq!(
        render(&exported, 160, 120).unwrap(),
        render(&flat, 160, 120).unwrap()
    );

    let mut imported = Document::default();
    assert_eq!(import(exported.as_bytes(), &mut imported).unwrap(), 5);
    let mut plain = Document::default();
    import(flat.as_bytes(), &mut plain).unwrap();
    let ids: Vec<_> = imported.objects.iter().map(|object| object.id).collect();
    let [file, top, detail, sibling] = imported.groups.as_slice() else {
        panic!("Expected one file container and three logical groups");
    };
    assert_eq!(file.member_ids, ids);
    assert_eq!(top.name, name);
    assert_eq!(top.parent_id, Some(file.id));
    assert_eq!(top.member_ids, [ids[0], ids[2], ids[3], ids[4]]);
    assert_eq!(detail.name, sibling.name);
    assert_eq!(detail.parent_id, Some(top.id));
    assert_eq!(sibling.parent_id, Some(top.id));
    assert_eq!(detail.member_ids, [ids[0], ids[2], ids[4]]);
    assert_eq!(sibling.member_ids, [ids[3]]);
    for (grouped, plain) in imported.objects.iter().zip(&plain.objects) {
        assert_eq!(grouped.path(), plain.path());
        assert_eq!(grouped.fill, plain.fill);
        assert_eq!(grouped.uses_even_odd_fill(), plain.uses_even_odd_fill());
        assert_eq!(grouped.stroke_width_mm, plain.stroke_width_mm);
    }
    assert_eq!(document, before);
}

#[test]
fn export_groups_follow_the_emitted_active_page_shapes() {
    let mut document = Document::default();
    let first = document.add("First", Geometry::Rectangle, [1., 1.], [2., 2.]);
    let hidden = document.add("Hidden", Geometry::Rectangle, [2., 1.], [2., 2.]);
    document.objects.last_mut().unwrap().visible = false;
    let reference = document.add("Reference", Geometry::Rectangle, [3., 1.], [2., 2.]);
    document
        .set_processing_policy(&[reference], ArtworkProcessingPolicy::ReferenceOnly)
        .unwrap();
    document.add("No go", Geometry::Rectangle, [4., 1.], [2., 2.]);
    document.objects.last_mut().unwrap().nesting_role = ArtworkNestingRole::NoGo;
    let last = document.add("Last", Geometry::Rectangle, [5., 1.], [2., 2.]);
    group(&mut document, None, "Visible group", &[first, last]);
    group(&mut document, None, "Omitted group", &[hidden, reference]);
    let active = document.active_page;
    let other = document
        .add_page(document.active_job, "Other", [20., 20.], [400., 0.])
        .unwrap();
    document.set_active_page(other).unwrap();
    let elsewhere = document.add("Elsewhere", Geometry::Rectangle, [1., 1.], [2., 2.]);
    group(&mut document, None, "Other group", &[elsewhere]);
    document.set_active_page(active).unwrap();

    let svg = export(&document).unwrap();
    let xml = roxmltree::Document::parse(&svg).unwrap();
    let root = xml.root_element();
    let emitted: Vec<_> = root.children().filter(|node| node.is_element()).collect();
    assert_eq!(emitted.len(), 1);
    assert!(emitted[0].has_tag_name("g"));
    assert_eq!(emitted[0].attribute("data-name"), Some("Visible group"));
    assert_eq!(
        emitted[0]
            .children()
            .filter(|node| node.has_tag_name("path"))
            .count(),
        2
    );
    assert_eq!(
        render(&svg, 300, 220).unwrap(),
        render(&flat_svg(&document), 300, 220).unwrap()
    );
}

#[test]
fn export_preserves_ungrouped_svg_bytes_and_grouped_image_markup() {
    let mut document = Document::default();
    let shape = document.add("Linework", Geometry::Rectangle, [2., 3.], [4., 5.]);
    let image = document.add(
        "Bitmap",
        Geometry::Image {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255].into(),
        },
        [4., 5.],
        [6., 7.],
    );
    assert_eq!(export(&document).unwrap(), flat_svg(&document));
    document.add(
        "Intervening vector",
        Geometry::Rectangle,
        [5., 6.],
        [3., 4.],
    );
    document.objects.rotate_left(1);
    let mixed = group(&mut document, None, "Mixed", &[image, shape]);
    group(&mut document, Some(mixed), "Raster", &[image]);
    let svg = export(&document).unwrap();
    let xml = roxmltree::Document::parse(&svg).unwrap();
    let node = xml
        .descendants()
        .find(|node| node.has_tag_name("image"))
        .unwrap();
    assert_eq!(
        node.parent().unwrap().attribute("data-name"),
        Some("Raster")
    );
    assert_eq!(&svg[node.range()], object_svg(&document.objects[0]));
    let destination = Document::default();
    assert!(propose(svg.as_bytes(), &destination, RasterPolicy::Reject, None).is_err());
    let proposal = propose(
        svg.as_bytes(),
        &destination,
        RasterPolicy::VectorsOnly,
        None,
    )
    .unwrap();
    assert_eq!(proposal.inspection().raster_image_count, 1);
    let mut destination = destination;
    super::adopt(proposal, &mut destination).unwrap();
    assert_eq!(destination.objects.len(), 2);
    assert_eq!(destination.groups.len(), 2);
    assert_eq!(destination.groups[1].name, "Mixed");
    assert_eq!(
        destination.groups[1].member_ids,
        [destination.objects[1].id]
    );
}

#[test]
fn export_accepts_the_full_native_depth_on_reimport() {
    for depth in [31, 32] {
        let mut source = Document::default();
        let rectangle = source.add("Leaf", Geometry::Rectangle, [1., 2.], [3., 4.]);
        source.add("Outside", Geometry::Rectangle, [8., 2.], [3., 4.]);
        let mut parent = None;
        for level in 1..=depth {
            parent = Some(group(
                &mut source,
                parent,
                &format!("Level {level}"),
                &[rectangle],
            ));
        }
        let svg = export(&source).unwrap();
        let mut imported = Document::default();
        import(svg.as_bytes(), &mut imported).unwrap();
        assert_eq!(imported.groups.len(), 32);
        let outer = usize::from(depth == 31);
        if outer == 1 {
            assert_eq!(imported.groups[0].name, "SVG import");
            assert_eq!(imported.groups[0].member_ids.len(), 2);
        }
        for (index, original) in source.groups.iter().enumerate() {
            assert_eq!(imported.groups[index + outer].name, original.name);
        }
        assert_eq!(
            imported.group_depth(imported.groups.last().unwrap().id),
            Ok(32)
        );
        assert_eq!(imported.groups[outer].member_ids, [imported.objects[0].id]);
    }
}

#[test]
fn interleaved_fragments_share_names_within_the_svg_import_budget() {
    let mut source = Document::default();
    let mut sides = [Vec::new(), Vec::new()];
    for index in 0..160 {
        let id = source.add("Leaf", Geometry::Rectangle, [index as f64, 2.], [3., 4.]);
        sides[index % 2].push(id);
    }
    let name = "n".repeat(1_000);
    for members in &sides {
        let mut parent = None;
        for _ in 0..32 {
            parent = Some(group(&mut source, parent, &name, members));
        }
    }
    let exported = export(&source).unwrap();
    assert_eq!(exported.matches("<g ").count(), 5_120);
    assert_eq!(exported.matches(&name).count(), 64);
    assert!(exported.len() <= super::MAX_SVG_BYTES);
    let mut imported = Document::default();
    assert_eq!(import(exported.as_bytes(), &mut imported).unwrap(), 160);
    assert_eq!(imported.groups.len(), 64);
    let leaf_counts = imported.groups.iter().map(|group| group.member_ids.len());
    assert!(leaf_counts.into_iter().all(|count| count == 80));
}

#[test]
fn svg_export_checks_cancellation_while_indexing_groups() {
    let mut source = Document::default();
    let member = source.add("Leaf", Geometry::Rectangle, [1., 2.], [3., 4.]);
    group(&mut source, None, "Group", &[member]);
    let calls = std::cell::Cell::new(0);
    let error = super::export_checked(&source, || {
        calls.set(calls.get() + 1);
        if calls.get() == 2 {
            Err("Cancelled before serializing artwork".into())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error, "Cancelled before serializing artwork");
}

#[test]
fn export_marker_requires_consistent_group_parents_names_and_version() {
    let before = Document::demo();
    let leaf = "<path fill='red' d='M0 0L4 0L4 4Z'/>";
    let first = format!("<g data-sparkline-group='7' data-name='A'>{leaf}</g>");
    let other_name = format!("<g data-sparkline-group='7' data-name='B'>{leaf}</g>");
    let other_parent = format!("<g data-sparkline-group='8' data-name='B'>{first}</g>");
    for (version, groups) in [
        ("1", format!("{first}{other_name}")),
        ("1", format!("{first}{other_parent}")),
        ("99", first.clone()),
    ] {
        let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='20mm' height='20mm' data-sparkline-groups='{version}'>{groups}</svg>");
        let mut destination = before.clone();
        assert!(import(svg.as_bytes(), &mut destination).is_err());
        assert_eq!(destination, before);
    }
    let ordinary = format!("<svg xmlns='http://www.w3.org/2000/svg' width='20mm' height='20mm'>{first}{other_name}</svg>");
    let mut destination = Document::default();
    import(ordinary.as_bytes(), &mut destination).unwrap();
    assert_eq!(destination.groups.len(), 3);
}
