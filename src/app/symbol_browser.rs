//! Native, non-mutating symbol browser.

mod manager;
mod navigation;
mod thumbnails;
use super::{EditorKind, Studio};
use crate::document::LayerMode;
use crate::symbols::{SymbolCatalog, SymbolEntry, SymbolPlacementProposal, MOTIF_COLLECTION};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Vec2};
use kurbo::Shape;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

fn tr(ctx: &egui::Context, key: &str) -> String {
    super::localization::text(ctx, key)
}

fn tr_with(ctx: &egui::Context, key: &str, values: &[(&str, String)]) -> String {
    super::localization::text_with(ctx, key, values)
}

#[derive(Debug)]
struct BrowserError {
    summary_key: &'static str,
    details: Option<String>,
}

impl BrowserError {
    fn semantic(summary_key: &'static str) -> Self {
        Self {
            summary_key,
            details: None,
        }
    }

    fn with_details(summary_key: &'static str, details: String) -> Self {
        Self {
            summary_key,
            details: Some(details),
        }
    }
}

pub(super) enum SymbolBrowserAction {
    None,
    Cancel,
    Insert(Box<SymbolPlacementProposal>),
}

pub(super) struct SymbolBrowser {
    catalog: Arc<SymbolCatalog>,
    context: Option<(u64, u64, u64)>,
    for_pattern: bool,
    reveal_selection: bool,
    thumbnails: thumbnails::Thumbnails,
    query: String,
    collection: String,
    collection_only: bool,
    show_manager: bool,
    library_query: String,
    collections: Vec<(String, String)>,
    size_mm: f64,
    generation: u64,
    search: Option<SearchJob>,
    search_requested: bool,
    preview_requested: bool,
    results: Vec<SymbolEntry>,
    selected_id: Option<String>,
    grid_offset: f32,
    preview: Option<SymbolPlacementProposal>,
    preview_job: Option<PreviewJob>,
    catalog_job: Option<CatalogJob>,
    catalog_directory: Option<PathBuf>,
    error: Option<BrowserError>,
    feedback: Option<String>,
}

pub(super) struct SymbolPlacementState {
    pub(super) proposal: SymbolPlacementProposal,
    pub(super) revision: u64,
    pub(super) job: u64,
    pub(super) page: u64,
    pub(super) position: [f64; 2],
}

struct SearchResult {
    entries: Vec<SymbolEntry>,
    collections: Vec<(String, String)>,
}

struct SearchJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<SearchResult>,
}

struct PreviewJob {
    generation: u64,
    symbol_id: String,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<SymbolPlacementProposal, String>>,
}

struct CatalogJob {
    durable_operation: bool,
    progress: Option<Arc<crate::symbols::library_operations::LibraryProgress>>,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<(SymbolCatalog, Option<String>), String>>,
    failure_key: &'static str,
}

