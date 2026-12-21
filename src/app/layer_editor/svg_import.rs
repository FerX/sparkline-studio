//! Single-use worker scoped to one Layer editor and one stage of its draft.
use super::*;
use crate::fill::{pattern::SvgTile, FillMethod};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(PartialEq)]
pub(super) struct Owner {
    revision: u64,
    layer: LayerId,
    stage: StageId,
    pub(super) original: crate::fill::pattern::Tile,
}

pub(super) struct Import {
    owner: Owner,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<SvgTile, String>>,
}
impl Drop for Import {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl LayerEditor {
    pub(super) fn tile_owner(&self) -> Option<Owner> {
        let draft = self.drafts.get(self.selected)?;
        let stage = draft.stages.get(draft.selected_stage)?;
        (matches!(stage.recipe.mode, LayerMode::Fill | LayerMode::FillLine)
            && stage.recipe.fill.method == FillMethod::Pattern)
            .then(|| Owner {
                revision: self.source_revision,
                layer: draft.layer.id,
                stage: stage.id,
                original: stage.recipe.fill.pattern.clone(),
            })
    }

    pub(super) fn pick_tile(&mut self, ctx: &egui::Context) {
        let Some(owner) = self.tile_owner() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("SVG", &["svg"])
            .pick_file()
        else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let wake = ctx.clone();
        let (sender, result) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("pattern-svg".into())
            .spawn(move || {
                let _ = sender.send(SvgTile::read(&path, &stop));
                wake.request_repaint();
            })
            .is_err()
        {
            self.tile_problem = Some("Failed to start SVG reader".into());
            return;
        }
        self.tile_import = Some(Import {
            owner,
            cancel,
            result,
        });
        ctx.request_repaint();
    }

    pub(super) fn accept_tile(&mut self, owner: &Owner, shape: SvgTile) -> bool {
        if self.tile_owner().as_ref() != Some(owner) {
            return false;
        }
        let draft = &mut self.drafts[self.selected];
        let tile = &mut draft.stages[draft.selected_stage].recipe.fill.pattern;
        tile.svg = Some(shape);
        tile.symbol = None;
        true
    }

    pub(super) fn importing_tile(&mut self, ctx: &egui::Context) -> bool {
        let title = tr(ctx, "motif.import");
        if let Some(task) = self.tile_import.take() {
            match task.result.try_recv() {
                Ok(Ok(svg)) => {
                    if !self.accept_tile(&task.owner, svg) {
                        self.tile_problem = Some(tr(ctx, "motif.changed"))
                    }
                }
                Ok(Err(message)) => self.tile_problem = Some(message),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tile_problem = Some("SVG reader stopped".into())
                }
                Err(mpsc::TryRecvError::Empty) => {
                    let response = crate::app::form_controls::named_dialog(
                        ctx,
                        egui::Id::new("tile-read"),
                        &title,
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr(ctx, "motif.reading"));
                            });
                            ui.button(tr(ctx, "settings_cancel")).clicked()
                        },
                    );
                    if !response.inner && !response.should_close() {
                        self.tile_import = Some(task);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(40));
                    return true;
                }
            }
        }
        if let Some(message) = &self.tile_problem {
            let response = crate::app::form_controls::named_dialog(
                ctx,
                egui::Id::new("tile-error"),
                &title,
                |ui| {
                    ui.set_width(390.);
                    ui.strong(tr(ctx, "motif.refused"));
                    ui.label(tr(ctx, "motif.requirements"));
                    ui.small(message.chars().take(240).collect::<String>());
                    ui.button(tr(ctx, "close")).clicked()
                },
            );
            if response.inner || response.should_close() {
                self.tile_problem = None;
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn svg813_async_result_is_draft_only_and_never_targets_a_replaced_tile() {
        let mut doc = crate::document::Document::default();
        doc.layers[0]
            .update_primary_stage(|s| {
                s.mode = LayerMode::Fill;
                s.fill.method = FillMethod::Pattern;
            })
            .unwrap();
        let before = doc.clone();
        let mut editor = LayerEditor::new(
            7,
            &doc.layers,
            None,
            &Preferences::default(),
            doc.next_stage_id,
        )
        .unwrap();
        let shape = SvgTile::parse(
            br#"<svg viewBox="0 0 10 10"><path d="M1 1L4 5L9 1"/></svg>"#,
            &AtomicBool::new(false),
        )
        .unwrap();
        let owner = editor.tile_owner().unwrap();
        editor.source_revision += 1;
        assert!(!editor.accept_tile(&owner, shape.clone()));
        editor.source_revision -= 1;
        assert!(editor.accept_tile(&owner, shape.clone()));
        assert!(!editor.accept_tile(&owner, shape));
        assert!(editor.materialize().unwrap()[0].program.stages()[0]
            .recipe
            .fill
            .pattern
            .svg
            .is_some());
        assert_eq!(doc, before);
        let cancel = Arc::new(AtomicBool::new(false));
        let (_, result) = mpsc::sync_channel(1);
        editor.tile_import = Some(Import {
            owner,
            cancel: cancel.clone(),
            result,
        });
        drop(editor);
        assert!(cancel.load(Ordering::Acquire));
    }
}
