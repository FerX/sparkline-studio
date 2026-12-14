//! Shared-sidebar editor for linked clones, arrays and offsets.

use super::*;
use crate::linked_artwork::{
    self, LinearArraySpec, LinkKind, LinkedOffsetSpec, LinkedPathArraySpec, LinkedProposal,
    LinkedResolution, OffsetCap, OffsetDirection, OffsetJoin, RadialArraySpec,
};
use eframe::egui;
use kurbo::Shape;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CopyEditorKind {
    Clone,
    LinearArray,
    RadialArray,
    LinkedOffset,
    PathArray,
}

impl CopyEditorKind {
    fn title(self) -> &'static str {
        match self {
            Self::Clone => "copy_editor.clone_title",
            Self::LinearArray => "copy_editor.linear_title",
            Self::RadialArray => "copy_editor.radial_title",
            Self::LinkedOffset => "copy_editor.offset_title",
            Self::PathArray => "path_array.title",
        }
    }

    fn from_link(kind: &LinkKind) -> Self {
        match kind {
            LinkKind::PathArray(_) => Self::PathArray,
            LinkKind::Clone => Self::Clone,
            LinkKind::LinearArray(_) => Self::LinearArray,
            LinkKind::RadialArray(_) => Self::RadialArray,
            LinkKind::Offset(_) => Self::LinkedOffset,
        }
    }

    fn error_summary_key(self) -> &'static str {
        match self {
            Self::Clone => "copy_editor.error_clone",
            Self::LinearArray | Self::RadialArray => "copy_editor.error_array",
            Self::LinkedOffset => "copy_editor.error_offset",
            Self::PathArray => "copy_editor.error_path_array",
        }
    }
}

struct CopyJob {
    rx: mpsc::Receiver<(u64, bool, Result<LinkedProposal, String>)>,
    cancel: Arc<AtomicBool>,
}

pub(super) struct LinkResolutionJob {
    rx: mpsc::Receiver<(u64, bool, Result<LinkedResolution, String>)>,
    cancel: Arc<AtomicBool>,
}

pub(super) struct CopyEditor {
    pub(super) source_revision: u64,
    pub(super) kind: CopyEditorKind,
    source_document: Document,
    source_id: u64,
    source_ids: Vec<u64>,
    link_id: Option<u64>,
    world_offset: [f64; 2],
    columns: u32,
    rows: u32,
    pitch_mm: [f64; 2],
    source_extent_mm: [f64; 2],
    linear_gap_mode: bool,
    radial_count: u32,
    radial_center_mm: [f64; 2],
    radial_start_degrees: f64,
    radial_step_degrees: f64,
    radial_rotate_items: bool,
    offset: LinkedOffsetSpec,
    path_array: LinkedPathArraySpec,
    path_pattern: String,
    generation: u64,
    proposal: Option<LinkedProposal>,
    preview_paths: Vec<kurbo::BezPath>,
    error: Option<String>,
    job: Option<CopyJob>,
    pending: Option<(u64, LinkKind)>,
}

impl CopyEditor {
    #[cfg(test)]
    fn new(
        source_document: Document,
        source_revision: u64,
        source_id: u64,
        link_id: Option<u64>,
        kind: CopyEditorKind,
    ) -> Result<Self, String> {
        Self::new_with_sources(
            source_document,
            source_revision,
            vec![source_id],
            link_id,
            kind,
        )
    }

    fn new_with_sources(
        source_document: Document,
        source_revision: u64,
        mut source_ids: Vec<u64>,
        link_id: Option<u64>,
        kind: CopyEditorKind,
    ) -> Result<Self, String> {
        if let Some(id) = link_id {
            source_ids = source_document
                .linked_artwork
                .iter()
                .find(|link| link.id == id)
                .ok_or("Linked artwork definition no longer exists")?
                .geometry_source_ids();
        }
        if source_ids.is_empty()
            || source_ids.len() > 100
            || (source_ids.len() > 1 && kind != CopyEditorKind::Clone)
        {
            return Err("Select one vector source, or up to 100 sources for Clone".into());
        }
        let source_id = source_ids[0];
        let source = source_document
            .objects
            .iter()
            .find(|object| object.id == source_id)
            .ok_or("Linked source no longer exists")?;
        let bounds = source.local_path().bounding_box();
        let creation_frame = source.placement;
        let mut editor = Self {
            source_document,
            source_revision,
            kind,
            source_id,
            source_ids,
            link_id,
            world_offset: if kind == CopyEditorKind::PathArray {
                [0.0, 0.0]
            } else {
                [10.0, 10.0]
            },
            columns: 2,
            rows: 1,
            pitch_mm: [bounds.width() + 5.0, bounds.height() + 5.0],
            source_extent_mm: [bounds.width(), bounds.height()],
            linear_gap_mode: true,
            radial_count: 6,
            radial_center_mm: [bounds.width() / 2.0 + 30.0, bounds.height() / 2.0],
            radial_start_degrees: 0.0,
            radial_step_degrees: 60.0,
            radial_rotate_items: true,
            offset: LinkedOffsetSpec {
                distance_mm: 2.0,
                count: 1,
                step_mm: 2.0,
                direction: OffsetDirection::Positive,
                join: OffsetJoin::Round,
                close_open: false,
                cap: OffsetCap::Straight,
                tolerance_mm: 0.001,
            },
            path_array: LinkedPathArraySpec {
                guide_id: 0,
                creation_frame,
                layout: Default::default(),
            },
            path_pattern: String::new(),
            generation: 0,
            proposal: None,
            preview_paths: Vec::new(),
            error: None,
            job: None,
            pending: None,
        };
        if let Some(link_id) = editor.link_id {
            let existing_kind = editor
                .source_document
                .linked_artwork
                .iter()
                .find(|link| link.id == link_id)
                .map(|link| link.kind.clone())
                .ok_or("Linked artwork definition no longer exists")?;
            editor.load_kind(&existing_kind);
            editor.kind = CopyEditorKind::from_link(&existing_kind);
        }
        editor.recompute();
        Ok(editor)
    }

    fn linear_gaps(&self) -> [f64; 2] {
        std::array::from_fn(|axis| self.pitch_mm[axis].abs() - self.source_extent_mm[axis])
    }

    fn set_linear_gaps(&mut self, gaps: [f64; 2]) {
        for (axis, gap) in gaps.into_iter().enumerate() {
            let direction = if self.pitch_mm[axis] < 0. { -1. } else { 1. };
            self.pitch_mm[axis] = direction * (self.source_extent_mm[axis] + gap);
        }
    }

