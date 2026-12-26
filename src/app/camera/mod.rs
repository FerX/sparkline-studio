//! A photo is a local view, not artwork or a machine instruction.
use super::{daily_processing::StartFrom, form_controls, localization::text, Studio};
#[cfg(debug_assertions)]
use crate::camera::simulator::{Scene, Subject};
use crate::camera::{
    input::{self, Device},
    optics::LensReview,
    plane::{Alignment, Record, Surface},
    target, Fault, Frame, Point, Result, Slot, Stop,
};
use eframe::egui::{self, Color32, Rect, Ui, Vec2};
use std::path::PathBuf;
mod dialog;
mod monitor;
mod overlay;
mod store;
#[cfg(all(test, debug_assertions))]
mod tests;
mod tools;
mod workflow;

#[derive(Clone, PartialEq)]
struct Basis {
    start: StartFrom,
    target: Option<(crate::machine::FrameAnchor, [i32; 2])>,
    project: u64,
    job: u64,
    page: u64,
    size: Point,
    bed: Point,
    profile: String,
    connection: Option<u64>,
    reference: Option<u64>,
    coordinates: Option<([f64; 2], u64)>,
}
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Webcam,
    File,
    #[cfg(debug_assertions)]
    Simulation,
}
impl Source {
    fn virtualized(self) -> bool {
        match self {
            #[cfg(debug_assertions)]
            Self::Simulation => true,
            _ => false,
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Webcam => "cam.webcam",
            Self::File => "cam.file",
            #[cfg(debug_assertions)]
            Self::Simulation => "cam.demo",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Source,
    Lens,
    Plane,
    Review,
}
#[derive(Clone)]
struct Setup {
    source: Source,
    area: Surface,
    device: Option<Device>,
    #[cfg(debug_assertions)]
    scene: Scene,
}
impl Setup {
    fn key(&self, basis: &Basis) -> Option<String> {
        if self.source != Source::Webcam
            || self.device.as_ref()?.identity().starts_with("volatile:")
        {
            return None;
        }
        Some(store::key(
            self.device.as_ref()?.identity(),
            &basis.profile,
            self.area,
        ))
    }
}
#[derive(Clone)]
struct Picture {
    frame: Frame,
    texture: egui::TextureHandle,
    time: String,
}
impl Picture {
    fn load(ctx: &egui::Context, frame: &Frame) -> Self {
        let now = crate::preferences::transfer::history::now();
        let m = crate::box_history::calendar_minutes(&[now])[0];
        let [_, _, _, hour, minute] = m.fields;
        let time = format!(
            "{hour:02}:{minute:02}:{:02}{}",
            now / 1000 % 60,
            if m.local { "" } else { " UTC" }
        );
        let image = egui::ColorImage::from_rgb(frame.size().map(|n| n as usize), frame.rgb());
        Self {
            frame: frame.clone(),
            texture: ctx.load_texture("local-bed-still", image, egui::TextureOptions::LINEAR),
            time,
        }
    }
}
#[derive(Clone)]
struct Photo {
    image: Picture,
    alignment: Alignment,
    setup: Setup,
    opacity: f64,
    show: bool,
}
impl Basis {
    fn notice(&self) -> &'static str {
        if self.target.is_some() {
            "cam.relative"
        } else {
            "cam.applied"
        }
    }
}
impl Photo {
    fn paint(&self, painter: &egui::Painter, rect: Rect, opacity: f64) {
        painter.image(
            self.image.texture.id(),
            rect,
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::from_white_alpha((opacity * 2.55).round() as u8),
        );
    }
}

#[derive(Default)]
pub(super) struct Station {
    monitor: Option<monitor::Monitor>,
    basis: Option<Basis>,
    editor: Option<Editor>,
    photo: Option<Photo>,
    private_frames: u8,
}
impl Station {
    pub(super) fn open(&self) -> bool {
        self.editor.is_some()
    }
    pub(super) fn private(&self) -> bool {
        self.monitor.as_ref().is_some_and(|m| !m.simulated)
            || self.private_frames > 0
            || self
                .editor
                .as_ref()
                .is_some_and(|e| !e.setup.source.virtualized() || !e.devices.is_empty())
            || self
                .photo
                .as_ref()
                .is_some_and(|p| !p.setup.source.virtualized())
    }
    fn reset(&mut self) {
        if self.private() {
            self.private_frames = 3
        }
        self.editor = None;
        self.photo = None;
        self.basis = None;
    }
}

impl Studio {
    fn photo_basis(&self) -> Option<Basis> {
        if self.machine_busy() {
            return None;
        }
        let page = self.doc.active_page_record().ok()?;
        let (profile, bed) = self.active_machine_profile().map_or_else(
            || (String::new(), page.size),
            |p| {
                (
                    format!(
                        "{}|{:?}|{:?}|{:?}|{:?}",
                        p.id, p.origin, p.workspace_mm, p.coordinate_mode, p.homing
                    ),
                    p.workspace_mm,
                )
            },
        );
        let coordinates = if self.daily_machine_connected() {
            let (_, pos, _) = self.daily_coordinate_context().ok()?;
            Some((pos.wco_mm, pos.basis_revision))
        } else {
            None
        };
        let start = self.daily.options.start;
        // Only a captured, current anchor can qualify a relative preview.
        let target = match start {
            StartFrom::WorkZero => None,
            StartFrom::CurrentPosition | StartFrom::FixedPoint => {
                coordinates?;
                let xy = if start == StartFrom::FixedPoint {
                    self.daily_fixed_position()?
                } else {
                    let (p, c, _) = self.daily_coordinate_context().ok()?;
                    p.origin.map_point(c.work_mm, p.workspace_mm)
                };
                Some((
                    self.daily.options.anchor,
                    crate::machine::quantize_frame_point(xy).ok()?,
                ))
            }
        };
        Some(Basis {
            start,
            target,
            project: self.project_epoch,
            job: self.doc.active_job,
            page: self.doc.active_page,
            size: page.size,
            bed,
            profile,
            connection: self.machine_action_epoch(),
            reference: self.daily_reference_generation(),
            coordinates,
        })
    }
    pub(super) fn check_photo(&mut self) {
        self.bed_camera.private_frames = self.bed_camera.private_frames.saturating_sub(1);
        if self.bed_camera.basis.is_some() && self.bed_camera.basis != self.photo_basis() {
            self.bed_camera.reset();
            self.notice = self.notice_text("cam.retired")
        }
    }
    fn open_bed_camera(&mut self, ctx: &egui::Context) {
        let Some(basis) = self.photo_basis() else {
            self.notice = text(ctx, "cam.blocked");
            return;
        };
        self.finish_edit();
        self.cancel_drag();
        let path = self
            .preferences_path
            .with_file_name("camera-calibrations.json");
        self.bed_camera.editor = Some(Editor::new(
            ctx,
            path,
            &basis,
            self.bed_camera.photo.as_ref(),
        ));
        self.bed_camera.basis = Some(basis);
    }

