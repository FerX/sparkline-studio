//! The executed part of a plan, painted incrementally over the dimmed drawing.
use super::detail::View;
use crate::processing::Plan;
use resvg::tiny_skia::{BlendMode, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};
use std::sync::atomic::{AtomicBool, Ordering};

const BATCH: usize = 256;

pub struct Painter {
    view: View,
    pixmap: Pixmap,
    /// Number of motions already painted.
    upto: usize,
}

impl Painter {
    pub fn new(view: View) -> Result<Self, String> {
        let pixmap =
            Pixmap::new(view.size[0], view.size[1]).ok_or("Cannot allocate Preview progress")?;
        Ok(Self {
            view,
            pixmap,
            upto: 0,
        })
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn upto(&self) -> usize {
        self.upto
    }

    /// Paint up to `target` motions. Only the new stretch is drawn; going back
    /// starts again. A cancelled painter must be discarded.
    pub fn advance(
        &mut self,
        plan: &Plan,
        target: usize,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let target = target.min(plan.count);
        if target < self.upto {
            self.pixmap.data_mut().fill(0);
            self.upto = 0;
        }
        let mut previous = match self.upto {
            0 => plan.initial_position,
            done => plan.motion(done - 1)?.end,
        };
        let mut builder = PathBuilder::new();
        let mut pen: Option<([u8; 4], bool)> = None;
        let mut batch = 0;
        for index in self.upto..target {
            if index % BATCH == 0 && cancel.load(Ordering::Acquire) {
                return Err("Cancelled".into());
            }
            let motion = plan.motion(index)?;
            let start = previous;
            previous = motion.end;
            let next = if motion.power > 0 {
                self.view
                    .powered_color(index, motion.power)
                    .map(|color| (color, false))
            } else {
                self.view.travel.then_some((super::DISPLAY_TRAVEL, true))
            };
            let Some(next) = next else { continue };
            if pen != Some(next) || batch >= BATCH {
                self.flush(std::mem::replace(&mut builder, PathBuilder::new()), pen);
                pen = Some(next);
                batch = 0;
            }
            if let Some([a, b]) = self.view.segment(start, motion.end) {
                builder.move_to(a[0], a[1]);
                builder.line_to(b[0], b[1]);
                batch += 1;
            }
        }
        self.flush(builder, pen);
        self.upto = target;
        Ok(())
    }

    fn flush(&mut self, builder: PathBuilder, pen: Option<([u8; 4], bool)>) {
        let (Some(path), Some((color, travel))) = (builder.finish(), pen) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], 255);
        if travel {
            // Travel never covers a cut painted earlier.
            paint.blend_mode = BlendMode::DestinationOver;
        }
        let stroke = Stroke {
            // Done cuts are heavier than what is still to do.
            width: if travel {
                self.view.stroke
            } else {
                self.view.stroke * 1.8
            },
            line_cap: LineCap::Round,
            dash: travel
                .then(|| super::detail::travel_dash(self.view.stroke))
                .flatten(),
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    /// Premultiplied RGBA of what is done, on a transparent background.
    pub fn pixels(&self) -> Vec<u8> {
        let mut pixels = self.pixmap.data().to_vec();
        if self.view.invert {
            for pixel in pixels.chunks_exact_mut(4) {
                let alpha = pixel[3];
                for channel in &mut pixel[..3] {
                    *channel = alpha.saturating_sub(*channel);
                }
            }
        }
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_forward_and_back_matches_painting_once() {
        let cancel = AtomicBool::new(false);
        let plan =
            crate::processing::prepare(&crate::document::Document::demo(), &cancel, |_, _| {})
                .unwrap();
        let view = View::bounded(plan.display_bounds, [200, 150], 1.5, true, true, false).unwrap();
        let painted = |painter: &Painter| {
            painter
                .pixels()
                .chunks_exact(4)
                .filter(|pixel| pixel[3] > 96)
                .count()
        };
        let mut whole = Painter::new(view.clone()).unwrap();
        whole.advance(&plan, plan.count, &cancel).unwrap();
        let mut stepped = Painter::new(view.clone()).unwrap();
        let half = plan.count / 2;
        stepped.advance(&plan, half, &cancel).unwrap();
        let part = painted(&stepped);
        assert!(part > 0 && part < painted(&whole));
        for target in [half + 1, plan.count] {
            stepped.advance(&plan, target, &cancel).unwrap();
        }
        let (all, steps) = (painted(&whole), painted(&stepped));
        assert!(all.abs_diff(steps) * 50 <= all, "{all} {steps}");
        stepped.advance(&plan, half, &cancel).unwrap();
        assert_eq!(stepped.upto(), half);
        assert!(painted(&stepped).abs_diff(part) * 50 <= part.max(50));
        assert!(stepped
            .advance(&plan, plan.count, &AtomicBool::new(true))
            .is_err());
    }
}