impl SymbolBrowser {
    fn load(cache: Option<PathBuf>, collection: String) -> Self {
        use super::localization::{text_for, UiLocale};
        let catalog = Arc::new(SymbolCatalog::for_browser(|key| {
            (
                text_for(UiLocale::English, key),
                text_for(UiLocale::Italian, key),
            )
        }));
        let mut browser = SymbolBrowser::new_with_cache(Arc::clone(&catalog), cache.clone());
        browser.collection = collection;
        browser.start_search();
        if let Some(directory) = cache {
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let result =
                    crate::symbols::load_installed_catalog(&catalog, &directory, &worker_cancel)
                        .map(|loaded| (loaded, None));
                let _ = tx.send(result);
            });
            browser.catalog_job = Some(CatalogJob {
                durable_operation: false,
                progress: None,
                cancel,
                rx,
                failure_key: "symbol_browser.load_failed",
            });
        }
        browser
    }

    pub(super) fn for_pattern(cache: Option<PathBuf>, tile: &crate::fill::pattern::Tile) -> Self {
        let mut browser = Self::load(cache, MOTIF_COLLECTION.into());
        browser.for_pattern = true;
        if tile.svg.is_none() {
            browser.selected_id = Some(tile.motif.symbol_id());
            browser.reveal_selection = true;
        }
        browser
    }

    pub(super) fn selected_source(
        &self,
        proposal: &SymbolPlacementProposal,
    ) -> Option<&SymbolEntry> {
        self.catalog
            .get(self.selected_id.as_deref()?)
            .filter(|entry| entry.stored == proposal.stored)
    }

    pub(super) fn new_with_cache(
        catalog: Arc<SymbolCatalog>,
        catalog_directory: Option<PathBuf>,
    ) -> Self {
        let mut browser = Self {
            catalog,
            context: None,
            for_pattern: false,
            reveal_selection: false,
            thumbnails: thumbnails::Thumbnails::default(),
            query: String::new(),
            collection: "sparkline".into(),
            collection_only: false,
            show_manager: false,
            library_query: String::new(),
            collections: Vec::new(),
            size_mm: 20.0,
            generation: 0,
            search: None,
            search_requested: false,
            preview_requested: false,
            results: vec![],
            selected_id: None,
            grid_offset: 0.0,
            preview: None,
            preview_job: None,
            catalog_job: None,
            catalog_directory,
            error: None,
            feedback: None,
        };
        browser.start_search();
        browser
    }

    fn start_collection_operation(&mut self, ctx: &egui::Context, prefix: String, remove: bool) {
        if self.catalog_job.is_some() {
            return;
        }
        let Some(directory) = self.catalog_directory.clone() else {
            self.error = Some(BrowserError::semantic("symbol_browser.catalog_unavailable"));
            return;
        };
        let Some(collection) = crate::symbols::registry::registry()
            .collections
            .iter()
            .find(|row| row.prefix == prefix)
        else {
            return;
        };
        let current = (*self.catalog).clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let progress = Arc::new(crate::symbols::library_operations::LibraryProgress::new(
            if remove { 0 } else { collection.bytes },
        ));
        let worker_progress = Arc::clone(&progress);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = if remove {
                crate::symbols::library_operations::remove_collection(
                    &current,
                    &directory,
                    &prefix,
                    &worker_cancel,
                )
            } else {
                crate::symbols::library_operations::install_collection(
                    &current,
                    &directory,
                    collection,
                    &worker_cancel,
                    &worker_progress,
                )
            };
            let _ = tx.send(result.map(|catalog| (catalog, None)));
        });
        self.error = None;
        self.feedback = Some(tr_with(
            ctx,
            if remove {
                "symbol_manager.removing"
            } else {
                "symbol_browser.installing"
            },
            &[("name", collection.name.clone())],
        ));
        self.catalog_job = Some(CatalogJob {
            durable_operation: true,
            progress: if remove { None } else { Some(progress) },
            cancel,
            rx,
            failure_key: "symbol_browser.install_failed",
        });
    }

    fn start_local_import(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.catalog_job.is_some() {
            return;
        }
        let current = (*self.catalog).clone();
        let directory = self.catalog_directory.clone();
        let title = path
            .file_stem()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| tr(ctx, "symbol_browser.local_symbol"));
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::fs::metadata(&path)
                .map_err(|error| format!("Could not inspect local symbol: {error}"))
                .and_then(|metadata| {
                    if metadata.len() > crate::symbols::MAX_PACK_BYTES as u64 {
                        Err("Local symbol exceeds supported limits".into())
                    } else {
                        std::fs::read(&path)
                            .map_err(|error| format!("Could not read local symbol: {error}"))
                    }
                })
                .and_then(|payload| {
                    let directory = directory
                        .as_deref()
                        .ok_or("Local symbol library directory is unavailable")?;
                    crate::symbols::install_local_svg(
                        &current,
                        directory,
                        &title,
                        &payload,
                        &worker_cancel,
                    )
                });
            let _ = tx.send(result.map(|(catalog, id)| (catalog, Some(id))));
        });
        self.error = None;
        self.feedback = Some(tr(ctx, "symbol_browser.importing"));
        self.catalog_job = Some(CatalogJob {
            durable_operation: true,
            progress: None,
            cancel,
            rx,
            failure_key: "symbol_browser.import_failed",
        });
    }

    fn cancel_catalog_job(&mut self) {
        if let Some(job) = &self.catalog_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn start_search(&mut self) {
        self.thumbnails.clear();
        if let Some(job) = &self.search {
            job.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(job) = &self.preview_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.generation = self.generation.wrapping_add(1);
        self.preview = None;
        self.preview_requested = false;
        self.results.clear();
        self.error = None;
        self.search_requested = true;
        if self.search.is_none() {
            self.launch_search();
        }
    }

    fn launch_search(&mut self) {
        self.search_requested = false;
        let generation = self.generation;
        let query = self.query.clone();
        let prefix =
            (query.trim().is_empty() || self.collection_only).then(|| self.collection.clone());
        let catalog = Arc::clone(&self.catalog);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut collections: std::collections::BTreeMap<_, _> = catalog
                .entries()
                .map(|entry| {
                    (
                        entry.browser_collection().to_owned(),
                        entry.stored.collection.clone(),
                    )
                })
                .collect();
            for (prefix, name) in catalog.installed_collection_names() {
                collections.insert(prefix.clone(), name.clone());
            }
            let mut found = catalog.search(&query, catalog.len(), &worker_cancel);
            if let Some(prefix) = prefix {
                found.retain(|entry| entry.browser_collection() == prefix);
            }
            if !worker_cancel.load(Ordering::Relaxed) {
                let _ = tx.send(SearchResult {
                    entries: found,
                    collections: collections
                        .remove_entry(MOTIF_COLLECTION)
                        .into_iter()
                        .chain(collections)
                        .collect(),
                });
            }
        });
        self.search = Some(SearchJob {
            generation,
            cancel,
            rx,
        });
    }

    fn start_preview(&mut self) {
        if let Some(job) = &self.preview_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.preview = None;
        self.error = None;
        self.preview_requested = self.selected_id.is_some();
        if self.preview_job.is_none() && self.preview_requested {
            self.launch_preview();
        }
    }

    fn launch_preview(&mut self) {
        self.preview_requested = false;
        let Some(symbol_id) = self.selected_id.clone() else {
            return;
        };
        let generation = self.generation;
        let size_mm = self.size_mm;
        let catalog = Arc::clone(&self.catalog);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let job_id = symbol_id.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = catalog.place(&job_id, size_mm, &worker_cancel);
            if !worker_cancel.load(Ordering::Relaxed) {
                let _ = tx.send(result);
            }
        });
        self.preview_job = Some(PreviewJob {
            generation,
            symbol_id,
            cancel,
            rx,
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.catalog_job.take() {
            match job.rx.try_recv() {
                Ok(result)
                    if job.cancel.load(Ordering::Relaxed)
                        && (!job.durable_operation || result.is_err()) => {}
                Err(mpsc::TryRecvError::Disconnected) if job.cancel.load(Ordering::Relaxed) => {}
                Ok(Ok((catalog, selected))) => {
                    self.catalog = Arc::new(catalog);
                    if let Some((prefix, _)) = selected.as_deref().and_then(|id| id.split_once(':'))
                    {
                        self.collection = prefix.to_owned();
                        self.query.clear();
                    }
                    if !self.for_pattern || selected.is_some() {
                        self.selected_id = selected;
                    }
                    self.feedback = Some(tr(ctx, "symbol_browser.library_ready"));
                    self.start_search();
                }
                Ok(Err(error)) => {
                    self.error = Some(BrowserError::with_details(job.failure_key, error));
                    self.feedback = None;
                }
                Err(mpsc::TryRecvError::Empty) => self.catalog_job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some(BrowserError::semantic(
                        "symbol_browser.library_worker_stopped",
                    ));
                    self.feedback = None;
                }
            }
        }
        if let Some(job) = self.search.take() {
            match job.rx.try_recv() {
                Ok(results) if job.generation == self.generation => {
                    self.results = results.entries;
                    self.collections = results.collections;
                    let selected_exists = self.selected_id.as_ref().is_some_and(|selected| {
                        self.results
                            .iter()
                            .any(|entry| &entry.stored.id == selected)
                    });
                    if !selected_exists {
                        self.selected_id = None;
                    }
                    self.start_preview();
                }
                Ok(_) | Err(mpsc::TryRecvError::Disconnected) => {}
                Err(mpsc::TryRecvError::Empty) => self.search = Some(job),
            }
        }
        if let Some(job) = self.preview_job.take() {
            match job.rx.try_recv() {
                Ok(result)
                    if !job.cancel.load(Ordering::Relaxed)
                        && job.generation == self.generation
                        && self.selected_id.as_deref() == Some(job.symbol_id.as_str()) =>
                {
                    match result {
                        Ok(proposal) => self.preview = Some(proposal),
                        Err(error) => {
                            self.error = Some(BrowserError::with_details(
                                "symbol_browser.preview_failed",
                                error,
                            ))
                        }
                    }
                }
                Ok(_) | Err(mpsc::TryRecvError::Disconnected) => {}
                Err(mpsc::TryRecvError::Empty) => self.preview_job = Some(job),
            }
        }
        if self.catalog_job.is_none()
            && self.search.is_none()
            && !self.collections.is_empty()
            && self.error.is_none()
            && !self
                .collections
                .iter()
                .any(|(prefix, _)| prefix == &self.collection)
        {
            self.collection = "sparkline".into();
            self.start_search();
        }
        if self.search.is_none() && self.search_requested {
            self.launch_search();
        }
        if self.preview_job.is_none() && self.preview_requested {
            self.launch_preview();
        }
        if self.search.is_some() || self.preview_job.is_some() || self.catalog_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) -> SymbolBrowserAction {
        self.poll(ctx);
        let manager_was_open = self.show_manager;
        let patterns = self.for_pattern || self.collection == MOTIF_COLLECTION;
        let mut action = SymbolBrowserAction::None;
        let mut search_changed = false;
        let mut select = None;
        let mut collection_selected = None;
        let response = egui::Modal::new(egui::Id::new("sparkline-symbol-browser"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let browser_width = (ctx.screen_rect().width() - 48.0)
                    .clamp(280.0, if self.for_pattern { 872. } else { 820. });
                ui.set_width(browser_width);
                let grid_width = browser_width - 180.0 - ui.spacing().item_spacing.x - 2.0;
                let content_height = (ctx.screen_rect().height() - 200.0).clamp(150.0, 560.0);
                ui.heading(tr(
                    ctx,
                    if self.for_pattern {
                        "motif.selector"
                    } else {
                        "symbol_browser.title"
                    },
                ));
                ui.horizontal(|ui| {
                    let scope = tr(ctx, "symbol_browser.collection_only");
                    let scope_width = ui.fonts(|fonts| {
                        fonts
                            .layout_no_wrap(
                                scope.clone(),
                                egui::FontId::proportional(14.0),
                                Color32::WHITE,
                            )
                            .size()
                            .x
                    }) + 30.0;
                    let search = ui
                        .add_sized(
                            Vec2::new((ui.available_width() - scope_width - 116.0).max(80.0), 30.0),
                            egui::TextEdit::singleline(&mut self.query)
                                .vertical_align(egui::Align::Center)
                                .hint_text(tr(
                                    ctx,
                                    if patterns {
                                        "motif.search"
                                    } else {
                                        "symbol_browser.search_hint"
                                    },
                                )),
                        )
                        .on_hover_text(tr(
                            ctx,
                            if patterns {
                                "motif.search_help"
                            } else {
                                "symbol_browser.search_help"
                            },
                        ));
                    search_changed = (search.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                        || manager::action_button(
                            ui,
                            "symbols",
                            &tr(ctx, "symbol_browser.search"),
                            true,
                            Vec2::new(100.0, 30.0),
                        )
                        .clicked();
                    search_changed |= ui.checkbox(&mut self.collection_only, scope).changed();
                });
                ui.add_space(4.0);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(180.0, content_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(180.0);
                            egui::Frame::new()
                                .fill(ui.visuals().extreme_bg_color)
                                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                                .show(ui, |ui| {
                                    ui.set_width(178.0);
                                    egui::ScrollArea::vertical()
                                        .id_salt("symbol-collections")
                                        .max_height(content_height - 40.0)
                                        .min_scrolled_height(content_height - 40.0)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            let patterns = tr(ctx, "motif.collection");
                                            for (prefix, name) in &self.collections {
                                                let name = if prefix == MOTIF_COLLECTION {
                                                    &patterns
                                                } else {
                                                    name
                                                };
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            super::form_controls::selected_text(
                                                                ui,
                                                                name.as_str(),
                                                                &self.collection == prefix,
                                                            ),
                                                        )
                                                        .min_size(Vec2::new(
                                                            ui.available_width(),
                                                            22.0,
                                                        ))
                                                        .frame(false)
                                                        .selected(&self.collection == prefix)
                                                        .truncate(),
                                                    )
                                                    .clicked()
                                                {
                                                    collection_selected = Some(prefix.clone());
                                                }
                                            }
                                        });
                                });
                            if !self.for_pattern
                                && manager::action_button(
                                    ui,
                                    "symbols",
                                    &tr(ctx, "symbol_browser.manage_libraries"),
                                    true,
                                    Vec2::new(180.0, 32.0),
                                )
                                .clicked()
                            {
                                self.show_manager = true;
                            }
                        },
                    );
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .show(ui, |ui| {
                            ui.set_width(grid_width);
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                                let columns =
                                    (ui.available_width() / 108.0).floor().max(1.0) as usize;
                                let rows = self.results.len().div_ceil(columns);
                                let mut visible = Vec::new();
                                let grid_id = ui.make_persistent_id("symbol-grid-focus");
                                let grid_rect = Rect::from_min_size(
                                    ui.next_widget_position(),
                                    Vec2::new(ui.available_width(), content_height),
                                );
                                let grid = ui.interact(
                                    grid_rect,
                                    grid_id,
                                    Sense::focusable_noninteractive(),
                                );
                                let mut requested_offset = None;
                                if self.reveal_selection && !self.results.is_empty() {
                                    self.reveal_selection = false;
                                    if let Some(idx) = self.results.iter().position(|e| {
                                        Some(&e.stored.id) == self.selected_id.as_ref()
                                    }) {
                                        requested_offset = Some(navigation::reveal_offset(
                                            idx,
                                            columns,
                                            0.,
                                            content_height,
                                        ));
                                    }
                                }
                                if grid.has_focus() && !manager_was_open {
                                    ui.memory_mut(|memory| {
                                        memory.set_focus_lock_filter(
                                            grid_id,
                                            egui::EventFilter {
                                                horizontal_arrows: true,
                                                vertical_arrows: true,
                                                ..Default::default()
                                            },
                                        )
                                    });
                                    let current = self.selected_id.as_ref().and_then(|id| {
                                        self.results.iter().position(|entry| &entry.stored.id == id)
                                    });
                                    for key in [
                                        egui::Key::ArrowLeft,
                                        egui::Key::ArrowRight,
                                        egui::Key::ArrowUp,
                                        egui::Key::ArrowDown,
                                        egui::Key::Home,
                                        egui::Key::End,
                                        egui::Key::PageUp,
                                        egui::Key::PageDown,
                                    ] {
                                        if ui.input_mut(|input| {
                                            input.consume_key(egui::Modifiers::NONE, key)
                                        }) {
                                            if let Some(index) = navigation::destination(
                                                current,
                                                self.results.len(),
                                                columns,
                                                (content_height / 108.0) as usize,
                                                key,
                                            ) {
                                                select =
                                                    Some(self.results[index].stored.id.clone());
                                                requested_offset = Some(navigation::reveal_offset(
                                                    index,
                                                    columns,
                                                    self.grid_offset,
                                                    content_height,
                                                ));
                                            }
                                            break;
                                        }
                                    }
                                }
                                let mut scroll =
                                    egui::ScrollArea::vertical().id_salt("symbol-results");
                                if let Some(offset) = requested_offset {
                                    scroll = scroll.vertical_scroll_offset(offset);
                                }
                                let grid_output = scroll
                                    .max_height(content_height)
                                    .min_scrolled_height(content_height)
                                    .auto_shrink([false, false])
                                    .show_rows(ui, 104.0, rows, |ui, range| {
                                        for row in range {
                                            ui.horizontal(|ui| {
                                                for index in row * columns
                                                    ..((row + 1) * columns).min(self.results.len())
                                                {
                                                    let entry = &self.results[index];
                                                    let title = entry.motif().map_or_else(
                                                        || entry.stored.title.clone(),
                                                        |m| tr(ctx, m.label()),
                                                    );
                                                    let selected = self.selected_id.as_deref()
                                                        == Some(entry.stored.id.as_str());
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        Vec2::splat(104.0),
                                                        Sense::hover(),
                                                    );
                                                    let response = ui.interact(
                                                        rect,
                                                        grid_id.with(&entry.stored.id),
                                                        Sense::click(),
                                                    );
                                                    response.widget_info(|| {
                                                        egui::WidgetInfo::selected(
                                                            egui::WidgetType::SelectableLabel,
                                                            true,
                                                            selected,
                                                            &title,
                                                        )
                                                    });
                                                    if selected {
                                                        ui.painter().rect_filled(
                                                            rect,
                                                            3.0,
                                                            ui.visuals().selection.bg_fill,
                                                        );
                                                    }
                                                    if let Some(texture) =
                                                        self.thumbnails.texture(&entry.stored.id)
                                                    {
                                                        let image = Rect::from_center_size(
                                                            Pos2::new(
                                                                rect.center().x,
                                                                rect.top() + 34.0,
                                                            ),
                                                            Vec2::splat(64.0),
                                                        );
                                                        ui.painter().image(
                                                            texture.id(),
                                                            image,
                                                            Rect::from_min_max(
                                                                Pos2::ZERO,
                                                                Pos2::new(1.0, 1.0),
                                                            ),
                                                            Color32::WHITE,
                                                        );
                                                    }
                                                    if self
                                                        .thumbnails
                                                        .error(&entry.stored.id)
                                                        .is_some()
                                                    {
                                                        let label = ui.painter().layout(
                                                            tr(ctx, "symbol_browser.unavailable"),
                                                            egui::FontId::proportional(11.0),
                                                            ui.visuals().weak_text_color(),
                                                            100.0,
                                                        );
                                                        ui.painter().with_clip_rect(rect).galley(
                                                            Pos2::new(
                                                                rect.left() + 2.0,
                                                                rect.top() + 24.0,
                                                            ),
                                                            label,
                                                            ui.visuals().weak_text_color(),
                                                        );
                                                    }
                                                    let ink = if selected {
                                                        ui.visuals().selection.stroke.color
                                                    } else {
                                                        ui.visuals().text_color()
                                                    };
                                                    let galley = ui.painter().layout(
                                                        title,
                                                        egui::FontId::proportional(14.0),
                                                        ink,
                                                        100.0,
                                                    );
                                                    ui.painter().with_clip_rect(rect).galley(
                                                        Pos2::new(
                                                            rect.center().x - galley.size().x / 2.0,
                                                            rect.top() + 70.0,
                                                        ),
                                                        galley,
                                                        ink,
                                                    );
                                                    let hint = self
                                                        .thumbnails
                                                        .error(&entry.stored.id)
                                                        .map_or_else(
                                                            || entry.stored.id.clone(),
                                                            |error| {
                                                                format!(
                                                                    "{}\n{}",
                                                                    entry.stored.id, error
                                                                )
                                                            },
                                                        );
                                                    if response.on_hover_text(hint).clicked() {
                                                        grid.request_focus();
                                                        select = Some(entry.stored.id.clone());
                                                    }
                                                    visible.push(entry.clone());
                                                }
                                            });
                                        }
                                    });
                                self.grid_offset = grid_output.state.offset.y;
                                self.thumbnails.request(ctx, visible);
                            });
                        });
                });
                if self.search.is_some() || self.preview_job.is_some() || self.catalog_job.is_some()
                {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if let Some(feedback) = &self.feedback {
                            ui.small(feedback);
                        }
                    });
                }
                if (self.results.is_empty() && self.search.is_none()) || self.error.is_some() {
                    egui::ScrollArea::vertical()
                        .id_salt("symbol-feedback")
                        .max_height(56.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.results.is_empty() && self.search.is_none() {
                                ui.label(tr(ctx, "symbol_browser.no_matches"));
                            }
                            if let Some(error) = &self.error {
                                if let Some(details) = &error.details {
                                    super::form_controls::error_details(
                                        ui,
                                        error.summary_key,
                                        details,
                                    );
                                } else {
                                    ui.colored_label(
                                        ui.visuals().error_fg_color,
                                        tr(ctx, error.summary_key),
                                    );
                                }
                            }
                        });
                }
                let ready = self.preview.is_some()
                    && self
                        .selected_id
                        .as_deref()
                        .is_some_and(|id| self.thumbnails.texture(id).is_some());
                let actions = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text_and_reason(
                        ui,
                        ready,
                        &tr(ctx, "settings_cancel"),
                        &tr(
                            ctx,
                            if self.for_pattern {
                                "motif.use"
                            } else {
                                "symbol_browser.insert"
                            },
                        ),
                        &tr(ctx, "symbol_browser.insert_requires"),
                    )
                });
                if actions.apply {
                    action = SymbolBrowserAction::Insert(Box::new(
                        self.preview.take().expect("enabled preview exists"),
                    ));
                }
                if actions.cancel {
                    action = SymbolBrowserAction::Cancel;
                }
            });
        if response.should_close() && !manager_was_open && !self.show_manager {
            action = SymbolBrowserAction::Cancel;
        }
        if self.show_manager {
            self.library_manager(ctx);
        }
        if let Some(collection) = collection_selected {
            if collection != self.collection {
                self.query.clear();
            }
            self.collection = collection;
            self.selected_id = None;
            self.start_search();
        } else if search_changed {
            self.start_search();
        } else if let Some(selected) = select {
            if self.selected_id.as_ref() != Some(&selected) {
                self.selected_id = Some(selected);
                self.start_preview();
            }
        }
        action
    }
}

