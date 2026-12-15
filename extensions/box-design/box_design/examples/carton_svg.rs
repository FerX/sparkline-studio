//! Writes a review SVG of one folding carton: cuts in black, folds in red.
//!
//! cargo run --example carton_svg -- straight_tuck 100 60 150 0.5 > carton.svg

use sparkline_box_design::carton::{
    arc_parameters, generate_carton, Board, CartonDefinition, CartonModel, CartonPath, PathSegment,
};
use sparkline_box_design::CancellationToken;

/// Keep the analytic arcs in the review, including the direction of
/// the curved creases. The paths in the SVG are in millimetres.
fn path_data(path: &CartonPath) -> String {
    use std::fmt::Write;
    let mut current = path.start;
    let mut d = format!("M {:.6} {:.6}", current.x, current.y);
    for segment in &path.segments {
        match *segment {
            PathSegment::Line { to } => write!(&mut d, " L {:.6} {:.6}", to.x, to.y).unwrap(),
            PathSegment::Arc { to, center } => {
                let (radius, _, sweep) = arc_parameters(current, to, center);
                write!(
                    &mut d,
                    " A {radius:.8} {radius:.8} 0 0 {} {:.6} {:.6}",
                    u8::from(sweep > 0.),
                    to.x,
                    to.y
                )
                .unwrap();
            }
        }
        current = segment.to();
    }
    if path.closed {
        d.push_str(" Z");
    }
    d
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let definition = if args.first().map(String::as_str) == Some("--from") {
        let data =
            std::fs::read(args.get(1).expect("missing definition file")).expect("read definition");
        serde_json::from_slice(&data).expect("invalid carton definition")
    } else {
        let number = |index: usize, fallback: f64| {
            args.get(index)
                .and_then(|value| value.parse().ok())
                .unwrap_or(fallback)
        };
        let model: CartonModel = serde_json::from_value(serde_json::Value::String(
            args.first()
                .cloned()
                .unwrap_or_else(|| "straight_tuck".into()),
        ))
        .expect("unknown model");
        let thickness = number(4, 0.5);
        CartonDefinition {
            model,
            board: if thickness >= 1.5 {
                Board::Corrugated
            } else {
                Board::Paperboard
            },
            length: number(1, 100.0),
            width: number(2, 60.0),
            height: number(3, 150.0),
            thickness,
            glue_flap: None,
            tuck: None,
            corner_radius: None,
            slot_width: None,
            external: false,
            lock_notches: args.iter().any(|arg| arg == "--notches"),
            thumb_notch: None,
            hang_hole: None,
            window: None,
            cells: None,
        }
    };
    let proposal = match generate_carton(&definition, &CancellationToken::new()) {
        Ok(proposal) => proposal,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let piece = &proposal.pieces[0];
    let (width, height) = (piece.bounds.max_x, piece.bounds.max_y);
    let (w, h) = (width + 4., height + 4.);
    println!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}mm" height="{h}mm" viewBox="-2 -2 {w} {h}">"#
    );
    println!(r#"<g id="cut" fill="none" stroke="black" stroke-width="0.22">"#);
    for path in std::iter::once(&piece.outline).chain(piece.cuts.iter()) {
        println!(r#"<path d="{}"/>"#, path_data(path));
    }
    println!(
        r#"</g><g id="fold" fill="none" stroke="red" stroke-width="0.22" stroke-dasharray="2 1">"#
    );
    for fold in &piece.folds {
        println!(
            r#"<line x1="{:.6}" y1="{:.6}" x2="{:.6}" y2="{:.6}"/>"#,
            fold.start.x, fold.start.y, fold.end.x, fold.end.y
        );
    }
    for curve in &piece.curved_folds {
        println!(r#"<path d="{}"/>"#, path_data(curve));
    }
    println!("</g></svg>");
}
