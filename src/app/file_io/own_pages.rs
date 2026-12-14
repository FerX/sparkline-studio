//! The Pages an SVG import makes for its files, and what lies outside them.
use super::{check_cancel, PreparedImport};
use crate::commands::{self, ArtworkCommand};
use crate::document::{ArtworkLocation, Document, PageId};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Default)]
pub(super) struct OwnPages {
    /// Pages sized as the document of an imported file.
    pub(super) pages: Vec<PageId>,
    /// Imported objects that are not wholly inside their Page.
    pub(super) outside: usize,
    /// The review's choice: grow each Page to hold all of its file's artwork.
    pub(super) extend: bool,
}

/// A hair of slack: the reader measures in single precision.
const EDGE_MM: f64 = 1e-3;

impl OwnPages {
    pub(super) fn count_outside(&mut self, document: &Document, first_id: u64) {
        self.outside = self
            .pages
            .iter()
            .filter_map(|id| document.pages.iter().find(|page| page.id == *id))
            .map(|page| {
                document
                    .objects_at(ArtworkLocation::Page(page.id))
                    .filter(|object| object.id >= first_id)
                    .filter(|object| {
                        let bounds = object.bounds();
                        bounds.x0 < -EDGE_MM
                            || bounds.y0 < -EDGE_MM
                            || bounds.x1 > page.size[0] + EDGE_MM
                            || bounds.y1 > page.size[1] + EDGE_MM
                    })
                    .count()
            })
            .sum();
    }
}

/// Grows each of the import's Pages to hold all of its artwork, when the review
/// asked for it. The artwork moves as one piece, so nothing changes shape or
/// distance; the Page keeps its top-left corner in the workspace.
pub(super) fn extend(
    mut prepared: PreparedImport,
    cancel: &AtomicBool,
) -> Result<PreparedImport, String> {
    // The review has been answered: nothing is left to ask about.
    prepared.own_pages.outside = 0;
    if !std::mem::take(&mut prepared.own_pages.extend) {
        return Ok(prepared);
    }
    let active = prepared.document.active_page;
    for page in prepared.own_pages.pages.clone() {
        check_cancel(cancel)?;
        let document = &prepared.document;
        let Some(size) = document.pages.iter().find(|p| p.id == page).map(|p| p.size) else {
            continue;
        };
        let ids: Vec<u64> = document
            .objects_at(ArtworkLocation::Page(page))
            .map(|object| object.id)
            .collect();
        let whole = document
            .objects_at(ArtworkLocation::Page(page))
            .map(|object| object.bounds())
            .fold(kurbo::Rect::new(0., 0., size[0], size[1]), |all, next| {
                all.union(next)
            });
        if ids.is_empty() || !(whole.width().is_finite() && whole.height().is_finite()) {
            continue;
        }
        let delta = [-whole.x0, -whole.y0];
        // To the micrometre, as the Page of the file itself: the reader's single
        // precision would otherwise add a stray thousandth.
        let grown = [whole.width(), whole.height()].map(|side| (side * 1000.).round() / 1000.);
        prepared.document.set_active_page(page)?;
        if delta != [0., 0.] {
            prepared.document = commands::propose(
                &prepared.document,
                &ids,
                ArtworkCommand::Translate { delta },
            )?
            .document;
        }
        prepared.document.resize_page(page, grown, None)?;
    }
    prepared.document.set_active_page(active)?;
    prepared.own_pages.outside = 0;
    prepared.document.validate()?;
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::file_io::preparation::prepare_import_batch;
    use std::sync::atomic::AtomicU8;

    #[test]
    fn outside_artwork_is_counted_and_an_extended_page_holds_it_all_737() {
        let dir = std::env::temp_dir().join(format!("sparkline-own-pages-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sheet.svg");
        // One path inside the 100 × 80 mm page, one across its left edge, one
        // wholly to the right.
        std::fs::write(&path, br##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="80mm" viewBox="0 0 100 80"><path d="M10 10H40V30" fill="none" stroke="#ff0000"/><path d="M-20 -10H5V5" fill="none" stroke="#ff0000"/><path d="M150 40H190V70" fill="none" stroke="#ff0000"/></svg>"##).unwrap();
        let cancel = AtomicBool::new(false);
        let mut prepared = prepare_import_batch(
            Document::default(),
            &[(path, true)],
            &cancel,
            &AtomicU8::new(0),
        )
        .unwrap();
        assert_eq!(prepared.own_pages.pages, [prepared.document.active_page]);
        assert_eq!(prepared.own_pages.outside, 2);
        assert_eq!(prepared.document.page_size(), [100., 80.]);
        let before: Vec<_> = prepared
            .document
            .objects
            .iter()
            .map(|o| o.bounds())
            .collect();
        // Left as in the file, nothing moves.
        let kept = extend(prepared, &cancel).unwrap();
        assert_eq!(kept.document.page_size(), [100., 80.]);
        // An answered review does not come back.
        assert_eq!(kept.own_pages.outside, 0);
        prepared = kept;
        prepared.own_pages.extend = true;
        let grown = extend(prepared, &cancel).unwrap();
        // From -20,-10 to 190,80: 210 × 90 mm, everything moved by +20,+10.
        assert_eq!(grown.document.page_size(), [210., 90.]);
        assert_eq!(grown.own_pages.outside, 0);
        for (object, was) in grown.document.objects.iter().zip(before) {
            let now = object.bounds();
            assert!((now.x0 - was.x0 - 20.).abs() < 1e-6 && (now.y0 - was.y0 - 10.).abs() < 1e-6);
            assert!((now.width() - was.width()).abs() < 1e-9);
            assert!(now.x0 >= -1e-6 && now.y0 >= -1e-6 && now.x1 <= 210.001 && now.y1 <= 90.001);
        }
    }
}
