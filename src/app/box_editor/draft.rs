//! Canonical box requests and local divider edits before document publication.
use super::{
    compartment_dimensions, partition, Axis, BoxDefinition, BoxEditor, DimensionBasis,
    EvaluatedPartition, GenerateRequest, Instant, PartitionEditState, PartitionSnapshot, WallId,
    PREVIEW_EDIT_DELAY,
};

impl BoxEditor {
    pub(super) fn canonical_definition(&self) -> BoxDefinition {
        let mut definition = self.definition.clone();
        if self.dimension_basis == DimensionBasis::ExternalBody {
            definition.width -= 2.0 * definition.thickness;
            definition.depth -= 2.0 * definition.thickness;
            definition.height -= definition.thickness;
            if let Some(front) = &mut definition.front_height {
                *front -= definition.thickness;
            }
        }
        definition
    }

    pub(super) fn request(&self) -> GenerateRequest {
        GenerateRequest {
            schema: sparkline_box_design::SCHEMA_V1,
            operation_id: format!("box-editor-{}", self.generation),
            document_id: self.document_id.clone(),
            document_revision: self.source_revision,
            generation: self.generation,
            definition: self.canonical_definition(),
        }
    }

    pub(super) fn sync_selected_seam_position(&mut self) {
        let selected = self
            .split_review
            .as_ref()
            .and_then(|review| {
                review
                    .panels
                    .iter()
                    .find(|panel| Some(&panel.panel_id) == self.selected_split_parent.as_ref())
            })
            .and_then(|panel| {
                panel
                    .seams
                    .iter()
                    .find(|seam| Some(&seam.id) == self.selected_split_seam.as_ref())
            });
        if let Some(seam) = selected {
            self.seam_position = seam.position;
        }
    }

    pub(super) fn cancel_seam_drag(&mut self) {
        self.seam_anchor = None;
        self.seam_drag = None;
        self.seam_candidate = None;
        self.sync_selected_seam_position();
    }

    fn reconcile_partition_selection(&mut self) {
        if !self.definition.compartments {
            self.partition.preview_error = None;
            return;
        }
        let definition = self.canonical_definition();
        match partition::evaluate(
            &self.partition.layout,
            definition.width,
            definition.depth,
            definition.thickness,
        ) {
            Ok(evaluated) => {
                self.partition.preview_error = None;
                if self
                    .partition
                    .selected_cell
                    .is_some_and(|id| !evaluated.cells.iter().any(|cell| cell.id == id))
                {
                    self.partition.selected_cell = None;
                }
                if let Some(id) = self.partition.selected_wall {
                    match evaluated.walls.iter().find(|wall| wall.id == id) {
                        Some(wall) => {
                            self.partition.clear_dimension = wall.clear_before(definition.thickness)
                        }
                        None => {
                            self.partition.selected_wall = None;
                            self.partition.clear_dimension = 0.0;
                        }
                    }
                }
            }
            Err(error) => self.partition.preview_error = Some(error.to_string()),
        }
    }

