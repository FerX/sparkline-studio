use super::*;
use crate::camera::live::Feed;
use std::time::{Duration, Instant};

pub(super) struct Monitor {
    feed: Feed,
    label: String,
    pub(super) simulated: bool,
    last: Option<(Instant, Picture)>,
}

impl Monitor {
    #[cfg(all(test, debug_assertions))]
    pub(super) fn wait_for_frame(&mut self) {
        let start = Instant::now();
        while self.feed.poll().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    pub(super) fn start(ctx: &egui::Context, setup: &Setup) -> Result<Self> {
        let simulated = setup.source.virtualized();
        let label = setup
            .device
            .as_ref()
            .map(|d| d.label.clone())
            .unwrap_or_else(|| text(ctx, setup.source.title()));
        let feed = match setup.source {
            Source::File => return Err(Fault::Unavailable),
            Source::Webcam => {
                let device = setup.device.clone().ok_or(Fault::Unavailable)?;
                Feed::spawn(move |stop, send| input::stream(&device, stop, send))?
            }
            #[cfg(debug_assertions)]
            Source::Simulation => {
                let mut scene = setup.scene;
                scene.bed = setup.area.mm;
                scene.z = setup.area.top_mm;
                scene.size = [512, 384];
                Feed::spawn(move |stop, send| {
                    let base = scene.render(stop)?;
                    let mut x = 0usize;
                    while stop.check().is_ok() {
                        let mut pixels = base.rgb().to_vec();
                        let j = 3 * (512 * 12 + 16 + x);
                        pixels[j..j + 48].fill(235);
                        if !send(Frame::from_rgb(base.size(), pixels)?) {
                            break;
                        }
                        x = (x + 8) % 464;
                        std::thread::sleep(Duration::from_millis(115));
                    }
                    Ok(())
                })?
            }
        };
        Ok(Self {
            feed,
            label,
            simulated,
            last: None,
        })
    }
}
impl Studio {
    pub(in crate::app) fn bed_monitor(&mut self, ctx: &egui::Context) {
        let Some(m) = self.bed_camera.monitor.as_mut() else {
            return;
        };
        if !m.simulated {
            self.bed_camera.private_frames = 3
        }
        let mut open = true;
        let error = match m.feed.poll() {
            Ok(Some(s)) => {
                m.last = Some((s.time, Picture::load(ctx, &s.frame)));
                None
            }
            Ok(None) => None,
            Err(e) => Some(e),
        };
        let mut end = false;
        if error.is_none() {
            ctx.request_repaint_after(Duration::from_millis(100))
        }
        let screen = ctx.screen_rect();
        let area = Rect::from_min_max(
            screen.min,
            egui::pos2(
                (screen.right() - 396.).max(screen.left() + 260.),
                screen.bottom(),
            ),
        );
        egui::Window::new(text(ctx, "cam.live"))
            .id(egui::Id::new("camera-monitor"))
            .open(&mut open)
            .collapsible(false)
            .constrain_to(area)
            .default_pos(screen.min + Vec2::new(54., 122.))
            .default_width(316.)
            .min_width(210.)
            .resizable([true, false])
            .show(ctx, |ui| {
                ui.add(egui::Label::new(&m.label).truncate())
                    .on_hover_text(&m.label);
                if let Some((stamp, pic)) = &m.last {
                    let size = pic.texture.size_vec2();
                    let width = ui.available_width().min(area.width() - 36.);
                    let scale = (width / size.x).min((area.height() * 0.48) / size.y);
                    ui.image((pic.texture.id(), size * scale));
                    let frozen = error.is_some() || stamp.elapsed() > Duration::from_secs(2);
                    let status = text(ctx, if frozen { "cam.frozen" } else { "cam.live_now" });
                    let line = format!(
                        "{status} · {} · {} ms",
                        pic.time,
                        stamp.elapsed().as_millis()
                    );
                    if frozen {
                        ui.colored_label(ui.visuals().error_fg_color, line);
                    } else {
                        ui.label(line);
                    }
                } else if error.is_none() {
                    ui.spinner();
                }
                if let Some(e) = error {
                    ui.label(text(ctx, dialog::reason(e)));
                }
                end = dialog::button(ui, &text(ctx, "cam.live_end"));
            });
        if end || !open {
            m.feed.stop();
            self.bed_camera.monitor = None;
            ctx.request_repaint();
        }
    }
}
