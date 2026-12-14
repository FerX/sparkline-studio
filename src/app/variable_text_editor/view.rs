//! Reviewed personalization presentation; all publication stays in the parent.
use super::*;
use crate::app::ui::CREATE_ORANGE;
use crate::app::{editor_footer, form_controls, localization, panel_tabs};
use kurbo::PathEl;

#[derive(Default)]
pub(super) struct Actions {
    pub apply: bool,
    pub cancel: bool,
    pub load_file: bool,
    pub review_text: bool,
    pub load_saved: Option<String>,
    pub detach_saved: Option<String>,
    pub generate_serials: bool,
    pub save_data: bool,
    pub refresh_source: bool,
    pub stop_refresh: bool,
    pub use_list: bool,
    pub check_all: bool,
    pub save_terminal: bool,
}
fn t(ui: &egui::Ui, key: &str) -> String {
    localization::text(ui.ctx(), key)
}

pub(super) fn show(
    ctx: &egui::Context,
    editor: &mut VariableTextEditor,
    saved_templates: &[(String, usize, String)],
) -> Actions {
    let mut apply = false;
    let mut cancel = false;
    let mut load_file = false;
    let mut review_text = false;
    let mut load_saved = None;
    let mut detach_saved = None;
    let mut generate_serials = false;
    let mut save_data = false;
    let mut refresh_source = false;
    let mut stop_refresh = false;
    let mut use_list = false;
    let mut check_all = false;
    let mut save_terminal = false;
    let page_before = editor.settings_page;
    let width = (ctx.screen_rect().width() - 40.).clamp(700., 1100.);
    let height = (ctx.screen_rect().height() - 40.).clamp(480., 730.);
    let modal = egui::Modal::new(egui::Id::new("variable-data-modal")).frame(crate::app::form_controls::dialog_frame(ctx)).show(ctx, |ui| {
        ui.set_width(width);
        ui.set_height(height);
        ui.heading(t(ui, "variable.title"));
        ui.label(localization::counted(ctx, "variable.flow.selection", editor.sources.len()));
        let footer = editor_footer::EditorFooter::reserve(ui);
        let mut body = footer.body(ui);
        let body_height = body.available_height().max(100.);
        body.horizontal_top(|ui| {
            let left_width = (width * 0.50).max(360.);
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, body_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left_width);
                    ui.spacing_mut().item_spacing.y = 0.;
                    panel_tabs::strip(
                        ui,
                        "variable-settings-tabs",
                        &mut editor.settings_page,
                        &[
                            (1, t(ui, "variable.data")),
                            (0, t(ui, "variable.template")),
                            (2, t(ui, "variable.layout")),
                            (3, t(ui, "variable.flow.review")),
                        ],
                    );
                    panel_tabs::attached_content(
                        ui,
                        panel_tabs::Placement::Top,
                        10,
                        |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 8.;
                            egui::ScrollArea::vertical()
                                .id_salt(("variable-settings-scroll", editor.settings_page))
                                .max_height((body_height - panel_tabs::HEIGHT - 22.).max(100.))
                                .auto_shrink([false, false])
                                .show(ui, |ui| match editor.settings_page {
                                    0 => {
                                        if editor.dataset.as_ref().is_some_and(|data| editor.bindings.iter().any(|binding| !binding.field_id.is_empty() && !data.fields.iter().any(|field|field.id==binding.field_id))) {
                                            ui.label(t(ui,"variable.review_mapping"));
                                        }
                                        if !saved_templates.is_empty() {
                                            ui.horizontal(|ui| {
                                                ui.label(t(ui, "variable.saved"));
                                                egui::ComboBox::from_id_salt(
                                                    "variable-saved-template",
                                                )
                                                .selected_text(
                                                    saved_templates.iter().position(|(id,_,_)| editor.saved_template_choice.as_ref()==Some(id))
                                                        .map(|index| saved_templates[index].2.clone())
                                                        .unwrap_or_else(|| t(ui,"variable.choose_saved")),
                                                )
                                                .show_ui(ui, |ui| {
                                                    for (id, rows, name) in saved_templates.iter() {
                                                        ui.selectable_value(
                                                            &mut editor.saved_template_choice,
                                                            Some(id.clone()),
                                                            localization::text_with(
                                                                ctx,
                                                                "variable.saved_rows",
                                                                &[
                                                                    ("id", name.clone()),
                                                                    ("rows", rows.to_string()),
                                                                ],
                                                            ),
                                                        );
                                                    }
                                                });
                                                if ui.button(t(ui, "variable.open")).clicked() {
                                                    load_saved =
                                                        editor.saved_template_choice.clone();
                                                }
                                            });
                                        }

                                        if editor.persisted_id.is_some() {
                                            let command = ui.add_enabled(
                                                editor.job.is_none() && editor.save_job.is_none() && editor.source_refresh_job.is_none(),
                                                egui::Button::new(t(ui, "variable.source.refresh")),
                                            ).on_hover_text(t(ui, "variable.source.hint"));
                                            refresh_source |= command.clicked();
                                            #[cfg(test)]
                                            ctx.data_mut(|data|data.insert_temp(egui::Id::new("variable-source-command"),command.rect));
                                            if editor.source_refresh_job.is_some() || editor.source_refresh_error.is_some() {
                                                let _feedback = ui.scope(|ui| {
                                                    if let Some(job) = &editor.source_refresh_job {
                                                        ui.horizontal(|ui| {
                                                            ui.spinner();
                                                            ui.label(localization::text_with(ui.ctx(),"variable.source.phase", &[
                                                                ("phase",t(ui,job.phase_key())),
                                                                ("seconds",format!("{:.1}",job.elapsed_seconds())),
                                                            ]));
                                                            stop_refresh |= ui.button(t(ui,"variable.source.stop")).clicked();
                                                        });
                                                    }
                                                    if let Some(error) = &editor.source_refresh_error {
                                                        if error.detail.is_empty() {
                                                            ui.colored_label(ui.visuals().error_fg_color, t(ui,error.key));
                                                        } else { form_controls::error_details(ui,error.key,&error.detail); }
                                                    }
                                                });
                                                #[cfg(test)]
                                                ctx.data_mut(|data|data.insert_temp(egui::Id::new("variable-source-feedback"),_feedback.response.rect));
                                            }
                                        }
                                        if let Some(dataset) = &editor.dataset {
                                            for (index, binding) in
                                                editor.bindings.iter_mut().enumerate()
                                            {
                                                let source_name = editor
                                                    .sources
                                                    .iter()
                                                    .find(|object| {
                                                        object.id == binding.source_object_id
                                                    })
                                                    .map(|object| object.name.clone())
                                                    .unwrap_or_else(|| t(ui, "variable.artwork"));
                                                ui.group(|ui| {
                                                    let selected=editor.focused_target==Some(binding.source_object_id);
                                                    if ui.selectable_label(selected,&source_name).clicked() {editor.focused_target=Some(binding.source_object_id);}
                                                    if let Some(object)=editor.sources.iter().find(|object|object.id==binding.source_object_id) {
                                                        let original=match &object.content_source {Some(ContentSource::Text(text))=>text.content.as_str(),Some(ContentSource::Code(code))=>code.content.as_str(),_=>""};
                                                        let value=dataset.fields.iter().position(|field|field.id==binding.field_id)
                                                            .and_then(|column|dataset.rows.get(editor.selected_data_row).and_then(|row|row.values.get(column)))
                                                            .map(|value|format!("{}{}{}",binding.prefix,value,binding.suffix)).unwrap_or_default();
                                                        ui.add(egui::Label::new(format!("{original} → {value}")).truncate()).on_hover_text(format!("{original} → {value}"));
                                                        ui.small(t(ui,"variable.flow.replaces_whole"));
                                                    }
                                                    egui::ComboBox::from_id_salt((
                                                        "variable-field",
                                                        index,
                                                    ))
                                                    .selected_text(if binding.field_id.is_empty() {
                                                        t(ui, "variable.keep_static")
                                                    } else {
                                                        dataset
                                                            .fields
                                                            .iter()
                                                            .find(|field| {
                                                                field.id == binding.field_id
                                                            })
                                                            .map(|field| field.label.clone())
                                                            .unwrap_or_else(|| {
                                                                t(ui, "variable.choose_field")
                                                            })
                                                    })
                                                    .show_ui(ui, |ui| {
                                                        ui.selectable_value(
                                                            &mut binding.field_id,
                                                            String::new(),
                                                            t(ui, "variable.keep_static"),
                                                        );
                                                        for field in &dataset.fields {
                                                            ui.selectable_value(
                                                                &mut binding.field_id,
                                                                field.id.clone(),
                                                                &field.label,
                                                            );
                                                        }
                                                    });
                                                    if !binding.field_id.is_empty() {
                                                            egui::CollapsingHeader::new(t(ui,"variable.flow.advanced")).id_salt(("variable-binding-advanced",index)).show(ui,|ui| {
                                                            ui.checkbox(
                                                                &mut binding.required,
                                                                t(ui, "variable.required"),
                                                            );
                                                            ui.small(t(ui,"variable.flow.optional_hint"));
                                                            egui::Grid::new((
                                                                "variable-affixes",
                                                                index,
                                                            ))
                                                            .num_columns(2)
                                                            .show(ui, |ui| {
                                                                ui.label(t(ui, "variable.prefix"));
                                                                ui.text_edit_singleline(
                                                                    &mut binding.prefix,
                                                                );
                                                                ui.end_row();
                                                                ui.label(t(ui, "variable.suffix"));
                                                                ui.text_edit_singleline(
                                                                    &mut binding.suffix,
                                                                );
                                                                ui.end_row();
                                                            });
                                                            if binding.kind == VariableKind::Text {
                                                                egui::ComboBox::from_id_salt((
                                                                    "variable-fit",
                                                                    index,
                                                                ))
                                                                .selected_text(
                                                                    match binding.policy {
                                                                        FitPolicy::KeepSize => t(
                                                                            ui,
                                                                            "variable.keep_size",
                                                                        ),
                                                                        FitPolicy::Wrap => {
                                                                            t(ui, "variable.wrap")
                                                                        }
                                                                        FitPolicy::ReduceToFit => {
                                                                            t(ui, "variable.reduce")
                                                                        }
                                                                    },
                                                                )
                                                                .show_ui(ui, |ui| {
                                                                    ui.selectable_value(
                                                                        &mut binding.policy,
                                                                        FitPolicy::KeepSize,
                                                                        t(ui, "variable.keep_size"),
                                                                    );
                                                                    ui.selectable_value(
                                                                        &mut binding.policy,
                                                                        FitPolicy::Wrap,
                                                                        t(ui, "variable.wrap"),
                                                                    );
                                                                    ui.selectable_value(
                                                                        &mut binding.policy,
                                                                        FitPolicy::ReduceToFit,
                                                                        t(ui, "variable.reduce"),
                                                                    );
                                                                });
                                                                egui::CollapsingHeader::new(t(ui,"variable.flow.fit_area")).id_salt(("variable-fit-area",index)).show(ui,|ui| {
                                                                    egui::Grid::new((
                                                                "variable-fit-metrics",
                                                                index,
                                                            ))
                                                            .num_columns(2)
                                                            .show(ui, |ui| {
                                                                ui.label(t(ui, "variable.width"));
                                                                form_controls::numeric_field(
                                                                    ui,
                                                                    crate::app::numeric_stepper::DragValue::new(
                                                                        &mut binding.width_mm,
                                                                    )
                                                                    .range(0.0..=10_000.0)
                                                                    .suffix(" mm"),
                                                                    120.,
                                                                );
                                                                ui.end_row();
                                                                ui.label(t(ui, "variable.height"));
                                                                form_controls::numeric_field(
                                                                    ui,
                                                                    crate::app::numeric_stepper::DragValue::new(
                                                                        &mut binding.height_mm,
                                                                    )
                                                                    .range(0.0..=10_000.0)
                                                                    .suffix(" mm"),
                                                                    120.,
                                                                );
                                                                ui.end_row();
                                                                ui.label(t(
                                                                    ui,
                                                                    "variable.minimum_height",
                                                                ));
                                                                form_controls::numeric_field(
                                                                    ui,
                                                                    crate::app::numeric_stepper::DragValue::new(
                                                                        &mut binding
                                                                            .minimum_height_mm,
                                                                    )
                                                                    .range(0.001..=10_000.0)
                                                                    .suffix(" mm"),
                                                                    120.,
                                                                );
                                                                ui.end_row();
                                                                ui.label(t(
                                                                    ui,
                                                                    "variable.maximum_lines",
                                                                ));
                                                                form_controls::numeric_field(
                                                                    ui,
                                                                    crate::app::numeric_stepper::DragValue::new(
                                                                        &mut binding.maximum_lines,
                                                                    )
                                                                    .range(1..=128),
                                                                    120.,
                                                                );
                                                                ui.end_row();
                                                            });
                                                                });
                                                            }
                                                    });
                                                    }
                                                });
                                            }
                                            let static_count = editor
                                                .sources
                                                .iter()
                                                .filter(|object| !is_bindable(object))
                                                .count();
                                            if static_count > 0 {
                                                ui.label(localization::counted(ctx, "variable.static_artwork", static_count));
                                            }
                                        }
                                        if let Some(id) = &editor.persisted_id {
                                            ui.separator();
                                            if ui
                                                .button(t(ui, "variable.detach"))
                                                .on_hover_text(t(ui, "variable.detach_help"))
                                                .clicked()
                                            {
                                                detach_saved = Some(id.clone());
                                            }
                                        }
                                    }
                                    1 => {
                                        ui.small(t(ui,"variable.flow.data_hint"));
                                        let selected_before = editor.selected_data_row;
                                        let mut data_changed = false;
                                        if let Some(dataset) = &mut editor.dataset {
                                            data_changed = ui
                                                .add_enabled_ui(
                                                    editor.parsed_literal.is_some(),
                                                    |ui| {
                                                        data_table(
                                                            ui,
                                                            dataset,
                                                            &mut editor.selected_data_row,
                                                            &mut editor.error,
                                                            &mut editor.data_history,
                                                            &mut editor.field_draft,
                                                            (&mut editor.multiline_cells, &mut editor.table_tail),
                                                        )
                                                    },
                                                )
                                                .inner;
                                        }
                                        if editor.dataset.is_none() {
                                            if let Some(snapshot)=&editor.input.snapshot {readonly_data_table(ui,snapshot);}
                                        }
                                        if editor.selected_data_row != selected_before {
                                            editor.sample.invalidate();
                                            if let Some(row) =
                                                editor.dataset.as_ref().and_then(|data| {
                                                    data.rows.get(editor.selected_data_row)
                                                })
                                            {
                                                let prefix = format!("{}:", row.id);
                                                if let Some(index) =
                                                    editor.result.as_ref().and_then(|result| {
                                                        result.items.iter().position(|item| {
                                                            item.item_key.starts_with(&prefix)
                                                        })
                                                    })
                                                {
                                                    editor.preview_row = index;
                                                }
                                            }
                                        }
                                        if data_changed {
                                            editor.mark_table_changed();
                                        }

                                        ui.separator();
                                        ui.collapsing(t(ui,"variable.flow.input_tools"), |ui| {

                                        load_file |= ui.button(t(ui,"variable.import_file")).clicked();
                                        use_list |= super::workflow::source_controls(ui,editor);
                                        if editor.input.mode==super::input::Mode::Table {
                                        egui::CollapsingHeader::new(t(ui, "variable.import"))
                                            .id_salt("variable-import-literal")
                                            .default_open(
                                                editor
                                                    .dataset
                                                    .as_ref()
                                                    .is_none_or(|data| data.rows.is_empty()),
                                            )
                                            .show(ui, |ui| {
                                                ui.label(t(ui, "variable.literal"));
                                                ui.horizontal(|ui| {
                                                    for (delimiter, label) in [
                                                        ('\t', t(ui, "variable.tab")),
                                                        (',', t(ui, "variable.comma")),
                                                        (';', t(ui, "variable.semicolon")),
                                                    ] {
                                                        if ui
                                                            .radio_value(
                                                                &mut editor.delimiter,
                                                                delimiter,
                                                                label,
                                                            )
                                                            .changed()
                                                        {
                                                            editor.parsed_literal = None;
                                                            editor.mark_changed();
                                                        }
                                                    }
                                                });
                                                let raw_changed = form_controls::bounded_multiline(
                                                    ui,
                                                    "variable-raw-import-scroll",
                                                    150.,
                                                    egui::TextEdit::multiline(&mut editor.raw_data)
                                                        .id_salt("variable-raw-import-text")
                                                        .desired_rows(7)
                                                        .desired_width(f32::INFINITY),
                                                ).changed();
                                                if raw_changed {
                                                    editor.parsed_literal = None;
                                                    editor.mark_changed();
                                                }
                                                ui.horizontal(|ui| {

                                                    if ui.button(t(ui, "variable.read")).clicked() {
                                                        review_text=true;
                                                    }
                                                });
                                            });

                                        }
                                        if let Some(dataset) = &editor.dataset {
                                            ui.separator();
                                            ui.strong(localization::text_with(
                                                ctx,
                                                "variable.data_summary",
                                                &[
                                                    ("fields", dataset.fields.len().to_string()),
                                                    ("rows", dataset.rows.len().to_string()),
                                                ],
                                            ));
                                            ui.horizontal(|ui| {
                                                ui.label(t(ui, "variable.quantity_field"));
                                                egui::ComboBox::from_id_salt(
                                                    "variable-quantity-field",
                                                )
                                                .selected_text(
                                                    editor
                                                        .quantity_field
                                                        .as_ref()
                                                        .and_then(|id| {
                                                            dataset
                                                                .fields
                                                                .iter()
                                                                .find(|field| &field.id == id)
                                                        })
                                                        .map(|field| field.label.as_str())
                                                        .unwrap_or(&t(
                                                            ui,
                                                            if editor.quantity_field.is_some() {
                                                                "variable.choose_field"
                                                            } else {
                                                                "variable.disabled"
                                                            },
                                                        )),
                                                )
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut editor.quantity_field,
                                                        None,
                                                        t(ui, "variable.disabled"),
                                                    );
                                                    for field in &dataset.fields {
                                                        ui.selectable_value(
                                                            &mut editor.quantity_field,
                                                            Some(field.id.clone()),
                                                            &field.label,
                                                        );
                                                    }
                                                });
                                            });
                                            if editor.input.mode==super::input::Mode::Sequence {
                                            egui::CollapsingHeader::new(t(ui,"variable.serials")).default_open(true).show(ui, |ui| {
                                                egui::ComboBox::from_id_salt(
                                                    "variable-serial-field",
                                                )
                                                .selected_text(
                                                    editor
                                                        .serial_field
                                                        .as_ref()
                                                        .and_then(|id| {
                                                            dataset
                                                                .fields
                                                                .iter()
                                                                .find(|field| &field.id == id)
                                                        })
                                                        .map(|field| field.label.as_str())
                                                        .unwrap_or(&t(ui, "variable.choose_field")),
                                                )
                                                .show_ui(ui, |ui| {
                                                    for field in &dataset.fields {
                                                        ui.selectable_value(
                                                            &mut editor.serial_field,
                                                            Some(field.id.clone()),
                                                            &field.label,
                                                        );
                                                    }
                                                });
                                                egui::Grid::new("variable-serial-grid")
                                                    .num_columns(2)
                                                    .show(ui, |ui| {
                                                        ui.label(t(ui, "variable.start"));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut editor.serial_start,
                                                            ),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                        ui.label(t(ui, "variable.step"));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut editor.serial_step,
                                                            ),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                        ui.label(t(ui, "variable.count"));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut editor.serial_count,
                                                            )
                                                            .range(0..=100_000),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                        ui.label(t(ui, "variable.digits"));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut editor.serial_digits,
                                                            )
                                                            .range(0..=32),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                        ui.label(t(ui, "variable.prefix"));
                                                        ui.text_edit_singleline(
                                                            &mut editor.serial_prefix,
                                                        );
                                                        ui.end_row();
                                                        ui.label(t(ui, "variable.suffix"));
                                                        ui.text_edit_singleline(
                                                            &mut editor.serial_suffix,
                                                        );
                                                        ui.end_row();
                                                    });
                                                let last=editor.serial_count.checked_sub(1).and_then(|offset|i64::try_from(offset).ok()).and_then(|offset|editor.serial_step.checked_mul(offset)).and_then(|offset|editor.serial_start.checked_add(offset));
                                                if let Some(last)=last {
                                                    let start=crate::variable_text::serial_values(editor.serial_start,0,1,editor.serial_digits,&editor.serial_prefix,&editor.serial_suffix);
                                                    let end=crate::variable_text::serial_values(last,0,1,editor.serial_digits,&editor.serial_prefix,&editor.serial_suffix);
                                                    if let (Ok(start),Ok(end))=(start,end){ui.add(egui::Label::new(format!("{} → {}",start[0],end[0])).truncate());}
                                                }
                                                generate_serials |= ui.add_enabled(editor.serial_field.as_ref().is_some_and(|id|dataset.fields.iter().any(|field|&field.id==id)),egui::Button::new(t(ui,"variable.generate_serials"))).clicked();
                                            });
                                        }

                                            }

                                        });
                                    }
                                    3 => {
                                        let review=super::workflow::review_controls(ui,editor);
                                        check_all |= review.0;
                                        save_data |= review.1;
                                        save_terminal |= review.1;
                                    }
                                    _ => {
                                        if editor.dataset.is_some() {
                                            ui.horizontal(|ui| {
                                                ui.radio_value(
                                                    &mut editor.layout.mode,
                                                    DestinationMode::Page,
                                                    t(ui, "variable.one_page"),
                                                );
                                                ui.radio_value(
                                                    &mut editor.layout.mode,
                                                    DestinationMode::Matrix,
                                                    t(ui, "variable.matrix"),
                                                );
                                            });
                                            egui::Grid::new("variable-page-size")
                                                .num_columns(2)
                                                .show(ui, |ui| {
                                                    for (key, value) in [
                                                        "variable.page_width",
                                                        "variable.page_height",
                                                    ]
                                                    .into_iter()
                                                    .zip(editor.layout.page_size_mm.iter_mut())
                                                    {
                                                        ui.label(t(ui, key));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(value)
                                                                .range(1.0..=100_000.0)
                                                                .suffix(" mm"),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                    }
                                                });
                                            if editor.layout.mode == DestinationMode::Matrix {
                                                ui.horizontal(|ui| {
                                                    ui.label(t(ui, "variable.columns"));
                                                    form_controls::numeric_field(
                                                        ui,
                                                        crate::app::numeric_stepper::DragValue::new(
                                                            &mut editor.layout.columns,
                                                        )
                                                        .range(1..=100),
                                                        120.,
                                                    );
                                                    ui.label(t(ui, "variable.rows"));
                                                    form_controls::numeric_field(
                                                        ui,
                                                        crate::app::numeric_stepper::DragValue::new(
                                                            &mut editor.layout.rows,
                                                        )
                                                        .range(1..=100),
                                                        120.,
                                                    );
                                                });
                                                ui.horizontal(|ui| {
                                                    ui.radio_value(
                                                        &mut editor.layout.order,
                                                        FillOrder::Rows,
                                                        t(ui, "variable.rows_first"),
                                                    );
                                                    ui.radio_value(
                                                        &mut editor.layout.order,
                                                        FillOrder::Columns,
                                                        t(ui, "variable.columns_first"),
                                                    );
                                                });
                                                egui::Grid::new("variable-layout-spacing")
                                                    .num_columns(2)
                                                    .show(ui, |ui| {
                                                        ui.label(t(ui, "variable.gap_x"));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut editor.layout.gap_mm[0],
                                                            )
                                                            .range(0.0..=10_000.0)
                                                            .suffix(" mm"),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                        ui.label(t(ui, "variable.gap_y"));
                                                        form_controls::numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut editor.layout.gap_mm[1],
                                                            )
                                                            .range(0.0..=10_000.0)
                                                            .suffix(" mm"),
                                                            120.,
                                                        );
                                                        ui.end_row();
                                                    });
                                            }
                                            ui.label(t(ui,if editor.layout.mode==DestinationMode::Matrix {"variable.flow.matrix_hint"} else {"variable.flow.page_hint"}));
                                            if editor.layout.mode==DestinationMode::Matrix {
                                            egui::Grid::new("variable-layout-margin")
                                                .num_columns(2)
                                                .show(ui, |ui| {
                                                    ui.label(t(ui, "variable.margin"));
                                                    form_controls::numeric_field(
                                                        ui,
                                                        crate::app::numeric_stepper::DragValue::new(
                                                            &mut editor.layout.margin_mm,
                                                        )
                                                        .range(0.0..=10_000.0)
                                                        .suffix(" mm"),
                                                        120.,
                                                    );
                                                    ui.end_row();
                                                });
                                            }
                                        if editor.saved_output != SavedOutput::None {
                                            ui.checkbox(&mut editor.relayout,t(ui,"variable.update.relayout"));
                                        }
                                        }
                                    }
                                });
                        },
                    );
                },
            );
            let divider = ui.allocate_response(Vec2::new(1., body_height), egui::Sense::hover());
            ui.painter().line_segment(
                [divider.rect.center_top(), divider.rect.center_bottom()],
                ui.visuals().widgets.inactive.bg_stroke,
            );
            let right_width = (width - left_width - 24.).max(180.);
            ui.allocate_ui_with_layout(
                Vec2::new(right_width, body_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(right_width);
                    let feedback_top = ui.cursor().top();
                    if let Some(error) = &editor.error {
                        egui::ScrollArea::vertical()
                            .id_salt("variable-validation-scroll")
                            .max_height(120.)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if let Some((row, field)) = &editor.required_error {
                                    let required_feedback = ui.colored_label(ui.visuals().error_fg_color, localization::text_with(
                                        ui.ctx(), "variable.required_value",
                                        &[("row", row.to_string()), ("field", field.clone())],
                                    ));
                                    #[cfg(test)]
                                    ui.ctx().data_mut(|data| data.insert_temp(egui::Id::new("variable-required-feedback"), required_feedback.rect));
                                    #[cfg(not(test))]
                                    let _ = required_feedback;
                                    if ui.button(t(ui, "variable.correct_cell")).clicked() {
                                        if let Some(column) = editor.dataset.as_ref().and_then(|data| data.fields.iter().position(|value| value.label == *field)) {
                                            editor.settings_page = 1;
                                            editor.input.mode=super::input::Mode::Table;
                                            editor.selected_data_row = row.saturating_sub(1);
                                            ui.ctx().data_mut(|data| data.insert_temp(
                                                egui::Id::new("variable-request-cell"),
                                                (row.saturating_sub(1), column),
                                            ));
                                        }
                                    }
                                } else {
                                    if let Some((row,target))=editor.target_error {
                                        let name=editor.sources.iter().find(|o|o.id==target).map(|o|o.name.clone()).unwrap_or_default();
                                        ui.colored_label(ui.visuals().error_fg_color,localization::text_with(ctx,"variable.flow.target_error", &[("row",(row+1).to_string()),("name",name)]));
                                        if ui.button(t(ui,"variable.flow.correct_target")).clicked(){editor.settings_page=0;editor.selected_data_row=row;editor.focused_target=Some(target);}
                                    }
                                    form_controls::error_details(ui, "variable.validation_error", error);
                                }
                            });
                        ui.add_space(8.);
                    }
                    if editor.job.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(t(ui, "variable.checking"));
                            if ui.button(t(ui, "variable.stop_preview")).clicked() {
                                editor.mark_changed();
                                editor.feedback = Some(t(ui, "variable.preview_stopped"));
                            }
                        });
                    }
                    if editor.input.job.is_some() {
                        ui.horizontal(|ui| {ui.spinner();ui.label(t(ui,"variable.flow.input_busy"));
                            if ui.button(t(ui,"variable.flow.stop")).clicked() {editor.invalidate_input();editor.input.due=None;}
                        });
                    }
                    if editor.result.is_none() {
                        if let Some(error)=editor.sample.error.clone().filter(|_|editor.error.is_none()) {
                            if let Some((row,field))=&error.required {
                                ui.colored_label(ui.visuals().error_fg_color,localization::text_with(ctx,"variable.required_value", &[("row",row.to_string()),("field",field.clone())]));
                            } else {form_controls::error_details(ui,"variable.validation_error",&error.message);}
                            if let Some((row,target))=error.target {
                                if ui.button(t(ui,"variable.flow.correct_target")).clicked() {editor.settings_page=0;editor.selected_data_row=row;editor.focused_target=Some(target);}
                            }
                        }
                        if editor.job.is_none() && !editor.input.pending && editor.input.job.is_none() && editor.sample.busy() {
                            ui.horizontal(|ui| {ui.spinner();ui.label(t(ui,"variable.flow.sample_busy"));if ui.button(t(ui,"variable.flow.stop")).clicked(){editor.sample.stop();}});
                        }
                    }
                    let preview_body_height =
                        (body_height - (ui.cursor().top() - feedback_top)).max(100.);
                    egui::ScrollArea::vertical()
                        .id_salt("variable-preview-scroll")
                        .max_height(preview_body_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.heading(t(ui, "variable.preview"));
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut editor.preview_pages,
                                    false,
                                    t(ui, "variable.item"),
                                );
                                ui.selectable_value(
                                    &mut editor.preview_pages,
                                    true,
                                    t(ui, "variable.pages"),
                                );
                            });
                            let preview_height = (preview_body_height - 185.).max(80.);
                            if editor.preview_pages {
                                super::page_preview::show(ui, editor, preview_height);
                            } else {
                                let (response, painter) = ui.allocate_painter(
                                    Vec2::new(ui.available_width(), preview_height),
                                    egui::Sense::click(),
                                );
                                let picked=paint_item(&painter, response.rect, editor, if response.clicked(){response.interact_pointer_pos()}else{None});
                                if let Some(id)=picked {editor.focused_target=Some(id);editor.settings_page=0;}
                            }
                            let current_count = editor.result.as_ref().map(|result| result.items.len());
                            let count = current_count.unwrap_or(editor.last_preview_count);
                            let button_font = egui::TextStyle::Button.resolve(ui.style());
                            let arrow_height = ["‹", "›"].into_iter().map(|glyph| {
                                ui.painter().layout_no_wrap(glyph.into(),button_font.clone(),ui.visuals().text_color()).size().y
                            }).fold(0.,f32::max);
                            let navigation_height = (arrow_height+2.*ui.spacing().button_padding.y)
                                .max(ui.spacing().interact_size.y).max(ui.text_style_height(&egui::TextStyle::Body)).ceil();
                            ui.allocate_ui_with_layout(
                                Vec2::new(ui.available_width(),navigation_height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_min_height(navigation_height);
                                    if !editor.preview_pages && current_count.is_none() {
                                        let selected_before=editor.selected_data_row;
                                        if let Some(data)=&editor.dataset {
                                            let total=data.rows.len();
                                            if total>0 {item_navigation(ui,&mut editor.selected_data_row,total);}
                                        }
                                        if selected_before!=editor.selected_data_row {editor.sample.invalidate();}
                                    } else if !editor.preview_pages && count>0 {
                                        ui.add_enabled_ui(current_count.is_some(), |ui| {
                                            item_navigation(ui,&mut editor.preview_row,count);
                                            if let Some(item)=editor.result.as_ref().and_then(|batch|batch.items.get(editor.preview_row)) {editor.selected_data_row=item.row_index.saturating_sub(1);}
                                        });
                                    }
                                },
                            );
                            let status_height = ui.text_style_height(&egui::TextStyle::Body).max(24.);
                            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(),status_height),egui::Layout::top_down(egui::Align::Min),|ui| {
                                ui.set_min_height(status_height);
                                if let Some(result) = editor.result.as_ref().filter(|_| editor.preview_pages) {
                                    ui.label(page_summary(ctx, result.items.len(), result.pages.len()));
                                } else if let Some(count) = current_count {
                                    ui.label(localization::counted(ctx, "variable.ready", count));
                                } else if editor.sample.blank {ui.label(t(ui,"variable.flow.blank_row"));
                                } else if editor.sample.fresh {
                                    ui.label(t(ui,"variable.flow.sample"));
                                } else if editor.sample.item.is_some() || editor.last_preview.is_some() {
                                    ui.label(t(ui,"variable.flow.sample_stale"));
                                } else {ui.label(t(ui,"variable.flow.show_source"));}
                            });
                            let update = ui.add_enabled(editor.source_refresh_job.is_none() && !editor.input.pending && editor.input.job.is_none(), egui::Button::new(t(ui,"variable.flow.check_all")));
                            #[cfg(test)]
                            ctx.data_mut(|data|data.insert_temp(egui::Id::new("variable-update-button"),update.rect));
                            if update.clicked() {
                                check_all = true;
                                editor.settings_page = 3;
                            }
                            if editor.result.as_ref().is_some_and(|result|std::sync::Arc::strong_count(result)>1) {
                                ui.label(t(ui,"variable.update.stopping"));
                                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                            }
                            if let Some(feedback) = &editor.feedback {
                                ui.label(feedback);
                            }
                            if editor.save_job.is_some() {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(t(ui, "variable.saving"));
                                });
                            }
                        });
                },
            );
        });
        let final_page=editor.settings_page==3;
        let count=editor.result.as_ref().map_or(0,|result|result.items.len());
        let next_label=if final_page {
            if editor.publication_mode==PublicationMode::ReviewReplace {t(ui,"variable.flow.update_series")}
            else {localization::counted(ctx, "variable.flow.create", count)}
        } else {t(ui,"variable.flow.continue")};
        let reason=t(ui,if editor.input.pending {"variable.flow.pending_input"}else{"variable.flow.not_checked"});
        let eligible=if final_page {editor.can_publish_guided()} else {!editor.expired && !editor.input.pending && editor.input.job.is_none()};
        let navigation=footer.guided(ui,editor.settings_page!=1,&next_label,eligible,&reason);
        cancel=navigation.0;
        if navigation.1 {editor.settings_page=match editor.settings_page {0=>1,2=>0,3=>2,_=>1};}
        if navigation.2 {
            if final_page {apply=true;} else {editor.settings_page=match editor.settings_page {1=>0,0=>2,_=>3};}
        }
        if editor.settings_page==3 && page_before!=3 && editor.reviewed_generation!=Some(editor.generation) {check_all=true;}

    });
    cancel |= modal.should_close() || ctx.input(|input| input.key_pressed(Key::Escape));
    Actions {
        apply,
        cancel,
        load_file,
        review_text,
        load_saved,
        detach_saved,
        generate_serials,
        save_data,
        refresh_source,
        stop_refresh,
        use_list,
        check_all,
        save_terminal,
    }
}

