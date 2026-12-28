//! "Open recent": one ordered worker for the list file, its menu projection and
//! the explicit report of an entry that cannot be opened.
use super::project_io::RecentFailure;
use super::*;
use crate::native_menu::{Action, Item, Section};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long closing waits for list writes before giving up on them.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

enum Command {
    Load,
    Record(PathBuf),
    Clear,
}

struct Reply {
    /// The list as it is on disk after the command.
    list: Result<Vec<PathBuf>, String>,
    /// Why the command itself did not happen.
    failure: Option<String>,
    /// Where an unreadable list was moved by an explicit clear.
    backup: Option<PathBuf>,
    loaded: bool,
}

struct Worker {
    commands: mpsc::Sender<Command>,
    replies: mpsc::Receiver<Reply>,
}

/// UI-side owner. Commands run in submission order on a single thread, so no two
/// writes of this session can overtake each other.
#[derive(Default)]
pub(super) struct RecentProjects {
    worker: Option<Worker>,
    entries: Vec<PathBuf>,
    damaged: bool,
    in_flight: usize,
    /// Changes whenever the menu projection does.
    generation: u64,
    closing_since: Option<Instant>,
}

impl RecentProjects {
    pub(super) fn start(list: PathBuf) -> Self {
        let (commands, requests) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for command in requests {
                if results.send(execute(&list, command)).is_err() {
                    break;
                }
            }
        });
        let mut recent = Self {
            worker: Some(Worker { commands, replies }),
            ..Self::default()
        };
        recent.submit(Command::Load);
        recent
    }

    fn submit(&mut self, command: Command) {
        if let Some(worker) = &self.worker {
            if worker.commands.send(command).is_ok() {
                self.in_flight += 1;
            }
        }
    }

    pub(super) fn record(&mut self, project: PathBuf) {
        self.submit(Command::Record(project));
    }

    pub(super) fn clear(&mut self) {
        self.submit(Command::Clear);
    }

    pub(super) fn pending(&self) -> bool {
        self.in_flight > 0
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// A listed entry without a worker, for whole-menu inventories.
    #[cfg(test)]
    pub(super) fn seed(&mut self, project: PathBuf) {
        self.entries.push(project);
    }

    #[cfg(test)]
    pub(super) fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    fn path_for(&self, target: u64) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|path| entry_id(path) == target)
            .cloned()
    }

    fn clearable(&self) -> bool {
        self.damaged || !self.entries.is_empty()
    }

    fn drain(&mut self) -> Vec<Reply> {
        let mut replies = Vec::new();
        let Some(worker) = &self.worker else {
            return replies;
        };
        loop {
            match worker.replies.try_recv() {
                Ok(reply) => replies.push(reply),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.in_flight = 0;
                    return replies;
                }
            }
        }
        self.in_flight = self.in_flight.saturating_sub(replies.len());
        replies
    }
}

fn execute(list: &Path, command: Command) -> Reply {
    let loaded = matches!(command, Command::Load);
    let (failure, backup) = match command {
        Command::Load => (None, None),
        Command::Record(project) => (crate::recent_projects::record(list, &project).err(), None),
        Command::Clear => match crate::recent_projects::clear(list) {
            Ok(backup) => (None, backup),
            Err(error) => (Some(error), None),
        },
    };
    Reply {
        list: crate::recent_projects::read(list),
        failure,
        backup,
        loaded,
    }
}

/// Stable identity of an entry, so a menu click never lands on another row after
/// the list was reordered.
fn entry_id(path: &Path) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.as_os_str().hash(&mut hasher);
    hasher.finish()
}

/// Keep both ends of a long text.
fn shortened(text: &str, limit: usize) -> String {
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= limit {
        return text.to_owned();
    }
    let head = (limit - 1) / 3;
    let tail = limit - 1 - head;
    characters[..head]
        .iter()
        .chain(std::iter::once(&'…'))
        .chain(&characters[characters.len() - tail..])
        .collect()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
}

/// `name — folder`, with the home folder written `~`.
fn menu_label(path: &Path, home: Option<&Path>) -> String {
    let name = shortened(&file_name(path), 60);
    let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    else {
        return name;
    };
    let folder = match home.and_then(|home| folder.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => folder.display().to_string(),
    };
    format!("{name} — {}", shortened(&folder, 48))
}