    fn load_kind(&mut self, kind: &LinkKind) {
        match kind {
            LinkKind::PathArray(spec) => {
                self.path_array = spec.clone();
                self.path_pattern = spec
                    .layout
                    .pattern
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
            }
            LinkKind::Clone => {}
            LinkKind::LinearArray(spec) => {
                self.columns = spec.columns;
                self.rows = spec.rows;
                self.pitch_mm = spec.pitch_mm;
            }
            LinkKind::RadialArray(spec) => {
                self.radial_count = spec.count;
                self.radial_center_mm = spec.center_mm;
                self.radial_start_degrees = spec.start_degrees;
                self.radial_step_degrees = spec.step_degrees;
                self.radial_rotate_items = spec.rotate_items;
            }
            LinkKind::Offset(spec) => self.offset = spec.clone(),
        }
    }

    fn link_kind(&self) -> LinkKind {
        match self.kind {
            CopyEditorKind::PathArray => LinkKind::PathArray(self.path_array.clone()),
            CopyEditorKind::Clone => LinkKind::Clone,
            CopyEditorKind::LinearArray => LinkKind::LinearArray(LinearArraySpec {
                columns: self.columns,
                rows: self.rows,
                pitch_mm: self.pitch_mm,
            }),
            CopyEditorKind::RadialArray => LinkKind::RadialArray(RadialArraySpec {
                count: self.radial_count,
                center_mm: self.radial_center_mm,
                start_degrees: self.radial_start_degrees,
                step_degrees: self.radial_step_degrees,
                rotate_items: self.radial_rotate_items,
            }),
            CopyEditorKind::LinkedOffset => LinkKind::Offset(self.offset.clone()),
        }
    }