    pub(super) fn camera_button(&mut self, ui: &mut Ui, area: Rect, small: bool) {
        let ctx = ui.ctx().clone();
        let w = if small { 30. } else { 112. };
        let rect = Rect::from_min_max(
            egui::pos2(area.right() - w, area.top() + 1.),
            area.max - egui::vec2(0., 1.),
        );
        let enabled = self.bed_camera.monitor.is_none()
            && !self.menu_modal_open()
            && self.document_editors_idle()
            && !self.machine_busy()
            && self.job.is_none()
            && self.import_job.is_none()
            && !self.project_io.is_busy()
            && !self.canvas_drag_active()
            && self.photo_basis().is_some();
        let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        if !enabled {
            tools.disable()
        }
        let label = text(&ctx, "cam.title");
        let caption = if small {
            String::new()
        } else if let Some(p) = &self.bed_camera.photo {
            p.caption(&ctx)
        } else {
            label.clone()
        };
        let tip = if let Some(photo) = &self.bed_camera.photo {
            format!(
                "{} · {}\n{}",
                label,
                photo.caption(&ctx),
                photo.details(&ctx)
            )
        } else {
            label.clone()
        };
        let active = small && self.bed_camera.photo.as_ref().is_some_and(|p| p.show);
        let r = tools.put(rect, egui::Button::new(caption).selected(active).truncate());
        if small {
            dialog::icon(
                ui,
                rect.center(),
                if active {
                    tools.visuals().selection.stroke.color
                } else {
                    tools.visuals().text_color()
                },
            );
        }
        let click = form_controls::describe_button(r, label.clone())
            .on_hover_text(tip)
            .on_disabled_hover_text(text(
                &ctx,
                if self.bed_camera.monitor.is_some() {
                    "cam.close_live"
                } else {
                    "cam.blocked"
                },
            ))
            .clicked();
        if click && enabled {
            self.open_bed_camera(&ctx);
        }
    }

