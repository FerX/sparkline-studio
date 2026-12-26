//! Calibrated pixel edges in page coordinates. No extrapolation beyond the verified patch.
use super::{plane::Surface, Fault, Frame, Point, Result, Stop};

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub dims: [u32; 2],
    pub origin: Point,
    pub step: Point,
}
pub type Bounds = [Point; 2];
pub type Window = [[u32; 2]; 2];

impl Grid {
    pub fn new(frame: &Frame, bed: Surface, height: f64) -> Self {
        let [lo, hi] = bed.area();
        let dims = frame.size();
        Self {
            dims,
            origin: [lo[0], height - hi[1]],
            step: [0, 1].map(|i| (hi[i] - lo[i]) / dims[i] as f64),
        }
    }
    pub fn point(self, p: [u32; 2]) -> Point {
        [0, 1].map(|i| self.origin[i] + self.step[i] * p[i] as f64)
    }
    pub fn bounds(self, [a, b]: Window) -> Result<Bounds> {
        if (0..2).any(|i| a[i] >= b[i] || b[i] > self.dims[i]) {
            return Err(Fault::Dimensions);
        }
        Ok([self.point(a), self.point(b)])
    }
    pub fn crop(self, frame: &Frame, region: Window, stop: &Stop) -> Result<Vec<u8>> {
        let [[x, y], [r, b]] = region;
        self.bounds(region)?;
        if self.dims != frame.size() {
            return Err(Fault::Stale);
        }
        let mut bytes = Vec::with_capacity(((r - x) * (b - y) * 4) as usize);
        for row in y..b {
            stop.check()?;
            let start = row * self.dims[0];
            for px in
                frame.rgb()[((start + x) * 3) as usize..((start + r) * 3) as usize].chunks_exact(3)
            {
                bytes.extend_from_slice(px);
                bytes.push(255);
            }
        }
        Ok(bytes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edges_are_half_open_in_page_space_and_keep_only_the_selected_pixels() {
        let stop = Stop::default();
        let f = Frame::generate([100, 80], &stop, |[x, y]| [x as u8, y as u8, 9]).unwrap();
        let bed = Surface {
            mm: [200., 160.],
            top_mm: 0.,
        };
        let g = Grid::new(&f, bed, 140.);
        assert_eq!(g.point([0, 0]), [bed.area()[0][0], 140. - bed.area()[1][1]]);
        let region = [[45, 11], [47, 12]];
        assert_eq!(
            g.crop(&f, region, &stop).unwrap(),
            [45, 11, 9, 255, 46, 11, 9, 255]
        );
        assert!(g.bounds([[2, 1], [101, 60]]).is_err());
        assert!(g.bounds([[2, 1], [2, 60]]).is_err());
        stop.cancel();
        assert_eq!(g.crop(&f, region, &stop), Err(Fault::Cancelled));
    }
}
