//! Exact list text belongs to the editor draft, never to processing geometry.
use super::*;

const MAX_TEXT_BYTES: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct ListInput {
    text: String,
    error: Option<calibration::CalibrationError>,
}

pub(super) struct SweepInputs {
    pub explicit: bool,
    pub horizontal: ListInput,
    pub vertical: ListInput,
    pub horizontal_range: RangeInput,
    pub vertical_range: RangeInput,
    pub algorithms: [bool; 6],
    mode_error: bool,
}

impl SweepInputs {
    pub fn from_config(config: &CalibrationConfig) -> Self {
        let nonuniform = |axis: &Sweep| {
            Sweep::linear(
                axis.parameter,
                axis.values[0],
                *axis.values.last().unwrap(),
                axis.values.len(),
            )
            .map_or(true, |linear| linear.values != axis.values)
        };
        Self {
            mode_error: false,
            explicit: config.kind != CalibrationKind::Dither && nonuniform(&config.horizontal)
                || config.vertical.as_ref().is_some_and(nonuniform),
            horizontal_range: RangeInput::from_axis(&config.horizontal),
            vertical_range: RangeInput::from_axis(
                config.vertical.as_ref().unwrap_or(&config.horizontal),
            ),
            algorithms: std::array::from_fn(|index| {
                config.horizontal.values.contains(&(index as f64))
            }),
            horizontal: ListInput::from_axis(&config.horizontal),
            vertical: config
                .vertical
                .as_ref()
                .map(ListInput::from_axis)
                .unwrap_or_default(),
        }
    }

    pub fn vertical_invalid(&self, config: &CalibrationConfig) -> bool {
        config.vertical.is_some()
            && if self.explicit {
                self.vertical.error.is_some()
            } else {
                self.vertical_range.error.is_some()
            }
    }

    pub fn invalid(&self, config: &CalibrationConfig) -> bool {
        let horizontal_invalid = if config.kind == CalibrationKind::Dither {
            !self.algorithms.iter().any(|selected| *selected)
        } else if self.explicit {
            self.horizontal.error.is_some()
        } else {
            self.horizontal_range.error.is_some()
        };
        horizontal_invalid || self.vertical_invalid(config)
    }

