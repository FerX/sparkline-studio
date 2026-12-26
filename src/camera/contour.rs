//! Four-connected components. Preserve every hole and pixel edge, including
//! one-pixel gaps. Ambiguous vertices and truncated shapes are never closed.
use super::{
    region::{Grid, Window},
    Fault, Frame, Result, Stop,
};
use std::collections::BTreeMap;
mod pose;
pub type Pixel = [u32; 2];

#[derive(Debug)]
pub struct Piece {
    pub pose: pose::Pose,
    signature: [f64; 144],
    pub rings: Vec<Vec<Pixel>>,
    pub bbox: Window,
    pub cells: usize,
}
#[derive(Debug)]
pub struct Map {
    pub grid: Grid,
    pub pieces: Vec<Piece>,
    pub rejected: usize,
    labels: Vec<u16>,
}
impl Map {
    pub fn hit(&self, [x, y]: Pixel) -> Option<usize> {
        let [w, h] = self.grid.dims;
        if x >= w || y >= h {
            return None;
        }
        (self.labels[(x + y * w) as usize] as usize)
            .checked_sub(1)
            .filter(|i| *i < self.pieces.len())
    }
}
const ON: u16 = u16::MAX;
const VISITED: u16 = ON - 1;
pub fn trace(
    frame: &Frame,
    grid: Grid,
    level: u8,
    light: bool,
    omit: &[Window],
    stop: &Stop,
) -> Result<Map> {
    let [w, h] = grid.dims;
    if frame.size() != grid.dims || omit.len() > 32 {
        return Err(Fault::Dimensions);
    }
    let mut labels = Vec::with_capacity((w * h) as usize);
    for row in frame.rgb().chunks_exact((w * 3) as usize) {
        stop.check()?;
        labels.extend(row.chunks_exact(3).map(|p| {
            let y = (u32::from(p[0]) * 77 + u32::from(p[1]) * 150 + u32::from(p[2]) * 29) >> 8;
            if (y >= level as u32) == light {
                ON
            } else {
                0
            }
        }))
    }
    for &window @ [[x, y], [r, b]] in omit {
        grid.bounds(window)?;
        for j in y..b {
            labels[(j * w + x) as usize..(j * w + r) as usize].fill(0)
        }
    }
    let mut pieces = vec![];
    let mut rejected = 0;
    let mut cells = Vec::new();
    let mut budget = 120_000usize;
    for start in 0..labels.len() {
        if start % 4096 == 0 {
            stop.check()?
        }
        if labels[start] != ON {
            continue;
        }
        if pieces.len() >= 256 || rejected >= 16_384 {
            return Err(Fault::Dimensions);
        }
        cells.clear();
        cells.push(start as u32);
        labels[start] = VISITED;
        let mut edges = BTreeMap::new();
        let mut invalid = false;
        let mut bbox = [[w, h], [0, 0]];
        let mut k = 0;
        while k < cells.len() {
            if k % 4096 == 0 {
                stop.check()?
            }
            let i = cells[k];
            k += 1;
            let (x, y) = (i % w, i / w);
            bbox[0] = [x.min(bbox[0][0]), y.min(bbox[0][1])];
            bbox[1] = [(x + 1).max(bbox[1][0]), (y + 1).max(bbox[1][1])];
            for (inside, other, a, b) in [
                (y > 0, i.wrapping_sub(w), [x, y], [x + 1, y]),
                (x + 1 < w, i + 1, [x + 1, y], [x + 1, y + 1]),
                (y + 1 < h, i + w, [x + 1, y + 1], [x, y + 1]),
                (x > 0, i.wrapping_sub(1), [x, y + 1], [x, y]),
            ] {
                if !inside {
                    invalid = true;
                    continue;
                }
                let state = &mut labels[other as usize];
                if *state == ON {
                    *state = VISITED;
                    cells.push(other)
                } else if *state == 0 && !invalid {
                    budget = budget.checked_sub(1).ok_or(Fault::Dimensions)?;
                    if edges.insert(a, b).is_some() {
                        invalid = true
                    }
                }
            }
        }
        if invalid || cells.len() < 9 {
            rejected += 1;
            continue;
        }
        let mut rings = Vec::new();
        while let Some(&first) = edges.keys().next() {
            let mut ring = vec![first];
            let mut a = first;
            loop {
                let b = edges.remove(&a).ok_or(Fault::Format)?;
                if b == first {
                    break;
                }
                let c = *edges.get(&b).ok_or(Fault::Format)?;
                if a[0] != c[0] && a[1] != c[1] {
                    ring.push(b)
                }
                a = b;
            }
            if ring.len() < 4 {
                return Err(Fault::Format);
            }
            rings.push(ring);
        }
        let mut piece = Piece {
            pose: Default::default(),
            signature: [0.; 144],
            bbox,
            cells: cells.len(),
            rings,
        };
        piece.measure(grid, &cells, stop)?;
        pieces.push(piece);
        for &i in &cells {
            labels[i as usize] = pieces.len() as u16;
        }
    }
    Ok(Map {
        grid,
        pieces,
        rejected,
        labels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn holes_border_fragments_and_inverted_low_contrast() {
        let stop = Stop::default();
        for light in [true, false] {
            let frame = Frame::generate([100, 100], &stop, |[x, y]| {
                let in_shape = (10. ..80.).contains(&x)
                    && (15. ..90.).contains(&y)
                    && x != 52.
                    && !(x == 16. && y == 22.)
                    || x < 6.;
                [if in_shape == light { 121 } else { 119 }; 3]
            })
            .unwrap();
            let grid = Grid {
                dims: frame.size(),
                step: [0.5; 2],
                origin: [1.; 2],
            };
            let map = trace(&frame, grid, 120, light, &[], &stop).unwrap();
            assert_eq!(map.rejected, 1);
            assert_eq!(map.pieces.len(), 2);
            assert_eq!(map.pieces[0].rings.len(), 2);
            assert_eq!(map.pieces[0].rings[0].len(), 4);
            assert_eq!(map.hit([16, 22]), None);
            assert_eq!(map.hit([15, 23]), Some(0));
            assert_eq!(map.pieces[0].bbox, [[10, 15], [52, 90]]);
            let edit = trace(&frame, grid, 120, light, &[[[60, 30], [70, 55]]], &stop).unwrap();
            assert_eq!(edit.pieces[1].rings.len(), 2);
        }
    }
}
