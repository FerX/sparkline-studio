//! Transient selection movement and legacy cubic handle acquisition.
use super::*;
use crate::commands::{self, ArtworkCommand};
use crate::document::{ArtworkLocation, MoveCoordinates, Object, PageId};
use crate::job_layers::LayerTransferPolicy;

pub(super) struct Drag {
    pub(super) snap_bounds: Option<kurbo::Rect>,
    pub(super) snap_sources: Option<moving_snapping::SourceCache>,
    pub(super) start: [f64; 2],
    pub(super) location: ArtworkLocation,
    pub(super) handle: Option<usize>,
    id: u64,
    revision: u64,
    pointer_start: Pos2,
    selection: BTreeSet<u64>,
    primary: Option<u64>,
    draft: Option<Result<ArtworkCommand, String>>,
}

impl Drag {
    pub(super) fn started(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn includes(&self, id: u64) -> bool {
        id == self.id || self.primary == Some(id) || self.selection.contains(&id)
    }

    pub(super) fn translation(&self) -> Option<[f64; 2]> {
        match self.draft.as_ref()? {
            Ok(ArtworkCommand::Translate { delta }) => Some(*delta),
            _ => None,
        }
    }

    pub(super) fn cubic_preview(&self, document: &Document) -> Option<Object> {
        let Ok(ArtworkCommand::SetCurveControl { index, point }) = self.draft.as_ref()? else {
            return None;
        };
        let mut object = document
            .objects_at(self.location)
            .find(|o| o.id == self.id)?
            .clone();
        commands::drawing::set_curve_control(&mut object, *index, *point).ok()?;
        Some(object)
    }
}

impl Studio {
    pub(super) fn begin_artwork_drag(
        &mut self,
        pointer_start: Pos2,
        start: [f64; 2],
        id: u64,
        handle: Option<usize>,
    ) {
        self.drag = Some(Drag {
            snap_bounds: None,
            snap_sources: None,
            start,
            location: self.editing_location(),
            handle,
            id,
            revision: self.revision,
            pointer_start,
            selection: self.selection.clone(),
            primary: self.selected,
            draft: None,
        });
    }

    pub(super) fn artwork_drag_current(&self, drag: &Drag) -> bool {
        self.tool == Tool::Select
            && self.revision == drag.revision
            && self.editing_location() == drag.location
            && self.selected == drag.primary
            && self.selection == drag.selection
    }

    pub(super) fn update_artwork_drag(&mut self, pos: Pos2, rect: Rect, control: bool) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        if !self.artwork_drag_current(drag) {
            self.cancel_artwork_drag();
            return;
        }
        if !drag.started() {
            if pos.distance(drag.pointer_start) < 4. {
                return;
            }
            self.cancel_preview_preparation();
            self.cancel_selector_click();
        }
        if self.snap ^ control {
            self.capture_moving_snap_sources();
            let drag = self.drag.as_mut().expect("active artwork drag");
            if drag.handle.is_none() && drag.snap_bounds.is_none() {
                drag.snap_bounds = self
                    .doc
                    .objects_at(drag.location)
                    .filter(|object| drag.includes(object.id))
                    .map(Object::bounds)
                    .reduce(|a, b| a.union(b));
            }
        }
        let raw = self.world(pos, rect);
        let candidate = self.snap_result_with_control(raw, control);
        if self.move_snap_limited.get() {
            self.notice = self.notice_text("snap.move_too_complex");
        }
        let point = candidate.map_or(raw, |result| [result.point.x, result.point.y]);
        let drag = self.drag.as_mut().expect("active artwork drag");
        let command = if let Some(index) = drag.handle {
            self.doc
                .objects_at(drag.location)
                .find(|object| object.id == drag.id)
                .ok_or_else(|| "Curve artwork no longer exists".to_string())
                .and_then(|object| commands::drawing::curve_control_at_page_point(object, point))
                .map(|point| ArtworkCommand::SetCurveControl { index, point })
        } else {
            Ok(ArtworkCommand::Translate {
                delta: [point[0] - drag.start[0], point[1] - drag.start[1]],
            })
        };
        drag.draft = Some(command);
        self.snap_feedback = candidate;
    }

    pub(super) fn finish_artwork_drag(&mut self, ctx: &egui::Context, drop_page: Option<PageId>) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        self.snap_feedback = None;
        if !self.artwork_drag_current(&drag) {
            self.cancel_selector_click();
            return;
        }
        let Some(command) = drag.draft.take() else {
            self.queue_selector_click(ctx);
            return;
        };
        let transfer = drop_page
            .filter(|id| drag.handle.is_none() && drag.location != ArtworkLocation::Page(*id));
        if transfer.is_none()
            && matches!(&command, Ok(ArtworkCommand::Translate { delta }) if *delta == [0.; 2])
        {
            return;
        }
        let proposal = command.and_then(|command| {
            let ids = match &command {
                ArtworkCommand::SetCurveControl { .. } => vec![drag.id],
                _ => self
                    .doc
                    .objects_at(drag.location)
                    .filter(|object| drag.includes(object.id))
                    .map(|object| object.id)
                    .collect(),
            };
            let mut proposal = commands::propose(&self.doc, &ids, command)?;
            if let Some(page) = transfer {
                proposal.document.move_objects_to_page(
                    &ids,
                    page,
                    MoveCoordinates::PreserveWorkspace,
                    LayerTransferPolicy::PreserveRecipes,
                )?;
            }
            Ok(proposal)
        });
        match proposal {
            Ok(proposal) => {
                let before = std::mem::replace(&mut self.doc, proposal.document);
                if self.commit_change(before) && transfer.is_some() {
                    self.settle_editing_context();
                    self.editing_pool = None;
                    let _ = self.saved.set_active_page(self.doc.active_page);
                    self.selection = drag.selection;
                    self.selected = drag.primary;
                    self.fit = false;
                }
            }
            Err(error) => self.fail_notice("command.notice.failed", error),
        }
    }

    pub(super) fn cancel_artwork_drag(&mut self) {
        if self.drag.take().is_some() {
            self.snap_feedback = None;
            self.cancel_selector_click();
        }
    }

    pub(super) fn artwork_drag_display_bounds(&self, confirmed: kurbo::Rect) -> kurbo::Rect {
        let Some(drag) = self
            .drag
            .as_ref()
            .filter(|drag| self.artwork_drag_current(drag))
        else {
            return confirmed;
        };
        if let Some([x, y]) = drag.translation() {
            return confirmed + kurbo::Vec2::new(x, y);
        }
        let Some(curve) = drag.cubic_preview(&self.doc) else {
            return confirmed;
        };
        self.doc
            .objects_at(drag.location)
            .filter(|object| drag.includes(object.id))
            .map(|object| {
                if object.id == curve.id {
                    curve.bounds()
                } else {
                    self.object_metrics(object).world
                }
            })
            .reduce(|a, b| a.union(b))
            .unwrap_or(confirmed)
    }
}

#[cfg(test)]
mod tests;