#[derive(Clone)]
struct FocusedCell {
    widget: egui::Id,
    row_id: String,
    column: usize,
}

fn page_summary(ctx: &egui::Context, items: usize, pages: usize) -> String {
    localization::text_with(
        ctx,
        "variable.pages_summary",
        &[
            (
                "items",
                localization::counted(ctx, "variable.footprints", items),
            ),
            (
                "pages",
                localization::counted(ctx, "variable.page_count", pages),
            ),
        ],
    )
}

fn remember_cell(ctx: &egui::Context, response: &egui::Response, row_id: &str, column: usize) {
    if response.has_focus() {
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("variable-focused-cell"),
                FocusedCell {
                    widget: response.id,
                    row_id: row_id.into(),
                    column,
                },
            )
        });
    }
}

fn take_table_paste(ctx: &egui::Context) -> Option<(String, usize, String)> {
    let cell =
        ctx.data_mut(|data| data.get_temp::<FocusedCell>(egui::Id::new("variable-focused-cell")))?;
    if !ctx.memory(|memory| memory.has_focus(cell.widget)) {
        return None;
    }
    ctx.input_mut(|input| {
        let index = input.events.iter().position(|event| {
            matches!(event,
                egui::Event::Paste(text) if text.contains(['\t', '\n', '\r'])
            )
        })?;
        let egui::Event::Paste(text) = input.events.remove(index) else {
            return None;
        };
        Some((cell.row_id, cell.column, text))
    })
}

