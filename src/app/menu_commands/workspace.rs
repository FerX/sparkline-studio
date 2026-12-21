//! Frozen Job/Page targets share the existing workspace transaction/dialog path.
use super::*;
impl Studio {
    pub(super) fn workspace_menu_section(&self, ctx: &egui::Context, state: &MenuKey) -> Section {
        let leaf = |action, key: &str, enabled, target| {
            let (icon, creation) = advanced::action_icon(action);
            Item {
                action: Some(action),
                target,
                revision: Some(self.revision),
                title: localization::text(ctx, key),
                enabled: state.editing.document && enabled,
                checked: None,
                key: "",
                shift: false,
                separator_before: false,
                submenu: None,
                icon_png: Some(icons::menu_png(ctx, icon, creation)),
            }
        };
        let group = |key: &'static str, title: String, items: Vec<Item>| Item {
            action: None,
            target: None,
            revision: None,
            enabled: items.iter().any(|i| i.enabled),
            title: title.clone(),
            checked: None,
            key: "",
            shift: false,
            separator_before: false,
            submenu: Some(Section { key, title, items }),
            icon_png: Some(icons::menu_png(ctx, "pages", false)),
        };
        let mut items = Vec::new();
        for job in &self.doc.jobs {
            let mut targets = Vec::new();
            for page in self.doc.pages.iter().filter(|p| p.job_id == job.id) {
                let mut item = leaf(
                    Action::SelectPage,
                    "workspace.active_page",
                    true,
                    Some(page.id),
                );
                item.title = page.name.clone();
                item.checked = Some(self.editing_pool.is_none() && self.doc.active_page == page.id);
                targets.push(item);
            }
            let mut unplaced = leaf(
                Action::SelectUnplaced,
                "unplaced.navigation",
                true,
                Some(job.id),
            );
            unplaced.title = unplaced.title.replace(
                "{count}",
                &self.doc.unplaced_objects(job.id).count().to_string(),
            );
            unplaced.checked = Some(self.editing_pool == Some(job.id));
            targets.push(unplaced);
            items.push(group("workspace.navigation", job.name.clone(), targets));
        }
        items.push(leaf(Action::NewJob, "workspace.new_job", true, None));
        items.last_mut().unwrap().separator_before = true;
        items.push(leaf(
            Action::ImportJobs,
            "workspace.import_jobs",
            true,
            None,
        ));
        items.push(leaf(Action::AddPage, "workspace.add_page", true, None));
        let job = self.doc.active_job;
        let page = self.doc.active_page;
        let job_index = self.doc.jobs.iter().position(|j| j.id == job).unwrap_or(0);
        // Settings first, then what makes a copy, then order, then removal.
        // The name is edited inside the settings window.
        let separated = |mut item: Item| {
            item.separator_before = true;
            item
        };
        items.push(group(
            "workspace.active_job",
            localization::text(ctx, "workspace.active_job"),
            vec![
                leaf(
                    Action::JobPageDefaults,
                    "workspace.job_page_defaults",
                    true,
                    Some(job),
                ),
                separated(leaf(
                    Action::CopyJob,
                    "workspace.duplicate",
                    true,
                    Some(job),
                )),
                leaf(Action::ExportJob, "workspace.export_job", true, Some(job)),
                separated(leaf(
                    Action::JobUp,
                    "workspace_move_up",
                    job_index > 0,
                    Some(job),
                )),
                leaf(
                    Action::JobDown,
                    "workspace_move_down",
                    job_index + 1 < self.doc.jobs.len(),
                    Some(job),
                ),
                separated(leaf(
                    Action::DeleteJob,
                    "workspace.delete",
                    self.doc.jobs.len() > 1,
                    Some(job),
                )),
            ],
        ));
        let siblings = self
            .doc
            .pages
            .iter()
            .filter(|p| p.job_id == job)
            .collect::<Vec<_>>();
        let page_index = siblings.iter().position(|p| p.id == page).unwrap_or(0);
        items.push(group(
            "workspace.active_page",
            localization::text(ctx, "workspace.active_page"),
            vec![
                leaf(
                    Action::PageSettings,
                    "workspace.page_settings",
                    true,
                    Some(page),
                ),
                separated(leaf(
                    Action::CopyPage,
                    "workspace.duplicate",
                    true,
                    Some(page),
                )),
                leaf(
                    Action::DividePage,
                    "division.menu",
                    self.editing_pool.is_none(),
                    Some(page),
                ),
                separated(leaf(
                    Action::PageLeft,
                    "workspace_move_left",
                    page_index > 0,
                    Some(page),
                )),
                leaf(
                    Action::PageRight,
                    "workspace_move_right",
                    page_index + 1 < siblings.len(),
                    Some(page),
                ),
                separated(leaf(
                    Action::DeletePage,
                    "workspace.delete",
                    siblings.len() > 1,
                    Some(page),
                )),
            ],
        ));
        items.extend([
            leaf(Action::ArrangeWorkspace, "workspace.arrange", true, None),
            leaf(
                Action::MoveSelectionPage,
                "workspace.move_selection",
                state.editing.selection
                    && (self.doc.pages.len() > 1 || self.editing_pool.is_some()),
                None,
            ),
            leaf(
                Action::DetachSelectionPage,
                "unplaced.detach",
                state.editing.selection && self.editing_pool.is_none(),
                None,
            ),
            leaf(
                Action::FitUnplaced,
                "unplaced.fit",
                self.editing_pool.is_some(),
                None,
            ),
            group(
                "workspace.page_size",
                localization::text(ctx, "workspace.page_size"),
                vec![
                    leaf(Action::PageSize400, "workspace.size_400", true, None),
                    leaf(Action::PageSize300, "workspace.size_300", true, None),
                    leaf(
                        Action::PageSizeA4Landscape,
                        "workspace.a4_landscape",
                        true,
                        None,
                    ),
                    leaf(
                        Action::PageSizeA4Portrait,
                        "workspace.a4_portrait",
                        true,
                        None,
                    ),
                ],
            ),
        ]);
        Section {
            key: "workspace",
            title: localization::text(ctx, "jobs_pages"),
            items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    fn intent(app: &Studio, ctx: &egui::Context, action: Action, target: Option<u64>) -> Intent {
        let snapshot = app.menu_snapshot(ctx);
        let item = snapshot
            .actions()
            .into_iter()
            .find(|i| i.action == Some(action) && i.target == target)
            .unwrap();
        Intent {
            action,
            target: item.target,
            revision: item.revision,
        }
    }
    #[test]
    fn workspace_creation_is_one_command_and_stale_navigation_is_rejected() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        let new = intent(&app, &ctx, Action::NewJob, None);
        assert!(app.dispatch_menu_intent(&ctx, new));
        assert_eq!(app.doc.jobs.len(), 2);
        assert_eq!(app.history.undo.len(), 1);
        let first = before.active_page;
        let old_navigation = intent(&app, &ctx, Action::SelectPage, Some(first));
        let add = intent(&app, &ctx, Action::AddPage, None);
        assert!(app.dispatch_menu_intent(&ctx, add));
        let current = app.doc.clone();
        assert!(!app.dispatch_menu_intent(&ctx, old_navigation));
        assert_eq!(app.doc, current);
        let navigation = intent(&app, &ctx, Action::SelectPage, Some(first));
        let steps = app.history.undo.len();
        assert!(app.dispatch_menu_intent(&ctx, navigation));
        assert_eq!(app.doc.active_page, first);
        assert_eq!(app.history.undo.len(), steps);
        assert_eq!(app.doc.objects, before.objects);
    }
    #[test]
    fn singleton_removal_and_invalid_ids_cannot_open_a_destructive_dialog() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        for (action, target) in [
            (Action::DeleteJob, app.doc.active_job),
            (Action::DeletePage, app.doc.active_page),
        ] {
            let event = intent(&app, &ctx, action, Some(target));
            assert!(!app.dispatch_menu_intent(&ctx, event));
        }
        assert!(!app.dispatch_menu_intent(
            &ctx,
            Intent {
                action: Action::SelectPage,
                target: Some(u64::MAX),
                revision: Some(app.revision)
            }
        ));
        assert!(app.workspace_dialog.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn page_presets_change_only_page_size_and_undo_restores_exact_document() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        let event = intent(&app, &ctx, Action::PageSizeA4Landscape, None);
        assert!(app.dispatch_menu_intent(&ctx, event));
        assert_eq!(app.doc.page_size(), [297., 210.]);
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
}
