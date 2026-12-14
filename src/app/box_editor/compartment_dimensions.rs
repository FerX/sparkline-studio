//! Physical compartment measurements for the box editor's inverse sizing mode.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct GridSize {
    width: f64,
    depth: f64,
    thickness: f64,
    columns: u32,
    rows: u32,
}

impl GridSize {
    pub(super) fn from_definition(d: &BoxDefinition) -> Self {
        Self {
            width: d.width,
            depth: d.depth,
            thickness: d.thickness,
            columns: d.columns,
            rows: d.rows,
        }
    }

    pub(super) fn apply(self, d: &mut BoxDefinition) {
        d.width = self.width;
        d.depth = self.depth;
        d.thickness = self.thickness;
        d.columns = self.columns;
        d.rows = self.rows;
    }
}

impl PartitionSnapshot {
    /// Positions and link endpoints use the same normalized panel coordinates.
    fn map_axis(&mut self, axis: Axis, map: impl Fn(f64) -> f64) {
        let coords = match axis {
            Axis::X => &mut self.layout.xs,
            Axis::Y => &mut self.layout.ys,
        };
        for value in coords {
            *value = map(*value);
        }
        for link in self
            .links
            .groups
            .iter_mut()
            .flatten()
            .chain(&mut self.links.free)
        {
            if link.axis == axis {
                link.position = map(link.position);
            } else {
                link.low = map(link.low);
                link.high = map(link.high);
            }
        }
    }

    fn validate_size(&mut self, size: GridSize) -> Result<(), String> {
        if !(0.5..=1000.).contains(&size.width) || !(0.5..=1000.).contains(&size.depth) {
            return Err("Internal box dimensions must be between 0.5 and 1000 mm".into());
        }
        partition::evaluate(&self.layout, size.width, size.depth, size.thickness)
            .map_err(|error| error.to_string())?;
        self.grid_size = Some(size);
        Ok(())
    }

    fn stretch(
        &mut self,
        axis: Axis,
        extent: f64,
        low: f64,
        high: f64,
        desired: f64,
    ) -> Result<f64, String> {
        let span = high - low;
        let delta = desired - span;
        let total = extent + delta;
        if !desired.is_finite() || desired <= 0. || span <= 0. || !(0.5..=1000.).contains(&total) {
            return Err("Choose a positive compartment size within the box limits".into());
        }
        if delta != 0. {
            self.map_axis(axis, |fraction| {
                let mm = fraction * extent;
                (mm + delta * ((mm - low) / span).clamp(0., 1.)) / total
            });
        }
        Ok(total)
    }
}

impl BoxEditor {
    pub(super) fn restore_partition_dimensions(&mut self, snapshot: PartitionSnapshot) {
        if let Some(size) = snapshot.grid_size {
            size.apply(&mut self.definition);
        }
        self.partition.restore(snapshot);
    }

    pub(super) fn change_dimension_basis(&mut self, next: DimensionBasis) -> Result<(), String> {
        if next == self.dimension_basis {
            return Ok(());
        }
        // Sizing from compartments derives one height from the dividers; a
        // sloping rim has two. Refuse rather than drop the operator's slope.
        if next == DimensionBasis::Compartments && self.definition.front_height.is_some() {
            return Err(
                "Turn off the sloping rim before sizing the box from its compartments".into(),
            );
        }
        let mut d = self.canonical_definition();
        if next == DimensionBasis::Compartments {
            d.compartments = true;
            self.partition = PartitionEditState::from_definition(&d)?;
            self.compartment_headroom = (d.height - d.divider_height).max(0.);
        } else if self.dimension_basis == DimensionBasis::Compartments {
            self.partition.history.clear();
            self.partition.future.clear();
        }
        if next == DimensionBasis::ExternalBody {
            d.width += 2. * d.thickness;
            d.depth += 2. * d.thickness;
            d.height += d.thickness;
            if let Some(front) = &mut d.front_height {
                *front += d.thickness;
            }
        }
        self.definition = d;
        self.dimension_basis = next;
        Ok(())
    }