fn item_navigation(ui: &mut egui::Ui, index: &mut usize, count: usize) {
    *index = (*index).min(count.saturating_sub(1));
    ui.horizontal(|ui| {
        if form_controls::describe_button(
            ui.add_enabled(*index > 0, egui::Button::new("‹")),
            t(ui, "variable.previous_item"),
        )
        .clicked()
        {
            *index -= 1;
        }
        ui.label(localization::text_with(
            ui.ctx(),
            "variable.item_position",
            &[
                ("current", (*index + 1).to_string()),
                ("total", count.to_string()),
            ],
        ));
        if form_controls::describe_button(
            ui.add_enabled(*index + 1 < count, egui::Button::new("›")),
            t(ui, "variable.next_item"),
        )
        .clicked()
        {
            *index += 1;
        }
        let mut one_based = *index + 1;
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = ui.available_width().clamp(40., 100.);
            if ui
                .add(egui::Slider::new(&mut one_based, 1..=count).show_value(false))
                .changed()
            {
                *index = one_based - 1;
            }
        });
    });
}

fn literal_cell(
    ui: &mut egui::Ui,
    value: &mut String,
    size: [f32; 2],
    id: egui::Id,
) -> (egui::Response, Option<String>) {
    let original = std::mem::take(value);
    let mut buffer = std::borrow::Cow::Borrowed(original.as_str());
    let response = if size[1] > 30. {
        ui.allocate_ui_with_layout(
            Vec2::new(size[0], size[1]),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(size[0]);
                egui::ScrollArea::vertical()
                    .id_salt(id.with("literal-scroll"))
                    .max_height(size[1])
                    .min_scrolled_height(size[1])
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut buffer)
                                .id_salt(id)
                                .desired_rows(2)
                                .desired_width(size[0]),
                        )
                    })
                    .inner
            },
        )
        .inner
    } else {
        ui.add_sized(size, egui::TextEdit::singleline(&mut buffer).id_salt(id))
    };
    match buffer {
        std::borrow::Cow::Owned(edited) if edited != original => {
            *value = edited;
            (response, Some(original))
        }
        _ => {
            *value = original;
            (response, None)
        }
    }
}