    pub(super) fn mark_changed(&mut self) {
        if let Some(job) = &self.job {
            // Keep the receiver until the cancelled worker finishes. Edits coalesce
            // while it drains and its generation can no longer publish.
            job.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.preview_due = self
            .automatic_preview()
            .then(|| Instant::now() + PREVIEW_EDIT_DELAY);
        self.dirty = true;
        self.partition.drag = None;
        self.follow_grid_partition();
        self.reconcile_partition_selection();
        self.split_review = None;
        self.split_paths.clear();
        self.seam_drag = None;
        self.seam_candidate = None;
        self.proposal = None;
        self.assembly_review.clear();
        self.pieces_review.fit_all();
        self.error = None;
    }

    /// Until a divider is placed by hand the definition holds only the grid
    /// counts, and its walls move with the sizes. Draw the ones that will be cut.
    fn follow_grid_partition(&mut self) {
        let definition = self.canonical_definition();
        if !definition.compartments || definition.wall_layout.is_some() {
            return;
        }
        // An invalid draft keeps the last drawing; generation reports it.
        if let Ok(grid) = PartitionEditState::from_definition(&definition) {
            if grid.layout != self.partition.layout {
                self.partition.layout = grid.layout;
                self.partition.links = grid.links;
            }
        }
    }

    fn sync_partition_definition(&mut self) {
        self.definition.wall_layout = Some(self.partition.layout.clone());
        self.definition.wall_links = Some(self.partition.links.clone());
        self.definition.removed.clear();
    }

    fn replace_partition_from_definition(&mut self) {
        match PartitionEditState::from_definition(&self.canonical_definition()) {
            Ok(mut replacement) => {
                replacement.grid_visible = self.partition.grid_visible;
                replacement.snap_enabled = self.partition.snap_enabled;
                replacement.grid_step = self.partition.grid_step;
                self.partition = replacement;
            }
            Err(error) => self.partition.error = Some(error),
        }
    }

    pub(super) fn commit_partition(&mut self, snapshot: PartitionSnapshot) {
        // A numeric editor may already contain the requested value while the
        // committed layout still has the old wall position. History must keep
        // the value derived from that old layout, not the transient field.
        let before = self.snapshot_with_actual_clear(self.partition.snapshot());
        if before.layout == snapshot.layout
            && before.links == snapshot.links
            && snapshot
                .grid_size
                .is_none_or(|size| before.grid_size == Some(size))
        {
            self.restore_partition_dimensions(snapshot);
            return;
        }
        self.partition.history.push(before);
        if self.partition.history.len() > 50 {
            self.partition.history.remove(0);
        }
        self.partition.future.clear();
        self.restore_partition_dimensions(snapshot);
        self.sync_partition_definition();
        self.mark_changed();
    }

    pub(super) fn add_partition_divider(&mut self, axis: Axis) -> Result<(), String> {
        let cell = self
            .partition
            .selected_cell
            .ok_or_else(|| "Select a compartment.".to_owned())?;
        let canonical = self.canonical_definition();
        let (layout, wall) = partition::add_divider(
            &self.partition.layout,
            cell,
            axis,
            canonical.width,
            canonical.depth,
            canonical.thickness,
        )
        .map_err(|error| error.to_string())?;
        let links = partition::remap_links(&self.partition.links, &layout)
            .or_else(|_| partition::default_links(&layout))
            .map_err(|error| error.to_string())?;
        let evaluated = partition::evaluate(
            &layout,
            canonical.width,
            canonical.depth,
            canonical.thickness,
        )
        .map_err(|error| error.to_string())?;
        let clear_dimension = evaluated
            .walls
            .iter()
            .find(|candidate| candidate.id == wall)
            .map(|candidate| candidate.clear_before(canonical.thickness))
            .unwrap_or(0.0);
        self.commit_partition(PartitionSnapshot {
            grid_size: None,
            layout,
            links,
            selected_cell: None,
            selected_wall: Some(wall),
            clear_dimension,
        });
        Ok(())
    }

    pub(super) fn remove_partition_divider(&mut self) -> Result<(), String> {
        let wall = self
            .partition
            .selected_wall
            .ok_or_else(|| "Select an internal wall segment.".to_owned())?;
        let layout = partition::remove_divider(&self.partition.layout, wall)
            .map_err(|error| error.to_string())?;
        let links = partition::remap_links(&self.partition.links, &layout)
            .or_else(|_| partition::default_links(&layout))
            .map_err(|error| error.to_string())?;
        let canonical = self.canonical_definition();
        partition::evaluate(
            &layout,
            canonical.width,
            canonical.depth,
            canonical.thickness,
        )
        .map_err(|error| error.to_string())?;
        self.commit_partition(PartitionSnapshot {
            grid_size: None,
            layout,
            links,
            selected_cell: None,
            selected_wall: None,
            clear_dimension: 0.0,
        });
        Ok(())
    }

    pub(super) fn toggle_partition_link(&mut self) -> Result<(), String> {
        let wall = self
            .partition
            .selected_wall
            .ok_or_else(|| "Select an internal wall segment.".to_owned())?;
        let links = partition::toggle_link(&self.partition.layout, &self.partition.links, wall)
            .map_err(|error| error.to_string())?;
        self.commit_partition(PartitionSnapshot {
            grid_size: None,
            layout: self.partition.layout.clone(),
            links,
            selected_cell: None,
            selected_wall: Some(wall),
            clear_dimension: self.partition.clear_dimension,
        });
        Ok(())
    }

    pub(super) fn move_partition_divider(
        &mut self,
        clear: f64,
    ) -> Result<PartitionSnapshot, String> {
        let wall = self
            .partition
            .selected_wall
            .ok_or_else(|| "Select an internal wall segment.".to_owned())?;
        if self.dimension_basis == DimensionBasis::Compartments {
            return self.resize_before_divider(wall, clear);
        }
        let canonical = self.canonical_definition();
        let (layout, links, wall) = partition::move_divider(
            &self.partition.layout,
            &self.partition.links,
            wall,
            clear,
            canonical.width,
            canonical.depth,
            canonical.thickness,
        )
        .map_err(|error| error.to_string())?;
        Ok(PartitionSnapshot {
            grid_size: None,
            layout,
            links,
            selected_cell: None,
            selected_wall: Some(wall),
            clear_dimension: clear,
        })
    }

    pub(super) fn undo_partition(&mut self) {
        if let Some(snapshot) = self.partition.history.pop() {
            let current = self.snapshot_with_actual_clear(self.partition.snapshot());
            self.partition.future.push(current);
            self.restore_partition_dimensions(snapshot);
            self.refresh_selected_wall_clear();
            self.sync_partition_definition();
            self.mark_changed();
        }
    }

    pub(super) fn redo_partition(&mut self) {
        if let Some(snapshot) = self.partition.future.pop() {
            let current = self.snapshot_with_actual_clear(self.partition.snapshot());
            self.partition.history.push(current);
            self.restore_partition_dimensions(snapshot);
            self.refresh_selected_wall_clear();
            self.sync_partition_definition();
            self.mark_changed();
        }
    }

    fn snapshot_with_actual_clear(&self, mut snapshot: PartitionSnapshot) -> PartitionSnapshot {
        if self.dimension_basis == DimensionBasis::Compartments {
            snapshot.grid_size = Some(compartment_dimensions::GridSize::from_definition(
                &self.definition,
            ));
        }
        let Some(selected_wall) = snapshot.selected_wall else {
            snapshot.clear_dimension = 0.0;
            return snapshot;
        };
        let canonical = self.canonical_definition();
        if let Ok(evaluated) = partition::evaluate(
            &snapshot.layout,
            canonical.width,
            canonical.depth,
            canonical.thickness,
        ) {
            if let Some(wall) = evaluated
                .walls
                .iter()
                .find(|candidate| candidate.id == selected_wall)
            {
                snapshot.clear_dimension = wall.clear_before(canonical.thickness);
            }
        }
        snapshot
    }

    pub(super) fn refresh_selected_wall_clear(&mut self) {
        let snapshot = self.snapshot_with_actual_clear(self.partition.snapshot());
        self.partition.clear_dimension = snapshot.clear_dimension;
    }

    pub(super) fn apply_preset_definition(&mut self, definition: BoxDefinition) {
        self.refresh_copies = false;
        self.partition.drag = None;
        self.partition.preview_error = None;
        self.definition = definition;
        self.dimension_basis = DimensionBasis::Internal;
        self.replace_partition_from_definition();
        self.mark_changed();
    }

    pub(super) fn cancel_partition_drag(&mut self) {
        if let Some(drag) = self.partition.drag.take() {
            self.partition.restore(drag.before);
        }
        self.partition.error = None;
    }

    pub(super) fn select_partition_wall(&mut self, evaluated: &EvaluatedPartition, wall: WallId) {
        self.partition.selected_cell = None;
        self.partition.selected_wall = Some(wall);
        if let Some(selected) = evaluated
            .walls
            .iter()
            .find(|candidate| candidate.id == wall)
        {
            self.partition.clear_dimension = selected.clear_before(self.definition.thickness);
        }
        self.partition.error = None;
    }
}