    pub(super) fn box_dimension_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let mut next = self.dimension_basis;
        ui.horizontal(|ui| {
            let label = ui.label(super::super::typography::emphasis(
                ui,
                tr(ui.ctx(), "box.section.dimensions"),
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let key = match next {
                    DimensionBasis::Internal => "box.dimensions.internal",
                    DimensionBasis::ExternalBody => "box.dimensions.external",
                    DimensionBasis::Compartments => "box.dimensions.from_cells_short",
                };
                egui::ComboBox::from_id_salt("box-dimension-basis")
                    .selected_text(tr(ui.ctx(), key))
                    .show_ui(ui, |ui| {
                        for (mode, key) in [
                            (DimensionBasis::Internal, "box.dimensions.internal"),
                            (DimensionBasis::ExternalBody, "box.dimensions.external"),
                            (DimensionBasis::Compartments, "box.dimensions.from_cells"),
                        ] {
                            ui.selectable_value(&mut next, mode, tr(ui.ctx(), key));
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
        });
        let mut changed = next != self.dimension_basis;
        if let Err(error) = self.change_dimension_basis(next) {
            self.partition.error = Some(error);
            changed = false;
        }
        ui.add_enabled_ui(self.dimension_basis != DimensionBasis::Compartments, |ui| {
            changed |= mm_row(ui, "box.width", &mut self.definition.width, 0.5..=1040.);
            changed |= mm_row(ui, "box.depth", &mut self.definition.depth, 0.5..=1040.);
            let sloped = self.definition.front_height.is_some();
            let height_key = if sloped {
                "box.height_back"
            } else {
                "box.height"
            };
            changed |= mm_row(ui, height_key, &mut self.definition.height, 0.5..=1040.);
            changed |= self.slope_controls(ui, sloped);
        });
        changed |= self.tilt_controls(ui);
        changed
    }

    /// The sloping-rim option and the front height it adds. The option is
    /// always available: turning it on removes the lid and the panel split,
    /// which a sloping rim does not support yet, and its tooltip says so.
    fn slope_controls(&mut self, ui: &mut egui::Ui, sloped: bool) -> bool {
        let mut on = sloped;
        ui.checkbox(&mut on, tr(ui.ctx(), "box.slope"))
            .on_hover_text(tr(ui.ctx(), "box.slope.help"));
        let mut changed = on != sloped;
        if changed {
            self.set_sloping_rim(on);
        }
        if let Some(front) = &mut self.definition.front_height {
            changed |= mm_row(ui, "box.height_front", front, 0.5..=1040.);
        }
        let floor = self.floor_allowance();
        let lowest = self
            .definition
            .front_height
            .map_or(self.definition.height, |front| {
                front.min(self.definition.height)
            })
            - floor;
        if self.definition.front_height.is_some() && self.definition.divider_height > lowest {
            let measure = |value: f64| format!("{value:.1}");
            ui.add(
                egui::Label::new(
                    egui::RichText::new(super::super::localization::text_with(
                        ui.ctx(),
                        "box.slope.dividers_too_tall",
                        &[
                            ("dividers", measure(self.definition.divider_height)),
                            ("lowest", measure(lowest)),
                        ],
                    ))
                    .color(ui.visuals().warn_fg_color),
                )
                .wrap(),
            );
        }
        changed
    }

    /// The tilted-floor option and the rise it adds. Like the sloping rim it
    /// is always available and removes the lid and the panel split, which a
    /// tilted floor does not support yet.
    fn tilt_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let tilted = self.definition.floor_rise.is_some();
        let mut on = tilted;
        ui.checkbox(&mut on, tr(ui.ctx(), "box.tilt"))
            .on_hover_text(tr(ui.ctx(), "box.tilt.help"));
        let mut changed = on != tilted;
        if changed {
            self.set_tilted_floor(on);
        }
        let limit = self.tilt_limit();
        if let Some(rise) = &mut self.definition.floor_rise {
            changed |= mm_row(ui, "box.tilt.rise", rise, 0.5..=limit.max(0.5));
        }
        changed
    }

    /// The generator accepts a rise up to half the internal depth.
    fn tilt_limit(&self) -> f64 {
        self.canonical_definition().depth / 2.
    }

    /// Turn the tilted floor on or off. Turning it on also chooses no lid and
    /// stops splitting oversized panels; turning it off restores neither.
    pub(super) fn set_tilted_floor(&mut self, on: bool) {
        if on {
            self.definition.lid_style = sparkline_box_design::LidStyle::None;
            self.definition.split = None;
            self.definition.floor_rise = Some(20_f64.min(self.tilt_limit().floor().max(0.5)));
        } else {
            self.definition.floor_rise = None;
        }
    }

    /// Turn the sloping rim on or off. Turning it on also chooses no lid and
    /// stops splitting oversized panels; turning it off restores neither.
    pub(super) fn set_sloping_rim(&mut self, on: bool) {
        if on {
            self.definition.lid_style = sparkline_box_design::LidStyle::None;
            self.definition.split = None;
            self.definition.front_height = Some(self.default_front_height());
        } else {
            self.definition.front_height = None;
        }
    }

    /// What the shown heights include beyond the internal height.
    fn floor_allowance(&self) -> f64 {
        if self.dimension_basis == DimensionBasis::ExternalBody {
            self.definition.thickness
        } else {
            0.
        }
    }

    /// A visibly lower front that is valid at once: two thirds of the back,
    /// whole millimetres, never below the dividers or the joint minimum.
    pub(super) fn default_front_height(&self) -> f64 {
        let floor = self.floor_allowance();
        let d = &self.definition;
        let internal = ((d.height - floor) * 2. / 3.)
            .round()
            .max(d.divider_height)
            .max(3. * d.thickness)
            .min(d.height - floor);
        internal + floor
    }

    pub(super) fn sync_compartment_height(&mut self) {
        if self.dimension_basis == DimensionBasis::Compartments {
            self.definition.height = self.definition.divider_height + self.compartment_headroom;
        }
    }

    pub(super) fn compartment_dimension_fields(&mut self, ui: &mut egui::Ui) -> bool {
        if self.dimension_basis != DimensionBasis::Compartments {
            return false;
        }
        let d = &self.definition;
        let cell = self.partition.selected_cell.and_then(|selected| {
            partition::evaluate(&self.partition.layout, d.width, d.depth, d.thickness)
                .ok()?
                .cells
                .into_iter()
                .find(|cell| cell.id == selected && cell.rectangular)
        });
        let mut changed = false;
        if let Some(cell) = cell {
            let [x0, y0, x1, y1] = cell.bounds;
            let mut width = x1 - x0;
            let mut depth = y1 - y0;
            let width_changed = mm_row(ui, "box.dimensions.cell_width", &mut width, 0.02..=1000.);
            let depth_changed = mm_row(ui, "box.dimensions.cell_depth", &mut depth, 0.02..=1000.);
            if width_changed || depth_changed {
                match self.resize_compartment(cell.bounds, [width, depth]) {
                    Ok(snapshot) => {
                        self.commit_partition(snapshot);
                        changed = true;
                    }
                    Err(error) => self.partition.error = Some(error),
                }
            }
        } else {
            ui.small(tr(ui.ctx(), "box.dimensions.choose_cell"));
        }
        changed
            | mm_row(
                ui,
                "box.dimensions.headroom",
                &mut self.compartment_headroom,
                0.0..=1000.,
            )
    }

    fn resize_compartment(
        &self,
        bounds: [f64; 4],
        clear: [f64; 2],
    ) -> Result<PartitionSnapshot, String> {
        let mut snapshot = self.partition.snapshot();
        let mut size = GridSize::from_definition(&self.definition);
        size.width = snapshot.stretch(Axis::X, size.width, bounds[0], bounds[2], clear[0])?;
        size.depth = snapshot.stretch(Axis::Y, size.depth, bounds[1], bounds[3], clear[1])?;
        snapshot.validate_size(size)?;
        Ok(snapshot)
    }

    /// Clear span of the compartments beside the right (`Axis::X`) or bottom
    /// (`Axis::Y`) outer wall, in internal millimetres.
    pub(super) fn edge_band(&self, layout: &WallLayout, axis: Axis) -> [f64; 2] {
        let d = &self.definition;
        match axis {
            Axis::X => {
                let last = layout.xs.iter().copied().fold(f64::NAN, f64::max);
                let low = if last.is_nan() {
                    0.
                } else {
                    last * d.width + d.thickness / 2.
                };
                [low, d.width]
            }
            Axis::Y => {
                let first = layout.ys.iter().copied().fold(f64::NAN, f64::min);
                let high = if first.is_nan() {
                    d.depth
                } else {
                    first * d.depth - d.thickness / 2.
                };
                [0., high]
            }
        }
    }

    /// Dragging an outer wall resizes the compartments beside it and the box
    /// by the same amount; every other clearance is kept.
    pub(super) fn resize_from_edge(
        &self,
        before: &PartitionSnapshot,
        axis: Axis,
        desired: f64,
    ) -> Result<PartitionSnapshot, String> {
        let [low, high] = self.edge_band(&before.layout, axis);
        let mut size = GridSize::from_definition(&self.definition);
        let mut snapshot = before.clone();
        let extent = match axis {
            Axis::X => &mut size.width,
            Axis::Y => &mut size.depth,
        };
        *extent = snapshot.stretch(axis, *extent, low, high, desired)?;
        snapshot.validate_size(size)?;
        Ok(snapshot)
    }

    pub(super) fn resize_before_divider(
        &self,
        id: WallId,
        desired: f64,
    ) -> Result<PartitionSnapshot, String> {
        let d = &self.definition;
        let wall = partition::evaluate(&self.partition.layout, d.width, d.depth, d.thickness)
            .map_err(|e| e.to_string())?
            .walls
            .into_iter()
            .find(|w| w.id == id)
            .ok_or("Select an internal wall segment")?;
        let mut size = GridSize::from_definition(d);
        let (extent, low) = match id.axis {
            Axis::X => (&mut size.width, wall.bounds[0]),
            Axis::Y => (&mut size.depth, wall.bounds[1]),
        };
        let mut snapshot = self.partition.snapshot();
        *extent = snapshot.stretch(
            id.axis,
            *extent,
            low,
            wall.position - d.thickness / 2.,
            desired,
        )?;
        snapshot.clear_dimension = desired;
        snapshot.validate_size(size)?;
        Ok(snapshot)
    }

    pub(super) fn resize_material(&mut self, thickness: f64) -> Result<(), String> {
        let mut size = GridSize::from_definition(&self.definition);
        let delta = thickness - size.thickness;
        let mut snapshot = self.partition.snapshot();
        for axis in [Axis::X, Axis::Y] {
            let (extent, centers) = match axis {
                Axis::X => (&mut size.width, &self.partition.layout.xs),
                Axis::Y => (&mut size.depth, &self.partition.layout.ys),
            };
            let before = *extent;
            *extent += delta * centers.len() as f64;
            if *extent <= 0. {
                return Err("Material change leaves no free space".into());
            }
            // Endpoints of semantic wall references are normalized grid lines.
            snapshot.map_axis(axis, |value| {
                if value <= 0. || value >= 1. {
                    return value;
                }
                let band = centers.partition_point(|center| *center < value - 1e-9);
                (value * before + (band as f64 + 0.5) * delta) / *extent
            });
        }
        size.thickness = thickness;
        snapshot.validate_size(size)?;
        self.commit_partition(snapshot);
        Ok(())
    }

    pub(super) fn reset_partition_grid_after_counts(
        &mut self,
        previous: (u32, u32),
    ) -> Result<(), String> {
        let mut d = self.canonical_definition();
        // Keep the committed grid and history coherent if preparing the new grid fails.
        (self.definition.columns, self.definition.rows) = previous;
        if self.dimension_basis == DimensionBasis::Compartments {
            let span = |old_span: f64, old_count: u32, count: u32| {
                (old_span + d.thickness) / f64::from(old_count) * f64::from(count) - d.thickness
            };
            d.width = span(d.width, previous.0, d.columns);
            d.depth = span(d.depth, previous.1, d.rows);
        }
        if d.width > 1000. || d.depth > 1000. {
            return Err("The requested grid exceeds the 1000 mm internal box limit".into());
        }
        let layout = partition::layout_from_grid(&d).map_err(|e| e.to_string())?;
        let links = partition::default_links(&layout).map_err(|e| e.to_string())?;
        let first = partition::evaluate(&layout, d.width, d.depth, d.thickness)
            .map_err(|e| e.to_string())?
            .cells
            .first()
            .map(|cell| cell.id);
        let derived = self.dimension_basis == DimensionBasis::Compartments;
        let snapshot = PartitionSnapshot {
            layout,
            links,
            selected_cell: first,
            selected_wall: None,
            clear_dimension: 0.,
            grid_size: derived.then(|| GridSize::from_definition(&d)),
        };
        self.commit_partition(snapshot);
        (self.definition.columns, self.definition.rows) = (d.columns, d.rows);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(editor: &BoxEditor, x: usize, y: usize) -> partition::Cell {
        let d = &editor.definition;
        partition::evaluate(&editor.partition.layout, d.width, d.depth, d.thickness)
            .unwrap()
            .cells
            .into_iter()
            .find(|cell| cell.id == CellId { x, y })
            .unwrap()
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-8, "{a} vs {b}");
    }

    #[test]
    fn cell_resize_preserves_other_clearances_and_links_through_undo_and_generation() {
        let mut editor = BoxEditor::new("cell-size".into(), 1);
        let original = editor.canonical_definition();
        editor
            .change_dimension_basis(DimensionBasis::ExternalBody)
            .unwrap();
        editor
            .change_dimension_basis(DimensionBasis::Compartments)
            .unwrap();
        assert_eq!(editor.definition.width, original.width);
        let first = cell(&editor, 0, 0);
        let next = cell(&editor, 1, 0);
        let old_links = editor.partition.links.clone();
        let delta_x = 12.25;
        let delta_y = -5.125;
        let target = [
            first.bounds[2] - first.bounds[0] + delta_x,
            first.bounds[3] - first.bounds[1] + delta_y,
        ];
        let updated = editor.resize_compartment(first.bounds, target).unwrap();
        editor.commit_partition(updated);
        let resized = cell(&editor, 0, 0);
        close(resized.bounds[2] - resized.bounds[0], target[0]);
        close(resized.bounds[3] - resized.bounds[1], target[1]);
        let adjacent = cell(&editor, 1, 0);
        close(
            adjacent.bounds[2] - adjacent.bounds[0],
            next.bounds[2] - next.bounds[0],
        );
        close(editor.definition.width, original.width + delta_x);
        close(editor.definition.depth, original.depth + delta_y);
        let after = editor.definition.clone();
        BoxHostAdapter::default()
            .prepare(&editor.request(), &CancellationToken::new())
            .unwrap();
        editor.undo_partition();
        assert_eq!(editor.partition.links, old_links);
        close(editor.definition.width, original.width);
        editor.redo_partition();
        assert_eq!(editor.definition, after);
        editor.resize_material(4.).unwrap();
        let thicker = cell(&editor, 0, 0);
        close(thicker.bounds[2] - thicker.bounds[0], target[0]);
        close(thicker.bounds[3] - thicker.bounds[1], target[1]);
        editor.definition.divider_height += 4.5;
        editor.sync_compartment_height();
        close(editor.definition.height, original.height + 4.5);
        editor
            .change_dimension_basis(DimensionBasis::ExternalBody)
            .unwrap();
        close(
            editor.canonical_definition().width,
            after.width + f64::from(after.columns - 1),
        );
    }

    #[test]
    fn increasing_the_grid_preserves_cell_size_and_a_single_cell_can_resize_the_box() {
        let mut editor = BoxEditor::new("single-cell".into(), 2);
        editor
            .change_dimension_basis(DimensionBasis::Compartments)
            .unwrap();
        let (cols, rows) = (editor.definition.columns, editor.definition.rows);
        let initial_width = editor.definition.width;
        let first = cell(&editor, 0, 0);
        let clear = first.bounds[2] - first.bounds[0];
        editor.definition.columns += 1;
        editor
            .reset_partition_grid_after_counts((cols, rows))
            .unwrap();
        close(
            editor.definition.width,
            initial_width + clear + editor.definition.thickness,
        );
        editor.undo_partition();
        assert_eq!(editor.definition.columns, cols);
        close(editor.definition.width, initial_width);
        editor.definition.columns = 1;
        editor.definition.rows = 1;
        editor
            .reset_partition_grid_after_counts((cols, rows))
            .unwrap();
        let only = cell(&editor, 0, 0);
        let target = editor.resize_compartment(only.bounds, [120., 95.]).unwrap();
        editor.commit_partition(target);
        assert_eq!(
            [editor.definition.width, editor.definition.depth],
            [120., 95.]
        );
        let before = editor.definition.clone();
        assert!(editor
            .resize_compartment([0., 0., 120., 95.], [1500., 30.])
            .is_err());
        assert_eq!(editor.definition, before);
    }

    #[test]
    fn outer_edges_resize_only_the_compartments_beside_them_728() {
        let mut editor = BoxEditor::new("edge-size".into(), 1);
        editor
            .change_dimension_basis(DimensionBasis::Compartments)
            .unwrap();
        let (columns, rows) = (editor.definition.columns, editor.definition.rows);
        assert!(columns > 1 && rows > 1, "default grid has both axes");
        let last = (columns - 1) as usize;
        let top = (rows - 1) as usize;
        let before = editor.definition.clone();
        let span = |cell: partition::Cell| {
            [
                cell.bounds[2] - cell.bounds[0],
                cell.bounds[3] - cell.bounds[1],
            ]
        };
        let first = span(cell(&editor, 0, top));
        let corner = span(cell(&editor, last, 0));
        let [low, high] = editor.edge_band(&editor.partition.layout, Axis::X);
        close(high - low, corner[0]);
        let wider = editor
            .resize_from_edge(&editor.partition.snapshot(), Axis::X, corner[0] + 17.5)
            .unwrap();
        editor.commit_partition(wider);
        let [low, high] = editor.edge_band(&editor.partition.layout, Axis::Y);
        close(high - low, corner[1]);
        let shallower = editor
            .resize_from_edge(&editor.partition.snapshot(), Axis::Y, corner[1] - 6.25)
            .unwrap();
        editor.commit_partition(shallower);
        close(editor.definition.width, before.width + 17.5);
        close(editor.definition.depth, before.depth - 6.25);
        let resized = span(cell(&editor, last, 0));
        close(resized[0], corner[0] + 17.5);
        close(resized[1], corner[1] - 6.25);
        let kept = span(cell(&editor, 0, top));
        close(kept[0], first[0]);
        close(kept[1], first[1]);
        BoxHostAdapter::default()
            .prepare(&editor.request(), &CancellationToken::new())
            .unwrap();
        let snapshot = editor.partition.snapshot();
        assert!(editor.resize_from_edge(&snapshot, Axis::X, 0.).is_err());
        assert!(editor.resize_from_edge(&snapshot, Axis::X, 2000.).is_err());
        editor.undo_partition();
        editor.undo_partition();
        close(editor.definition.width, before.width);
        close(editor.definition.depth, before.depth);
    }

    #[test]
    fn numeric_divider_clearance_resizes_box_and_keeps_the_following_room() {
        let mut editor = BoxEditor::new("partition-clear".into(), 1);
        editor
            .change_dimension_basis(DimensionBasis::Compartments)
            .unwrap();
        let wall = WallId {
            axis: Axis::X,
            x: 1,
            y: 0,
        };
        editor.partition.selected_wall = Some(wall);
        let width = editor.definition.width;
        let previous = cell(&editor, 1, 0);
        let clear = cell(&editor, 0, 0).bounds[2];
        let moved = editor.move_partition_divider(clear + 12.).unwrap();
        editor.commit_partition(moved);
        close(editor.definition.width, width + 12.);
        let next = cell(&editor, 1, 0);
        close(
            next.bounds[2] - next.bounds[0],
            previous.bounds[2] - previous.bounds[0],
        );
        editor.undo_partition();
        close(editor.definition.width, width);
    }
}
