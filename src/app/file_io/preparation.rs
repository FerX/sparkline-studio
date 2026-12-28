//! Bounded preparation of detached artwork import proposals.
use super::{
    check_cancel, svg_colors::collect_colors, ImportNotice, ImportProgress, Landing, PdfFile,
    PreparedImport,
};
use crate::document::{Document, Geometry, ImportedFormat, ImportedSource};
use crate::svg_io;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};

const MAX_ENCODED_BYTES: usize = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 64_000_000;

#[cfg(test)]
pub(super) fn prepare_import_batch(
    document: Document,
    paths: &[(PathBuf, bool)],
    cancel: &AtomicBool,
    stage: &AtomicU8,
) -> Result<PreparedImport, String> {
    prepare_import_batch_reporting(document, paths, cancel, stage, None, Landing::Standard)
}

pub(super) fn prepare_import_batch_reporting(
    mut document: Document,
    paths: &[(PathBuf, bool)],
    cancel: &AtomicBool,
    stage: &AtomicU8,
    progress: Option<&ImportProgress>,
    landing: Landing,
) -> Result<PreparedImport, String> {
    let first_id = document.next_id;
    let mut selection = Vec::new();
    let mut pdfs = Vec::new();
    let mut raster_count = 0;
    let mut changes = crate::svg_io::SvgChanges::default();
    let mut fonts = super::font_choice::FontChoice::default();
    let mut encoded_bytes = 0usize;
    let mut pixels = 0u64;
    let mut vectors = 0;
    let mut images = 0;
    // Pictures stay on the Page active at the start; the SVG files of one
    // import share a Job, one Page each, and its first Page ends up active.
    let home = document.active_page;
    let mut svg_job = None;
    let mut svg_page = None;
    let mut own_pages = super::own_pages::OwnPages::default();
    for (file_index, (path, svg)) in paths.iter().enumerate() {
        check_cancel(cancel)?;
        if let Some(progress) = progress {
            progress.publish(file_index, 0, 0);
        }
        stage.store(0, Ordering::Relaxed);
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            let bytes = read_artwork_bytes(path, cancel, MAX_ENCODED_BYTES - encoded_bytes)?;
            encoded_bytes += bytes.len();
            let proposal = crate::pdf_io::read(bytes, cancel, |completed, total| {
                if let Some(progress) = progress {
                    progress.publish(file_index, completed, total);
                }
                stage.store(3 + completed as u8, Ordering::Relaxed)
            })?;
            pixels += proposal.pixels;
            if pixels > MAX_PIXELS {
                return Err(
                    "PDF and image batch exceeds the cumulative 64 million pixel budget".into(),
                );
            }
            stage.store(2, Ordering::Relaxed);
            pdfs.push(PdfFile {
                landing: landing.stepped(file_index),
                name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                proposal,
            });
            continue;
        }
        if !*svg {
            document.set_active_page(home)?;
        }
        let (prepared, file_bytes, file_pixels) = prepare_import_with_budget(
            document,
            path,
            *svg,
            cancel,
            stage,
            (MAX_ENCODED_BYTES - encoded_bytes, MAX_PIXELS - pixels),
            &mut svg_job,
            landing.stepped(file_index),
        )?;
        if *svg && svg_job.is_some() {
            svg_page.get_or_insert(prepared.document.active_page);
            own_pages.pages.push(prepared.document.active_page);
        }
        encoded_bytes += file_bytes;
        pixels += file_pixels;
        if *svg {
            vectors += prepared.selection.len() - prepared.changes.imported_images;
        } else {
            images += 1;
        }
        document = prepared.document;
        selection.extend(prepared.selection);
        raster_count += prepared.raster_count;
        fonts.substitutions.extend(prepared.fonts.substitutions);
        changes.omitted_texts += prepared.changes.omitted_texts;
        changes.simplified_strokes += prepared.changes.simplified_strokes;
        changes.evened_strokes += prepared.changes.evened_strokes;
        changes.unhandled_effects += prepared.changes.unhandled_effects;
        changes.omitted_elements += prepared.changes.omitted_elements;
        changes.imported_images += prepared.changes.imported_images;
        changes.gradient_images += prepared.changes.gradient_images;
        changes.opaque_images += prepared.changes.opaque_images;
        for font in prepared.changes.missing_fonts {
            match changes
                .missing_fonts
                .iter_mut()
                .find(|known| known.family == font.family)
            {
                Some(known) => known.texts.extend(font.texts),
                None => changes.missing_fonts.push(font),
            }
        }
    }
    if let Some(page) = svg_page {
        document.set_active_page(page)?;
    }
    check_cancel(cancel)?;
    // Pictures inside an SVG count as images without opening the image panel.
    let pictures = changes.imported_images;
    let notice = if images + pictures == 0 {
        ImportNotice::Vectors(vectors)
    } else if images == 1 && paths.len() == 1 {
        ImportNotice::Image
    } else {
        ImportNotice::Artwork {
            vectors,
            images: images + pictures,
        }
    };
    if !fonts.substitutions.is_empty() {
        fonts.families = super::svg_fonts::Installed::new(cancel).families();
    }
    let svg_colors = collect_colors(&document, first_id);
    own_pages.count_outside(&document, first_id);
    Ok(PreparedImport {
        document,
        selection,
        notice,
        raster_count,
        changes,
        fonts,
        pdfs,
        svg_colors,
        own_pages,
    })
}