    pub(super) fn photo_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut e) = self.bed_camera.editor.take() else {
            return;
        };
        if !e.setup.source.virtualized() || !e.devices.is_empty() {
            self.bed_camera.private_frames = 3
        }
        e.poll(ctx);
        if e.step == Stage::Review && e.saved && self.photo_basis().as_ref() == Some(&e.basis) {
            if let Some(photo) = e.ready_photo() {
                self.bed_camera.photo = Some(photo);
                self.notice = text(ctx, e.basis.notice());
                return;
            }
        }
        let title = text(ctx, "cam.experimental");
        let response =
            form_controls::named_dialog(ctx, egui::Id::new("camera-setup"), &title, |ui| {
                e.render(ui, &title)
            });
        let action = if response.should_close() {
            Action::Cancel
        } else {
            response.inner
        };
        if matches!(
            action,
            Action::Refresh | Action::Restart | Action::Remove | Action::Forget
        ) {
            self.bed_camera.photo = None;
            e.already_applied = false;
        }
        let result = match action {
            Action::Monitor => match monitor::Monitor::start(ctx, &e.setup) {
                Ok(monitor) => {
                    self.bed_camera.monitor = Some(monitor);
                    None
                }
                Err(error) => {
                    e.error = Some(error);
                    Some(e)
                }
            },
            Action::Cancel => None,
            Action::Tools => {
                if let Some(photo) = e.ready_photo().filter(|_| {
                    e.basis.target.is_none() && self.photo_basis().as_ref() == Some(&e.basis)
                }) {
                    e.desk = Some(Box::new(tools::Desk::new(self, photo)));
                }
                Some(e)
            }
            Action::Return => {
                e.desk = None;
                Some(e)
            }
            Action::Adopt => {
                if let Some(mut desk) = e.desk.take().filter(|d| {
                    d.current(self)
                        && self.photo_basis().as_ref() == Some(&e.basis)
                        && e.basis.target.is_none()
                }) {
                    if let Some(proposal) = desk.ready.take() {
                        self.adopt_artwork_proposal(proposal);
                    }
                } else {
                    self.notice = text(ctx, "cam.retired")
                }
                None
            }
            Action::Remove => {
                self.bed_camera.reset();
                self.notice = text(ctx, "cam.removed");
                return;
            }
            Action::Apply => {
                if self.photo_basis().as_ref() != Some(&e.basis) {
                    self.bed_camera.reset();
                    self.notice = text(ctx, "cam.retired");
                    return;
                }
                if let Some(photo) = e.ready_photo() {
                    self.bed_camera.photo = Some(photo);
                    self.notice = text(ctx, e.basis.notice());
                }
                None
            }
            _ => {
                e.act(ctx, action);
                Some(e)
            }
        };
        self.bed_camera.editor = result;
        if !self.bed_camera.open() && self.bed_camera.photo.is_none() {
            self.bed_camera.basis = None
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Tools,
    Return,
    Adopt,
    Monitor,
    None,
    Cancel,
    Remove,
    Apply,
    Back,
    Next,
    Refresh,
    Scan,
    Print,
    Recall,
    Forget,
    Change,
    Restart,
}
struct Editor {
    desk: Option<Box<tools::Desk>>,
    path: PathBuf,
    basis: Basis,
    step: Stage,
    setup: Setup,
    devices: Vec<Device>,
    worker: Slot<Output>,
    error: Option<Fault>,
    note: Option<&'static str>,
    picture: Option<Picture>,
    lens: Option<LensReview>,
    plane: Option<Alignment>,
    opacity: f64,
    visible: bool,
    confirmed: bool,
    already_applied: bool,
    stored: Option<Record>,
    remember: bool,
    saved: bool,
}
enum Output {
    List(Vec<Device>),
    Picture(Picture),
    Lens(Picture, Box<LensReview>, Option<Box<Record>>),
    Aligned(Box<Alignment>),
    Printed,
    Saved,
    Forgotten,
}