fn record_change(
    history: &mut super::data_history::History,
    data: &mut Dataset,
    change: super::data_history::Change,
    error: &mut Option<String>,
) -> bool {
    match history.record(change, data) {
        Ok(()) => true,
        Err(failure) => {
            *error = Some(failure);
            false
        }
    }
}

fn field_controls(
    ui: &mut egui::Ui,
    data: &mut Dataset,
    draft: &mut FieldDraft,
    history: &mut super::data_history::History,
    error: &mut Option<String>,
) -> bool {
    let mut changed = false;
    ui.group(|ui| {
        ui.strong(t(ui, "variable.fields"));
        let previous = draft.selected.clone();
        egui::ComboBox::from_id_salt("variable-edit-field")
            .selected_text(
                draft
                    .selected
                    .as_ref()
                    .and_then(|id| data.fields.iter().find(|field| &field.id == id))
                    .map(|field| field.label.clone())
                    .unwrap_or_else(|| t(ui, "variable.new_field")),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut draft.selected, None, t(ui, "variable.new_field"));
                for field in &data.fields {
                    ui.selectable_value(&mut draft.selected, Some(field.id.clone()), &field.label);
                }
            });
        if previous != draft.selected {
            draft.label = draft
                .selected
                .as_ref()
                .and_then(|id| data.fields.iter().find(|field| &field.id == id))
                .map(|field| field.label.clone())
                .unwrap_or_default();
        }
        ui.horizontal(|ui| {
            ui.label(t(ui, "variable.field_name"));
            ui.add(egui::TextEdit::singleline(&mut draft.label).desired_width(180.));
            if ui.button(t(ui, "variable.save_field")).clicked() {
                match super::data_fields::edit(data, draft.selected.as_deref(), &draft.label) {
                    Ok(Some(change)) => {
                        changed = record_change(history, data, change, error);
                        if changed {
                            draft.open = false;
                        }
                    }
                    Ok(None) => draft.open = false,
                    Err(failure) => *error = Some(failure),
                }
            }
        });
    });
    changed
}

