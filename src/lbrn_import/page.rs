//! Page sizing during detached conversion only. The source and native bounds
//! need not coincide, e.g. for an ellipse converted to rotated cubic arcs.
use super::proposal::PreparedLbrn;
use crate::document::{Document, MAX_PAGE_DIMENSION_MM};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum PageFormat {
    #[default]
    Drawing,
    Machine(Option<[f64; 2]>),
    Custom([f64; 2]),
}

impl PageFormat {
    fn size(self) -> Option<[f64; 2]> {
        match self {
            Self::Drawing => None,
            Self::Machine(size) => size,
            Self::Custom(size) => Some(size),
        }
    }
}

fn translate(doc: &mut Document, delta: [f64; 2], cancel: &AtomicBool) -> Result<(), String> {
    if delta != [0., 0.] {
        for object in &mut doc.objects {
            if cancel.load(Ordering::Relaxed) {
                return Err("Project operation cancelled".into());
            }
            object.placement = object.placement.translate_world(delta)?;
        }
    }
    Ok(())
}

fn outward(mm: f64) -> f64 {
    // Avoid adding a whole micrometre for binary noise at an exact grid line.
    let units = ((mm.max(1.) - crate::processing::PAGE_ROUNDOFF_MM) * 1000.).ceil();
    let side = units / 1000.;
    // The packed plan compares integer endpoints against side * 1000.
    if side * 1000. < units {
        side.next_up()
    } else {
        side
    }
}

pub(super) fn fit(doc: &mut Document, source: [f64; 2], cancel: &AtomicBool) -> Result<(), String> {
    let mut bounds = kurbo::Rect::new(0., 0., source[0], source[1]);
    for object in &doc.objects {
        if cancel.load(Ordering::Relaxed) {
            return Err("Project operation cancelled".into());
        }
        bounds = bounds.union(object.bounds());
    }
    let size = [bounds.width(), bounds.height()].map(outward);
    translate(doc, [-bounds.x0, -bounds.y0], cancel)?;
    doc.set_page_size(size)
}

impl PreparedLbrn {
    pub(crate) fn with_format(
        mut self,
        format: PageFormat,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        self.format = format;
        let drawing = self.document.page_size();
        let Some(size) = format.size().filter(|size| {
            size.iter()
                .zip(drawing)
                .all(|(&side, min)| side >= min && side <= MAX_PAGE_DIMENSION_MM)
        }) else {
            self.fallback = format != PageFormat::Drawing;
            return Ok(self);
        };
        // Y is measured down from the top of the Page. Keep the same work Y
        // when adding blank space above the drawing.
        translate(&mut self.document, [0., size[1] - drawing[1]], cancel)?;
        self.document.set_page_size(size)?;
        self.document.validate()?;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        lbrn_import::{proposal, read, Limits},
        processing,
    };
    use std::sync::Arc;
    fn drawing(shape: &str, mode: &str) -> PreparedLbrn {
        let xml = format!(
            r#"<LightBurnProject FormatVersion="1"><CutSetting type="{mode}"><index Value="2"/><speed Value="10"/><maxPower Value="20"/><interval Value="0.2"/></CutSetting>{shape}</LightBurnProject>"#
        );
        let cancel = AtomicBool::new(false);
        let source = read(Arc::new(xml.into_bytes()), &Limits::default(), &cancel).unwrap();
        proposal::from_project(source, "edges.lbrn2", &cancel).unwrap()
    }

    fn rect(width: f64, x: f64, mode: &str) -> PreparedLbrn {
        drawing(
            &format!(
                r#"<Shape Type="Rect" CutIndex="2" W="{width}" H="20"><XForm>1 0 0 1 {x} 30</XForm></Shape>"#
            ),
            mode,
        )
    }

    #[test]
    fn native_paths_fit_their_page_and_prepare_at_fractional_edges() {
        let cancel = AtomicBool::new(false);
        for mode in ["Cut", "Scan"] {
            for (width, expected) in [
                (40., 40.),
                (40.1, 40.1),
                (40.12, 40.12),
                (40.123, 40.123),
                (40.1234, 40.124),
                (40.1236, 40.124),
            ] {
                for x in [50., 60.] {
                    let doc = rect(width, x, mode).document;
                    assert_eq!(doc.objects[0].size, [width, 20.]);
                    assert!((doc.page_size()[0] - expected).abs() < 1e-12);
                    let plan = processing::prepare(&doc, &cancel, |_, _| {}).unwrap();
                    assert!(!plan.export(&cancel).unwrap().is_empty());
                }
            }
        }
        let doc=drawing(r#"<Shape Type="Ellipse" CutIndex="2" Rx="20" Ry="10"><XForm>0.8660254037844387 0.49999999999999994 -0.49999999999999994 0.8660254037844387 50 30</XForm></Shape>"#,"Cut").document;
        assert_eq!(doc.page_size(), [36.056, 26.458]);
        processing::prepare(&doc, &cancel, |_, _| {}).unwrap();
    }
    #[test]
    fn page_choice_preserves_output_coordinates_and_never_clips() {
        let cancel = AtomicBool::new(false);
        let original = || rect(40.1236, 50., "Cut");
        let moves = |doc: &Document| {
            processing::prepare(doc, &cancel, |_, _| {})
                .unwrap()
                .export(&cancel)
                .unwrap()
        };
        let expected = moves(&original().document);
        for format in [
            PageFormat::Custom([100., 60.]),
            PageFormat::Machine(Some([400., 400.])),
            PageFormat::Machine(None),
            PageFormat::Custom([20., 20.]),
        ] {
            let prepared = original().with_format(format, &cancel).unwrap();
            let fits = format.size().is_some_and(|s| s[0] > 40.);
            assert_eq!(prepared.fallback, !fits);
            assert_eq!(
                prepared.document.page_size(),
                if fits {
                    format.size().unwrap()
                } else {
                    [40.124, 20.]
                }
            );
            assert_eq!(moves(&prepared.document), expected);
        }
        assert!(original()
            .with_format(PageFormat::Custom([400., 400.]), &AtomicBool::new(true))
            .is_err());
    }
}
