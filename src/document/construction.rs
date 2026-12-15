//! Keep a CAD infinite-line surrogate distinct from ordinary artwork on T1.
use super::{Document, Geometry, Object};
use crate::cad::EPS;
use crate::palette::PaletteKey;
use kurbo::{Line, PathSeg, Point, Rect};

pub(crate) struct Guide {
    pub page: Rect,
    pub visible: Option<Line>,
}

impl Guide {
    pub fn admits(&self, point: Point) -> bool {
        self.visible.is_some() && self.page.inflate(EPS, EPS).contains(point)
    }
}

impl Object {
    pub(crate) fn single_line(&self) -> Option<Line> {
        if !matches!(&self.geometry, Geometry::Path {ops} if ops.len()==2) {
            return None;
        }
        let PathSeg::Line(line) = self.path().segments().next()? else {
            return None;
        };
        (line.p0.distance(line.p1) > EPS).then_some(line)
    }
}

impl Document {
    pub(crate) fn construction_guide(&self, o: &Object) -> Option<Guide> {
        if (!o.drafting.construction && o.name != "CAD guide")
            || o.imported_source.is_some()
            || !o.contributor_provenance.is_empty()
            || o.content_source.is_some()
            || o.is_no_go()
            || self.layer(o.layer_id)?.palette_key != Some(PaletteKey::Tool1)
        {
            return None;
        }
        let id = o.location.page_id()?;
        let size = self.pages.iter().find(|p| p.id == id)?.size;
        let page = Rect::new(0., 0., size[0], size[1]);
        let line = o.single_line()?;
        if !o.drafting.construction {
            // 776–780 centered each oversized segment at the orthogonal projection
            // of the page center. A name, a layer or a long path alone is insufficient.
            let d = line.p1 - line.p0;
            let length = d.hypot();
            let midpoint = line.p0.midpoint(line.p1);
            if (length - 2. * size[0].hypot(size[1])).abs() > EPS
                || (midpoint - page.center()).dot(d / length).abs() > EPS
            {
                return None;
            }
        }
        Some(Guide {
            page,
            visible: crate::cad::visible_line(line, size),
        })
    }
}
