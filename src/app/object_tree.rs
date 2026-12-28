//! The page outline is a view of the existing artwork. No parallel document.
use super::localization::text;
use super::*;
use std::collections::{BTreeMap, HashMap};
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Branch(u64, Option<u64>);
#[derive(Clone, PartialEq)]
struct Key {
    revision: u64,
    page: u64,
    job: u64,
    query: String,
    closed: BTreeSet<Branch>,
    reveal: Option<u64>,
}
impl Key {
    fn new(revision: u64, doc: &Document) -> Self {
        Self {
            revision,
            page: doc.active_page,
            job: doc.active_job,
            query: String::new(),
            closed: Default::default(),
            reveal: None,
        }
    }
    fn current(&self, revision: u64, doc: &Document) -> bool {
        (revision, doc.active_page, doc.active_job) == (self.revision, self.page, self.job)
    }
}
#[derive(Clone, Copy)]
enum Item {
    Header(Branch, usize, usize, bool, usize),
    Leaf(usize, usize),
}
#[derive(Default)]
struct List {
    rows: Vec<Item>,
    count: usize,
    reveal: Option<usize>,
    opened: BTreeSet<Branch>,
}

#[cfg(test)]
thread_local! {
    static GROUP_MATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn build(doc: &Document, key: &Key, stop: &AtomicBool) -> Option<List> {
    if stop.load(Ordering::Acquire) || !key.current(key.revision, doc) {
        return None;
    }
    let mut groups = HashMap::new();
    let mut parents = HashMap::new();
    for (i, g) in doc
        .groups
        .iter()
        .enumerate()
        .filter(|(_, g)| g.location == crate::document::ArtworkLocation::Page(key.page))
    {
        groups.insert(g.id, (i, std::cell::OnceCell::new()));
        for &id in &g.member_ids {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            parents.insert((g.parent_id, id), g.id);
        }
    }
    let mut list = List::default();
    let mut children = BTreeMap::<Branch, Vec<Item>>::new();
    let mut counts = BTreeMap::new();
    let mut label_match = HashMap::new();
    for l in doc.active_job_layers() {
        label_match.insert(
            l.id,
            key.query.is_empty()
                || format!("{} {}", l.palette_label(), l.name)
                    .to_lowercase()
                    .contains(&key.query),
        );
    }
    let mut visited = BTreeSet::new();
    for (i, o) in doc.objects.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if o.location != crate::document::ArtworkLocation::Page(key.page) {
            continue;
        }
        let layer = o.layer_id;
        let mut matched = label_match.get(&layer).copied().unwrap_or(false)
            || o.name.to_lowercase().contains(&key.query)
            || format!("#{}", o.id) == key.query;
        let mut chain = vec![Branch(layer, None)];
        let mut parent = None;
        while let Some(&next) = parents.get(&(parent, o.id)) {
            if chain.len() > crate::document::MAX_GROUP_DEPTH + 1 {
                return None;
            }
            // Match group names lazily, once per outline build, even across layers.
            let (index, hit) = &groups[&next];
            matched = matched
                || *hit.get_or_init(|| {
                    #[cfg(test)]
                    GROUP_MATCHES.set(GROUP_MATCHES.get() + 1);
                    doc.groups[*index].name.to_lowercase().contains(&key.query)
                });
            chain.push(Branch(layer, Some(next)));
            parent = Some(next);
        }
        if !matched {
            continue;
        }
        list.count += 1;
        for (depth, &branch) in chain.iter().enumerate() {
            *counts.entry(branch).or_insert(0usize) += 1;
            if key.reveal == Some(o.id) && key.query.is_empty() {
                list.opened.insert(branch);
            }
            if let Some(id) = branch.1 {
                if visited.insert(branch) {
                    children
                        .entry(chain[depth - 1])
                        .or_default()
                        .push(Item::Header(branch, groups[&id].0, 0, false, depth));
                }
            }
        }
        children
            .entry(*chain.last()?)
            .or_default()
            .push(Item::Leaf(i, chain.len()));
    }
    let mut stack = doc
        .layers
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, l)| l.job_id == key.job && counts.contains_key(&Branch(l.id, None)))
        .map(|(i, l)| Item::Header(Branch(l.id, None), i, 0, false, 0))
        .collect::<Vec<_>>();
    while let Some(item) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        match item {
            Item::Header(branch, i, _, _, depth) => {
                let open = !key.query.is_empty()
                    || !key.closed.contains(&branch)
                    || list.opened.contains(&branch);
                list.rows
                    .push(Item::Header(branch, i, counts[&branch], open, depth));
                if open {
                    stack.extend(
                        children
                            .remove(&branch)
                            .unwrap_or_default()
                            .into_iter()
                            .rev(),
                    );
                }
            }
            Item::Leaf(i, _) => {
                if Some(doc.objects[i].id) == key.reveal {
                    list.reveal = Some(list.rows.len())
                }
                list.rows.push(item);
            }
        }
    }
    Some(list)
}
struct Worker {
    stop: Arc<AtomicBool>,
    rx: mpsc::Receiver<Option<List>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release)
    }
}