    pub fn algorithm_controls(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut CalibrationConfig,
    ) -> bool {
        let before = self.algorithms;
        super::super::form_controls::section(ui, "lab.algorithms");
        egui::Grid::new("calibration-algorithms")
            .num_columns(2)
            .show(ui, |ui| {
                for (index, selected) in self.algorithms.iter_mut().enumerate() {
                    ui.checkbox(selected, tr(ui.ctx(), algorithm_key(index)));
                    if index % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        if !self.algorithms.iter().any(|selected| *selected) {
            super::super::form_controls::error_details(ui, "lab.algorithms_required", "");
        } else if self.algorithms != before {
            self.adopt_algorithms(config);
        }
        self.algorithms != before
    }

    fn adopt_algorithms(&self, config: &mut CalibrationConfig) {
        let values: Vec<_> = self
            .algorithms
            .iter()
            .enumerate()
            .filter_map(|(index, selected)| selected.then_some(index as f64))
            .collect();
        if !values.is_empty() {
            config.horizontal = Sweep::explicit(AxisParameter::Algorithm, values)
                .expect("canonical algorithm subset");
        }
    }

    pub fn mode_control(&mut self, ui: &mut egui::Ui, config: &mut CalibrationConfig) -> bool {
        let mut requested = self.explicit;
        let changed = if ui
            .checkbox(&mut requested, tr(ui.ctx(), "lab.explicit_values"))
            .changed()
        {
            self.set_explicit(requested, config)
        } else {
            false
        };
        if self.mode_error {
            ui.weak(tr(ui.ctx(), "lab.range_requires_uniform"));
        }
        changed
    }

    fn set_explicit(&mut self, requested: bool, config: &mut CalibrationConfig) -> bool {
        self.mode_error = false;
        if requested == self.explicit || self.invalid(config) {
            return false;
        }
        if requested {
            self.explicit = true;
            self.horizontal = ListInput::from_axis(&config.horizontal);
            self.vertical = config
                .vertical
                .as_ref()
                .map(ListInput::from_axis)
                .unwrap_or_default();
            return false;
        }
        let linear = |axis: &Sweep| {
            Sweep::linear(
                axis.parameter,
                axis.values[0],
                *axis.values.last().unwrap(),
                axis.values.len(),
            )
        };
        match (
            if config.kind == CalibrationKind::Dither {
                Ok(config.horizontal.clone())
            } else {
                linear(&config.horizontal)
            },
            config.vertical.as_ref().map(linear).transpose(),
        ) {
            (Ok(horizontal), Ok(vertical)) => {
                // Range mode is only a representation change, never permission
                // to replace exact intermediate values with an interpolation.
                if horizontal != config.horizontal || vertical != config.vertical {
                    self.mode_error = true;
                    return false;
                }
                config.horizontal = horizontal;
                config.vertical = vertical;
                self.explicit = false;
                self.horizontal.error = None;
                self.vertical.error = None;
                self.horizontal_range = RangeInput::from_axis(&config.horizontal);
                self.vertical_range =
                    RangeInput::from_axis(config.vertical.as_ref().unwrap_or(&config.horizontal));
            }
            (horizontal, vertical) => {
                self.horizontal.error = horizontal.err();
                self.vertical.error = vertical.err();
            }
        }
        true
    }
}

pub(super) fn algorithm_key(index: usize) -> &'static str {
    match index {
        0 => "lab.algorithm.grayscale",
        1 => "image.editor.dither.threshold",
        2 => "image.editor.dither.ordered",
        3 => "image.editor.dither.floyd_steinberg",
        4 => "image.editor.dither.atkinson",
        _ => "image.editor.dither.stucki",
    }
}

pub(super) struct RangeInput {
    pub parameter: AxisParameter,
    pub minimum: f64,
    pub maximum: f64,
    pub count: usize,
    pub error: Option<calibration::CalibrationError>,
}

impl RangeInput {
    pub fn from_axis(axis: &Sweep) -> Self {
        Self {
            parameter: axis.parameter,
            minimum: axis.values[0],
            maximum: *axis.values.last().unwrap(),
            count: axis.values.len(),
            error: None,
        }
    }

    pub fn adopt(&mut self, axis: &mut Sweep) {
        match Sweep::linear(self.parameter, self.minimum, self.maximum, self.count) {
            Ok(candidate) => {
                *axis = candidate;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

impl ListInput {
    pub fn from_axis(axis: &Sweep) -> Self {
        Self {
            text: axis
                .values
                .iter()
                .map(f64::to_string)
                .collect::<Vec<_>>()
                .join("; "),
            error: None,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        key: &str,
        axis: &mut Sweep,
        choices: &[AxisParameter],
    ) -> bool {
        let mut changed = false;
        ui.push_id(key, |ui| {
            ui.add_space(8.);
            ui.horizontal(|ui| {
                let column = super::caption_column(ui);
                super::super::form_controls::label_cell(
                    ui,
                    super::super::typography::emphasis(ui, tr(ui.ctx(), key)),
                    column,
                );
                egui::ComboBox::from_id_salt("explicit-axis-parameter")
                    .width(ui.available_width().max(80.))
                    .selected_text(tr(ui.ctx(), axis_name(axis.parameter)))
                    .show_ui(ui, |ui| {
                        for &parameter in choices {
                            changed |= ui
                                .selectable_value(
                                    &mut axis.parameter,
                                    parameter,
                                    tr(ui.ctx(), axis_name(parameter)),
                                )
                                .changed();
                        }
                    });
            });
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut self.text)
                        .desired_width(ui.available_width())
                        .char_limit(MAX_TEXT_BYTES)
                        .hint_text(tr(ui.ctx(), "lab.values_hint")),
                )
                .changed();
            if changed {
                self.adopt(axis);
            }
            if let Some(error) = &self.error {
                super::super::form_controls::error_details(
                    ui,
                    "lab.values_error",
                    &error.to_string(),
                );
            } else {
                ui.weak(text_with(
                    ui.ctx(),
                    "lab.values_count",
                    &[("count", axis.values.len().to_string())],
                ));
            }
        });
        changed
    }

    fn adopt(&mut self, axis: &mut Sweep) {
        match parse(axis.parameter, &self.text) {
            Ok(candidate) => {
                *axis = candidate;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

fn parse(parameter: AxisParameter, text: &str) -> Result<Sweep, calibration::CalibrationError> {
    let invalid = |reason: &str| calibration::CalibrationError::Invalid(reason.into());
    if text.len() > MAX_TEXT_BYTES {
        return Err(invalid("Value list exceeds 16 KiB"));
    }
    let mut values = Vec::new();
    for token in text.split(';') {
        if values.len() == calibration::MAX_AXIS_VALUES {
            return Err(invalid("An axis supports at most 256 values"));
        }
        let token = token.trim().replace(',', ".");
        if token.is_empty() {
            return Err(invalid("Separate complete numeric values with semicolons"));
        }
        values.push(
            token
                .parse::<f64>()
                .map_err(|_| invalid("A list item is not a number"))?,
        );
    }
    Sweep::explicit(parameter, values)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_lists_accept_decimal_comma_and_preserve_order_without_rounding() {
        let axis = parse(AxisParameter::Power, "90,123456789; 10.987654321; 42").unwrap();
        assert_eq!(axis.values, [90.123456789, 10.987654321, 42.]);
        assert_eq!(
            parse(axis.parameter, &ListInput::from_axis(&axis).text).unwrap(),
            axis
        );
    }
    #[test]
    fn malformed_nonfinite_duplicate_fractional_and_oversize_lists_are_rejected() {
        for raw in ["", "10;", "10;;20", "10;10", "NaN", "inf", "0", "10 20"] {
            assert!(parse(AxisParameter::Power, raw).is_err(), "{raw}");
        }
        assert!(parse(AxisParameter::Passes, "1; 1.5").is_err());
        assert!(parse(AxisParameter::Power, &"1".repeat(MAX_TEXT_BYTES + 1)).is_err());
        assert!(parse(
            AxisParameter::Power,
            &(1..=257)
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(";")
        )
        .is_err());
    }
    #[test]
    fn invalid_draft_preserves_last_valid_axis_but_blocks_publication_until_repaired() {
        let mut config = CalibrationConfig::default();
        let mut inputs = SweepInputs::from_config(&config);
        inputs.explicit = true;
        let before = config.horizontal.clone();
        inputs.horizontal.text = "10;".into();
        inputs.horizontal.adopt(&mut config.horizontal);
        assert!(inputs.invalid(&config));
        assert_eq!(config.horizontal, before);
        inputs.horizontal.text = "10;42;100".into();
        inputs.horizontal.adopt(&mut config.horizontal);
        assert!(!inputs.invalid(&config));
        assert_eq!(config.horizontal.values, [10., 42., 100.]);
        assert!(SweepInputs::from_config(&config).explicit);
    }
    #[test]
    fn invalid_ranges_remain_repairable_and_modes_cannot_discard_them() {
        let mut config = CalibrationConfig::default();
        let original = config.horizontal.clone();
        let mut inputs = SweepInputs::from_config(&config);
        inputs.horizontal_range.count = 1;
        inputs.horizontal_range.adopt(&mut config.horizontal);
        assert!(inputs.invalid(&config));
        assert_eq!(config.horizontal, original);
        assert!(!inputs.set_explicit(true, &mut config));
        assert!(!inputs.explicit);
        assert_eq!(inputs.horizontal_range.count, 1);
        inputs.horizontal_range.maximum = inputs.horizontal_range.minimum;
        inputs.horizontal_range.adopt(&mut config.horizontal);
        assert!(!inputs.invalid(&config));
        inputs.set_explicit(true, &mut config);
        assert!(inputs.explicit);
        assert_eq!(config.horizontal.values, [10.]);
        inputs.horizontal.text = "10;".into();
        inputs.horizontal.adopt(&mut config.horizontal);
        assert!(!inputs.set_explicit(false, &mut config));
        assert!(inputs.explicit);
        assert_eq!(inputs.horizontal.text, "10;");
    }

    #[test]
    fn named_algorithm_subsets_roundtrip_and_empty_draft_preserves_last_valid_values() {
        let mut config = CalibrationConfig::default();
        config.select_kind(CalibrationKind::Dither);
        let mut inputs = SweepInputs::from_config(&config);
        inputs.algorithms = [false, true, false, true, false, true];
        inputs.adopt_algorithms(&mut config);
        assert_eq!(config.horizontal.values, [1., 3., 5.]);
        let saved: CalibrationConfig =
            serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert_eq!(
            SweepInputs::from_config(&saved).algorithms,
            inputs.algorithms
        );
        inputs.algorithms = [false; 6];
        inputs.adopt_algorithms(&mut config);
        assert!(inputs.invalid(&config));
        assert_eq!(config.horizontal.values, [1., 3., 5.]);
    }
    #[test]
    fn nonuniform_values_cannot_be_silently_linearized_by_a_mode_toggle() {
        let mut config = CalibrationConfig {
            horizontal: Sweep::explicit(AxisParameter::Power, vec![10., 42., 100.]).unwrap(),
            ..CalibrationConfig::default()
        };
        let original = config.clone();
        let mut inputs = SweepInputs::from_config(&config);
        assert!(inputs.explicit);
        assert!(!inputs.set_explicit(false, &mut config));
        assert!(inputs.explicit && inputs.mode_error);
        assert!(!inputs.invalid(&config));
        assert_eq!(config, original);
        inputs.vertical.text = "250;".into();
        inputs.vertical.adopt(config.vertical.as_mut().unwrap());
        assert!(inputs.vertical_invalid(&config));
        assert_eq!(inputs.vertical.text, "250;");
    }
}