    fn recompute(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.proposal = None;
        self.preview_paths.clear();
        self.error = None;
        let request = (self.generation, self.link_kind());
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
            self.pending = Some(request);
        } else {
            self.spawn(request.0, request.1);
        }
    }

    fn spawn(&mut self, generation: u64, kind: LinkKind) {
        let document = self.source_document.clone();
        let source_id = self.source_id;
        let source_ids = self.source_ids.clone();
        let link_id = self.link_id;
        let world_offset = self.world_offset;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = if let Some(link_id) = link_id {
                linked_artwork::update_in_document(&document, link_id, kind, &worker_cancel)
            } else if source_ids.len() > 1 && matches!(kind, LinkKind::Clone) {
                linked_artwork::create_multi_clone_in_document(
                    &document,
                    &source_ids,
                    world_offset,
                    &worker_cancel,
                )
            } else {
                linked_artwork::create_in_document(
                    &document,
                    source_id,
                    kind,
                    world_offset,
                    &worker_cancel,
                )
            };
            let cancelled = worker_cancel.load(Ordering::Relaxed);
            let _ = tx.send((generation, cancelled, result));
        });
        self.job = Some(CopyJob { rx, cancel });
    }

    fn poll(&mut self) {
        let completed = self.job.as_ref().and_then(|job| job.rx.try_recv().ok());
        if let Some((generation, cancelled, result)) = completed {
            self.job = None;
            if generation == self.generation {
                match result {
                    Ok(proposal) => {
                        self.preview_paths = proposal
                            .selection
                            .iter()
                            .filter_map(|id| {
                                proposal
                                    .document
                                    .objects
                                    .iter()
                                    .find(|object| object.id == *id)
                                    .map(|object| object.path())
                            })
                            .collect();
                        self.proposal = Some(proposal);
                    }
                    Err(error) if !cancelled => self.error = Some(error),
                    Err(_) => {}
                }
            }
            if let Some((generation, kind)) = self.pending.take() {
                self.spawn(generation, kind);
            }
        }
    }

    fn path_array_controls(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::path_array::PathSpacing;
        let number_context = ui.ctx().clone();
        let mut changed = false;
        let ctx = ui.ctx().clone();
        let tr = |key: &str| super::localization::text(&ctx, key);
        let source_page = self
            .source_document
            .objects
            .iter()
            .find(|o| o.id == self.source_id)
            .map(|o| o.location);
        let output_id = self
            .link_id
            .and_then(|id| {
                self.source_document
                    .linked_artwork
                    .iter()
                    .find(|l| l.id == id)
            })
            .map(|l| l.output_id);
        let label = self
            .source_document
            .objects
            .iter()
            .find(|o| o.id == self.path_array.guide_id)
            .map(|o| o.name.clone())
            .unwrap_or_else(|| tr("path_array.choose_guide"));
        egui::ComboBox::from_id_salt("path-array-guide")
            .selected_text(label)
            .show_ui(ui, |ui| {
                for object in &self.source_document.objects {
                    if Some(object.location) == source_page
                        && object.id != self.source_id
                        && Some(object.id) != output_id
                        && !matches!(object.geometry, Geometry::Image { .. })
                    {
                        changed |= ui
                            .selectable_value(
                                &mut self.path_array.guide_id,
                                object.id,
                                &object.name,
                            )
                            .changed();
                    }
                }
            });
        let layout = &mut self.path_array.layout;
        let mut mode = match layout.spacing {
            PathSpacing::Count { .. } => 0,
            PathSpacing::Spacing { .. } => 1,
            PathSpacing::CountAndSpacing { .. } => 2,
        };
        let old_mode = mode;
        egui::ComboBox::from_id_salt("path-array-spacing")
            .selected_text(
                [
                    tr("path_array.fixed_count"),
                    tr("path_array.fixed_spacing"),
                    tr("path_array.count_spacing"),
                ][mode]
                    .clone(),
            )
            .show_ui(ui, |ui| {
                for (index, label) in [
                    tr("path_array.fixed_count"),
                    tr("path_array.fixed_spacing"),
                    tr("path_array.count_spacing"),
                ]
                .iter()
                .enumerate()
                {
                    changed |= ui
                        .selectable_value(&mut mode, index, label.as_str())
                        .changed();
                }
            });
        if mode != old_mode {
            let count = match layout.spacing {
                PathSpacing::Count { count } | PathSpacing::CountAndSpacing { count, .. } => count,
                _ => 4,
            };
            let spacing_mm = match layout.spacing {
                PathSpacing::Spacing { spacing_mm }
                | PathSpacing::CountAndSpacing { spacing_mm, .. } => spacing_mm,
                _ => 20.0,
            };
            layout.spacing = match mode {
                0 => PathSpacing::Count { count },
                1 => PathSpacing::Spacing { spacing_mm },
                _ => PathSpacing::CountAndSpacing { count, spacing_mm },
            };
        }
        match &mut layout.spacing {
            PathSpacing::Count { count } => {
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr("path_array.copies"),
                    crate::app::numeric_stepper::DragValue::new(count).range(2..=4096),
                )
                .changed();
            }
            PathSpacing::Spacing { spacing_mm } => {
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr("path_array.spacing"),
                    crate::app::numeric_stepper::DragValue::new(spacing_mm)
                        .suffix(" mm")
                        .custom_formatter(|value, _| {
                            super::ui::format_measurement(&number_context, value)
                        }),
                )
                .changed();
            }
            PathSpacing::CountAndSpacing { count, spacing_mm } => {
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr("path_array.copies"),
                    crate::app::numeric_stepper::DragValue::new(count).range(2..=4096),
                )
                .changed();
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr("path_array.spacing"),
                    crate::app::numeric_stepper::DragValue::new(spacing_mm)
                        .suffix(" mm")
                        .custom_formatter(|value, _| {
                            super::ui::format_measurement(&number_context, value)
                        }),
                )
                .changed();
            }
        }
        for (label, value) in [
            (tr("path_array.start"), &mut layout.start_offset_mm),
            (tr("path_array.end"), &mut layout.end_offset_mm),
        ] {
            ui.horizontal_wrapped(|ui| {
                changed |= super::form_controls::numeric_row(
                    ui,
                    label,
                    crate::app::numeric_stepper::DragValue::new(value)
                        .suffix(" mm")
                        .custom_formatter(|value, _| {
                            super::ui::format_measurement(&number_context, value)
                        }),
                )
                .changed();
            });
        }
        changed |= ui
            .checkbox(&mut layout.reverse, tr("path_array.reverse"))
            .changed();
        changed |= ui
            .checkbox(&mut layout.align, tr("path_array.align"))
            .changed();
        ui.add_enabled_ui(layout.align, |ui| {
            ui.horizontal_wrapped(|ui| {
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr("path_array.phase"),
                    crate::app::numeric_stepper::DragValue::new(&mut layout.phase_degrees)
                        .suffix("°")
                        .custom_formatter(|value, _| {
                            super::ui::format_measurement(&number_context, value)
                        }),
                )
                .changed();
            });
        });
        ui.label(tr("path_array.extra"));
        changed |= distance_pair(ui, &mut layout.extra_translation_mm, &number_context);
        ui.label(tr("path_array.pattern"));
        if super::form_controls::text_field(ui, egui::TextEdit::singleline(&mut self.path_pattern))
            .changed()
        {
            layout.pattern = if self.path_pattern.trim().is_empty() {
                Vec::new()
            } else {
                self.path_pattern
                    .split(',')
                    .map(|v| v.trim().parse::<f64>().unwrap_or(f64::NAN))
                    .collect()
            };
            changed = true;
        }
        changed
    }

    fn controls(&mut self, ui: &mut egui::Ui) -> CopyAction {
        self.poll();
        let number_context = ui.ctx().clone();
        let mut changed = false;
        let footer = super::editor_footer::EditorFooter::reserve(ui);
        let mut body = footer.body(ui);
        egui::ScrollArea::vertical().show(&mut body, |ui| {
            if self.link_id.is_none() {
                ui.label(super::localization::text(ui.ctx(), "copy_editor.position"));
                changed |= distance_pair(ui, &mut self.world_offset, &number_context);
                ui.separator();
            }
            match self.kind {
                CopyEditorKind::PathArray => {
                    changed |= self.path_array_controls(ui);
                }
                CopyEditorKind::Clone => {
                    ui.label(
                        super::localization::text(ui.ctx(), "copy_editor.clone_parents")
                            .replace("{count}", &self.source_ids.len().to_string()),
                    );
                    ui.label(super::localization::text(
                        ui.ctx(),
                        if self.source_ids.len() > 1 {
                            "copy_editor.clone_behavior"
                        } else {
                            "copy_editor.clone_single_behavior"
                        },
                    ));
                }
                CopyEditorKind::LinearArray => {
                    let context = ui.ctx().clone();
                    let tr = |key| super::localization::text(&context, key);
                    changed |= super::form_controls::numeric_pair(
                        ui,
                        [
                            (
                                &tr("copy_editor.columns"),
                                crate::app::numeric_stepper::DragValue::new(&mut self.columns)
                                    .range(1..=4096),
                            ),
                            (
                                &tr("copy_editor.rows"),
                                crate::app::numeric_stepper::DragValue::new(&mut self.rows)
                                    .range(1..=4096),
                            ),
                        ],
                    )
                    .iter()
                    .any(egui::Response::changed);
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut self.linear_gap_mode, true, tr("copies.edge_gap"));
                        ui.selectable_value(&mut self.linear_gap_mode, false, tr("copies.pitch"));
                    });
                    let mut values = if self.linear_gap_mode {
                        self.linear_gaps()
                    } else {
                        self.pitch_mm
                    };
                    let mut distance_changed = false;
                    let [x, y] = &mut values;
                    let mut x_field = crate::app::numeric_stepper::DragValue::new(x)
                        .suffix(" mm")
                        .custom_formatter(|v, _| super::ui::format_measurement(&number_context, v));
                    let mut y_field = crate::app::numeric_stepper::DragValue::new(y)
                        .suffix(" mm")
                        .custom_formatter(|v, _| super::ui::format_measurement(&number_context, v));
                    if self.linear_gap_mode {
                        x_field = x_field
                            .range(-self.source_extent_mm[0]..=1e9)
                            .clamp_existing_to_range(false);
                        y_field = y_field
                            .range(-self.source_extent_mm[1]..=1e9)
                            .clamp_existing_to_range(false);
                    }
                    distance_changed |=
                        super::form_controls::numeric_pair(ui, [("X", x_field), ("Y", y_field)])
                            .iter()
                            .any(egui::Response::changed);
                    if distance_changed {
                        if self.linear_gap_mode {
                            self.set_linear_gaps(values);
                        } else {
                            self.pitch_mm = values;
                        }
                        changed = true;
                    }
                    let summary = if self.linear_gap_mode {
                        self.pitch_mm
                    } else {
                        self.linear_gaps()
                    };
                    let key = if self.linear_gap_mode {
                        "copies.pitch_result"
                    } else {
                        "copies.gap_result"
                    };
                    ui.small(
                        tr(key)
                            .replace(
                                "{x}",
                                &super::ui::format_measurement(&number_context, summary[0]),
                            )
                            .replace(
                                "{y}",
                                &super::ui::format_measurement(&number_context, summary[1]),
                            ),
                    );
                    ui.small(tr(if self.linear_gap_mode {
                        "copies.gap_help"
                    } else {
                        "copies.pitch_help"
                    }));
                }
                CopyEditorKind::RadialArray => {
                    let context = ui.ctx().clone();
                    let tr = |key| super::localization::text(&context, key);
                    changed |= super::form_controls::numeric_pair(
                        ui,
                        [
                            (
                                &tr("copy_editor.copies"),
                                crate::app::numeric_stepper::DragValue::new(&mut self.radial_count)
                                    .range(2..=4096),
                            ),
                            (
                                &tr("copy_editor.angular_step"),
                                crate::app::numeric_stepper::DragValue::new(
                                    &mut self.radial_step_degrees,
                                )
                                .suffix("°")
                                .custom_formatter(|value, _| {
                                    super::ui::format_measurement(&number_context, value)
                                }),
                            ),
                        ],
                    )
                    .iter()
                    .any(egui::Response::changed);
                    ui.label(tr("copy_editor.centre"));
                    changed |= distance_pair(ui, &mut self.radial_center_mm, &number_context);
                    ui.horizontal_wrapped(|ui| {
                        changed |= super::form_controls::numeric_row(
                            ui,
                            tr("copy_editor.start_angle"),
                            crate::app::numeric_stepper::DragValue::new(
                                &mut self.radial_start_degrees,
                            )
                            .suffix("°")
                            .custom_formatter(|value, _| {
                                super::ui::format_measurement(&number_context, value)
                            }),
                        )
                        .changed();
                        changed |= ui
                            .checkbox(
                                &mut self.radial_rotate_items,
                                tr("copy_editor.rotate_copies"),
                            )
                            .changed();
                    });
                }
                CopyEditorKind::LinkedOffset => {
                    let context = ui.ctx().clone();
                    let tr = |key| super::localization::text(&context, key);
                    ui.horizontal_wrapped(|ui| {
                        changed |= super::form_controls::numeric_row(
                            ui,
                            tr("copy_editor.offset_distance"),
                            crate::app::numeric_stepper::DragValue::new(
                                &mut self.offset.distance_mm,
                            )
                            .suffix(" mm")
                            .custom_formatter(|value, _| {
                                super::ui::format_measurement(&number_context, value)
                            }),
                        )
                        .changed();
                        changed |= super::form_controls::numeric_row(
                            ui,
                            tr("copy_editor.offset_copies"),
                            crate::app::numeric_stepper::DragValue::new(&mut self.offset.count)
                                .range(1..=1000),
                        )
                        .changed();
                    });
                    ui.horizontal_wrapped(|ui| {
                        changed |= super::form_controls::numeric_row(
                            ui,
                            tr("copy_editor.offset_step"),
                            crate::app::numeric_stepper::DragValue::new(&mut self.offset.step_mm)
                                .suffix(" mm")
                                .custom_formatter(|value, _| {
                                    super::ui::format_measurement(&number_context, value)
                                }),
                        )
                        .changed();
                        egui::ComboBox::from_id_salt("linked-offset-direction")
                            .selected_text(match self.offset.direction {
                                OffsetDirection::Positive => tr("copy_editor.offset_positive"),
                                OffsetDirection::Negative => tr("copy_editor.offset_negative"),
                                OffsetDirection::Both => tr("copy_editor.offset_both"),
                            })
                            .show_ui(ui, |ui| {
                                changed |= ui
                                    .selectable_value(
                                        &mut self.offset.direction,
                                        OffsetDirection::Positive,
                                        tr("copy_editor.offset_positive"),
                                    )
                                    .changed();
                                changed |= ui
                                    .selectable_value(
                                        &mut self.offset.direction,
                                        OffsetDirection::Negative,
                                        tr("copy_editor.offset_negative"),
                                    )
                                    .changed();
                                changed |= ui
                                    .selectable_value(
                                        &mut self.offset.direction,
                                        OffsetDirection::Both,
                                        tr("copy_editor.offset_both"),
                                    )
                                    .changed();
                            });
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr("copy_editor.offset_corners"));
                        egui::ComboBox::from_id_salt("linked-offset-join")
                            .selected_text(match self.offset.join {
                                OffsetJoin::Round => tr("copy_editor.offset_round"),
                                OffsetJoin::Bevel => tr("copy_editor.offset_bevel"),
                                OffsetJoin::Miter => tr("copy_editor.offset_miter"),
                            })
                            .show_ui(ui, |ui| {
                                for (value, key) in [
                                    (OffsetJoin::Round, "copy_editor.offset_round"),
                                    (OffsetJoin::Bevel, "copy_editor.offset_bevel"),
                                    (OffsetJoin::Miter, "copy_editor.offset_miter"),
                                ] {
                                    changed |= ui
                                        .selectable_value(&mut self.offset.join, value, tr(key))
                                        .changed();
                                }
                            });
                        changed |= ui
                            .checkbox(
                                &mut self.offset.close_open,
                                tr("copy_editor.offset_close_open"),
                            )
                            .changed();
                    });
                    if self.offset.close_open {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("copy_editor.offset_ends"));
                            changed |= ui
                                .radio_value(
                                    &mut self.offset.cap,
                                    OffsetCap::Straight,
                                    tr("copy_editor.offset_straight"),
                                )
                                .changed();
                            changed |= ui
                                .radio_value(
                                    &mut self.offset.cap,
                                    OffsetCap::Round,
                                    tr("copy_editor.offset_round"),
                                )
                                .changed();
                        });
                    }
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    super::localization::text(ui.ctx(), self.kind.error_summary_key()),
                );
                egui::CollapsingHeader::new(super::localization::text(
                    ui.ctx(),
                    "copy_editor.details",
                ))
                .id_salt("copy-editor-error-details")
                .show(ui, |ui| {
                    super::form_controls::exact_detail_body(
                        ui,
                        "copy-editor-error-detail-body",
                        error,
                    );
                });
            } else if self.job.is_some() || self.pending.is_some() {
                ui.label(super::localization::text(ui.ctx(), "copy_editor.updating"));
            } else if self.proposal.is_none() {
                ui.weak(super::localization::text(
                    ui.ctx(),
                    "copy_editor.apply_unavailable",
                ));
            }
        });
        if changed {
            self.recompute();
        }
        let actions = footer.actions(ui, self.proposal.is_some() && self.job.is_none());
        if actions.cancel {
            CopyAction::Cancel
        } else if actions.apply {
            CopyAction::Apply
        } else {
            CopyAction::None
        }
    }
}

