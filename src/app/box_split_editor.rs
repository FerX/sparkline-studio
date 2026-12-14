//! Immutable manual-seam commands executed by the Box generation worker.
use sparkline_box_design::{
    CancellationToken, GenerateRequest, Panel, PanelMethodOverride, SeamMethod,
};

pub(super) enum SeamEdit {
    Move { seam: String, position: f64 },
    Center(String),
    Distribute(String),
    Suggest,
    Method(Option<SeamMethod>),
    Recalculate,
}

pub(super) struct SeamRequest {
    pub panel: Panel,
    pub edit: SeamEdit,
}

impl SeamRequest {
    pub(super) fn apply(
        self,
        request: &mut GenerateRequest,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        use sparkline_box_design as engine;
        if cancel.is_cancelled() {
            return Err("Box seam operation cancelled".into());
        }
        let thickness = request.definition.thickness;
        let policy = request
            .definition
            .split
            .as_mut()
            .ok_or("Split settings are unavailable")?;
        let panel_id = self.panel.id.clone();
        let updated = match self.edit {
            SeamEdit::Move { seam, position } => Some(
                engine::move_seam(&self.panel, policy, thickness, &seam, position, cancel)
                    .map_err(|error| error.to_string())?,
            ),
            SeamEdit::Center(seam) => Some(
                engine::center_seam(&self.panel, policy, thickness, &seam, cancel)
                    .map_err(|error| error.to_string())?,
            ),
            SeamEdit::Distribute(seam) => Some(
                engine::distribute_seam_group(&self.panel, policy, thickness, &seam, cancel)
                    .map_err(|error| error.to_string())?,
            ),
            SeamEdit::Suggest => {
                // Explicit replacement allows recovery from a stale manual plan.
                policy.panel_overrides.remove(&panel_id);
                engine::suggest_panel_override(&self.panel, policy, thickness, cancel)
                    .map_err(|error| error.to_string())?
            }
            SeamEdit::Method(method) => {
                if let Some(method) = method {
                    policy.panel_methods.insert(
                        panel_id,
                        PanelMethodOverride {
                            source_signature: engine::panel_source_signature(
                                &self.panel,
                                thickness,
                            )
                            .map_err(|error| error.to_string())?,
                            method,
                        },
                    );
                } else {
                    policy.panel_methods.remove(&panel_id);
                }
                return Ok(());
            }
            SeamEdit::Recalculate => {
                policy.panel_overrides.clear();
                return Ok(());
            }
        };
        if let Some(updated) = updated {
            policy.panel_overrides.insert(panel_id, updated);
        }
        Ok(())
    }
}