#[derive(Default)]
pub(super) struct Tree {
    query: String,
    key: Option<Key>,
    list: List,
    last: Option<u64>,
    worker: Option<Worker>,
    failed: bool,
    ready: bool,
}
impl Tree {
    fn refresh(&mut self, app: &Studio, ctx: &egui::Context) {
        let key = self
            .key
            .get_or_insert_with(|| Key::new(app.revision, &app.doc));
        let changed = !key.current(app.revision, &app.doc);
        if key.page != app.doc.active_page || key.job != app.doc.active_job {
            key.closed.clear();
        }
        let query = self.query.trim().to_lowercase();
        let reveal = self.last != app.selected;
        if changed
            || query != key.query
            || reveal
            || !self.ready && self.worker.is_none() && !self.failed
        {
            self.last = app.selected;
            key.revision = app.revision;
            key.page = app.doc.active_page;
            key.job = app.doc.active_job;
            key.query = query;
            key.reveal = if reveal || changed {
                app.selected
            } else {
                None
            };
            self.ready = false;
            self.list = Default::default();
            self.failed = false;
            self.worker = None;
            let source = app.doc.clone();
            let input = key.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let cancel = Arc::clone(&stop);
            let repaint = ctx.clone();
            let (tx, rx) = mpsc::channel();
            if std::thread::Builder::new()
                .name("page outline".into())
                .spawn(move || {
                    let result = build(&source, &input, &cancel);
                    let _ = tx.send(result);
                    repaint.request_repaint();
                })
                .is_ok()
            {
                self.worker = Some(Worker { stop, rx })
            } else {
                self.failed = true;
            }
        }
        if let Some(w) = &self.worker {
            match w.rx.try_recv() {
                Ok(Some(list)) => {
                    for b in &list.opened {
                        key.closed.remove(b);
                    }
                    self.list = list;
                    self.ready = true;
                    self.worker = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                }
                _ => {
                    self.failed = true;
                    self.worker = None;
                }
            }
        }
    }
}
enum Action {
    Pick(u64, bool, bool),
    Layer(u64),
    Visibility(u64, bool),
    Output(u64, bool),
    Air(u64, bool),
    Toggle(Branch),
    Review(u64),
}
impl Studio {
    fn tree_action(&mut self, action: Action) {
        if self.menu_modal_open() || self.node_editor.is_some() || !self.document_operations_idle()
        {
            return;
        }
        match action {
            Action::Pick(id, add, fit) => {
                if self.editing_pool.is_some()
                    || !self.object_in_group_scope(id)
                    || !self.doc.active_page_record().is_ok_and(|p| p.visible)
                {
                    return;
                }
                let Some(bounds) = self
                    .doc
                    .active_objects()
                    .find(|o| o.id == id && self.doc.artwork_visible(o))
                    .map(|o| o.bounds())
                else {
                    return;
                };
                self.finish_edit();
                self.cancel_drag();
                self.set_tool(Tool::Select);
                if !add {
                    self.select_single(None);
                }
                self.select_hit(Some(id), add);
                self.prune_hidden_selection();
                // A click in this list needs no reveal. Keep its second click on the same row.
                self.tree.last = self.selected;
                if fit {
                    self.frame_page_area(bounds)
                }
            }
            Action::Layer(id) => self.open_layer_editor(id),
            Action::Review(id) => self.review_layer(id),
            Action::Visibility(id, v) => self.edit_layer_visibility(id, v),
            Action::Output(id, v) => self.edit_layer_table(id, None, Some(v)),
            Action::Air(id, v) => self.edit_layer_air(id, v),
            Action::Toggle(branch) => {
                if let Some(k) = &mut self.tree.key {
                    if !k.closed.remove(&branch) {
                        k.closed.insert(branch);
                    }
                    self.tree.list = Default::default();
                    self.tree.ready = false;
                    k.reveal = None;
                }
            }
        }
    }
}