fn readonly_data_table(ui: &mut egui::Ui, data: &Dataset) {
    ui.label(t(ui, "variable.flow.input_busy"));
    egui::ScrollArea::both()
        .id_salt("variable-input-snapshot")
        .max_height(280.)
        .show_rows(ui, 28., data.rows.len(), |ui, range| {
            for index in range {
                ui.horizontal(|ui| {
                    ui.label((index + 1).to_string());
                    for value in &data.rows[index].values {
                        ui.add_sized([150., 28.], egui::Label::new(value).truncate());
                    }
                });
            }
        });
}

fn data_table(
    ui: &mut egui::Ui,
    dataset: &mut Dataset,
    selected: &mut usize,
    error: &mut Option<String>,
    history: &mut super::data_history::History,
    fields: &mut FieldDraft,
    entry: (&mut bool, &mut Option<crate::variable_text::Row>),
) -> bool {
    let (multiline, tail) = entry;
    let mut changed = false;
    if let Err(failure) = super::sheet::ensure_tail(dataset, tail) {
        *error = Some(failure);
    }

    let focused = ui
        .ctx()
        .data_mut(|data| data.get_temp::<FocusedCell>(egui::Id::new("variable-focused-cell")));
    if !focused.is_some_and(|cell| ui.ctx().memory(|memory| memory.has_focus(cell.widget))) {
        history.seal_typing();
    }
    if let Some((row_id, column, text)) = take_table_paste(ui.ctx()) {
        if let Some(row) = dataset
            .rows
            .iter()
            .position(|row| row.id == row_id)
            .or_else(|| {
                tail.as_ref()
                    .filter(|row| row.id == row_id)
                    .map(|_| dataset.rows.len())
            })
        {
            match super::table_paste::paste_recorded(dataset, row, column, &text) {
                Ok(Some(change)) => {
                    changed |= record_change(history, dataset, change, error);
                    *selected = row;
                    // Inspect only the pasted range; row separators alone do not
                    // imply literal multiline values inside a cell.
                    *multiline |= dataset
                        .rows
                        .iter()
                        .skip(row)
                        .take(text.lines().count() + 1)
                        .any(|row| row.values.iter().any(|value| value.contains('\n')));
                }
                Ok(None) => {}
                Err(failure) => *error = Some(failure),
            }
        }
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                *selected < dataset.rows.len(),
                egui::Button::new(t(ui, "variable.remove_row")),
            )
            .clicked()
        {
            let index = (*selected).min(dataset.rows.len() - 1);
            let row = dataset.rows.remove(index);
            *selected = (*selected).min(dataset.rows.len().saturating_sub(1));
            changed |= record_change(
                history,
                dataset,
                super::data_history::Change::RemovedRow { index, row },
                error,
            );
        }
        if ui.button(t(ui, "variable.fields")).clicked() {
            fields.open = !fields.open;
        }
        if ui
            .add_enabled(
                history.available(),
                egui::Button::new(t(ui, "variable.undo_draft")),
            )
            .clicked()
        {
            changed |= history.undo(dataset);
            *multiline |= dataset_has_multiline(dataset);
            if let Some(id) = &fields.selected {
                if let Some(field) = dataset.fields.iter().find(|field| &field.id == id) {
                    fields.label = field.label.clone();
                } else {
                    fields.selected = None;
                    fields.label.clear();
                }
            }
            *selected = (*selected).min(dataset.rows.len().saturating_sub(1));
        }
        let old = dataset.quantities;
        if ui
            .checkbox(&mut dataset.quantities, t(ui, "variable.quantity"))
            .changed()
        {
            changed |= record_change(
                history,
                dataset,
                super::data_history::Change::Quantities(old),
                error,
            );
        }
    });
    if fields.open {
        changed |= field_controls(ui, dataset, fields, history, error);
    }

    if let Err(failure) = super::sheet::ensure_tail(dataset, tail) {
        *error = Some(failure);
    }
    if let Some(cell) = ui
        .ctx()
        .data_mut(|data| data.get_temp::<FocusedCell>(egui::Id::new("variable-focused-cell")))
    {
        if ui.ctx().memory(|memory| memory.has_focus(cell.widget)) {
            let row = dataset
                .rows
                .iter()
                .position(|row| row.id == cell.row_id)
                .or_else(|| {
                    tail.as_ref()
                        .filter(|row| row.id == cell.row_id)
                        .map(|_| dataset.rows.len())
                });
            let direction = ui.input_mut(|input| {
                let shift = input.modifiers.shift;
                let modifiers = if shift {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                };
                if input.consume_key(modifiers, egui::Key::Tab) {
                    Some(if shift {
                        super::sheet::Direction::Previous
                    } else {
                        super::sheet::Direction::Next
                    })
                } else if !*multiline && input.consume_key(modifiers, egui::Key::Enter) {
                    Some(if shift {
                        super::sheet::Direction::Up
                    } else {
                        super::sheet::Direction::Down
                    })
                } else if !*multiline
                    && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                {
                    Some(super::sheet::Direction::Down)
                } else if !*multiline
                    && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                {
                    Some(super::sheet::Direction::Up)
                } else {
                    None
                }
            });
            if let (Some(row), Some(direction)) = (row, direction) {
                let target = super::sheet::next_cell(
                    row,
                    cell.column,
                    dataset.fields.len() + usize::from(dataset.quantities),
                    dataset
                        .rows
                        .len()
                        .saturating_sub(usize::from(tail.is_none())),
                    direction,
                );
                history.seal_typing();
                *selected = target.0;
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new("variable-request-cell"), target)
                });
            }
        }
    }
    let mut pending_changes = Vec::new();
    let mut tail_column = None;
    let stored_rows = dataset.rows.len();
    let displayed_rows = stored_rows + usize::from(tail.is_some());
    let requested_cell = ui.ctx().data_mut(|data| {
        data.remove_temp::<(usize, usize)>(egui::Id::new("variable-request-cell"))
    });
    let row_height = if *multiline { 48. } else { 28. };
    let gap = ui.spacing().item_spacing.x;
    let reserved = 52. + 42. + if dataset.quantities { 80. } else { 0. };
    let gaps = (dataset.fields.len() + 1 + usize::from(dataset.quantities)) as f32 * gap;
    let usable = ui.available_width() - ui.spacing().scroll.bar_width - 2. * gap;
    let cell_width = ((usable - reserved - gaps) / dataset.fields.len().max(1) as f32).max(150.);
    let total_width = reserved + gaps + dataset.fields.len() as f32 * cell_width;
    egui::ScrollArea::horizontal()
        .id_salt("variable-table-horizontal")
        .max_height(350.)
        .show(ui, |ui| {
            ui.set_min_width(total_width);
            let mut renames = Vec::<(usize, String)>::new();
            ui.horizontal(|ui| {
                ui.add_sized([52., row_height], egui::Label::new("#"));
                ui.add_sized(
                    [42., row_height],
                    egui::Label::new(t(ui, "variable.include")),
                );
                for (index, field) in dataset.fields.iter_mut().enumerate() {
                    let (_, old) = literal_cell(
                        ui,
                        &mut field.label,
                        [cell_width, row_height],
                        ui.id().with(("variable-header", &field.id)),
                    );
                    if let Some(old) = old {
                        renames.push((index, old));
                    }
                }
                if dataset.quantities {
                    ui.add_sized(
                        [80., row_height],
                        egui::Label::new(t(ui, "variable.quantity")),
                    );
                }
            });
            for (index, old) in renames {
                let name = std::mem::replace(&mut dataset.fields[index].label, old);
                let id = dataset.fields[index].id.clone();
                match super::data_fields::edit(dataset, Some(&id), &name) {
                    Ok(Some(change)) => changed |= record_change(history, dataset, change, error),
                    Ok(None) => {}
                    Err(failure) => *error = Some(failure),
                }
            }
            let mut row_scroll = egui::ScrollArea::vertical().id_salt("variable-table-rows");
            if let Some((row, _)) = requested_cell {
                row_scroll = row_scroll.vertical_scroll_offset(
                    row as f32 * (row_height + ui.spacing().item_spacing.y),
                );
            }
            row_scroll
                .max_height(280.)
                .auto_shrink([false, false])
                .show_rows(ui, row_height, displayed_rows, |ui, range| {
                    #[cfg(test)]
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(egui::Id::new("variable-visible-rows"), range.len())
                    });
                    for index in range {
                        let is_tail = index == stored_rows;
                        let row = if is_tail {
                            tail.as_mut().unwrap()
                        } else {
                            &mut dataset.rows[index]
                        };
                        ui.push_id(&row.id, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_sized(
                                        [52., row_height],
                                        egui::SelectableLabel::new(
                                            *selected == index,
                                            (index + 1).to_string(),
                                        ),
                                    )
                                    .clicked()
                                {
                                    *selected = index;
                                }
                                let included = row.included;
                                if ui
                                    .add_enabled_ui(!is_tail, |ui| {
                                        ui.add_sized(
                                            [42., row_height],
                                            egui::Checkbox::without_text(&mut row.included),
                                        )
                                    })
                                    .inner
                                    .changed()
                                {
                                    pending_changes.push(super::data_history::Change::Included {
                                        row: index,
                                        value: included,
                                    });
                                }
                                for (column, value) in row.values.iter_mut().enumerate() {
                                    let (response, original) = literal_cell(
                                        ui,
                                        value,
                                        [cell_width, row_height],
                                        egui::Id::new(("literal-cell", column)),
                                    );
                                    if requested_cell == Some((index, column)) {
                                        response.request_focus();
                                        response.scroll_to_me(Some(egui::Align::Center));
                                    }
                                    remember_cell(ui.ctx(), &response, &row.id, column);
                                    if let Some(original) = original {
                                        *multiline |= value.contains('\n');
                                        if is_tail {
                                            tail_column = Some(column);
                                        } else {
                                            pending_changes.push(
                                                super::data_history::Change::Cell {
                                                    row: index,
                                                    column,
                                                    value: original,
                                                },
                                            );
                                        }
                                    }
                                }
                                if dataset.quantities {
                                    let (response, original) = literal_cell(
                                        ui,
                                        &mut row.quantity,
                                        [80., 28.],
                                        egui::Id::new("literal-quantity"),
                                    );
                                    if requested_cell == Some((index, dataset.fields.len())) {
                                        response.request_focus();
                                        response.scroll_to_me(Some(egui::Align::Center));
                                    }
                                    if let Some(original) = original {
                                        if !is_tail {
                                            pending_changes.push(
                                                super::data_history::Change::Cell {
                                                    row: index,
                                                    column: dataset.fields.len(),
                                                    value: original,
                                                },
                                            );
                                        }
                                    }
                                    remember_cell(
                                        ui.ctx(),
                                        &response,
                                        &row.id,
                                        dataset.fields.len(),
                                    );
                                }
                            });
                        });
                    }
                });
        });
    for change in pending_changes {
        changed |= record_change(history, dataset, change, error);
    }
    if let Some(column) = tail_column {
        match super::sheet::promote(dataset, tail, history, column) {
            Ok(added) => {
                changed |= added;
                if added {
                    *selected = dataset.rows.len() - 1;
                }
            }
            Err(failure) => *error = Some(failure),
        }
    }
    changed
}

