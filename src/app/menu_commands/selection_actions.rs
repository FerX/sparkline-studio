//! Admission for artwork operations that use the current confirmed selection.
use super::{Action, Studio, Tool};

#[derive(Clone, Copy)]
pub(in crate::app) struct SelectionButton {
    pub action: Action,
    pub title: &'static str,
    pub icon: &'static str,
}

pub(in crate::app) const NODES: SelectionButton = SelectionButton {
    action: Action::EditNodes,
    title: "edit_nodes",
    icon: "edit",
};
pub(in crate::app) const OFFSET: SelectionButton = SelectionButton {
    action: Action::Offset,
    title: "offset",
    icon: "offset",
};
pub(in crate::app) const EFFECTS: SelectionButton = SelectionButton {
    action: Action::Effects,
    title: "toolbar.effects",
    icon: "deform",
};
pub(in crate::app) const UNION: SelectionButton = SelectionButton {
    action: Action::BooleanUnion,
    title: "boolean_tools",
    icon: "boolean",
};

#[derive(Clone, Copy)]
pub(in crate::app) enum SelectionAction {
    Nudge,
    Convert,
    ProcessingLayer,
    Nodes,
    Modifier,
    Boolean,
    /// Toolbar presentation only: dispatch keeps the shared menu admission.
    Effects,
}

impl SelectionAction {
    pub(super) fn for_action(action: Action) -> Option<Self> {
        Some(match action {
            Action::NudgeLeft | Action::NudgeRight | Action::NudgeUp | Action::NudgeDown => {
                Self::Nudge
            }
            Action::ConvertPath | Action::SeparateContours => Self::Convert,
            Action::AssignActiveLayer | Action::UnassignProcessing => Self::ProcessingLayer,
            Action::EditNodes => Self::Nodes,
            Action::Offset | Action::Corners | Action::Blend | Action::PatternAlongPath => {
                Self::Modifier
            }
            Action::BooleanUnion
            | Action::BooleanDifference
            | Action::BooleanIntersection
            | Action::BooleanXor => Self::Boolean,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct SelectionActions {
    idle: bool,
    count: usize,
    select_tool: bool,
    complete_groups: bool,
    vectors: bool,
    linked_output: bool,
    no_go: bool,
}

impl SelectionActions {
    pub(in crate::app) fn disabled_hint(self, action: SelectionAction) -> Option<&'static str> {
        use SelectionAction::*;
        if !self.idle {
            return Some("toolbar.finish_operation");
        }
        if self.count == 0 {
            return Some("toolbar.need_selection");
        }
        match action {
            Nudge if !self.complete_groups => Some("toolbar.need_selection"),
            Nudge | Convert if !self.select_tool => Some("toolbar.use_select"),
            Boolean if self.count < 2 => Some("toolbar.need_two"),
            Effects if self.count > 1 => Some("toolbar.need_one"),
            Nodes if self.linked_output => Some("node.notice.linked_output"),
            Convert if self.linked_output => Some("command.notice.linked_conversion"),
            Nodes if !self.vectors => Some("node.notice.editable_vectors"),
            Convert | Modifier | Boolean | Effects if !self.vectors => {
                Some("modifier.select_vectors")
            }
            Modifier | Boolean if self.no_go => Some("nesting.zone.restore"),
            _ => None,
        }
    }
}

impl Studio {
    pub(in crate::app) fn selection_actions(&self, document_idle: bool) -> SelectionActions {
        if !self.selection_commands_idle(document_idle) {
            return SelectionActions::default();
        }
        let mut actions = SelectionActions {
            idle: true,
            select_tool: self.tool == Tool::Select,
            ..SelectionActions::default()
        };
        if !self.editing_owner_visible() {
            return actions;
        }
        if let Some(selection) = self.numeric_selection() {
            let kinds = selection.source_kinds(&self.doc);
            actions.count = selection.ids.len();
            actions.complete_groups = selection.contains_complete_groups(&self.doc);
            actions.linked_output = selection.linked_output;
            actions.no_go = kinds.no_go;
            actions.vectors = kinds.vectors;
        }
        actions
    }
}
