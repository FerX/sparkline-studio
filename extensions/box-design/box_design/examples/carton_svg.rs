//! Writes a review SVG of one folding carton: cuts in black, folds in red.
//!
//! cargo run --example carton_svg -- straight_tuck 100 60 150 0.5 > carton.svg

use sparkline_box_design::carton::{
    flatten_path, generate_carton, Board, CartonDefinition, CartonModel,
};
use sparkline_box_design::CancellationToken;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
    let definition = CartonDefinition {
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
        thumb_notch: None,
        hang_hole: None,
        window: None,
        cells: None,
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
    println!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}mm\" height=\"{height}mm\" viewBox=\"-2 -2 {} {}\">",
        width + 4.0,
        height + 4.0
    );
    println!("<rect x=\"-2\" y=\"-2\" width=\"100%\" height=\"100%\" fill=\"white\"/>");
    let points: Vec<String> = flatten_path(&piece.outline, 0.01)
        .iter()
        .map(|point| format!("{:.4},{:.4}", point.x, point.y))
        .collect();
    println!(
        "<polygon points=\"{}\" fill=\"#f3ead8\" stroke=\"black\" stroke-width=\"0.4\"/>",
        points.join(" ")
    );
    for fold in &piece.folds {
        println!(
            "<line x1=\"{:.4}\" y1=\"{:.4}\" x2=\"{:.4}\" y2=\"{:.4}\" stroke=\"red\" stroke-width=\"0.4\" stroke-dasharray=\"2 1\"/>",
            fold.start.x, fold.start.y, fold.end.x, fold.end.y
        );
    }
    println!("</svg>");
}