fn preview_point(
    point: kurbo::Point,
    bounds: [f64; 4],
    origin: egui::Pos2,
    scale: f64,
) -> egui::Pos2 {
    // Source/page coordinates increase downward, exactly as the main canvas.
    origin
        + egui::vec2(
            ((point.x - bounds[0]) * scale) as f32,
            ((point.y - bounds[1]) * scale) as f32,
        )
}

fn paint_item(
    painter: &egui::Painter,
    rect: egui::Rect,
    editor: &VariableTextEditor,
    pointer: Option<egui::Pos2>,
) -> Option<u64> {
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(rect, 2., Color32::WHITE);
    if editor.sample.blank && editor.result.is_none() {
        return None;
    }
    let item = editor
        .result
        .as_ref()
        .and_then(|result| result.items.get(editor.preview_row))
        .or(editor.sample.item.as_ref())
        .or(editor.last_preview.as_ref());
    let objects = item.map_or(editor.sources.as_slice(), PreparedItem::objects);
    let bounds = if let Some(item) = item {
        item.bounds
    } else {
        let bounds = objects
            .iter()
            .map(Object::bounds)
            .reduce(|a, b| a.union(b))?;
        [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
    };
    let [x0, y0, x1, y1] = bounds;
    let scale = ((rect.width() - 32.) as f64 / (x1 - x0).max(0.001))
        .min((rect.height() - 32.) as f64 / (y1 - y0).max(0.001));
    let origin = rect.center()
        - egui::vec2(
            ((x1 - x0) * scale / 2.) as f32,
            ((y1 - y0) * scale / 2.) as f32,
        );
    let map = |p: kurbo::Point| preview_point(p, bounds, origin, scale);
    let mut picked = None;
    for object in objects {
        let object_bounds = object.bounds();
        let target_rect = egui::Rect::from_two_pos(
            map(kurbo::Point::new(object_bounds.x0, object_bounds.y0)),
            map(kurbo::Point::new(object_bounds.x1, object_bounds.y1)),
        );
        if pointer.is_some_and(|point| target_rect.expand(3.).contains(point))
            && is_bindable(object)
        {
            picked = Some(object.id);
        }
        if editor.focused_target == Some(object.id) {
            painter.rect_stroke(
                target_rect.expand(3.),
                0.,
                egui::Stroke::new(1., CREATE_ORANGE),
                egui::StrokeKind::Outside,
            );
        }

        if let Some(binding) = editor
            .bindings
            .iter()
            .find(|b| b.source_object_id == object.id && b.width_mm > 0. && b.height_mm > 0.)
        {
            let local = kurbo::Rect::from_origin_size(
                (object.origin[0], object.origin[1]),
                (binding.width_mm, binding.height_mm),
            );
            let world = object.placement.map_bounds(local);
            painter.rect_stroke(
                egui::Rect::from_two_pos(
                    map(world.origin()),
                    map(kurbo::Point::new(world.x1, world.y1)),
                ),
                0.,
                egui::Stroke::new(1., CREATE_ORANGE),
                egui::StrokeKind::Inside,
            );
        }
        let path = object.path();
        let mut previous = None;
        let mut first = None;
        let color = Color32::from_rgb(object.color[0], object.color[1], object.color[2]);
        kurbo::flatten(
            path.elements().iter().copied(),
            0.35 / scale.max(0.001),
            |element| match element {
                PathEl::MoveTo(p) => {
                    previous = Some(p);
                    first = Some(p);
                }
                PathEl::LineTo(p) => {
                    if let Some(a) = previous {
                        painter.line_segment([map(a), map(p)], egui::Stroke::new(1.2, color));
                    }
                    previous = Some(p);
                }
                PathEl::ClosePath => {
                    if let (Some(a), Some(b)) = (previous, first) {
                        painter.line_segment([map(a), map(b)], egui::Stroke::new(1.2, color));
                    }
                    previous = first;
                }
                _ => {}
            },
        );
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_counts_footprints_and_pages_independently() {
        let ctx = egui::Context::default();
        for (locale, items, pages) in [
            (
                localization::UiLocale::English,
                ["0 item footprints", "1 item footprint", "2 item footprints"],
                ["0 pages", "1 page", "2 pages"],
            ),
            (
                localization::UiLocale::Italian,
                ["0 ingombri", "1 ingombro", "2 ingombri"],
                ["0 pagine", "1 pagina", "2 pagine"],
            ),
        ] {
            localization::set_locale(&ctx, locale);
            for (i, item) in items.iter().enumerate() {
                for (j, page) in pages.iter().enumerate() {
                    assert_eq!(page_summary(&ctx, i, j), format!("{item} · {page}"));
                }
            }
        }
    }

    #[test]
    fn multiline_literal_cell_is_bounded_and_preserves_all_lines_and_allocation() {
        let ctx = egui::Context::default();
        let mut value = "Già\nCaffè 0007\n".repeat(100);
        let original = value.clone();
        let pointer = value.as_ptr();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let before = ui.cursor().top();
                    let (_, inverse) =
                        literal_cell(ui, &mut value, [250., 48.], egui::Id::new("multiline"));
                    let after = ui.cursor().top();
                    assert!(after - before <= 48. + ui.spacing().item_spacing.y + 0.1);
                    assert!(inverse.is_none());
                });
            });
            assert_eq!(value, original);
            assert_eq!(value.as_ptr(), pointer);
        }
    }

    #[test]
    fn idle_literal_widget_retains_string_allocation_without_an_inverse_copy() {
        let ctx = egui::Context::default();
        let mut value = "Caffè 0007".repeat(1000);
        let pointer = value.as_ptr();
        let capacity = value.capacity();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (_, inverse) =
                        literal_cell(ui, &mut value, [250., 28.], egui::Id::new("idle-literal"));
                    assert!(inverse.is_none());
                });
            });
            assert_eq!(value.as_ptr(), pointer);
            assert_eq!(value.capacity(), capacity);
        }
    }

    #[test]
    fn rectangular_paste_is_consumed_once_only_by_its_focused_cell() {
        let ctx = egui::Context::default();
        let widget = egui::Id::new("test-literal-cell");
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("variable-focused-cell"),
                FocusedCell {
                    widget,
                    row_id: "stable-row".into(),
                    column: 1,
                },
            )
        });
        ctx.memory_mut(|memory| memory.request_focus(widget));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Paste("0007\tCaffè\n0008\tGià".into())],
                ..Default::default()
            },
            |ctx| {
                let (row, column, text) = take_table_paste(ctx).unwrap();
                assert_eq!(
                    (row.as_str(), column, text.as_str()),
                    ("stable-row", 1, "0007\tCaffè\n0008\tGià")
                );
                assert!(take_table_paste(ctx).is_none());
            },
        );
        // The last table cell is remembered, but focus elsewhere must preserve paste.
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("raw-import")));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Paste("Name\nAnna".into())],
                ..Default::default()
            },
            |ctx| {
                assert!(take_table_paste(ctx).is_none());
                assert!(ctx.input(|input| matches!(&input.events[0], egui::Event::Paste(_))));
            },
        );
    }

    #[test]
    fn item_projection_matches_main_canvas_axis_orientation() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.zoom = 2.;
        studio.offset = egui::vec2(-20., -40.);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800., 600.));
        let bounds = [10., 20., 100., 60.];
        for point in [
            kurbo::Point::new(10., 20.),
            kurbo::Point::new(40., 30.),
            kurbo::Point::new(100., 60.),
        ] {
            assert_eq!(
                preview_point(point, bounds, egui::Pos2::ZERO, 2.),
                studio.screen([point.x, point.y], rect)
            );
        }
    }

    #[test]
    fn large_literal_table_only_builds_visible_rows_and_preserves_cells() {
        let mut raw = String::from("Name\tCode\n");
        for row in 0..10_000 {
            raw.push_str(&format!("Caffè {row}\t000{row}\n"));
        }
        let mut dataset = parse_delimited(&raw, '\t').unwrap();
        dataset.rows[0].included = false;
        dataset.quantities = true;
        dataset.rows[1].quantity = "003".into();
        let before = dataset.clone();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut selected = 0;
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                assert!(!data_table(
                                    ui,
                                    &mut dataset,
                                    &mut selected,
                                    &mut None,
                                    &mut super::super::data_history::History::default(),
                                    &mut FieldDraft::default(),
                                    (&mut false, &mut None)
                                ));
                            });
                        },
                    );
                }
                let visible = ctx
                    .data_mut(|data| data.get_temp::<usize>(egui::Id::new("variable-visible-rows")))
                    .unwrap();
                assert!(visible > 0 && visible < 32, "built {visible} rows");
                assert_eq!(dataset, before);
            }
        }
    }
}