#[cfg(test)]
pub(super) fn prepare_import(
    document: Document,
    path: &Path,
    svg: bool,
    cancel: &AtomicBool,
    stage: &AtomicU8,
) -> Result<PreparedImport, String> {
    prepare_import_with_budget(
        document,
        path,
        svg,
        cancel,
        stage,
        (MAX_ENCODED_BYTES, MAX_PIXELS),
        &mut None,
        Landing::Standard,
    )
    .map(|(prepared, _, _)| prepared)
}

fn read_artwork_bytes(
    path: &Path,
    cancel: &AtomicBool,
    max_encoded_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|error| format!("Could not open artwork: {error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("Could not inspect artwork: {error}"))?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max_encoded_bytes as u64 {
        return Err("Choose nonempty regular artwork files within the 64 MiB batch budget".into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    let mut chunk = [0; 64 * 1024];
    loop {
        check_cancel(cancel)?;
        let count = file
            .read(&mut chunk)
            .map_err(|error| format!("Could not read artwork: {error}"))?;
        if count == 0 {
            break;
        }
        if bytes.len().saturating_add(count) > max_encoded_bytes {
            return Err("Artwork changed or exceeds the 64 MiB batch budget".into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    Ok(bytes)
}
fn decode_oriented_raster(
    bytes: &[u8],
    max_pixels: u64,
    cancel: &AtomicBool,
) -> Result<image::RgbaImage, String> {
    use image::ImageDecoder;
    check_cancel(cancel)?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("Invalid image header: {e}"))?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || pixels > max_pixels || decoder.total_bytes() > 256 * 1024 * 1024
    {
        return Err(
            "Image exceeds the 64-million-pixel or 256 MiB decode budget; source was not resized"
                .into(),
        );
    }
    let orientation = decoder
        .orientation()
        .map_err(|e| format!("Image orientation metadata is invalid: {e}"))?;
    check_cancel(cancel)?;
    let mut image = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("Image decode failed: {e}"))?;
    check_cancel(cancel)?;
    image.apply_orientation(orientation);
    check_cancel(cancel)?;
    let image = image.into_rgba8();
    if u64::from(image.width()) * u64::from(image.height()) != pixels {
        return Err("Image dimensions changed during orientation".into());
    }
    Ok(image)
}

#[allow(clippy::too_many_arguments)]
fn prepare_import_with_budget(
    mut document: Document,
    path: &Path,
    svg: bool,
    cancel: &AtomicBool,
    stage: &AtomicU8,
    (max_encoded_bytes, max_pixels): (usize, u64),
    svg_job: &mut Option<crate::document::JobId>,
    landing: Landing,
) -> Result<(PreparedImport, usize, u64), String> {
    check_cancel(cancel)?;
    let bytes = read_artwork_bytes(path, cancel, max_encoded_bytes)?;
    stage.store(1, Ordering::Relaxed);
    let first_id = document.next_id;
    let decoded_pixels;
    let mut changes = svg_io::SvgChanges::default();
    let mut fonts = super::font_choice::FontChoice::default();
    let (notice, raster_count) = if svg {
        // Parse once. Omitted raster content requires explicit consent before the
        // prepared document can be published; no external raster is loaded.
        let installed = super::svg_fonts::Installed::new(cancel);
        let (proposal, charged) = svg_io::propose_with_pixel_budget(
            &bytes,
            &document,
            svg_io::RasterPolicy::Complete,
            Some(path),
            &|family, weight, italic| installed.find(family, weight, italic),
            cancel,
            max_pixels,
        )?;
        decoded_pixels = charged;
        let inspection = proposal.inspection();
        changes = inspection.changes.clone();
        check_cancel(cancel)?;
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::trim)
            .filter(|stem| !stem.is_empty())
            .unwrap_or("SVG import");
        let (count, substitutions) = match landing {
            Landing::Standard => {
                let (job, count, substitutions) =
                    svg_io::adopt_on_own_page(proposal, &mut document, name, *svg_job)?;
                *svg_job = job;
                (count, substitutions)
            }
            // Pasted artwork stays on the active Page.
            Landing::ActivePage(center) => {
                svg_io::adopt_on_active_page(proposal, &mut document, center)?
            }
        };
        fonts.substitutions = substitutions;
        (ImportNotice::Vectors(count), inspection.raster_image_count)
    } else {
        let image = decode_oriented_raster(&bytes, max_pixels, cancel)?;
        let (width, height) = image.dimensions();
        decoded_pixels = u64::from(width) * u64::from(height);
        let size = [80., 80. * f64::from(height) / f64::from(width)];
        let center = match landing {
            Landing::ActivePage(Some(center)) => center,
            _ => [document.page_size()[0] / 2., document.page_size()[1] / 2.],
        };
        let origin = [center[0] - size[0] / 2., center[1] - size[1] / 2.];
        document.add(
            path.file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("Image"),
            Geometry::Image {
                width,
                height,
                rgba: image.into_raw().into(),
            },
            origin,
            size,
        );
        let object = document.objects.last_mut().expect("new image exists");
        object.processing_assigned = false;
        object.imported_source = Some(ImportedSource {
            format: ImportedFormat::Raster,
            source_sha256: format!("{:x}", Sha256::digest(&bytes)),
            element_id: None,
            group_ids: Vec::new(),
        });
        (ImportNotice::Image, 0)
    };
    stage.store(2, Ordering::Relaxed);
    check_cancel(cancel)?;
    document.validate()?;
    let selection = document
        .objects
        .iter()
        .filter(|object| object.id >= first_id)
        .map(|object| object.id)
        .collect();
    Ok((
        PreparedImport {
            document,
            selection,
            notice,
            raster_count,
            changes,
            fonts,
            pdfs: Vec::new(),
            svg_colors: Vec::new(),
            own_pages: Default::default(),
        },
        bytes.len(),
        decoded_pixels,
    ))
}

#[cfg(test)]
mod orientation_tests {
    use super::*;
    use crate::app::Studio;
    use eframe::egui;

    fn jpeg(orientation: u16) -> (Vec<u8>, Vec<u8>) {
        let mut raw = Vec::new();
        for v in [10, 50, 90, 130, 170, 210] {
            raw.extend_from_slice(&[v, v, v]);
        }
        let image = image::RgbImage::from_raw(3, 2, raw).unwrap();
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let bytes = bytes.into_inner();
        let decoded = image::load_from_memory(&bytes)
            .unwrap()
            .to_rgba8()
            .into_raw();
        let mut exif =
            b"Exif\0\0II\x2a\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00".to_vec();
        exif.extend_from_slice(&orientation.to_le_bytes());
        exif.extend_from_slice(&[0; 6]);
        let mut output = bytes[..2].to_vec();
        output.extend_from_slice(&[0xff, 0xe1]);
        output.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        output.extend_from_slice(&exif);
        output.extend_from_slice(&bytes[2..]);
        (output, decoded)
    }
    #[test]
    fn all_exif_orientations_preserve_decoded_samples_and_oriented_physical_aspect() {
        let layouts = [
            [0, 1, 2, 3, 4, 5],
            [2, 1, 0, 5, 4, 3],
            [5, 4, 3, 2, 1, 0],
            [3, 4, 5, 0, 1, 2],
            [0, 3, 1, 4, 2, 5],
            [3, 0, 4, 1, 5, 2],
            [5, 2, 4, 1, 3, 0],
            [2, 5, 1, 4, 0, 3],
        ];
        let dir = tempfile::tempdir().unwrap();
        for orientation in 1..=8 {
            let (bytes, raw) = jpeg(orientation);
            let path = dir.path().join(format!("orientation-{orientation}.jpg"));
            std::fs::write(&path, &bytes).unwrap();
            let prepared = prepare_import(
                Document::default(),
                &path,
                false,
                &AtomicBool::new(false),
                &AtomicU8::new(0),
            )
            .unwrap();
            let object = &prepared.document.objects[0];
            let Geometry::Image {
                width,
                height,
                rgba,
            } = &object.geometry
            else {
                panic!()
            };
            let (w, h) = if orientation <= 4 { (3, 2) } else { (2, 3) };
            assert_eq!((*width, *height), (w, h));
            let expected: Vec<u8> = layouts[orientation as usize - 1]
                .iter()
                .flat_map(|i| raw[i * 4..i * 4 + 4].iter().copied())
                .collect();
            assert_eq!(rgba.as_slice(), expected);
            assert_eq!(object.size, [80., 80. * f64::from(h) / f64::from(w)]);
            assert!(!object.processing_assigned);
            assert_eq!(
                object.imported_source.as_ref().unwrap().source_sha256,
                format!("{:x}", Sha256::digest(&bytes))
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            let saved = dir.path().join(format!("orientation-{orientation}.spark"));
            prepared.document.save(&saved).unwrap();
            assert_eq!(Document::load(&saved).unwrap(), prepared.document);
        }
    }
    #[test]
    fn quality880_svg_charges_embedded_and_gradient_pixels_against_remaining_batch() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("batch.svg");
        let run = |remaining| {
            prepare_import_with_budget(
                Document::default(),
                &file,
                true,
                &AtomicBool::new(false),
                &AtomicU8::new(0),
                (MAX_ENCODED_BYTES, remaining),
                &mut None,
                Landing::Standard,
            )
        };
        let raster = svg_io::base64(&jpeg(1).0);
        let source = |body: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10mm" height="10mm" viewBox="0 0 10 10">{body}</svg>"#
            )
        };
        let image = format!(
            r#"<image x="0" y="0" width="6" height="4" xlink:href="data:image/jpeg;base64,{raster}"/>"#
        );
        let gradient = r##"<defs><linearGradient id="g"><stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/></linearGradient></defs><rect x="7" y="7" width="1" height="1" fill="url(#g)"/>"##;
        for (body, pixels) in [
            (image.clone(), 6),
            (gradient.to_owned(), 100),
            (format!("{image}{gradient}"), 106),
            (format!("{gradient}{image}"), 106),
        ] {
            std::fs::write(&file, source(&body)).unwrap();
            let (proposal, _, consumed) = run(pixels).unwrap();
            assert_eq!(consumed, pixels);
            assert_eq!(
                proposal.changes.imported_images,
                if pixels == 106 { 2 } else { 1 }
            );
            let Err(refusal) = run(pixels - 1) else {
                panic!("aggregate pixel limit was not enforced")
            };
            assert!(refusal.contains("pixel budget"), "{refusal}");
        }
        std::fs::write(&file, source(r#"<path d="M0 0H2V3Z"/>"#)).unwrap();
        assert_eq!(run(0).unwrap().2, 0);
    }

    #[test]
    fn oriented_batch_has_one_undo_and_cancel_or_budget_cannot_publish_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rotated.jpg");
        let (bytes, _) = jpeg(6);
        std::fs::write(&path, &bytes).unwrap();
        assert!(decode_oriented_raster(&bytes, 5, &AtomicBool::new(false)).is_err());
        assert!(decode_oriented_raster(&bytes, MAX_PIXELS, &AtomicBool::new(true)).is_err());
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let original = app.doc.clone();
        let prepared = prepare_import_batch(
            original.clone(),
            &[(path.clone(), false), (path, false)],
            &AtomicBool::new(false),
            &AtomicU8::new(0),
        )
        .unwrap();
        app.adopt_import(prepared);
        let after = app.doc.clone();
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects.len(), 2);
        assert_eq!(app.doc.objects[0].size, [80., 120.]);
        app.undo_action();
        assert_eq!(app.doc, original);
        app.redo_action();
        assert_eq!(app.doc, after);
    }

    #[test]
    fn pasted_artwork_lands_on_the_active_page_centred_on_the_point() {
        let dir = tempfile::tempdir().unwrap();
        let drawing = dir.path().join("Pasted drawing.svg");
        std::fs::write(
            &drawing,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20"><path d="M0 0H40V20H0Z" fill="none" stroke="#ff0000"/></svg>"##,
        )
        .unwrap();
        let picture = dir.path().join("Pasted image.png");
        image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]))
            .save(&picture)
            .unwrap();
        // Artwork is already there: a file import would open a Job for the SVG.
        let mut original = Document::default();
        original.add("Here", Geometry::Rectangle, [1., 1.], [5., 5.]);
        let prepared = prepare_import_batch_reporting(
            original.clone(),
            &[(drawing, true), (picture, false)],
            &AtomicBool::new(false),
            &AtomicU8::new(0),
            None,
            Landing::ActivePage(Some([100., 60.])),
        )
        .unwrap();
        let document = &prepared.document;
        assert_eq!((document.jobs.len(), document.pages.len()), (1, 1));
        assert_eq!(document.page_size(), original.page_size());
        assert_eq!(document.active_page, original.active_page);
        assert!(prepared.own_pages.pages.is_empty());
        assert_eq!(document.objects[0], original.objects[0]);
        let added = &document.objects[1..];
        assert_eq!(added.len(), 2);
        assert!(added
            .iter()
            .all(|object| object.location.is_page(original.active_page)));
        let near = |value: [f64; 2], wanted: [f64; 2]| {
            (value[0] - wanted[0]).abs() < 1e-3 && (value[1] - wanted[1]).abs() < 1e-3
        };
        // The drawing is centred on the point; the second file steps aside.
        assert!(near(added[0].size, [40., 20.]), "{:?}", added[0].size);
        assert!(near(added[0].origin, [80., 50.]), "{:?}", added[0].origin);
        assert_eq!(added[1].size, [80., 40.]);
        assert!(near(added[1].origin, [70., 50.]), "{:?}", added[1].origin);
        assert!(matches!(
            added[1].geometry,
            Geometry::Image {
                width: 4,
                height: 2,
                ..
            }
        ));

        // Without a point the artwork is centred on the Page.
        let centred = prepare_import_batch_reporting(
            original.clone(),
            &[(dir.path().join("Pasted image.png"), false)],
            &AtomicBool::new(false),
            &AtomicU8::new(0),
            None,
            Landing::ActivePage(None),
        )
        .unwrap();
        let page = original.page_size();
        assert!(near(
            centred.document.objects[1].origin,
            [(page[0] - 80.) / 2., (page[1] - 40.) / 2.]
        ));
    }
}
