//! A selection made here belongs to the stage draft, never to the canvas.
use super::{egui, svg_import::Owner, tr, LayerEditor};
use crate::app::symbol_browser::{SymbolBrowser, SymbolBrowserAction};
use crate::fill::pattern::{Motif, SvgTile};
use crate::symbols::SymbolPlacementProposal;

pub(super) struct Library {
    owner: Owner,
    browser: SymbolBrowser,
    error: Option<String>,
}

impl LayerEditor {
    pub(in crate::app) fn with_symbols(mut self, preferences_path: &std::path::Path) -> Self {
        self.symbol_directory = preferences_path.parent().map(|dir| dir.join("symbols"));
        self
    }

    pub(in crate::app) fn open_motifs(&mut self) -> bool {
        let Some(owner) = self.tile_owner() else {
            return false;
        };
        let browser = SymbolBrowser::for_pattern(self.symbol_directory.clone(), &owner.original);
        self.tile_library = Some(Box::new(Library {
            owner,
            browser,
            error: None,
        }));
        true
    }

    pub(super) fn choosing_motif(&mut self, ctx: &egui::Context) -> bool {
        let Some(mut library) = self.tile_library.take() else {
            return false;
        };
        if let Some(detail) = &library.error {
            let msg = crate::app::form_controls::named_dialog(
                ctx,
                egui::Id::new("motif-error"),
                &tr(ctx, "motif.selector"),
                |ui| {
                    ui.set_width(390.);
                    crate::app::form_controls::error_details(ui, "motif.source_error", detail);
                    ui.button(tr(ctx, "close")).clicked()
                },
            );
            if !msg.inner && !msg.should_close() {
                self.tile_library = Some(library);
            }
            return true;
        }
        match library.browser.show(ctx) {
            SymbolBrowserAction::None => self.tile_library = Some(library),
            SymbolBrowserAction::Cancel => ctx.request_repaint(),
            SymbolBrowserAction::Insert(proposal) => {
                let entry = library.browser.selected_source(&proposal);
                if let Err(reason) = entry
                    .ok_or_else(|| tr(ctx, "motif.changed"))
                    .and_then(|source| self.accept_motif(&library.owner, source.motif(), *proposal))
                {
                    library.error = Some(reason);
                    self.tile_library = Some(library);
                }
                ctx.request_repaint();
            }
        }
        true
    }

    fn accept_motif(
        &mut self,
        owner: &Owner,
        motif: Option<Motif>,
        proposal: SymbolPlacementProposal,
    ) -> Result<(), String> {
        if self.tile_owner().as_ref() != Some(owner) {
            return Err("The active stage or pattern has changed".into());
        }
        let mut tile = owner.original.clone();
        if let Some(motif) = motif {
            tile.motif = motif;
            tile.svg = None;
            tile.symbol = None;
        } else {
            tile.svg = Some(SvgTile::from_symbol(&proposal)?);
            tile.symbol = Some(Box::new(proposal.stored));
        }
        let draft = &mut self.drafts[self.selected];
        draft.stages[draft.selected_stage].recipe.fill.pattern = tile;
        Ok(())
    }
}

#[test]
fn motif815_symbol_tile_preserves_provenance_without_its_library_and_refuses_stale_results() {
    use crate::{
        document::{Document, LayerMode},
        fill::FillMethod,
        preferences::Preferences,
        symbols::SymbolCatalog,
    };
    use std::sync::atomic::AtomicBool;
    let cancel = AtomicBool::new(false);
    let temp = tempfile::tempdir().unwrap();
    let mut doc = Document::default();
    doc.layers[0]
        .update_primary_stage(|s| {
            s.mode = LayerMode::Fill;
            s.fill.method = FillMethod::Pattern;
            s.fill.pattern.size_mm = 12.5;
            s.fill.pattern.gap_mm = 2.;
            s.fill.angle_degrees = 26.;
        })
        .unwrap();
    let before = doc.clone();
    let mut editor = LayerEditor::new(
        1,
        &doc.layers,
        None,
        &Preferences::default(),
        doc.next_stage_id,
    )
    .unwrap();
    let library = tempfile::tempdir().unwrap();
    let data=br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20"><path d="M0 0 L10 0 L10 20 Z"/></svg>"#;
    let (catalog, id) = crate::symbols::install_local_svg(
        &SymbolCatalog::builtins(),
        library.path(),
        "Local wedge",
        data,
        &cancel,
    )
    .unwrap();
    let proposal = catalog.place(&id, 20., &cancel).unwrap();
    let source = proposal.stored.clone();
    let owner = editor.tile_owner().unwrap();
    let mut invalid = proposal.clone();
    invalid.paths.clear();
    assert!(editor.accept_motif(&owner, None, invalid).is_err());
    editor.source_revision += 1;
    assert!(editor.accept_motif(&owner, None, proposal.clone()).is_err());
    editor.source_revision -= 1;
    assert_eq!(editor.tile_owner().unwrap().original, owner.original);
    editor.accept_motif(&owner, None, proposal.clone()).unwrap();
    assert!(editor.accept_motif(&owner, None, proposal).is_err());
    assert_eq!(before, doc);
    doc.layers = editor.materialize().unwrap();
    let fill = &doc.layers[0].program.stages()[0].recipe.fill;
    assert_eq!(fill.pattern.symbol.as_deref(), Some(&source));
    assert_eq!(fill.pattern.size_mm, 12.5);
    assert_eq!(fill.pattern.gap_mm, 2.);
    assert_eq!(fill.angle_degrees, 26.);
    let lines = fill
        .pattern
        .svg
        .as_ref()
        .unwrap()
        .strokes(10., &cancel)
        .unwrap();
    assert_eq!(lines[0][0], [0.25, 0.]);
    assert_eq!(lines[0][2], [0.75, 1.]);
    let mut invalid = fill.clone();
    invalid.pattern.svg = None;
    assert!(invalid.validate().is_err());
    let file = temp.path().join("embedded-symbol.spark");
    crate::project_storage::save(&doc, &file, None, &cancel).unwrap();
    drop(catalog);
    drop(library);
    assert_eq!(
        crate::project_storage::load(&file, &cancel)
            .unwrap()
            .document,
        doc
    );
    let shape = fill.pattern.svg.clone().unwrap();
    let owner = editor.tile_owner().unwrap();
    assert!(editor.accept_tile(&owner, shape));
    assert!(editor.tile_owner().unwrap().original.symbol.is_none());
}