fn distance_pair(ui: &mut egui::Ui, values: &mut [f64; 2], ctx: &egui::Context) -> bool {
    let [x, y] = values;
    super::form_controls::numeric_pair(
        ui,
        [
            (
                "X",
                crate::app::numeric_stepper::DragValue::new(x)
                    .suffix(" mm")
                    .custom_formatter(|v, _| super::ui::format_measurement(ctx, v)),
            ),
            (
                "Y",
                crate::app::numeric_stepper::DragValue::new(y)
                    .suffix(" mm")
                    .custom_formatter(|v, _| super::ui::format_measurement(ctx, v)),
            ),
        ],
    )
    .iter()
    .any(egui::Response::changed)
}

impl Drop for CopyEditor {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CopyAction {
    None,
    Apply,
    Cancel,
}

impl Studio {
    pub(super) fn select_link_input(&mut self, guide: bool) {
        let mut inputs = Vec::new();
        for output in self.selected_ids() {
            let Some(link) = self
                .doc
                .linked_artwork
                .iter()
                .find(|link| link.output_id == output)
            else {
                continue;
            };
            let candidates = if guide {
                match &link.kind {
                    LinkKind::PathArray(spec) => vec![spec.guide_id],
                    _ => Vec::new(),
                }
            } else {
                link.geometry_source_ids()
            };
            for id in candidates {
                if self.doc.objects.iter().any(|object| object.id == id) && !inputs.contains(&id) {
                    inputs.push(id);
                }
            }
        }
        if let Some(first) = inputs.first().copied() {
            self.selected = Some(first);
            self.selection = inputs.into_iter().collect();
        }
    }

