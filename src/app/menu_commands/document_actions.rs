//! Current admission and shared metadata for File and Edit actions.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct CommandInput {
    pub focused: bool,
    pub modal: bool,
    text: bool,
    pub idle: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Admission {
    Document,
    Text,
    Blocked(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Refusal {
    OperationInProgress,
    EmptyUndo,
    EmptyRedo,
    EmptyClipboard,
    SelectionRequired,
}

impl Admission {
    pub fn allowed(self) -> bool {
        !matches!(self, Self::Blocked(_))
    }

    pub fn document_toolbar(self) -> Self {
        match self {
            Self::Text => Self::Blocked(Refusal::OperationInProgress),
            _ => self,
        }
    }

    pub fn disabled_hint(self) -> Option<&'static str> {
        let Self::Blocked(refusal) = self else {
            return None;
        };
        Some(match refusal {
            Refusal::OperationInProgress => "toolbar.finish_operation",
            Refusal::EmptyUndo => "toolbar.undo_empty",
            Refusal::EmptyRedo => "toolbar.redo_empty",
            Refusal::EmptyClipboard => "toolbar.clipboard_empty",
            Refusal::SelectionRequired => "toolbar.need_selection",
        })
    }
}

#[derive(Clone, Copy)]
enum Requirement {
    Document,
    EditorPlacement,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Artwork,
    Selection,
}

pub(in crate::app) struct Definition {
    pub action: Action,
    pub title: &'static str,
    pub key: &'static str,
    pub shift: bool,
    pub separator_before: bool,
    requirement: Requirement,
}

const fn define(
    action: Action,
    title: &'static str,
    key: &'static str,
    shift: bool,
    separator_before: bool,
    requirement: Requirement,
) -> Definition {
    Definition {
        action,
        title,
        key,
        shift,
        separator_before,
        requirement,
    }
}

pub(super) const FILE: &[Definition] = &[
    define(
        Action::New,
        "new_project",
        "n",
        false,
        false,
        Requirement::Document,
    ),
    define(
        Action::CloseWindow,
        "close",
        "w",
        false,
        false,
        Requirement::Document,
    ),
    define(
        Action::Open,
        "open",
        "o",
        false,
        false,
        Requirement::Document,
    ),
    define(
        Action::Save,
        "save",
        "s",
        false,
        true,
        Requirement::Document,
    ),
    define(
        Action::SaveAs,
        "save_as",
        "s",
        true,
        false,
        Requirement::Document,
    ),
    define(
        Action::ImportSvg,
        "import_svg",
        "",
        false,
        true,
        Requirement::Document,
    ),
    define(
        Action::ImportImage,
        "import_image",
        "",
        false,
        false,
        Requirement::EditorPlacement,
    ),
    define(
        Action::ExportSvg,
        "export_svg",
        "",
        false,
        true,
        Requirement::Document,
    ),
    define(
        Action::ExportPdf,
        "export_pdf",
        "",
        false,
        false,
        Requirement::Document,
    ),
    define(
        Action::ReviewGcode,
        "review_gcode",
        "",
        false,
        false,
        Requirement::Document,
    ),
];

pub(super) const EDIT: &[Definition] = &[
    define(Action::Undo, "undo", "z", false, false, Requirement::Undo),
    define(Action::Redo, "redo", "z", true, false, Requirement::Redo),
    define(Action::Cut, "menu.cut", "x", false, true, Requirement::Cut),
    define(
        Action::Copy,
        "menu.copy",
        "c",
        false,
        false,
        Requirement::Copy,
    ),
    define(
        Action::Paste,
        "menu.paste",
        "v",
        false,
        false,
        Requirement::Paste,
    ),
    define(
        Action::SelectAll,
        "menu.select_all",
        "a",
        false,
        true,
        Requirement::Artwork,
    ),
    define(
        Action::Duplicate,
        "duplicate_action",
        "d",
        false,
        true,
        Requirement::Selection,
    ),
    define(
        Action::AdvancedDuplicate,
        "duplicate.advanced",
        "d",
        true,
        false,
        Requirement::Selection,
    ),
    define(
        Action::Delete,
        "delete_selection",
        "",
        false,
        false,
        Requirement::Selection,
    ),
];

pub(in crate::app) fn definition(action: Action) -> Option<&'static Definition> {
    FILE.iter().chain(EDIT).find(|entry| entry.action == action)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct DocumentActions {
    pub document: bool,
    running: bool,
    pub editor_input: EditorInput,
    pub selection: bool,
    pub artwork: bool,
    select_all: bool,
    text: bool,
    history: bool,
    undo: bool,
    redo: bool,
    cut: bool,
    copy: bool,
    paste: bool,
}

impl DocumentActions {
    pub fn text_owns_input(&self) -> bool {
        self.text
    }

    pub fn admission(&self, action: &Definition) -> Admission {
        if self.running
            && FILE.iter().any(|entry| entry.action == action.action)
            && !matches!(action.action, Action::Save | Action::SaveAs)
        {
            return Admission::Blocked(Refusal::OperationInProgress);
        }
        use Requirement::*;
        let requirement = action.requirement;
        if self.text && matches!(requirement, Undo | Redo | Cut | Copy | Paste | Artwork) {
            return Admission::Text;
        }
        let enabled = match requirement {
            Document => self.document,
            EditorPlacement => self.editor_input.admits(EditorAction::Placement),
            Undo => self.undo,
            Redo => self.redo,
            Cut => self.cut,
            Copy => self.copy,
            Paste => self.paste,
            Artwork => self.select_all,
            Selection => self.selection,
        };
        if enabled {
            return Admission::Document;
        }
        let refusal = match requirement {
            Undo if self.history => Refusal::EmptyUndo,
            Redo if self.history => Refusal::EmptyRedo,
            _ if !self.document => Refusal::OperationInProgress,
            Paste => Refusal::EmptyClipboard,
            Cut | Copy | Selection | Artwork => Refusal::SelectionRequired,
            _ => Refusal::OperationInProgress,
        };
        Admission::Blocked(refusal)
    }
}

impl Studio {
    // A group contains every leaf of its descendants. Index the active
    // membership once per request instead of searching it for every object.
    pub(in crate::app) fn select_all_objects(
        &self,
    ) -> impl Iterator<Item = &crate::document::Object> {
        let members = self.current_group_scope().and_then(|id| {
            self.doc.groups.iter().find(|g| g.id == id).map(|g| {
                g.member_ids
                    .iter()
                    .copied()
                    .collect::<std::collections::HashSet<_>>()
            })
        });
        self.editable_objects().filter(move |o| {
            members.as_ref().is_none_or(|ids| ids.contains(&o.id)) && self.doc.artwork_visible(o)
        })
    }

    pub(super) fn command_input(&self, ctx: &egui::Context) -> CommandInput {
        let focused = ctx.input(|input| input.focused && input.viewport().focused.unwrap_or(true));
        let text = focused
            && ctx
                .memory(|m| m.focused())
                .is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some());
        let modal = self.menu_modal_open();
        let idle = focused
            && !modal
            && !text
            && self.document_operations_idle()
            && self.independence_job.is_none()
            && self.arrangement_job.is_none()
            && !self.canvas_drag_active()
            && !self.continuous_edit_active()
            && self.scale_handles.drag.is_none()
            && self.rotation_handles.drag.is_none();
        CommandInput {
            focused,
            modal,
            text,
            idle,
        }
    }

    pub(super) fn document_actions_admitted(&self, input: CommandInput) -> bool {
        input.idle
            && !self.artwork_clipboard.busy()
            && self.modifier.is_none()
            && self.text_editor.is_none()
            && self.effect_editor.is_none()
            && self.measure_editor.is_none()
            && self.move_editor.is_none()
            && self.image_editor.is_none()
            && self.node_editor.is_none()
            && self.copy_editor.is_none()
            && self.path_editing_editor.is_none()
            && self.scissors_editor.is_none()
            && self.text_path_editor.is_none()
            && self.code_editor.is_none()
            && self.optimization_editor.is_none()
    }

    pub(super) fn tool_switch_admitted(&self, input: CommandInput) -> bool {
        input.idle
            && !self.artwork_clipboard.busy()
            && !self
                .node_editor
                .as_ref()
                .is_some_and(|editor| editor.background_pending())
    }

    pub(in crate::app) fn tool_switch_available(&self, ctx: &egui::Context) -> bool {
        self.tool_switch_admitted(self.command_input(ctx))
    }

    pub(in crate::app) fn document_commands_available(&self, ctx: &egui::Context) -> bool {
        self.document_actions_admitted(self.command_input(ctx))
    }

    pub(in crate::app) fn document_actions(&self, ctx: &egui::Context) -> DocumentActions {
        let input = self.command_input(ctx);
        let document = self.document_actions_admitted(input);
        let ids = if document {
            self.selected_ids()
        } else {
            Vec::new()
        };
        self.document_actions_for(ctx, input, document, &ids)
    }

    pub(super) fn document_actions_for(
        &self,
        ctx: &egui::Context,
        input: CommandInput,
        document: bool,
        ids: &[u64],
    ) -> DocumentActions {
        let editable = document && !self.construction_in_progress();
        let history = editable || self.node_history_admitted(ctx);
        let selection = editable && !ids.is_empty();
        let select_tool = self.tool == Tool::Select;
        let copy = selection
            && select_tool
            && !self.doc.groups.iter().any(|group| {
                group.source.is_some() && group.member_ids.iter().any(|id| self.is_selected(*id))
            });
        // Nesting keeps the page-wide artwork gate. Only Select All is scoped.
        let artwork = editable
            && self
                .editable_objects()
                .any(|object| self.doc.artwork_visible(object));
        let select_all =
            artwork && (self.group_scope.is_none() || self.select_all_objects().next().is_some());
        DocumentActions {
            running: self.machine_busy(),
            document,
            editor_input: self.editor_input_for(ctx, document),
            selection,
            artwork,
            select_all,
            text: input.text,
            history,
            undo: history && !self.history.undo.is_empty(),
            redo: history && !self.history.redo.is_empty(),
            cut: selection && select_tool,
            copy,
            paste: document && select_tool && self.artwork_clipboard.has_artwork(),
        }
    }
}
