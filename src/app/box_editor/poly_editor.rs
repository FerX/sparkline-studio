//! Editing an isolated polyhedron draft. Only a current, reviewed result can be committed.
mod assembly;
mod print;
mod section;
#[cfg(test)]
mod tests;
mod views;
use super::{box_type_selector, choice_row, mm_row, review_window, tr, BoxType, Studio};
use crate::{
    app::{editor_footer::EditorFooter, form_controls, icons},
    commands::Proposal,
    document::{Document, POLYHEDRON_VERSION},
    polyhedron_host as host,
};
use eframe::egui::{self, Vec2};
use sparkline_box_design::{
    polyhedron::{Design, Dim, Error, Joint, Model, Sample, Solid},
    CancellationToken,
};
use std::sync::{mpsc, Arc};

type ResultRx<T> = mpsc::Receiver<Result<T, String>>;
pub(in crate::app) struct PolyEditor {
    revision: u64,
    draft: Design,
    review: Option<Arc<Model>>,
    pending: Option<mpsc::Receiver<Result<Model, Error>>>,
    publishing: Option<ResultRx<Proposal>>,
    printing: Option<print::Job>,
    print_page: usize,
    print_notice: Option<String>,
    cancel: CancellationToken,
    error: Option<Error>,
    failure: Option<String>,
    dim: Dim,
    progress: f64,
    playing: bool,
    camera: Vec2,
    rotation: Option<views::Rotation>,
    selected: usize,
    edge: Option<usize>,
    sheet: [f64; 2],
    labels: bool,
}
impl Drop for PolyEditor {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
fn title(s: Solid) -> &'static str {
    match s {
        Solid::Cube => "poly.cube",
        Solid::Tetrahedron => "poly.tetra",
        Solid::Octahedron => "poly.octa",
        Solid::Dodecahedron => "poly.dodeca",
        Solid::Icosahedron => "poly.icosa",
    }
}
fn refusal(ctx: &egui::Context, e: Error) -> String {
    let key = match e {
        Error::Cancelled => "settings_cancel",
        Error::Size => "poly.size_error",
        Error::Overlap | Error::Topology => "poly.net_error",
        Error::Thickness => "poly.thick_error",
        Error::Joint => "poly.joint_error",
        Error::Seat(id) => return format!("E{} · {}", id + 1, tr(ctx, "poly.seat_error")),
        Error::Kerf => "poly.kerf_error",
        Error::Pitch => {
            return format!(
                "{} {}",
                tr(ctx, "poly.card_range"),
                tr(ctx, "poly.effective")
            )
        }
        Error::Collision(a, b) => {
            return format!("{} {} / {}", tr(ctx, "poly.collision"), a + 1, b + 1)
        }
        Error::Tab(_) => "poly.tab_error",
    };
    let msg = tr(ctx, key);
    if let Error::Tab(edge) = e {
        format!("E{} · {msg}", edge + 1)
    } else {
        msg
    }
}
fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    key: &str,
    current: &mut T,
    choices: &[(T, String)],
) {
    let shown = choices
        .iter()
        .find(|(v, _)| v == current)
        .map_or("", |(_, t)| t.as_str());
    choice_row(ui, key, |ui, w| {
        let combo = egui::ComboBox::from_id_salt(key)
            .width(w)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                let mut selected = false;
                for (value, label) in choices {
                    selected |= ui.selectable_value(current, *value, label).clicked();
                }
                selected
            });
        form_controls::finish_named_combo_choice(combo, &tr(ui.ctx(), key), shown)
    });
}
impl PolyEditor {
    fn new(revision: u64, draft: Design, sheet: [f64; 2], progress: f64) -> Self {
        Self {
            revision,
            draft,
            review: None,
            pending: None,
            publishing: None,
            printing: None,
            print_page: 0,
            print_notice: None,
            cancel: CancellationToken::new(),
            error: None,
            failure: None,
            dim: Dim::Edge,
            progress,
            playing: false,
            camera: Vec2::new(0.55, -0.65),
            rotation: None,
            selected: 0,
            edge: None,
            sheet,
            labels: true,
        }
    }
    fn refresh(&mut self, ctx: &egui::Context) {
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.error = None;
        self.print_notice = None;
        self.print_page = 0;
        self.failure = None;
        self.rotation = None;
        self.review = None;
        let token = self.cancel.clone();
        let draft = self.draft.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let result = draft.build(&token);
            let _ = tx.send(result);
            wake.request_repaint();
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.pending else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(Error::Topology),
        };
        self.pending = None;
        match result {
            Ok(m) if m.design == self.draft => {
                if let Some(p) = &m.panels {
                    if !p.order.contains(&self.selected) {
                        self.selected = m.design.base;
                    }
                    self.edge = self.edge.filter(|id| p.joints.contains(id));
                }
                self.review = Some(Arc::new(m));
            }
            Ok(_) => self.refresh(ctx),
            Err(e) => self.error = Some(e),
        }
    }
    fn publish(&mut self, ctx: &egui::Context, source: &Document) {
        let Some(m) = self.review.clone().filter(|m| m.design == self.draft) else {
            return;
        };
        let Ok(layout) = host::layout(&m, self.sheet) else {
            return;
        };
        let labels = host::Labels {
            title: format!(
                "{} · {}",
                tr(ctx, title(m.design.solid)),
                tr(
                    ctx,
                    if host::is_prototype(&m.design) {
                        match m.design.joint() {
                            Joint::Fingers => "poly.fingers",
                            Joint::Key => "poly.keys",
                            Joint::Brace => "poly.braces",
                        }
                    } else if m.design.wood {
                        "poly.coupon"
                    } else {
                        "poly.paper"
                    }
                )
            ),
            prototype: tr(ctx, "poly.prototype"),
            cut: tr(ctx, "poly.cut"),
            fold: tr(ctx, "poly.crease"),
        };
        let source = source.clone();
        let cancel = self.cancel.clone();
        let wake = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.publishing = Some(rx);
        self.failure = None;
        std::thread::spawn(move || {
            let _ = tx.send(host::propose(&source, &m, &layout, labels, &cancel));
            wake.request_repaint();
        });
    }
    fn settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = |key| tr(&ctx, key);
        let before = self.draft.clone();
        let d = &mut self.draft;
        ui.strong(t("poly.shape"));
        choice(
            ui,
            "poly.solid",
            &mut d.solid,
            &Solid::ALL.map(|s| (s, t(title(s)))),
        );
        if before.solid != d.solid {
            d.base = 0;
            d.hinge = None;
            d.variant = 0;
            d.flip = 0;
            self.selected = 0;
            self.edge = None;
            self.dim = Dim::Edge;
        }
        choice(
            ui,
            "poly.build",
            &mut d.wood,
            &[(false, t("poly.paper")), (true, t("poly.wood"))],
        );
        let m = self.review.as_ref().filter(|m| m.design.solid == d.solid);
        if let Some(m) = m {
            choice(
                ui,
                "poly.dimension",
                &mut self.dim,
                &[
                    (Dim::Edge, t("poly.edge")),
                    (Dim::Height, t("box.height")),
                    (Dim::Diameter, t("poly.diameter")),
                ],
            );
            let ratio = m.mesh.measure(self.dim, d.base) / m.mesh.edge;
            let mut value = d.edge * ratio;
            if mm_row(ui, "poly.measure", &mut value, ratio..=10000. * ratio) {
                d.edge = value / ratio;
            }
            let choices: Vec<_> = (0..m.mesh.faces.len())
                .map(|i| (i, format!("F{}", i + 1)))
                .collect();
            choice(ui, "poly.base", &mut d.base, &choices);
            if before.base != d.base {
                d.flip = 0;
                d.hinge = None;
                self.edge = None;
                self.selected = d.base;
            }
        } else {
            mm_row(ui, "poly.edge", &mut d.edge, 1.0..=10000.);
        }
        ui.separator();
        if before.wood != d.wood {
            self.edge = None;
            self.selected = d.base;
        }
        if d.wood {
            ui.strong(t("poly.joints"));
            choice(
                ui,
                "poly.sample",
                &mut d.sample,
                &[
                    (Sample::Pair, t("poly.pair")),
                    (Sample::Vertex, t("poly.vertex")),
                    (Sample::Full, t("poly.full")),
                ],
            );
            if d.sample != before.sample {
                self.edge = None;
                self.selected = d.base;
            }
            if let Some((mesh, p)) = m.and_then(|m| m.panels.as_ref().map(|p| (&m.mesh, p))) {
                let mut options = vec![(None, t("poly.none"))];
                options.extend(p.joints.iter().map(|&i| {
                    let pair = mesh.edges[i].sides;
                    (
                        Some(i),
                        format!("E{} · F{} / F{}", i + 1, pair[0].face + 1, pair[1].face + 1),
                    )
                }));
                choice(ui, "poly.choose_edge", &mut self.edge, &options);
            }
            mm_row(ui, "box.thickness", &mut d.thickness, 0.1..=1000.);
            mm_row(ui, "poly.gap", &mut d.gap, 0.0..=100.);
            mm_row(ui, "poly.kerf", &mut d.kerf, 0.0..=100.);
            ui.checkbox(&mut d.grain, t("poly.grain"));
            let mut joint = d.joint();
            choice(
                ui,
                "poly.connection",
                &mut joint,
                &[
                    (Joint::Fingers, t("poly.fingers")),
                    (Joint::Brace, t("poly.braces")),
                    (Joint::Key, t("poly.keys")),
                ],
            );
            d.set_joint(joint);
            ui.weak(t(match joint {
                Joint::Fingers => "poly.finger_note",
                Joint::Brace => "poly.glue_note",
                Joint::Key => "poly.key_note",
            }));
        } else {
            ui.strong(t("poly.net"));
            mm_row(ui, "poly.card", &mut d.correction, -1000.0..=1000.);
            if d.correction != 0. {
                ui.weak(t("poly.test_card"));
                ui.weak(t("poly.unqualified"));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("poly.other")).clicked() {
                    d.variant = (d.variant + 1) % 32;
                    d.hinge = None;
                    d.flip = 0;
                }
                if ui.button(t("poly.reset")).clicked() {
                    d.hinge = None;
                    d.variant = 0;
                    d.flip = 0;
                    d.base = 0;
                    self.selected = 0;
                    self.edge = None;
                }
            });
            ui.checkbox(&mut d.tabs, t("poly.tabs"));
            if d.tabs {
                mm_row(ui, "poly.tab_width", &mut d.width, 0.1..=1000.);
                crate::app::form_controls::numeric_row(
                    ui,
                    t("poly.taper"),
                    crate::app::numeric_stepper::DragValue::new(&mut d.taper)
                        .range(0.1..=10.)
                        .speed(0.05)
                        .fixed_decimals(2),
                );
            }
            if let Some(m) = m {
                let mut options = vec![(None, t("poly.none"))];
                options.extend(m.mesh.edges.iter().enumerate().map(|(i, e)| {
                    (
                        Some(i),
                        format!(
                            "E{} · F{} / F{}",
                            i + 1,
                            e.sides[0].face + 1,
                            e.sides[1].face + 1
                        ),
                    )
                }));
                choice(ui, "poly.choose_edge", &mut self.edge, &options);
            }
            if let Some(id) = self.edge {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("E{}", id + 1));
                    if ui.button(t("poly.hinge")).clicked() {
                        d.hinge = Some(id);
                        d.flip = 0;
                    }
                    if d.tabs
                        && m.is_none_or(|m| m.net.as_ref().is_some_and(|n| !n.hinges.contains(&id)))
                        && ui.button(t("poly.swap")).clicked()
                    {
                        d.flip ^= 1 << id;
                    }
                });
            }
            ui.weak(t("poly.paper_note"));
        }
        ui.separator();
        ui.strong(t("poly.sheet"));
        mm_row(ui, "poly.width", &mut self.sheet[0], 10.1..=10000.);
        mm_row(ui, "box.height", &mut self.sheet[1], 10.1..=10000.);
        ui.checkbox(&mut self.labels, t("poly.labels"));
        if let Some(m) = m {
            let options: Vec<_> = (0..m.mesh.faces.len())
                .filter(|i| m.panels.as_ref().is_none_or(|p| p.order.contains(i)))
                .map(|i| (i, format!("F{}", i + 1)))
                .collect();
            let was = self.selected;
            choice(ui, "poly.faces_label", &mut self.selected, &options);
            if self.selected != was {
                self.edge = None;
            }
        }
        if self.draft != before {
            self.refresh(&ctx);
        }
    }
    fn review_ui(&mut self, ui: &mut egui::Ui, doc: &Document) -> String {
        let ctx = ui.ctx().clone();
        let t = |key| tr(&ctx, key);
        if let Some(e) = self.error {
            let msg = refusal(&ctx, e);
            ui.colored_label(ui.visuals().error_fg_color, &msg);
            return msg;
        }
        let Some(m) = self.review.clone() else {
            ui.spinner();
            ui.label(t("poly.computing"));
            return t("poly.computing");
        };
        let mesh = &m.mesh;
        ui.horizontal_wrapped(|ui| {
            ui.strong(t(title(m.design.solid)));
            ui.label(format!(
                "{} {} · {} {} · {} {}",
                mesh.vertices.len(),
                t("poly.vertices"),
                mesh.edges.len(),
                t("poly.edges"),
                mesh.faces.len(),
                t("poly.faces")
            ));
            ui.separator();
            ui.label(format!(
                "{} {:.3}°",
                t("poly.dihedral"),
                mesh.dihedral().to_degrees()
            ));
        });
        if let Some(p) = &m.panels {
            ui.label(format!(
                "{} {} · {} {} · {} {:.2} mm",
                p.parts.len(),
                t("poly.parts"),
                p.joints.len(),
                t(if p.joints.len() == 1 {
                    "poly.joint"
                } else {
                    "poly.joint_count"
                }),
                t("poly.inset"),
                p.inset
            ));
            let span = p.span[1] - p.span[0];
            let (dimension, value) = match p.outer_opening {
                Some(gap) => ("poly.opening", gap),
                None => ("poly.depth", p.tooth_depth),
            };
            ui.label(format!(
                "{} {:.2} mm · {} {:.2} mm",
                t("poly.nominal"),
                m.design.edge,
                t(dimension),
                value
            ));
            ui.label(format!(
                "{} {:.2} × {:.2} × {:.2} mm",
                t("poly.mounted"),
                span.0,
                span.1,
                span.2
            ));
            let steps = p
                .order
                .iter()
                .map(|f| format!("F{}", f + 1))
                .collect::<Vec<_>>()
                .join(" → ");
            ui.label(format!("{} · {steps}", t("poly.sequence")));
            if let Some(id) = self.edge {
                let pair = m.mesh.edges[id].sides;
                ui.label(format!(
                    "{} E{} · F{} / F{}",
                    t("poly.pair_label"),
                    id + 1,
                    pair[0].face + 1,
                    pair[1].face + 1
                ));
            }
        } else if let Some(n) = &m.net {
            ui.label(format!(
                "{} {:.2} mm · {}",
                t("poly.pitch"),
                mesh.edge,
                t("poly.paper_guide")
            ));
            ui.label(format!(
                "{} {} · {} {} · {} {} · {} {:.3}°",
                n.hinges.len(),
                t("poly.hinges"),
                mesh.edges.len() - n.hinges.len(),
                t("poly.pairs"),
                n.tabs.len(),
                t("poly.flaps"),
                t("poly.turn"),
                mesh.edges[0].turn.to_degrees()
            ));
        }
        ui.horizontal_wrapped(|ui| {
            let icon = if self.playing { "pause" } else { "play" };
            if icons::compact_button(
                ui,
                icon,
                &t(if self.playing {
                    "carton.fold_pause"
                } else {
                    "poly.play"
                }),
                true,
            )
            .clicked()
            {
                self.playing = !self.playing;
                if self.progress >= 1. {
                    self.progress = 0.;
                }
            }
            if self.playing {
                self.progress = (self.progress
                    + f64::from(
                        ui.input(|i| i.stable_dt.min(0.1))
                            / super::carton_editor::FOLD_PLAY_SECONDS,
                    ))
                .min(1.);
                self.playing = self.progress < 1.;
                ctx.request_repaint();
            }
            let caption = ui.label(t(if m.design.wood {
                "poly.mount"
            } else {
                "carton.fold_progress"
            }));
            let mut percent = self.progress * 100.;
            if ui
                .add(
                    egui::Slider::new(&mut percent, 0.0..=100.)
                        .fixed_decimals(0)
                        .suffix(" %"),
                )
                .labelled_by(caption.id)
                .changed()
            {
                self.playing = false;
                self.progress = percent / 100.;
            }
            ui.weak(t("carton.fold_drag_hint"));
        });
        let plan = host::layout(&m, self.sheet);
        if let Some(p) = &m.panels {
            if let Ok(layout) = &plan {
                ui.collapsing(t("poly.steps"), |ui| {
                    self.assembly_controls(ui, &m, p, layout);
                });
            }
            ui.collapsing(t("poly.section"), |ui| {
                section::draw(ui, &m, p, self.edge);
            });
            ui.collapsing(t("poly.bill"), |ui| {
                ui.label(format!(
                    "{} {:.2} mm · {} {:.2} mm",
                    t("poly.wood"),
                    m.design.thickness,
                    t("poly.kerf"),
                    m.design.kerf
                ));
                ui.label(format!(
                    "{} · {:.3}°",
                    t("poly.gauge"),
                    mesh.dihedral().to_degrees()
                ));
                if let Some(k) = p.key {
                    ui.label(format!(
                        "{} {:.2} × {:.2} mm · {} {:.2} mm",
                        t("poly.seat"),
                        k.slot_width,
                        k.slot_depth,
                        t("poly.contact"),
                        k.thickness
                    ));
                } else if !p.fingers {
                    ui.label(format!("{} · {}", t("poly.glue"), t("poly.glue_note")));
                }
                for (i, piece) in p.parts.iter().enumerate() {
                    let [lo, hi] =
                        sparkline_box_design::polyhedron::bounds(piece.cut.iter().copied());
                    let [a, b] =
                        sparkline_box_design::polyhedron::bounds(piece.flat.iter().copied());
                    let page = plan
                        .as_ref()
                        .map(|l| format!("{} {}", t("poly.page"), l.placed[i].page + 1))
                        .unwrap_or_default();
                    let pair = piece
                        .brace
                        .map(|id| {
                            let sides = mesh.edges[id].sides;
                            format!(" · F{} / F{}", sides[0].face + 1, sides[1].face + 1)
                        })
                        .unwrap_or_default();
                    ui.label(format!(
                        "{}{} · {} {:.2} × {:.2} mm · {} {:.2} × {:.2} mm  {}",
                        host::piece_name(&m, i),
                        pair,
                        t("poly.finished"),
                        b.0 - a.0,
                        b.1 - a.1,
                        t("poly.cut"),
                        hi.0 - lo.0,
                        hi.1 - lo.1,
                        page
                    ));
                }
            });
        }
        if let Some(n) = &m.net {
            if let Some(hit) = n.crossing {
                use sparkline_box_design::polyhedron::Panel;
                let name = |p| match p {
                    Panel::Face(f) => format!("F{}", f + 1),
                    Panel::Tab(e) => format!("E{}", e + 1),
                };
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "{} · {}% · {} / {}",
                        t("poly.crossing"),
                        hit.percent,
                        name(hit.first),
                        name(hit.second)
                    ),
                );
            } else {
                ui.weak(t("poly.checks"));
            }
        }
        let mut reason = String::new();
        match &plan {
            Ok(layout) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "{} {} · {:.2} × {:.2} mm",
                        layout.pages,
                        t(if layout.pages == 1 {
                            "poly.single_sheet"
                        } else {
                            "poly.pages"
                        }),
                        self.sheet[0],
                        self.sheet[1]
                    ));
                    self.print_controls(ui, &m, layout);
                });
                if let Some(msg) = &self.print_notice {
                    ui.weak(msg);
                }
            }
            Err(failure) => {
                let [w, h] = &failure.size;
                let name = if m.design.wood {
                    host::piece_name(&m, failure.part)
                } else {
                    t("poly.net")
                };
                reason = format!("{name} · {} {w:.2} × {h:.2} mm", t("poly.fit"));
                if failure.grain_prevents_rotation {
                    reason.push_str(&format!(" · {}", t("poly.grain_blocked")));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(ui.visuals().warn_fg_color, &reason);
                    if !m.design.wood
                        && *w <= 9990.
                        && *h <= 9990.
                        && ui.button(t("poly.paper_size")).clicked()
                    {
                        self.sheet = [(w + 10.).ceil(), (h + 10.).ceil()];
                    }
                });
            }
        }
        if host::is_prototype(&m.design) {
            ui.colored_label(ui.visuals().warn_fg_color, t("poly.experimental"));
        }
        if doc.version < POLYHEDRON_VERSION {
            reason = t("poly.schema");
            ui.colored_label(ui.visuals().warn_fg_color, &reason);
        }
        if let Some(e) = &self.failure {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        self.views(ui, &m);
        reason
    }
}
impl Studio {
    pub(in crate::app) fn open_poly_editor(
        &mut self,
        ctx: &egui::Context,
        seed: Option<(Design, f64)>,
    ) {
        let page = self.doc.active_page_record().expect("active page");
        let (draft, progress) =
            seed.unwrap_or_else(|| (page.polyhedron.clone().unwrap_or_default(), 1.));
        let mut editor = PolyEditor::new(self.revision, draft, page.size, progress);
        editor.refresh(ctx);
        self.poly_editor = Some(editor);
        self.notice = tr(ctx, "poly.ready");
    }
    pub(in crate::app) fn poly_window(&mut self, ctx: &egui::Context) {
        let Some(mut ed) = self.poly_editor.take() else {
            return;
        };
        if ed.revision != self.revision {
            self.notice = tr(ctx, "box.document_changed");
            return;
        }
        let blocked = self.pending.is_some() || self.close_origin.is_some();
        ed.poll(ctx);
        ed.poll_print(ctx, blocked);
        if !blocked {
            if let Some(rx) = &ed.publishing {
                match rx.try_recv() {
                    Ok(Ok(proposal)) => {
                        self.adopt_artwork_proposal(proposal);
                        if ed.revision != self.revision {
                            self.fit = true;
                            self.notice = tr(
                                ctx,
                                if host::is_prototype(&ed.draft) {
                                    "poly.prototype_done"
                                } else {
                                    "poly.done"
                                },
                            );
                        }
                        return;
                    }
                    Ok(Err(e)) => {
                        ed.publishing = None;
                        ed.failure = Some(e);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        ed.publishing = None;
                        ed.failure = Some(tr(ctx, "poly.net_error"));
                    }
                    _ => {}
                }
            }
        }
        let busy = ed.publishing.is_some() || ed.printing.is_some();
        let mut switch = None;
        let mut close = false;
        let mut generate = false;
        let full = review_window::fullscreen(ctx);
        let viewport = ctx.screen_rect().size() - Vec2::splat(48.);
        let size = if full {
            viewport
        } else {
            viewport.min(Vec2::new(1120., 740.))
        };
        let title = tr(ctx, "box.title");
        let modal = form_controls::named_dialog(ctx, egui::Id::new("box-designer"), &title, |ui| {
            if blocked {
                ui.disable();
            }
            ui.set_width(size.x);
            ui.set_height(size.y);
            ui.add_enabled_ui(!busy, |ui| {
                ui.spacing_mut().interact_size.y = crate::app::form_controls::header_height(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.heading(&title);
                    ui.add_space(super::HEADER_GROUP_GAP);
                    switch = box_type_selector(ui, BoxType::Polyhedra);
                    review_window::fullscreen_button(ui);
                })
            });
            ui.add_space(super::HEADER_BOTTOM_GAP);
            ui.separator();
            let footer = EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let mut reason = String::new();
            body.add_enabled_ui(!busy, |ui| {
                let height = ui.available_height();
                let narrow = size.x < 740.;
                let left = if narrow {
                    size.x
                } else {
                    (size.x * 0.34).clamp(280., 380.)
                };
                egui::ScrollArea::vertical()
                    .id_salt("poly-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.with_layout(
                            if narrow {
                                egui::Layout::top_down(egui::Align::Min)
                            } else {
                                egui::Layout::left_to_right(egui::Align::Min)
                            },
                            |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(left, height),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(left);
                                        ed.settings(ui);
                                    },
                                );
                                let width = if narrow { left } else { ui.available_width() };
                                ui.allocate_ui_with_layout(
                                    Vec2::new(width, height),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(width);
                                        reason = ed.review_ui(ui, &self.doc);
                                    },
                                );
                            },
                        );
                    });
            });
            if busy {
                reason = tr(ctx, "carton.publishing");
            }
            let buttons = footer.actions_with_text_and_reason(
                ui,
                !busy && reason.is_empty(),
                &tr(ctx, "settings_cancel"),
                &tr(
                    ctx,
                    if host::is_prototype(&ed.draft) {
                        "poly.generate_prototype"
                    } else {
                        "box.generate"
                    },
                ),
                &reason,
            );
            close = buttons.cancel;
            generate = buttons.apply;
        });
        if !blocked {
            if full && !modal.any_popup_open && review_window::consume_escape(ctx) {
                review_window::set_fullscreen(ctx, false);
            } else if close
                || modal.should_close()
                || (!modal.any_popup_open && review_window::consume_escape(ctx))
            {
                return;
            }
            if let Some(kind) = switch {
                match kind {
                    BoxType::Rectangular => self.begin_box_editor(ctx),
                    BoxType::FoldingCarton => self.open_carton_editor(ctx),
                    _ => {}
                }
                return;
            }
            if generate && !busy {
                ed.publish(ctx, &self.doc);
            }
        }
        self.poly_editor = Some(ed);
    }
}
