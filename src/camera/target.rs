//! An asymmetric 5 × 5 printable target. Positions 0, 2 and 4 on the
//! even rows are reserved for validation, including all four corners.
use super::{Fault, Frame, Point, Result, Stop};
pub const INSET: f64 = 0.05;
pub fn point(i: usize) -> Point {
    [i % 5, i / 5].map(|n| INSET + 0.225 * n as f64)
}
pub fn check_point(i: usize) -> bool {
    (i % 5).is_multiple_of(2) && (i / 5).is_multiple_of(2)
}

pub fn sheet([w, h]: Point) -> Result<String> {
    use std::fmt::Write;
    if [w, h].into_iter().any(|d| !(20.0..=3000.).contains(&d)) {
        return Err(Fault::Dimensions);
    }
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}mm" height="{h}mm" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" fill="white"/>"##
    );
    for i in 0..25 {
        let [x, y] = point(i);
        let color = match i {
            0 => "#d22431",
            4 => "#0c9845",
            _ => "#144ece",
        };
        write!(
            svg,
            r#"<circle cx="{}" cy="{}" r="{}" fill="{color}"/>"#,
            x * w,
            y * h,
            w.min(h) * 0.016
        )
        .unwrap();
    }
    svg.push_str("</svg>");
    Ok(svg)
}

fn ink(pixel: &[u8]) -> u8 {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(u16::from);
    if b > 80 && b > r + 42 && b > g + 32 {
        1
    } else if r > 90 && r > g + 40 && r > b + 35 {
        2
    } else if g > 65 && g > r + 25 && g > b + 22 {
        3
    } else {
        0
    }
}
/// Reject ambiguity instead of guessing at missing or extra marks.
pub fn locate(frame: &Frame, stop: &Stop) -> Result<[Point; 25]> {
    let [width, height] = frame.size().map(|n| n as usize);
    let mut map = Vec::with_capacity(width * height);
    for row in frame.rgb().chunks_exact(width * 3) {
        stop.check()?;
        map.extend(row.chunks_exact(3).map(ink));
    }
    let mut found = Vec::new();
    let mut stack = Vec::new();
    for i in 0..map.len() {
        if i % width == 0 {
            stop.check()?
        }
        let color = std::mem::take(&mut map[i]);
        if color == 0 {
            continue;
        }
        stack.push(i);
        let (mut n, mut sx, mut sy) = (0usize, 0usize, 0usize);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        while let Some(k) = stack.pop() {
            let x = k % width;
            let y = k / width;
            n += 1;
            sx += x;
            sy += y;
            if n > width * height / 60 {
                return Err(Fault::InvalidTarget);
            }
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
            for j in [
                k.wrapping_sub(width),
                k + width,
                if x == 0 { k } else { k - 1 },
                if x + 1 == width { k } else { k + 1 },
            ] {
                if map.get(j) == Some(&color) {
                    map[j] = 0;
                    stack.push(j)
                }
            }
        }
        let w = right - left + 1;
        let h = bottom - top + 1;
        if n < 12 || w < 4 || h < 4 || n * 2 < w * h || w > 3 * h || h > 3 * w {
            continue;
        }
        if left == 0 || top == 0 || right + 1 == width || bottom + 1 == height || found.len() == 25
        {
            return Err(Fault::InvalidTarget);
        }
        found.push(([sx as f64 / n as f64, sy as f64 / n as f64], color, n));
    }
    if found.len() != 25 {
        return Err(Fault::InvalidTarget);
    }
    found.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    for row in found.chunks_exact_mut(5) {
        row.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]))
    }
    let center_size = found[12].2;
    for (i, (p, kind, area)) in found.iter().enumerate() {
        let want = match i {
            0 => 2,
            4 => 3,
            _ => 1,
        };
        if *kind != want
            || *area * 6 < center_size
            || *area > center_size * 6
            || (i % 5 > 0 && p[0] - found[i - 1].0[0] < width as f64 * 0.02)
            || (i >= 5 && p[1] - found[i - 5].0[1] < height as f64 * 0.02)
        {
            return Err(Fault::InvalidTarget);
        }
    }
    Ok(std::array::from_fn(|i| found[i].0))
}