    pub(super) fn open_copy_editor(&mut self, kind: CopyEditorKind) {
        self.open_copy_editor_inner(Some(kind));
    }

    pub(super) fn open_selected_link_editor(&mut self) {
        self.open_copy_editor_inner(None);
    }

    fn open_copy_editor_inner(&mut self, requested: Option<CopyEditorKind>) {
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::Copy);
        let ids = self.selected_ids();
        if ids.is_empty() || (ids.len() != 1 && requested != Some(CopyEditorKind::Clone)) {
            self.notice = self.notice_text("journey142.copy_editor.select_source");
            return;
        }
        let selected_id = ids[0];
        let existing = (ids.len() == 1)
            .then(|| {
                self.doc
                    .linked_artwork
                    .iter()
                    .find(|link| link.output_id == selected_id)
                    .cloned()
            })
            .flatten();
        let (source_id, link_id, kind) = match (existing, requested) {
            (Some(link), None) => (
                link.source_id,
                Some(link.id),
                CopyEditorKind::from_link(&link.kind),
            ),
            // Creation actions always create a new dependency from the selected
            // artwork. Editing an existing definition is the explicit Edit link
            // action, so a linked result may intentionally become a chain source.
            (Some(_), Some(kind)) => (selected_id, None, kind),
            (None, Some(kind)) => (selected_id, None, kind),
            (None, None) => {
                self.notice = self.notice_text("copy_editor.not_linked");
                return;
            }
        };
        let source_ids = if link_id.is_none() && kind == CopyEditorKind::Clone {
            ids
        } else {
            vec![source_id]
        };
        match CopyEditor::new_with_sources(
            self.doc.clone(),
            self.revision,
            source_ids,
            link_id,
            kind,
        ) {
            Ok(editor) => self.copy_editor = Some(editor),
            Err(error) => self.fail_notice("copy_editor.open_failed", error),
        }
    }