impl Studio {
    /// The "Open recent" group; `admitted` is the same admission as Open.
    pub(super) fn recent_menu_item(&self, ctx: &egui::Context, admitted: bool) -> Item {
        let home =
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        let leaf = |action, title, enabled, target| Item {
            action: Some(action),
            target,
            revision: None,
            title,
            enabled,
            checked: None,
            key: "",
            shift: false,
            separator_before: false,
            submenu: None,
            icon_png: Some(icons::menu_png(ctx, "open", false)),
        };
        let mut items: Vec<_> = self
            .recent
            .entries
            .iter()
            .map(|path| {
                leaf(
                    Action::OpenRecent,
                    menu_label(path, home.as_deref()),
                    admitted,
                    Some(entry_id(path)),
                )
            })
            .collect();
        let mut clear = leaf(
            Action::ClearRecentProjects,
            localization::text(ctx, "menu.clear_recent"),
            admitted && self.recent.clearable(),
            None,
        );
        clear.separator_before = !items.is_empty();
        items.push(clear);
        let title = localization::text(ctx, "menu.open_recent");
        Item {
            action: None,
            target: None,
            revision: None,
            title: title.clone(),
            enabled: items.iter().any(|item| item.enabled),
            checked: None,
            key: "",
            shift: false,
            separator_before: false,
            submenu: Some(Section {
                key: "menu.open_recent",
                title,
                items,
            }),
            icon_png: Some(icons::menu_png(ctx, "open", false)),
        }
    }

    /// Same unsaved-changes guard and open path as Open, with the file chosen.
    pub(super) fn open_recent(&mut self, target: u64) -> bool {
        let Some(path) = self.recent.path_for(target) else {
            return false;
        };
        self.pending_recent = Some(path);
        self.request("open-recent");
        true
    }

