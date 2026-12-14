//! Shared input and source admission for measurement and content editors.
use super::{Action, Studio};
use crate::document::{ContentSource, Geometry};
use crate::generators::CodeKind;
use eframe::egui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum EditorAction {
    Open,
    Placement,
    Text,
    TextPath,
    DetachText,
    Image,
    Code(CodeKind),
}

impl EditorAction {
    pub(in crate::app) fn for_action(action: Action) -> Option<Self> {
        if let Some(kind) = code_generator_kind(action) {
            return Some(Self::Code(kind));
        }
        Some(match action {
            Action::Measurement
            | Action::Symbols
            | Action::VariableText
            | Action::BoxDesigner
            | Action::Calibration => Self::Open,
            Action::CreateText | Action::ImportImage => Self::Placement,
            Action::EditText => Self::Text,
            Action::TextOnPath => Self::TextPath,
            Action::DetachText => Self::DetachText,
            Action::EditImage | Action::TraceImage => Self::Image,
            _ => return None,
        })
    }

    pub(super) fn needs_source(self) -> bool {
        matches!(
            self,
            Self::Text | Self::TextPath | Self::DetachText | Self::Image
        )
    }
}

pub(super) fn code_generator_kind(action: Action) -> Option<CodeKind> {
    match action {
        Action::CodeGenerator => Some(CodeKind::Qr),
        Action::CodeGeneratorBarcode => Some(CodeKind::Code128),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum EditorInput {
    #[default]
    Blocked,
    PlacementOnly,
    Idle,
}

impl EditorInput {
    pub(in crate::app) fn admits(self, action: EditorAction) -> bool {
        self == Self::Idle || (self == Self::PlacementOnly && action == EditorAction::Placement)
    }
}

#[derive(Default)]
pub(in crate::app) struct EditorActions {
    input: EditorInput,
    text: bool,
    path: bool,
    attached: bool,
    image: bool,
}

impl EditorActions {
    pub(in crate::app) fn disabled_hint(&self, action: EditorAction) -> Option<&'static str> {
        if !self.input.admits(action) {
            return Some("toolbar.finish_operation");
        }
        match action {
            EditorAction::Text if !self.text => Some("artwork.select_text"),
            EditorAction::TextPath if !self.path => Some("text_path.select_pair"),
            EditorAction::DetachText if !self.attached => Some("text_path.select_attached"),
            EditorAction::Image if !self.image => Some("image.error.select_one"),
            _ => None,
        }
    }
}

impl Studio {
    pub(super) fn editor_input_for(&self, ctx: &egui::Context, document: bool) -> EditorInput {
        if !self.canvas_commands_idle(document) || super::super::ui::text_owned_primary_press(ctx) {
            EditorInput::Blocked
        } else if self.content_placement.is_some() {
            EditorInput::PlacementOnly
        } else {
            EditorInput::Idle
        }
    }

    pub(in crate::app) fn editor_input(&self, ctx: &egui::Context) -> EditorInput {
        self.editor_input_for(ctx, self.document_commands_available(ctx))
    }

    pub(in crate::app) fn editor_input_admits(
        &self,
        input: EditorInput,
        entry: EditorAction,
    ) -> bool {
        if let (EditorInput::PlacementOnly, EditorAction::Code(kind)) = (input, entry) {
            return self.selected_code(kind).is_none();
        }
        input.admits(entry)
    }

    pub(in crate::app) fn editor_actions(&self, input: EditorInput) -> EditorActions {
        let mut actions = EditorActions {
            input,
            ..EditorActions::default()
        };
        if input != EditorInput::Idle || (self.selected.is_none() && self.selection.is_empty()) {
            return actions;
        }

        // These commands accept at most two objects. Ignore selections in other owners.
        let objects: Vec<_> = self
            .editable_objects()
            .filter(|object| self.is_selected(object.id))
            .take(3)
            .collect();
        if objects.len() > 2
            || objects.iter().any(|object| {
                !self.doc.artwork_visible(object)
                    || self
                        .doc
                        .linked_artwork
                        .iter()
                        .any(|link| link.output_id == object.id)
            })
        {
            return actions;
        }
        let text_count = objects
            .iter()
            .filter(|object| {
                matches!(
                    object.content_source,
                    Some(ContentSource::Text(_) | ContentSource::TextOnPath(_))
                )
            })
            .count();
        if let [object] = objects.as_slice() {
            actions.text = text_count == 1;
            actions.image = matches!(object.geometry, Geometry::Image { .. });
            actions.attached = object.visible
                && matches!(object.content_source, Some(ContentSource::TextOnPath(_)));
            actions.path = actions.attached;
        } else if objects.len() == 2 && text_count == 1 {
            actions.path = objects
                .iter()
                .filter(|object| self.text_guide_eligible(object))
                .count()
                == 1;
        }
        actions
    }
}