impl Drop for SymbolBrowser {
    fn drop(&mut self) {
        if let Some(job) = &self.search {
            job.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(job) = &self.preview_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(job) = &self.catalog_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Studio {
    pub(super) fn open_symbol_browser(&mut self) {
        if self.machine_busy() {
            self.notice = super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "symbol_browser.machine_busy",
            );
            return;
        }
        self.return_to_page_editing();
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::Symbol);
        self.symbol_placement = None;
        let cache = self
            .preferences_path
            .parent()
            .map(|directory| directory.join("symbols"));
        let mut browser = SymbolBrowser::load(cache, self.preferences.symbol_collection.clone());
        browser.context = Some((self.revision, self.doc.active_job, self.doc.active_page));
        self.symbol_browser = Some(browser);
    }

    pub(super) fn symbol_browser_modal(&mut self, ctx: &egui::Context) {
        let Some(mut browser) = self.symbol_browser.take() else {
            return;
        };
        if browser.context != Some((self.revision, self.doc.active_job, self.doc.active_page)) {
            self.notice = tr(ctx, "symbol_browser.artwork_changed");
            return;
        }
        let action = browser.show(ctx);
        self.apply_symbol_browser_action(ctx, browser, action);
    }

    fn apply_symbol_browser_action(
        &mut self,
        ctx: &egui::Context,
        mut browser: SymbolBrowser,
        action: SymbolBrowserAction,
    ) {
        if !matches!(action, SymbolBrowserAction::None)
            && browser.collection != self.preferences.symbol_collection
        {
            let mut draft = self.preferences.clone();
            draft.symbol_collection = browser.collection.clone();
            if let Err(error) =
                crate::preferences::save_preferences_atomic(&self.preferences_path, &draft)
            {
                if matches!(action, SymbolBrowserAction::Cancel) {
                    self.fail_notice("settings.notice.save_failed", error.to_string());
                    return;
                }
                if let SymbolBrowserAction::Insert(proposal) = action {
                    browser.preview = Some(*proposal);
                }
                browser.error = Some(BrowserError::with_details(
                    "settings.notice.save_failed",
                    error.to_string(),
                ));
                self.symbol_browser = Some(browser);
                return;
            }
            self.preferences = draft;
        }
        match action {
            SymbolBrowserAction::None => self.symbol_browser = Some(browser),
            SymbolBrowserAction::Cancel => {
                self.notice = tr(ctx, "symbol_browser.insertion_cancelled");
            }
            SymbolBrowserAction::Insert(proposal) => {
                let page_size = self.doc.page_size();
                self.symbol_placement = Some(SymbolPlacementState {
                    position: [page_size[0] / 2.0, page_size[1] / 2.0],
                    proposal: *proposal,
                    revision: self.revision,
                    job: self.doc.active_job,
                    page: self.doc.active_page,
                });
                self.notice = tr(ctx, "symbol_browser.placement_help");
            }
        }
    }

    pub(super) fn move_symbol_preview(&mut self, position: [f64; 2]) {
        if let Some(state) = &mut self.symbol_placement {
            if state.revision == self.revision
                && state.job == self.doc.active_job
                && state.page == self.doc.active_page
                && position.iter().all(|value| value.is_finite())
            {
                state.position = position;
            }
        }
    }

    pub(super) fn symbol_preview_paths(&self) -> Option<Vec<kurbo::BezPath>> {
        let state = self.symbol_placement.as_ref()?;
        if state.revision != self.revision
            || state.job != self.doc.active_job
            || state.page != self.doc.active_page
        {
            return None;
        }
        let translation = kurbo::Affine::translate((
            state.position[0] - state.proposal.footprint_mm[0] / 2.0,
            state.position[1] - state.proposal.footprint_mm[1] / 2.0,
        ));
        Some(
            state
                .proposal
                .paths
                .iter()
                .map(|path| translation * path.clone())
                .collect(),
        )
    }

    pub(super) fn place_symbol_at(&mut self, position: [f64; 2]) -> Result<u64, String> {
        let locale = super::localization::locale_for_preference(self.preferences.display.language);
        let state = self.symbol_placement.take().ok_or_else(|| {
            super::localization::text_for(locale, "symbol_browser.choose_before_placing")
        })?;
        if state.revision != self.revision
            || state.job != self.doc.active_job
            || state.page != self.doc.active_page
        {
            return Err(super::localization::text_for(
                locale,
                "symbol_browser.artwork_changed",
            ));
        }
        if position.iter().any(|value| !value.is_finite()) {
            return Err(super::localization::text_for(
                locale,
                "symbol_browser.position_invalid",
            ));
        }
        state.proposal.stored.validate()?;
        let translation = kurbo::Affine::translate((
            position[0] - state.proposal.footprint_mm[0] / 2.0,
            position[1] - state.proposal.footprint_mm[1] / 2.0,
        ));
        let mut merged = kurbo::BezPath::new();
        for path in &state.proposal.paths {
            merged.extend((translation * path.clone()).elements().iter().copied());
        }
        if merged.is_empty() {
            return Err(super::localization::text_for(
                locale,
                "symbol_browser.no_geometry",
            ));
        }
        let bounds = merged.bounding_box();
        let page = self.doc.active_page_record()?;
        let tolerance = 1e-9;
        if bounds.x0 < -tolerance
            || bounds.y0 < -tolerance
            || bounds.x1 > page.size[0] + tolerance
            || bounds.y1 > page.size[1] + tolerance
        {
            self.symbol_placement = Some(SymbolPlacementState { position, ..state });
            return Err(super::localization::text_for(
                locale,
                "symbol_browser.inside_page",
            ));
        }

        let before = self.doc.clone();
        let draft = self.doc.clone();
        let line_layer = match draft
            .layers
            .iter()
            .find(|layer| {
                layer.id == draft.active_layer_id()
                    && layer
                        .program
                        .stages()
                        .iter()
                        .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Line)
            })
            .or_else(|| {
                draft.layers.iter().find(|layer| {
                    layer
                        .program
                        .stages()
                        .iter()
                        .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Line)
                })
            })
            .map(|layer| layer.id)
        {
            Some(layer) => layer,
            None => {
                self.symbol_placement = Some(SymbolPlacementState { position, ..state });
                return Err(super::localization::text_for(
                    locale,
                    "symbol_browser.line_layer_required",
                ));
            }
        };
        let insertion = crate::commands::symbols::propose(
            &draft,
            &state.proposal,
            draft.active_page,
            line_layer,
            position,
            0.,
            &AtomicBool::new(false),
        )?;
        let object_id = insertion.selection[0];
        self.doc = insertion.document;
        self.geometry_reads.borrow_mut().clear();
        if self.commit_change(before) {
            self.selected = Some(object_id);
            self.selection.clear();
            self.selection.insert(object_id);
            self.notice = super::localization::text_for(locale, "symbol_browser.inserted");
        }
        Ok(object_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_keyboard_reveals_stable_selection_and_does_not_capture_search_or_manager() {
        fn text_position(shape: &egui::Shape, wanted: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == wanted => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| text_position(s, wanted)),
                _ => None,
            }
        }
        fn frame(
            ctx: &egui::Context,
            browser: &mut SymbolBrowser,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    assert!(matches!(browser.show(ctx), SymbolBrowserAction::None));
                },
            )
        }
        fn click(ctx: &egui::Context, browser: &mut SymbolBrowser, pos: Pos2) {
            for pressed in [true, false] {
                frame(
                    ctx,
                    browser,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        }
        fn key(ctx: &egui::Context, browser: &mut SymbolBrowser, key: egui::Key) {
            for pressed in [true, false] {
                frame(
                    ctx,
                    browser,
                    vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        }
        let ctx = egui::Context::default();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        for _ in 0..100 {
            browser.poll(&ctx);
            if !browser.results.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let template = browser.results[0].clone();
        browser.results = (0..83)
            .map(|n| {
                let mut entry = template.clone();
                entry.stored.id = format!("sparkline:test-{n:03}");
                entry.stored.title = format!("Tile {n:03}");
                entry
            })
            .collect();
        frame(&ctx, &mut browser, vec![]);
        let output = frame(&ctx, &mut browser, vec![]);
        let first = output
            .shapes
            .iter()
            .find_map(|s| text_position(&s.shape, "Tile 000"))
            .unwrap();
        click(&ctx, &mut browser, first);
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:test-000"));
        key(&ctx, &mut browser, egui::Key::ArrowRight);
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:test-001"));
        key(&ctx, &mut browser, egui::Key::End);
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:test-082"));
        assert!(browser.grid_offset > 0.0);
        let output = frame(&ctx, &mut browser, vec![]);
        assert!(output
            .shapes
            .iter()
            .any(|s| text_position(&s.shape, "Tile 082").is_some()));
        key(&ctx, &mut browser, egui::Key::Home);
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:test-000"));
        assert_eq!(browser.grid_offset, 0.0);
        let output = frame(&ctx, &mut browser, vec![]);
        let search = tr(&ctx, "symbol_browser.search_hint");
        let search_position = output
            .shapes
            .iter()
            .find_map(|s| text_position(&s.shape, &search))
            .expect("search placeholder");
        click(&ctx, &mut browser, search_position);
        key(&ctx, &mut browser, egui::Key::ArrowRight);
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:test-000"));
        browser.show_manager = true;
        key(&ctx, &mut browser, egui::Key::End);
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:test-000"));
    }

    #[test]
    fn footer_insert_needs_a_preview_and_cancel_closes() {
        let ctx = egui::Context::default();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        let run = |browser: &mut SymbolBrowser, events| {
            let mut action = SymbolBrowserAction::None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ctx| action = browser.show(ctx),
            );
            (output, action)
        };
        let label = |key: &str| super::super::localization::text(&ctx, key);
        let center = |output: &egui::FullOutput, wanted: &str| {
            output
                .shapes
                .iter()
                .find_map(|entry| match &entry.shape {
                    egui::Shape::Text(text) if text.galley.job.text == wanted => {
                        Some(text.pos + text.galley.size() / 2.0)
                    }
                    _ => None,
                })
                .expect(wanted)
        };
        let press = |pos: Pos2, pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        run(&mut browser, vec![]);
        let (output, _) = run(&mut browser, vec![]);
        let insert = center(&output, &label("symbol_browser.insert"));
        let cancel = center(&output, &label("settings_cancel"));
        assert!(cancel.x < insert.x);
        assert!((cancel.y - insert.y).abs() < 0.5);
        run(&mut browser, press(insert, true));
        let (_, action) = run(&mut browser, press(insert, false));
        assert!(matches!(action, SymbolBrowserAction::None));
        run(&mut browser, press(cancel, true));
        let (_, action) = run(&mut browser, press(cancel, false));
        assert!(matches!(action, SymbolBrowserAction::Cancel));
    }

    #[test]
    fn preference_failure_does_not_trap_cancel_or_discard_insert_proposal() {
        let ctx = egui::Context::default();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("preferences.json");
        std::fs::write(&path, b"invalid preferences fixture").unwrap();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.preferences_path = path.clone();
        let before = studio.doc.clone();
        let preferences = studio.preferences.clone();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        browser.collection = "tabler".into();
        let proposal = SymbolCatalog::builtins()
            .place("sparkline:arrow", 20.0, &AtomicBool::new(false))
            .unwrap();
        studio.apply_symbol_browser_action(
            &ctx,
            browser,
            SymbolBrowserAction::Insert(Box::new(proposal)),
        );
        let browser = studio
            .symbol_browser
            .take()
            .expect("failed insertion stays reviewable");
        assert!(browser.preview.is_some());
        assert!(browser.error.is_some());
        studio.apply_symbol_browser_action(&ctx, browser, SymbolBrowserAction::Cancel);
        assert!(studio.symbol_browser.is_none());
        assert!(studio.symbol_placement.is_none());
        assert!(studio.has_notice_details());
        assert_eq!(studio.doc, before);
        assert_eq!(studio.preferences, preferences);
        assert!(studio.history.undo.is_empty());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"invalid preferences fixture"
        );
    }

    #[test]
    fn motif815_regular_browser_still_places_a_pattern_as_artwork() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let browser = SymbolBrowser::load(None, studio.preferences.symbol_collection.clone());
        let id = crate::fill::pattern::Motif::Flowers.symbol_id();
        let proposal = browser
            .catalog
            .place(&id, 20., &AtomicBool::new(false))
            .unwrap();
        let before = studio.doc.clone();
        studio.apply_symbol_browser_action(
            &ctx,
            browser,
            SymbolBrowserAction::Insert(Box::new(proposal)),
        );
        assert_eq!(studio.doc, before);
        assert!(studio.symbol_placement.is_some());
        studio.place_symbol_at([40., 40.]).unwrap();
        assert_eq!(studio.doc.objects.len(), before.objects.len() + 1);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn clipped_symbol_shared_placement_preserves_peers_and_exact_undo_redo() {
        let mut studio = Studio::initialize(&egui::Context::default(), false, None);
        let source = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10"><defs><clipPath id="c"><rect width="20" height="10"/></clipPath></defs><g clip-path="url(#c)"><path fill-rule="evenodd" d="M2 2H18V8H2Z M7 3H13V7H7Z"/></g></svg>"#;
        let (catalog, id) = SymbolCatalog::builtins()
            .with_local_svg("Clipping regression", source, &AtomicBool::new(false))
            .unwrap();
        let proposal = catalog.place(&id, 20.0, &AtomicBool::new(false)).unwrap();
        let expected_paths = proposal.paths.clone();
        let before = studio.doc.clone();
        studio.symbol_placement = Some(SymbolPlacementState {
            proposal,
            revision: studio.revision,
            job: studio.doc.active_job,
            page: studio.doc.active_page,
            position: [40.0, 40.0],
        });
        assert_eq!(
            studio.symbol_preview_paths().unwrap().len(),
            expected_paths.len()
        );
        studio.place_symbol_at([40.0, 40.0]).unwrap();
        let inserted = studio.doc.clone();
        assert_ne!(inserted, before);
        assert_eq!(studio.history.undo.len(), 1);
        studio.undo_action();
        assert_eq!(studio.doc, before);
        studio.redo_action();
        assert_eq!(studio.doc, inserted);
    }

    #[test]
    fn placement_context_drift_is_non_mutating_and_valid_placement_round_trips() {
        for change in 0..4 {
            let mut studio = Studio::initialize(&egui::Context::default(), false, None);
            let proposal = SymbolCatalog::builtins()
                .place("sparkline:arrow", 20.0, &AtomicBool::new(false))
                .unwrap();
            studio.symbol_placement = Some(SymbolPlacementState {
                proposal,
                revision: studio.revision,
                job: studio.doc.active_job,
                page: studio.doc.active_page,
                position: [40.0, 40.0],
            });
            match change {
                0 => studio.revision += 1,
                1 => studio.doc.active_job += 1,
                2 => studio.doc.active_page += 1,
                _ => {}
            }
            let before = studio.doc.clone();
            if change < 3 {
                assert!(studio.symbol_preview_paths().is_none());
                studio.move_symbol_preview([50.0, 50.0]);
                assert_eq!(
                    studio.symbol_placement.as_ref().unwrap().position,
                    [40.0, 40.0]
                );
                assert!(studio.place_symbol_at([40.0, 40.0]).is_err());
                assert_eq!(studio.doc, before);
                assert!(studio.history.undo.is_empty());
            } else {
                assert!(studio.symbol_preview_paths().is_some());
                studio.place_symbol_at([40.0, 40.0]).unwrap();
                let inserted = studio.doc.clone();
                assert_ne!(inserted, before);
                studio.undo_action();
                assert_eq!(studio.doc, before);
                studio.redo_action();
                assert_eq!(studio.doc, inserted);
            }
        }
    }

    #[test]
    fn changed_browser_context_closes_without_document_mutation() {
        for change in 0..3 {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            studio.open_symbol_browser();
            match change {
                0 => studio.revision += 1,
                1 => studio.doc.active_job += 1,
                _ => studio.doc.active_page += 1,
            }
            let before = studio.doc.clone();
            studio.symbol_browser_modal(&ctx);
            assert!(studio.symbol_browser.is_none());
            assert!(studio.symbol_placement.is_none());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn collection_preference_defaults_and_round_trips() {
        let mut preferences: crate::preferences::Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(preferences.symbol_collection, "sparkline");
        preferences.symbol_collection = "tabler".into();
        let encoded = serde_json::to_string(&preferences).unwrap();
        let restored: crate::preferences::Preferences = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.symbol_collection, "tabler");
    }

    #[test]
    fn absent_collection_falls_back_after_catalog_is_ready() {
        let ctx = egui::Context::default();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        browser.collection = "removed-collection".into();
        browser.start_search();
        for _ in 0..100 {
            browser.poll(&ctx);
            if browser.collection == "sparkline" && !browser.results.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(browser.collection, "sparkline");
        assert!(!browser.results.is_empty());
    }

    #[test]
    fn modal_worker_returns_proposal_without_document_access() {
        let catalog = Arc::new(SymbolCatalog::builtins());
        let mut browser = SymbolBrowser::new_with_cache(catalog, None);
        browser.selected_id = Some("sparkline:arrow".into());
        for _ in 0..100 {
            browser.poll(&egui::Context::default());
            if browser.preview.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let proposal = browser.preview.as_ref().expect("preview completes");
        assert_eq!(proposal.stored.id, "sparkline:arrow");
        assert!(!proposal.paths.is_empty());
    }

    #[test]
    fn preview_does_not_cancel_pending_catalog_loading() {
        let ctx = egui::Context::default();
        let catalog = Arc::new(SymbolCatalog::builtins());
        let mut browser = SymbolBrowser::new_with_cache(Arc::clone(&catalog), None);
        if let Some(search) = browser.search.take() {
            search.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        browser.catalog_job = Some(CatalogJob {
            durable_operation: false,
            progress: None,
            cancel: Arc::clone(&cancel),
            rx: receiver,
            failure_key: "symbol_browser.load_failed",
        });
        browser.selected_id = Some("sparkline:arrow".into());
        browser.start_preview();
        assert!(!cancel.load(Ordering::Relaxed));
        assert!(browser.catalog_job.is_some());
        sender
            .send(Ok(((*catalog).clone(), Some("sparkline:star".into()))))
            .unwrap();
        let generation = browser.generation;
        browser.poll(&ctx);
        assert!(browser.catalog_job.is_none());
        assert_eq!(browser.selected_id.as_deref(), Some("sparkline:star"));
        assert_eq!(browser.generation, generation + 1);
        // The new search can finish within the same poll that starts it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while browser.preview.is_none() {
            assert!(browser.error.is_none());
            assert!(
                std::time::Instant::now() < deadline,
                "Expected the new preview"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
            browser.poll(&ctx);
        }
        assert!(browser.search.is_none());
        assert_eq!(
            browser.preview.as_ref().unwrap().stored.id,
            "sparkline:star"
        );
        assert!(!cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn replacing_search_cancels_old_generation() {
        let catalog = Arc::new(SymbolCatalog::builtins());
        let mut browser = SymbolBrowser::new_with_cache(catalog, None);
        browser.query = "star".into();
        browser.start_search();
        let active_generation = browser.generation;
        assert_ne!(
            browser.search.as_ref().unwrap().generation,
            active_generation
        );
        assert!(browser
            .search
            .as_ref()
            .unwrap()
            .cancel
            .load(Ordering::Relaxed));
        assert!(browser.search_requested);
        assert!(browser.preview.is_none());
    }

    #[test]
    fn cancelled_catalog_result_is_not_adopted_and_slot_is_retained() {
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        let (sender, receiver) = mpsc::channel();
        browser.catalog_job = Some(CatalogJob {
            durable_operation: false,
            progress: None,
            cancel: Arc::new(AtomicBool::new(false)),
            rx: receiver,
            failure_key: "symbol_browser.load_failed",
        });
        browser.cancel_catalog_job();
        assert!(browser.catalog_job.is_some());
        sender.send(Ok((SymbolCatalog::default(), None))).unwrap();
        browser.poll(&egui::Context::default());
        assert_eq!(browser.catalog.len(), 10);
        assert!(browser.catalog_job.is_none());
    }

    #[test]
    fn browsing_keeps_large_collections_complete_and_scopes_search() {
        use sha2::Digest;
        let icons: serde_json::Map<String, serde_json::Value> = (0..1005)
            .map(|id| {
                (
                    format!("item-{id:04}"),
                    serde_json::json!({"body":"<path d='M0 0L10 10'/>"}),
                )
            })
            .collect();
        let payload =
            serde_json::to_vec(&serde_json::json!({"prefix":"tabler","icons":icons})).unwrap();
        let mut manifest = crate::symbols::pinned_packs().remove(0).admission;
        manifest.prefix = "tabler".into();
        manifest.expected_sha256 = format!("{:x}", sha2::Sha256::digest(&payload));
        let catalog = SymbolCatalog::builtins()
            .with_iconify_json(&payload, &manifest, &AtomicBool::new(false))
            .unwrap();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(catalog), None);
        let ctx = egui::Context::default();
        let settle = |browser: &mut SymbolBrowser| {
            for _ in 0..200 {
                browser.poll(&ctx);
                if browser.search.is_none() && !browser.search_requested {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            panic!("search did not finish");
        };
        browser.collection = "tabler".into();
        browser.start_search();
        settle(&mut browser);
        assert_eq!(browser.results.len(), 1005);
        assert_eq!(
            browser.results.last().unwrap().stored.id,
            "tabler:item-1004"
        );
        assert!(browser.selected_id.is_none());
        browser.query = "arrow".into();
        browser.start_search();
        settle(&mut browser);
        assert_eq!(browser.results[0].stored.id, "sparkline:arrow");
        browser.collection_only = true;
        browser.start_search();
        settle(&mut browser);
        assert!(browser.results.is_empty());
    }

    #[test]
    fn grid_modal_stays_inside_desktop_viewport() {
        let ctx = egui::Context::default();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                browser.show(ctx);
            });
        }
        let rect = ctx
            .memory(|memory| memory.area_rect(egui::Id::new("sparkline-symbol-browser")))
            .unwrap();
        assert!(rect.is_finite());
        assert!(
            screen.contains_rect(rect),
            "modal escaped viewport: {rect:?}"
        );
        assert!(
            rect.height() < 800.0,
            "modal must leave desktop margins: {rect:?}"
        );
    }

    #[test]
    fn motif815_picker_search_recognizes_visible_names_in_both_languages() {
        let browser = SymbolBrowser::for_pattern(None, &Default::default());
        let cancel = AtomicBool::new(false);
        for key in ["fiori", "flowers", "spina di pesce", "chevron"] {
            let matches = browser.catalog.search(key, 100, &cancel);
            assert!(
                matches.iter().any(|entry| entry.motif().is_some()),
                "Missing {key}"
            );
        }
    }

    #[test]
    fn localized_browser_copy_does_not_translate_the_english_search_query() {
        let ctx = egui::Context::default();
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::Italian);
        let catalog = Arc::new(SymbolCatalog::builtins());
        let mut browser = SymbolBrowser::new_with_cache(catalog, None);
        browser.query = "arrow".into();

        assert_eq!(
            tr(&ctx, "symbol_browser.search_hint"),
            "Cerca icone (solo inglese)"
        );
        assert_eq!(browser.query, "arrow");
    }
    #[test]
    fn late_cancel_does_not_discard_successful_durable_operation() {
        let ctx = egui::Context::default();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        let (sender, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(true));
        browser.catalog_job = Some(CatalogJob {
            durable_operation: true,
            progress: None,
            cancel,
            rx,
            failure_key: "symbol_browser.install_failed",
        });
        sender.send(Ok((SymbolCatalog::default(), None))).unwrap();
        browser.poll(&ctx);
        assert!(browser.catalog.is_empty());
        assert!(browser.catalog_job.is_none());
    }

    #[test]
    fn library_manager_stays_inside_desktop_viewport() {
        let ctx = egui::Context::default();
        let mut browser = SymbolBrowser::new_with_cache(Arc::new(SymbolCatalog::builtins()), None);
        browser.show_manager = true;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 900.));
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                browser.show(ctx);
            });
        }
        let rect = ctx
            .memory(|memory| memory.area_rect(egui::Id::new("symbol-library-manager")))
            .unwrap();
        assert!(rect.is_finite());
        assert!(
            screen.contains_rect(rect),
            "manager escaped viewport: {rect:?}"
        );
    }
}