    /// Native review of an entry whose file is gone: `list_missing` records a
    /// synthetic path beside the preferences, `open_missing` chooses its row.
    pub(super) fn diagnostic_open_recent(
        &mut self,
        ctx: &egui::Context,
        section: Option<&str>,
    ) -> Result<(), &'static str> {
        let missing = self
            .preferences_path
            .with_file_name("missing-review-project.spark");
        match section {
            Some("list_missing") => {
                self.recent.record(missing);
                Ok(())
            }
            Some("open_missing") => {
                let target = std::path::absolute(missing)
                    .map(|path| entry_id(&path))
                    .map_err(|_| "The diagnostic path is invalid")?;
                let intent = crate::native_menu::Intent {
                    action: Action::OpenRecent,
                    target: Some(target),
                    revision: None,
                };
                self.dispatch_menu_intent(ctx, intent)
                    .then_some(())
                    .ok_or("The menu dispatcher refused the recent entry")
            }
            _ => Err("Unknown diagnostic recent section"),
        }
    }

    pub(super) fn report_recent_failure(
        &mut self,
        path: &Path,
        reason: RecentFailure,
        detail: String,
    ) {
        let key = match reason {
            RecentFailure::Missing => "project.recent.missing",
            RecentFailure::Unreadable => "project.recent.unreadable",
            RecentFailure::Invalid => "project.recent.invalid",
        };
        self.diagnostics
            .record(crate::diagnostics::EventKind::Failure { key: key.into() });
        self.notice = self.notice_with(key, &[("file", file_name(path))]);
        self.attach_notice_details(format!("{}\n{detail}", path.display()));
    }

    pub(super) fn poll_recent_projects(&mut self, ctx: &egui::Context) {
        for reply in self.recent.drain() {
            let failed = reply.failure.is_some();
            if let Some(error) = reply.failure {
                // A list that cannot be read explains the failure better.
                if reply.list.is_ok() {
                    self.fail_notice("project.recent.list_failed", error);
                }
            }
            match reply.list {
                Ok(entries) => {
                    self.recent.entries = entries;
                    self.recent.damaged = false;
                }
                Err(error) => {
                    self.recent.entries.clear();
                    self.recent.damaged = true;
                    if reply.loaded || failed {
                        self.fail_notice("project.recent.list_damaged", error);
                    }
                }
            }
            if let Some(backup) = reply.backup {
                self.notice = self.notice_with(
                    "project.recent.list_backed_up",
                    &[("file", file_name(&backup))],
                );
                self.attach_notice_details(backup.display().to_string());
            }
            self.recent.generation += 1;
            ctx.request_repaint();
        }
        if let Some(since) = self.recent.closing_since {
            if !self.recent.pending() || since.elapsed() >= CLOSE_WAIT {
                self.recent.closing_since = None;
                if self.close_origin.is_some() {
                    self.complete_close_request(ctx);
                }
            }
        }
        if self.recent.pending() {
            ctx.request_repaint_after(Duration::from_millis(20));
        }
    }

    /// True while closing has to wait for the list to reach the disk.
    pub(super) fn defer_close_for_recent_projects(&mut self, ctx: &egui::Context) -> bool {
        if !self.recent.pending() {
            return false;
        }
        self.recent.closing_since.get_or_insert_with(Instant::now);
        ctx.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Geometry};
    use crate::native_menu::Intent;
    use std::sync::atomic::AtomicBool;

    fn studio(directory: &Path) -> (egui::Context, Studio) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.preferences.display.language = crate::preferences::LanguagePreference::English;
        localization::set_locale(&ctx, localization::UiLocale::English);
        app.recent = RecentProjects::start(crate::recent_projects::path_beside(
            &directory.join("preferences.json"),
        ));
        let _ = ctx.run(Default::default(), |_| {});
        drain(&mut app, &ctx);
        (ctx, app)
    }

    fn drain(app: &mut Studio, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.project_io.is_busy() || app.recent.pending() {
            app.poll_project_io(ctx);
            app.poll_recent_projects(ctx);
            assert!(Instant::now() < deadline, "worker did not return");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn project(directory: &Path, name: &str, document: &Document) -> PathBuf {
        let path = directory.join(name);
        crate::project_storage::save(document, &path, None, &AtomicBool::new(false)).unwrap();
        path
    }

    fn rows(app: &Studio, ctx: &egui::Context) -> Vec<Item> {
        let snapshot = app.menu_snapshot(ctx);
        let file = &snapshot.sections[0];
        assert_eq!(file.items[1].action, Some(Action::Open));
        let group = file.items[2].submenu.as_ref().expect("Open recent");
        assert_eq!(group.key, "menu.open_recent");
        group.items.clone()
    }

    fn click(app: &mut Studio, ctx: &egui::Context, item: &Item) -> bool {
        app.dispatch_menu_intent(
            ctx,
            Intent {
                action: item.action.unwrap(),
                target: item.target,
                revision: item.revision,
            },
        )
    }

    #[test]
    fn saved_and_opened_projects_are_listed_newest_first_and_persist() {
        let directory = tempfile::tempdir().unwrap();
        let (ctx, mut app) = studio(directory.path());
        let empty = rows(&app, &ctx);
        assert_eq!(empty.len(), 1);
        assert!(!empty[0].enabled);
        let first = project(directory.path(), "first.spark", &Document::demo());
        let second = directory.path().join("second.spark");
        app.project_io
            .request_open(first.clone(), app.revision, project_io::OpenPurpose::User);
        drain(&mut app, &ctx);
        app.project_io.request_save(
            app.doc.clone(),
            app.revision,
            second.clone(),
            app.project_source.clone(),
            None,
        );
        drain(&mut app, &ctx);
        assert_eq!(app.recent.entries(), [second.clone(), first.clone()]);
        let listed = rows(&app, &ctx);
        assert_eq!(listed.len(), 3);
        assert!(listed[0].title.starts_with("second.spark — "));
        assert!(listed[2].separator_before && listed[2].enabled);

        assert!(click(&mut app, &ctx, &listed[1]));
        drain(&mut app, &ctx);
        assert_eq!(app.path, Some(first.clone()));
        assert_eq!(app.recent.entries(), [first.clone(), second.clone()]);

        let (_, restarted) = studio(directory.path());
        assert_eq!(restarted.recent.entries(), [first, second]);
        assert!(!restarted.dirty());
    }

    #[test]
    fn a_failed_entry_is_reported_and_stays_listed() {
        let directory = tempfile::tempdir().unwrap();
        let (ctx, mut app) = studio(directory.path());
        let gone = directory.path().join("gone.spark");
        let broken = directory.path().join("broken.spark");
        let lbrn = directory.path().join("gone.lbrn2");
        std::fs::write(&broken, b"not a project").unwrap();
        for path in [&gone, &broken, &lbrn] {
            app.recent.record(path.clone());
        }
        drain(&mut app, &ctx);
        let before = app.doc.clone();
        let listed = app.recent.entries().to_vec();
        for (index, phrase) in [
            (0, "was not found"),
            (1, "could not be opened"),
            (2, "was not found"),
        ] {
            let row = rows(&app, &ctx)[index].clone();
            assert!(click(&mut app, &ctx, &row));
            drain(&mut app, &ctx);
            let name = file_name(&listed[index]);
            assert!(app.notice.contains(phrase), "{}", app.notice);
            assert!(app.notice.contains(&name), "{}", app.notice);
            assert!(app
                .notice_detail()
                .unwrap()
                .contains(&listed[index].display().to_string()));
            assert_eq!(app.doc, before);
            assert!(app.path.is_none());
            assert_eq!(app.recent.entries(), listed);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_without_read_permission_is_reported_as_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let (ctx, mut app) = studio(directory.path());
        let locked = project(directory.path(), "locked.spark", &Document::demo());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        app.recent.record(locked);
        drain(&mut app, &ctx);
        let row = rows(&app, &ctx)[0].clone();
        assert!(click(&mut app, &ctx, &row));
        drain(&mut app, &ctx);
        assert!(app.notice.contains("cannot be read"), "{}", app.notice);
    }

    #[test]
    fn unsaved_changes_are_reviewed_and_discard_or_save_continue_to_the_entry() {
        for save_first in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let (ctx, mut app) = studio(directory.path());
            let target = project(directory.path(), "target.spark", &Document::demo());
            let current = project(directory.path(), "current.spark", &Document::default());
            app.project_io.request_open(
                target.clone(),
                app.revision,
                project_io::OpenPurpose::User,
            );
            drain(&mut app, &ctx);
            app.project_io.request_open(
                current.clone(),
                app.revision,
                project_io::OpenPurpose::User,
            );
            drain(&mut app, &ctx);
            app.doc
                .add("Unsaved", Geometry::Rectangle, [1., 1.], [10., 10.]);
            app.changed();
            let edited = app.doc.clone();
            let row = rows(&app, &ctx)[1].clone();

            assert!(click(&mut app, &ctx, &row));
            assert_eq!(app.pending.as_deref(), Some("open-recent"));
            assert!(!app.project_io.is_busy());
            assert_eq!(app.doc, edited);
            app.cancel_pending_project_action(&ctx);
            assert!(app.pending.is_none() && app.pending_recent.is_none());
            assert_eq!(app.path, Some(current.clone()));

            assert!(click(&mut app, &ctx, &row));
            if save_first {
                app.save(false);
            } else {
                app.pending = None;
                app.perform("open-recent");
            }
            drain(&mut app, &ctx);
            assert_eq!(app.path, Some(target.clone()));
            assert_eq!(app.doc.objects.len(), 4);
            assert!(!app.dirty() && app.pending.is_none());
            let stored = crate::project_storage::load(&current, &AtomicBool::new(false))
                .unwrap()
                .document;
            assert_eq!(stored.objects.len(), usize::from(save_first));
        }
    }

    #[test]
    fn clear_empties_the_list_and_a_damaged_list_is_reported_then_backed_up() {
        let directory = tempfile::tempdir().unwrap();
        let list = crate::recent_projects::path_beside(&directory.path().join("preferences.json"));
        std::fs::write(&list, b"damaged").unwrap();
        let (ctx, mut app) = studio(directory.path());
        assert!(
            app.notice.contains("recent projects list"),
            "{}",
            app.notice
        );
        app.recent.record(directory.path().join("a.spark"));
        drain(&mut app, &ctx);
        assert_eq!(std::fs::read(&list).unwrap(), b"damaged");
        let clear = rows(&app, &ctx).pop().unwrap();
        assert!(click(&mut app, &ctx, &clear));
        drain(&mut app, &ctx);
        assert!(
            app.notice.contains("recent-projects-damaged-"),
            "{}",
            app.notice
        );
        app.recent.record(directory.path().join("a.spark"));
        drain(&mut app, &ctx);
        let clear = rows(&app, &ctx).pop().unwrap();
        assert!(click(&mut app, &ctx, &clear));
        drain(&mut app, &ctx);
        assert!(app.recent.entries().is_empty());
        assert!(crate::recent_projects::read(&list).unwrap().is_empty());
        // A disabled row dispatches nothing.
        let clear = rows(&app, &ctx).pop().unwrap();
        assert!(!click(&mut app, &ctx, &clear));
    }

    #[test]
    fn closing_waits_for_the_list_write() {
        let directory = tempfile::tempdir().unwrap();
        let (ctx, mut app) = studio(directory.path());
        app.close_origin = Some(crate::native_quit::QuitOrigin::Viewport);
        let saved = directory.path().join("last.spark");
        app.recent.record(saved.clone());
        app.finish_close_request(&ctx);
        assert!(app.close_origin.is_some(), "closed before the write");
        drain(&mut app, &ctx);
        app.poll_recent_projects(&ctx);
        assert!(app.close_origin.is_none());
        assert_eq!(app.recent.entries(), [saved]);
    }

    #[test]
    fn a_real_click_on_an_in_window_row_opens_that_project() {
        let directory = tempfile::tempdir().unwrap();
        let (ctx, mut app) = studio(directory.path());
        let target = project(directory.path(), "clicked.lbrn2", &Document::default());
        std::fs::write(&target, include_bytes!("../../fixtures/lbrn/compact.lbrn2")).unwrap();
        app.recent.record(target.clone());
        drain(&mut app, &ctx);
        let items = rows(&app, &ctx);
        let title = items[0].title.clone();
        let frame = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.window_menu_items(ui, ctx, &items);
                    });
                },
            );
        };
        frame(&mut app, vec![]);
        let position = ctx
            .data(|data| data.get_temp::<Vec<(String, egui::Rect)>>(egui::Id::new("menu-rows482")))
            .unwrap()
            .into_iter()
            .find(|(label, _)| *label == title)
            .unwrap()
            .1
            .center();
        let button = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![egui::Event::PointerMoved(position)]);
        frame(&mut app, vec![button(true)]);
        frame(&mut app, vec![button(false)]);
        assert!(app.project_io.is_busy(), "the click did not open the entry");
        drain(&mut app, &ctx);
        assert_eq!(app.doc.name, "clicked");
        assert_eq!(app.recent.entries(), [target]);
    }

    #[test]
    fn a_stale_save_is_listed_and_a_discarded_open_is_not() {
        let directory = tempfile::tempdir().unwrap();
        let (ctx, mut app) = studio(directory.path());
        let source = project(directory.path(), "source.spark", &Document::demo());
        let copy = directory.path().join("copy.spark");
        app.project_io
            .request_open(source, app.revision, project_io::OpenPurpose::User);
        app.changed();
        drain(&mut app, &ctx);
        assert!(app.recent.entries().is_empty());
        app.project_io
            .request_save(app.doc.clone(), app.revision, copy.clone(), None, None);
        app.changed();
        drain(&mut app, &ctx);
        assert_eq!(app.recent.entries(), [copy]);
    }

    #[test]
    fn labels_show_the_folder_and_stay_bounded() {
        let home = std::env::temp_dir().join("user");
        assert_eq!(
            menu_label(&home.join("laser").join("box.spark"), Some(&home)),
            format!("box.spark — ~{}laser", std::path::MAIN_SEPARATOR)
        );
        assert_eq!(
            menu_label(&home.join("box.spark"), Some(&home)),
            "box.spark — ~"
        );
        let long = format!("/{}/{}.spark", "d".repeat(200), "n".repeat(200));
        assert!(menu_label(Path::new(&long), Some(&home)).chars().count() <= 111);
    }
}