    pub(super) fn copy_editor_sidebar(&mut self, ctx: &egui::Context) {
        if self
            .copy_editor
            .as_ref()
            .is_some_and(|editor| editor.source_revision != self.revision)
        {
            self.copy_editor = None;
            self.notice = self.notice_text("copy_editor.closed_stale");
            return;
        }
        let mut action = CopyAction::None;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            if let Some(editor) = self.copy_editor.as_mut() {
                let title = if editor.kind == CopyEditorKind::PathArray {
                    super::localization::text(ui.ctx(), "path_array.title")
                } else {
                    super::localization::text(ui.ctx(), editor.kind.title())
                };
                super::ui::header(ui, &title);
                action = editor.controls(ui);
            }
        });
        match action {
            CopyAction::Apply => self.apply_copy_editor(),
            CopyAction::Cancel => {
                self.copy_editor = None;
                self.notice = self.notice_text("copy_editor.cancelled");
            }
            CopyAction::None => {}
        }
    }

    pub(super) fn copy_editor_preview_paths(&self) -> Option<&[kurbo::BezPath]> {
        self.copy_editor
            .as_ref()
            .map(|editor| editor.preview_paths.as_slice())
    }

    fn apply_copy_editor(&mut self) {
        let Some(editor) = self.copy_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            self.notice = self.notice_text("copy_editor.apply_stale");
            return;
        }
        let Some(proposal) = editor.proposal.clone() else {
            self.notice = self.notice_text("copy_editor.wait_preview");
            self.copy_editor = Some(editor);
            return;
        };
        let before = self.doc.clone();
        self.doc = proposal.document;
        self.geometry_reads.borrow_mut().clear();
        self.selection = proposal.selection.iter().copied().collect();
        self.selected = proposal.selection.first().copied();
        if self.commit_change(before) {
            self.notice = self.notice_text("copy_editor.applied");
        }
    }

    /// Regenerate linked output caches after a committed source change. This is
    /// derived document maintenance, not a second user-visible Undo transaction.
    pub(super) fn queue_link_resolution(&mut self) {
        if let Some(job) = self.link_resolution_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        if self.doc.linked_artwork.is_empty() {
            return;
        }
        let document = self.doc.clone();
        let revision = self.revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = linked_artwork::resolve_document(&document, &worker_cancel);
            let cancelled = worker_cancel.load(Ordering::Relaxed);
            let _ = tx.send((revision, cancelled, result));
        });
        self.link_resolution_job = Some(LinkResolutionJob { rx, cancel });
    }

    pub(super) fn poll_link_resolution(&mut self, ctx: &egui::Context) {
        let completed = self
            .link_resolution_job
            .as_ref()
            .and_then(|job| job.rx.try_recv().ok());
        let Some((revision, cancelled, result)) = completed else {
            if self.link_resolution_job.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            return;
        };
        self.link_resolution_job = None;
        if revision != self.revision {
            return;
        }
        match result {
            Ok(resolved) => {
                if !resolved.changed_output_ids.is_empty() {
                    let changed_count = resolved.changed_output_ids.len();
                    let previous = std::mem::replace(&mut self.doc, resolved.document);
                    self.geometry_reads.borrow_mut().clear();
                    self.changed();
                    self.retain_numeric_edit_after_link_refresh(&previous, revision);
                    self.retain_quick_recipe_after_link_refresh(&previous, revision);
                    self.notice = self.notice_with(
                        "copy_editor.updated",
                        &[("count", changed_count.to_string())],
                    );
                }
            }
            Err(error) if !cancelled => {
                self.fail_notice("copy_editor.resolution_failed", error);
            }
            Err(_) => {}
        }
    }

    /// Editors that mutate canonical source data must reject linked result
    /// caches. Translation and rotation remain available through their separate
    /// placement-only command path.
    pub(super) fn require_editable_selection(&mut self) -> bool {
        if self.reject_pending_node_job() {
            return false;
        }
        let selected = self.selected_ids();
        if let Some(link) = self
            .doc
            .linked_artwork
            .iter()
            .find(|link| selected.contains(&link.output_id))
        {
            self.notice = self.notice_with(
                "copy_editor.edit_source_first",
                &[("id", link.output_id.to_string())],
            );
            false
        } else {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;
    use crate::preferences::LanguagePreference;
    use std::time::{Duration, Instant};

    #[test]
    fn selection_guard_is_localized_and_does_not_mutate_the_document() {
        let ctx = egui::Context::default();
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences.display.language = language;
            app.selected = None;
            app.selection.clear();
            let before = app.doc.clone();

            app.open_copy_editor(CopyEditorKind::LinearArray);

            assert!(app.copy_editor.is_none());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert_eq!(
                app.notice,
                super::super::localization::text_for(
                    super::super::localization::locale_for_preference(language),
                    "journey142.copy_editor.select_source",
                )
            );
        }
    }

    fn wait_for_proposal(editor: &mut CopyEditor) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            editor.poll();
            if editor.proposal.is_some() || editor.error.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(editor.error.is_none(), "{:?}", editor.error);
        assert!(editor.proposal.is_some());
    }

    #[test]
    fn edge_gap_adapter_preserves_signed_pitch_and_builds_exact_clearance_341() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10., 20.], [20., 10.]);
        let mut editor =
            CopyEditor::new(document, 0, source, None, CopyEditorKind::LinearArray).unwrap();
        assert!(editor.linear_gap_mode);
        assert_eq!(editor.linear_gaps(), [5., 5.]);
        assert_eq!(editor.pitch_mm, [25., 15.]);
        let original = editor.link_kind();
        editor.linear_gap_mode = false;
        assert_eq!(editor.link_kind(), original);
        editor.linear_gap_mode = true;
        assert_eq!(editor.link_kind(), original);
        editor.pitch_mm = [-25., -15.];
        assert_eq!(editor.linear_gaps(), [5., 5.]);
        editor.set_linear_gaps([0., -2.]);
        assert_eq!(editor.pitch_mm, [-20., -8.]);
        assert_eq!(editor.linear_gaps(), [0., -2.]);
        editor.pitch_mm = [25., 15.];
        editor.columns = 3;
        editor.rows = 2;
        editor.recompute();
        wait_for_proposal(&mut editor);
        let proposal = editor.proposal.as_ref().unwrap();
        let output = proposal
            .document
            .objects
            .iter()
            .find(|object| proposal.selection.contains(&object.id))
            .unwrap();
        assert!((output.bounds().width() - 70.).abs() < 1e-8);
        assert!((output.bounds().height() - 25.).abs() < 1e-8);
        let link = proposal.document.linked_artwork[0].id;
        let reopened = CopyEditor::new(
            proposal.document.clone(),
            1,
            source,
            Some(link),
            CopyEditorKind::LinearArray,
        )
        .unwrap();
        assert_eq!(reopened.pitch_mm, editor.pitch_mm);
        assert_eq!(reopened.linear_gaps(), [5., 5.]);
    }

    #[test]
    fn worker_builds_one_atomic_linked_clone_proposal() {
        let mut document = Document::default();
        let source = document.add(
            "Source",
            Geometry::Curve {
                points: [[0.0, 0.0], [0.2, 1.0], [0.8, -0.4], [1.0, 1.0]],
            },
            [10.0, 20.0],
            [20.0, 8.0],
        );
        let mut editor = CopyEditor::new(document, 7, source, None, CopyEditorKind::Clone).unwrap();
        wait_for_proposal(&mut editor);

        let proposal = editor.proposal.as_ref().unwrap();
        assert_eq!(proposal.document.linked_artwork.len(), 1);
        assert_eq!(proposal.selection.len(), 1);
        assert_eq!(editor.preview_paths.len(), 1);
        linked_artwork::require_document_fresh(&proposal.document).unwrap();
    }

    #[test]
    fn typed_copy_summaries_and_recompute_clear_stale_diagnostic() {
        assert_eq!(
            CopyEditorKind::Clone.error_summary_key(),
            "copy_editor.error_clone"
        );
        assert_eq!(
            CopyEditorKind::LinearArray.error_summary_key(),
            "copy_editor.error_array"
        );
        assert_eq!(
            CopyEditorKind::RadialArray.error_summary_key(),
            "copy_editor.error_array"
        );
        assert_eq!(
            CopyEditorKind::LinkedOffset.error_summary_key(),
            "copy_editor.error_offset"
        );
        assert_eq!(
            CopyEditorKind::PathArray.error_summary_key(),
            "copy_editor.error_path_array"
        );

        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [0., 0.], [10., 5.]);
        let mut editor =
            CopyEditor::new(document, 1, source, None, CopyEditorKind::LinearArray).unwrap();
        wait_for_proposal(&mut editor);
        editor.error = Some("stale low-level diagnostic".into());
        editor.recompute();
        assert!(editor.error.is_none());
        assert!(editor.proposal.is_none());
        assert!(editor.preview_paths.is_empty());
        assert!(editor.job.is_some());
    }

    #[test]
    fn reopening_a_link_preserves_its_kind_and_replaces_no_live_document() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [0.0, 0.0], [10.0, 5.0]);
        let created = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 3,
                rows: 2,
                pitch_mm: [12.0, 7.0],
            }),
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let original = created.document.clone();
        let mut editor = CopyEditor::new(
            created.document,
            9,
            source,
            Some(created.links[0].id),
            CopyEditorKind::Clone,
        )
        .unwrap();
        assert_eq!(editor.kind, CopyEditorKind::LinearArray);
        assert_eq!((editor.columns, editor.rows), (3, 2));
        wait_for_proposal(&mut editor);
        assert_eq!(editor.source_document, original);
    }

    #[test]
    fn a_linked_result_can_be_an_explicit_new_chain_source() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [0.0, 0.0], [10.0, 5.0]);
        let first = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::Clone,
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut editor = CopyEditor::new(
            first.document,
            10,
            first.selection[0],
            None,
            CopyEditorKind::Clone,
        )
        .unwrap();
        wait_for_proposal(&mut editor);
        let proposal = editor.proposal.as_ref().unwrap();
        assert_eq!(proposal.document.linked_artwork.len(), 2);
        linked_artwork::require_document_fresh(&proposal.document).unwrap();
    }
    #[test]
    fn path_array_worker_and_reopen_preserve_guide_settings_and_atomic_source() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [8.0, 4.0]);
        let guide = document.add("Guide", Geometry::Ellipse, [40.0, 60.0], [100.0, 80.0]);
        let original = document.clone();
        let mut editor =
            CopyEditor::new(document, 1, source, None, CopyEditorKind::PathArray).unwrap();
        assert_eq!(editor.world_offset, [0.0, 0.0]);
        editor.path_array.guide_id = guide;
        editor.path_array.layout.pattern = vec![1.0, 2.0];
        editor.path_array.layout.align = true;
        editor.recompute();
        wait_for_proposal(&mut editor);
        assert_eq!(editor.source_document, original);
        let proposal = editor.proposal.as_ref().unwrap();
        linked_artwork::require_document_fresh(&proposal.document).unwrap();
        let mut reopened = CopyEditor::new(
            proposal.document.clone(),
            2,
            source,
            Some(proposal.links[0].id),
            CopyEditorKind::Clone,
        )
        .unwrap();
        assert_eq!(reopened.kind, CopyEditorKind::PathArray);
        assert_eq!(reopened.path_array.guide_id, guide);
        assert_eq!(reopened.path_array.layout.pattern, vec![1.0, 2.0]);
        wait_for_proposal(&mut reopened);
    }
    #[test]
    fn multi_clone_editor_preserves_membership_preview_and_one_undo() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let a = studio
            .doc
            .add("First", Geometry::Rectangle, [10., 20.], [8., 4.]);
        let b = studio
            .doc
            .add("Second", Geometry::Ellipse, [40., 30.], [10., 5.]);
        studio.saved = studio.doc.clone();
        studio.selected = Some(a);
        studio.selection = [a, b].into_iter().collect();
        let before = studio.doc.clone();
        studio.open_copy_editor(CopyEditorKind::Clone);
        let editor = studio.copy_editor.as_mut().unwrap();
        wait_for_proposal(editor);
        assert_eq!(editor.source_ids, vec![a, b]);
        assert_eq!(
            editor.proposal.as_ref().unwrap().document.linked_artwork[0].geometry_source_ids(),
            vec![a, b]
        );
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        studio.apply_copy_editor();
        assert_eq!(studio.history.undo.len(), 1);
        let output = studio.selected.unwrap();
        assert_eq!(studio.doc.objects.len(), before.objects.len() + 1);
        if let Ok(path) = std::env::var("SPARKLINE_MULTI_CLONE_FIXTURE") {
            crate::project_storage::save(
                &studio.doc,
                std::path::Path::new(&path),
                None,
                &AtomicBool::new(false),
            )
            .unwrap();
        }
        studio.open_selected_link_editor();
        let reopened = studio.copy_editor.as_mut().unwrap();
        wait_for_proposal(reopened);
        assert_eq!(reopened.source_ids, vec![a, b]);
        studio.copy_editor = None;
        studio.selected = Some(output);
        studio.selection = [output].into_iter().collect();
        studio.select_link_input(false);
        assert_eq!(studio.selection, [a, b].into_iter().collect());
        assert_eq!(studio.history.undo.len(), 1);
    }

    #[test]
    fn multi_selection_array_admission_never_creates_partial_preview() {
        let mut studio = Studio::initialize(&egui::Context::default(), false, None);
        let a = studio
            .doc
            .add("First", Geometry::Rectangle, [0., 0.], [8., 4.]);
        let b = studio
            .doc
            .add("Second", Geometry::Rectangle, [20., 0.], [8., 4.]);
        studio.selected = Some(a);
        studio.selection = [a, b].into_iter().collect();
        let before = studio.doc.clone();
        studio.open_copy_editor(CopyEditorKind::LinearArray);
        assert!(studio.copy_editor.is_none());
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn selecting_multiple_link_originals_deduplicates_without_history() {
        let mut document = Document::default();
        let a = document.add("A", Geometry::Rectangle, [0., 0.], [10., 10.]);
        let b = document.add("B", Geometry::Rectangle, [20., 0.], [10., 10.]);
        let mut outputs = Vec::new();
        for source in [a, b, a] {
            let proposal = linked_artwork::create_in_document(
                &document,
                source,
                LinkKind::Clone,
                [0., 30.],
                &AtomicBool::new(false),
            )
            .unwrap();
            outputs.push(proposal.selection[0]);
            document = proposal.document;
        }
        let mut studio = Studio::initialize(&egui::Context::default(), false, None);
        studio.doc = document;
        studio.selected = Some(outputs[0]);
        studio.selection = outputs.into_iter().collect();
        let before = studio.doc.clone();
        let revision = studio.revision;
        studio.select_link_input(false);
        assert_eq!(studio.selected, Some(a));
        assert_eq!(studio.selection, [a, b].into_iter().collect());
        assert_eq!(studio.doc, before);
        assert_eq!(studio.revision, revision);
        assert!(studio.history.undo.is_empty());
        let selection = studio.selection.clone();
        studio.select_link_input(true);
        assert_eq!(studio.selection, selection);
    }

    #[test]
    fn selecting_link_source_or_guide_changes_only_session_selection() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [8.0, 4.0]);
        let guide = document.add("Guide", Geometry::Ellipse, [40.0, 60.0], [100.0, 80.0]);
        let created = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: Default::default(),
                layout: Default::default(),
            }),
            [0.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = created.selection[0];
        let mut studio = Studio::initialize(&egui::Context::default(), false, None);
        studio.doc = created.document;
        let before = studio.doc.clone();
        let revision = studio.revision;
        let undo = studio.history.undo.len();
        studio.selected = Some(output);
        studio.select_link_input(false);
        assert_eq!(studio.selected, Some(source));
        assert_eq!(studio.selected_ids(), vec![source]);
        studio.selected = Some(output);
        studio.select_link_input(true);
        assert_eq!(studio.selected, Some(guide));
        assert_eq!(studio.selected_ids(), vec![guide]);
        assert_eq!(studio.doc, before);
        assert_eq!(studio.revision, revision);
        assert_eq!(studio.history.undo.len(), undo);
    }
    #[test]
    fn pool_link_workers_and_complete_group_adoption_preserve_the_graph() {
        for kind in [
            CopyEditorKind::Clone,
            CopyEditorKind::LinearArray,
            CopyEditorKind::PathArray,
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.doc.pages[0].origin = [-37.25, 215.125];
            let source = app
                .doc
                .add("Source", Geometry::Rectangle, [10., 20.], [8., 4.]);
            let guide = app
                .doc
                .add("Guide", Geometry::Ellipse, [40., 60.], [100., 80.]);
            app.doc.move_objects_to_unplaced(&[source, guide]).unwrap();
            app.activate_unplaced(app.doc.active_job).unwrap();
            app.select_single(Some(source));
            let original = app.doc.clone();
            app.open_copy_editor(kind);
            let editor = app.copy_editor.as_mut().unwrap();
            if kind == CopyEditorKind::PathArray {
                editor.path_array.guide_id = guide;
                editor.recompute();
            }
            wait_for_proposal(editor);
            app.apply_copy_editor();
            assert_eq!(app.history.undo.len(), 1);
            assert_eq!(app.doc.linked_artwork.len(), 1);
            assert_eq!(app.doc.active_objects().count(), 0);
            let owner = app.editing_location();
            assert!(app.doc.objects.iter().all(|o| o.location == owner));
            linked_artwork::require_document_fresh(&app.doc).unwrap();
            let all = app.doc.objects.iter().map(|o| o.id).collect::<Vec<_>>();
            app.doc.create_group(owner, "Complete graph", &all).unwrap();
            let complete = app.doc.clone();
            assert!(app
                .doc
                .move_objects_to_page(
                    &[source],
                    app.doc.active_page,
                    crate::document::MoveCoordinates::PreserveWorkspace,
                    crate::job_layers::LayerTransferPolicy::PreserveRecipes
                )
                .is_err());
            assert_eq!(app.doc, complete);
            app.doc
                .move_objects_to_page(
                    &all,
                    app.doc.active_page,
                    crate::document::MoveCoordinates::PreserveWorkspace,
                    crate::job_layers::LayerTransferPolicy::PreserveRecipes,
                )
                .unwrap();
            linked_artwork::require_document_fresh(&app.doc).unwrap();
            assert_eq!(app.doc.groups[0].location, app.doc.active_page.into());
            app.doc.validate().unwrap();
            app.undo_action();
            assert_eq!(app.doc, original);
        }
    }
    #[test]
    fn owner_navigation_requeues_pending_link_refresh_without_extra_history() {
        for navigation in 0..3 {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let source = app
                .doc
                .add("Source", Geometry::Rectangle, [10., 20.], [8., 4.]);
            let created = linked_artwork::create_in_document(
                &app.doc,
                source,
                LinkKind::Clone,
                [20., 0.],
                &AtomicBool::new(false),
            )
            .unwrap();
            app.doc = created.document;
            let second = app
                .doc
                .add_page(app.doc.active_job, "Second", [300., 220.], [320., 0.])
                .unwrap();
            if navigation == 1 {
                let all = app.doc.objects.iter().map(|o| o.id).collect::<Vec<_>>();
                app.doc.move_objects_to_unplaced(&all).unwrap();
                app.activate_unplaced(app.doc.active_job).unwrap();
            }
            app.saved = app.doc.clone();
            let before = app.doc.clone();
            app.doc
                .objects
                .iter_mut()
                .find(|o| o.id == source)
                .unwrap()
                .size[0] = 12.;
            assert!(app.commit_change(before));
            assert!(app.link_resolution_job.is_some());
            assert!(linked_artwork::require_document_fresh(&app.doc).is_err());
            match navigation {
                0 => app.activate_unplaced(app.doc.active_job).unwrap(),
                1 => app.return_to_page_editing(),
                _ => app.activate_page_from_canvas(second).unwrap(),
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.link_resolution_job.is_some() {
                assert!(
                    Instant::now() < deadline,
                    "dependency refresh stranded after navigation"
                );
                app.poll_link_resolution(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            linked_artwork::require_document_fresh(&app.doc).unwrap();
            assert_eq!(app.history.undo.len(), 1);
            assert_eq!(
                app.doc
                    .objects
                    .iter()
                    .find(|o| o.id == source)
                    .unwrap()
                    .size[0],
                12.
            );
            if navigation == 2 {
                assert_eq!(app.doc.active_page, second);
            }
        }
    }
}
#[test]
fn linked_refresh_survives_release_or_cancel_after_an_artwork_press() {
    for release in [false, true] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let source = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 20.], [8., 4.]);
        let cancel = Arc::new(AtomicBool::new(false));
        app.doc = linked_artwork::create_in_document(
            &app.doc,
            source,
            LinkKind::Clone,
            [20., 0.],
            &cancel,
        )
        .unwrap()
        .document;
        app.doc.objects[0].size[0] = 12.;
        app.select_single(Some(source));
        let revision = app.revision;
        app.begin_artwork_drag(Pos2::new(100., 100.), [12., 22.], source, None);
        let resolved = linked_artwork::resolve_document(&app.doc, &cancel).unwrap();
        assert!(!resolved.changed_output_ids.is_empty());
        let refreshed = resolved.document.clone();
        let (tx, rx) = mpsc::channel();
        tx.send((revision, false, Ok(resolved))).unwrap();
        app.link_resolution_job = Some(LinkResolutionJob { rx, cancel });
        app.poll_link_resolution(&ctx);
        assert_eq!(app.doc, refreshed);
        if release {
            app.finish_artwork_drag(&ctx, None);
        } else {
            app.cancel_drag();
        }
        assert_eq!(app.doc, refreshed);
        linked_artwork::require_document_fresh(&app.doc).unwrap();
        assert_eq!(app.revision, revision + 1);
        assert!(app.history.undo.is_empty());
        assert!(app.drag.is_none());
    }
}