impl Studio {
    pub(super) fn reveal_tree(&mut self, ctx: &egui::Context, query: &str) {
        self.set_preparation_section(2);
        self.tree.query = query.chars().take(120).collect();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("compact-inspector-machine"), false));
    }
    pub(super) fn object_panel(&mut self, ui: &mut egui::Ui, height: f32) {
        let ctx = ui.ctx().clone();
        let mut tree = std::mem::take(&mut self.tree);
        let mut action = None;
        let show_air = self.air_mode() != Default::default()
            || self.doc.active_job_layers().any(|l| l.air_assist);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let label = text(&ctx, "tree.filter");
            let r = ui.add_sized(
                [
                    (ui.available_width() - if show_air { 149. } else { 123. }).max(55.),
                    24.,
                ],
                egui::TextEdit::singleline(&mut tree.query)
                    .hint_text(&label)
                    .char_limit(120),
            );
            r.ctx
                .accesskit_node_builder(r.id, |node| node.set_label(label));
            if ui
                .add_enabled(!tree.query.is_empty(), egui::Button::new("×"))
                .on_hover_text(text(&ctx, "tree.clear"))
                .clicked()
            {
                tree.query.clear();
            }
            if r.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                tree.query.clear();
            }
            if tree.worker.is_some() {
                ui.spinner();
            } else {
                ui.add_sized(
                    [36., 22.],
                    egui::Label::new(tree.list.count.to_string()).truncate(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(13.);
                icons::heading_symbol(
                    ui,
                    "layer-show",
                    &text(&ctx, "layer_show"),
                    ui::TOOL_BLUE,
                    22.,
                );
                if show_air {
                    icons::heading_symbol(
                        ui,
                        "air-assist",
                        &text(&ctx, "daily.air_assist"),
                        ui::TOOL_BLUE,
                        22.,
                    );
                }
                icons::heading_symbol(
                    ui,
                    "layer-output",
                    &text(&ctx, "layer_output"),
                    ui::DELETE_RED,
                    22.,
                );
            });
        });
        tree.refresh(self, &ctx);
        if tree.failed {
            ui.label(text(&ctx, "tree.unavailable"));
        } else if tree.worker.is_none() && tree.list.rows.is_empty() {
            ui.label(text(&ctx, "tree.none"));
        } else {
            ui.spacing_mut().item_spacing.y = 2.;
            let h = ui.spacing().interact_size.y.max(25.);
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt("object-list")
                .max_height((height - 34.).max(60.))
                .auto_shrink([false, false]);
            if let Some(i) = tree.list.reveal.take() {
                scroll = scroll.vertical_scroll_offset(i.saturating_sub(1) as f32 * (h + 2.));
            }
            let filtered = !tree.query.trim().is_empty();
            let counts = std::cell::OnceCell::new();
            scroll.show_rows(ui, h, tree.list.rows.len(), |ui, range| {
                for index in range {
                    let width = ui.available_width() - 8.;
                    let selected = ui
                        .allocate_ui_with_layout(
                            Vec2::new(width, h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                self.tree_row(
                                    ui,
                                    tree.list.rows[index],
                                    h,
                                    filtered,
                                    show_air,
                                    &counts,
                                )
                            },
                        )
                        .inner;
                    if selected.is_some() {
                        action = selected;
                    }
                }
            });
        }
        self.tree = tree;
        if let Some(a) = action {
            self.tree_action(a);
        }
    }

    fn tree_row(
        &self,
        ui: &mut egui::Ui,
        item: Item,
        h: f32,
        filtered: bool,
        has_air: bool,
        counts: &std::cell::OnceCell<HashMap<u64, usize>>,
    ) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let mut action = None;
        let air = self.air_mode() != Default::default();
        let whole = self.air_plan().whole_job;
        ui.spacing_mut().item_spacing.x = 4.;
        ui.spacing_mut().button_padding = Vec2::new(4., 2.);
        match item {
            Item::Header(branch, i, n, open, depth) => {
                let toggle = |ui: &mut egui::Ui| {
                    let r = ui.add_enabled(
                        !filtered,
                        egui::Button::new("")
                            .frame(false)
                            .min_size(Vec2::splat(21.)),
                    );
                    let label = text(&ctx, "tree.toggle");
                    r.ctx.accesskit_node_builder(r.id, |node| {
                        node.set_label(label.clone());
                        node.set_expanded(open);
                    });
                    let c = r.rect.center();
                    let points = if open {
                        [[-5., -2.], [0., 3.], [5., -2.]]
                    } else {
                        [[-2., -5.], [3., 0.], [-2., 5.]]
                    };
                    ui.painter().add(egui::Shape::line(
                        points.map(|[x, y]| c + Vec2::new(x, y)).to_vec(),
                        egui::Stroke::new(1.7, ui.style().interact(&r).fg_stroke.color),
                    ));
                    r.on_hover_text(label).clicked()
                };
                if branch.1.is_some() {
                    let g = &self.doc.groups[i];
                    ui.add_space(13. * (1 + depth.min(5)) as f32);
                    let clicked = toggle(ui);
                    let label = format!("{} · {n}", g.name);
                    if (tree_label(ui, &label, [ui.available_width(), h], true, false).clicked()
                        || clicked)
                        && !filtered
                    {
                        action = Some(Action::Toggle(branch));
                    }
                    return action;
                }
                let l = &self.doc.layers[i];
                if toggle(ui) {
                    action = Some(Action::Toggle(branch));
                }
                if layers::palette_badge(
                    ui,
                    &l.palette_label(),
                    l.color,
                    Vec2::new(37., 22.),
                    self.doc.active_layer_id() == l.id,
                )
                .on_hover_text(text(&ctx, "verify.layer"))
                .clicked()
                {
                    action = Some(Action::Layer(l.id));
                }

                let issues = counts
                    .get_or_init(|| self.findings_by_layer())
                    .get(&l.id)
                    .copied()
                    .unwrap_or_default();
                let room = ui.available_width()
                    - 60.
                    - if has_air { 30. } else { 0. }
                    - if issues > 0 { 30. } else { 0. };
                let label = format!("{} · {n}", l.name);
                let r =
                    tree_label(ui, &label, [room.max(30.), h], true, false).on_hover_text(label);
                if r.clicked() && !filtered {
                    action = Some(Action::Toggle(branch));
                }
                if issues > 0
                    && ui
                        .add_sized(
                            [23., 22.],
                            egui::Button::new(
                                egui::RichText::new(issues.to_string()).color(egui::Color32::BLACK),
                            )
                            .fill(egui::Color32::from_rgb(255, 191, 80)),
                        )
                        .on_hover_text(text(&ctx, "verify.details"))
                        .clicked()
                {
                    action = Some(Action::Review(l.id));
                }
                let processing = !l
                    .palette_key
                    .is_some_and(crate::palette::PaletteKey::is_tool);
                let mut checkbox =
                    |key: &str, on: bool, enabled: bool, callback: fn(u64, bool) -> Action| {
                        let mut value = on;
                        let label = format!("{} · {}", text(&ctx, key), l.name);
                        let r = ui
                            .add_enabled(enabled, egui::Checkbox::without_text(&mut value))
                            .on_hover_text(&label);
                        r.ctx
                            .accesskit_node_builder(r.id, |node| node.set_label(label));
                        if r.changed() {
                            action = Some(callback(l.id, value));
                        }
                    };
                checkbox("layer_output", l.enabled, processing, Action::Output);
                if has_air {
                    checkbox(
                        "daily.air_assist",
                        l.air_assist || whole && processing,
                        processing && !whole && (air || l.air_assist),
                        Action::Air,
                    );
                }
                checkbox("layer_show", l.view_enabled, true, Action::Visibility);
            }
            Item::Leaf(i, depth) => {
                let o = &self.doc.objects[i];
                ui.add_space(16. * depth.min(6) as f32 + 25.);
                let visible = self.doc.artwork_visible(o)
                    && self.object_in_group_scope(o.id)
                    && self.editing_pool.is_none()
                    && self.doc.active_page_record().is_ok_and(|p| p.visible);
                let state = if !visible {
                    text(&ctx, "tree.hidden")
                } else if !o.processing_assigned {
                    text(&ctx, "tree.unassigned")
                } else {
                    String::new()
                };
                let selected = self.is_selected(o.id);
                let label = if state.is_empty() {
                    o.name.clone()
                } else {
                    format!("{} · {state}", o.name)
                };
                let size = [ui.available_width() - 43., h];
                let r = ui
                    .add_enabled_ui(visible, |ui| tree_label(ui, &label, size, false, selected))
                    .inner;
                if r.double_clicked() || r.clicked() {
                    action = Some(Action::Pick(
                        o.id,
                        ui.input(|i| i.modifiers.shift || i.modifiers.command),
                        r.double_clicked(),
                    ));
                }
                r.on_hover_ui(|ui| {
                    let b = o.bounds();
                    ui.strong(&o.name);
                    ui.label(format!("X {:.2}   Y {:.2} mm", b.x0, b.y0));
                    ui.label(format!("{:.2} × {:.2} mm", b.width(), b.height()));
                    ui.label(text(&ctx, "tree.fit"));
                });
                ui.add_sized(
                    [39., h],
                    egui::Label::new(egui::RichText::new(format!("#{}", o.id)).weak()).truncate(),
                );
            }
        }
        action
    }
}

fn tree_label(
    ui: &mut egui::Ui,
    label: &str,
    size: [f32; 2],
    heading: bool,
    selected: bool,
) -> egui::Response {
    let response = ui.add_sized(
        size,
        egui::Button::new("").selected(selected).frame(selected),
    );
    let caption = if heading {
        egui::RichText::new(label).strong()
    } else {
        egui::RichText::new(label)
    };
    let galley = egui::WidgetText::from(caption).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (size[0] - 8.).max(1.),
        egui::TextStyle::Button,
    );
    let at = response.rect.left_center() + Vec2::new(4., -0.5 * galley.size().y);
    let color = if selected {
        ui.visuals().selection.stroke.color
    } else {
        ui.style().interact(&response).fg_stroke.color
    };
    ui.painter().galley(at, galley, color);
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_label(label));
    response
}
