use crate::{error::BoxError, types::*};
use serde_json::{Map, Value};

pub const LEGACY_REVISION: &str = "d09a07ea464f674fc320a88426c033ee7ddfe691";

/// Migrates the actual legacy schema 1–10 envelope into the standalone schema.
/// Unknown fields are rejected after known historical defaults are supplied.
pub fn migrate_legacy_json(
    input: &str,
    operation_id: &str,
    document_id: &str,
    document_revision: u64,
    generation: u64,
) -> Result<GenerateRequest, BoxError> {
    let root: Value = serde_json::from_str(input).map_err(|e| BoxError::InvalidRequest {
        message: e.to_string(),
    })?;
    let obj = root.as_object().ok_or_else(|| BoxError::InvalidRequest {
        message: "legacy payload must be an object".into(),
    })?;
    let schema =
        obj.get("schema")
            .and_then(Value::as_u64)
            .ok_or_else(|| BoxError::InvalidRequest {
                message: "legacy schema is missing".into(),
            })?;
    if !(1..=10).contains(&schema) {
        return Err(BoxError::InvalidRequest {
            message: format!("unsupported legacy schema {schema}"),
        });
    }
    if obj.get("revision").and_then(Value::as_str) != Some(LEGACY_REVISION) {
        return Err(BoxError::InvalidRequest {
            message: "legacy generator revision does not match the pinned oracle".into(),
        });
    }
    let mut s = obj
        .get("spec")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| BoxError::InvalidRequest {
            message: "legacy spec is missing".into(),
        })?;
    if schema < 9 {
        s.entry("fitted_handles").or_insert(Value::Bool(false));
    }
    let take_num = |m: &mut Map<String, Value>, k: &str, default: f64| -> Result<f64, BoxError> {
        match m.remove(k) {
            Some(Value::Number(v)) => v
                .as_f64()
                .ok_or_else(|| BoxError::input(k, "not a finite number")),
            None => Ok(default),
            _ => Err(BoxError::input(k, "not a number")),
        }
    };
    let take_bool =
        |m: &mut Map<String, Value>, k: &str, default: bool| -> Result<bool, BoxError> {
            match m.remove(k) {
                Some(Value::Bool(v)) => Ok(v),
                None => Ok(default),
                _ => Err(BoxError::input(k, "not a boolean")),
            }
        };
    let width = take_num(&mut s, "width", 180.0)?;
    let depth = take_num(&mut s, "depth", 120.0)?;
    let height = take_num(&mut s, "height", 60.0)?;
    let thickness = take_num(&mut s, "thickness", 3.0)?;
    let compartments = take_bool(&mut s, "compartments", true)?;
    let columns = take_num(&mut s, "columns", 3.0)? as u32;
    let rows = take_num(&mut s, "rows", 2.0)? as u32;
    let divider_height = take_num(&mut s, "divider_height", 45.0)?;
    let removed = match s.remove("removed") {
        None => vec![],
        Some(Value::Array(v)) => v
            .into_iter()
            .map(|r| {
                let a = r
                    .as_array()
                    .ok_or_else(|| BoxError::input("removed", "invalid wall"))?;
                if a.len() != 3 {
                    return Err(BoxError::input("removed", "invalid wall"));
                }
                Ok(RemovedWall {
                    axis: match a[0].as_str() {
                        Some("v") => Axis::X,
                        Some("h") => Axis::Y,
                        _ => return Err(BoxError::input("removed", "invalid axis")),
                    },
                    x: a[1]
                        .as_u64()
                        .ok_or_else(|| BoxError::input("removed", "invalid x"))?
                        as usize,
                    y: a[2]
                        .as_u64()
                        .ok_or_else(|| BoxError::input("removed", "invalid y"))?
                        as usize,
                })
            })
            .collect::<Result<_, BoxError>>()?,
        _ => return Err(BoxError::input("removed", "not a list")),
    };
    let mut wall_layout = match s.remove("wall_layout") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let o = v
                .as_object()
                .ok_or_else(|| BoxError::input("wall_layout", "invalid object"))?;
            let xs = serde_json::from_value(
                o.get("xs")
                    .cloned()
                    .ok_or_else(|| BoxError::input("wall_layout", "missing xs"))?,
            )
            .map_err(|_| BoxError::input("wall_layout", "invalid xs"))?;
            let ys = serde_json::from_value(
                o.get("ys")
                    .cloned()
                    .ok_or_else(|| BoxError::input("wall_layout", "missing ys"))?,
            )
            .map_err(|_| BoxError::input("wall_layout", "invalid ys"))?;
            let vertical = serde_json::from_value(
                o.get("v")
                    .or_else(|| o.get("vertical"))
                    .cloned()
                    .ok_or_else(|| BoxError::input("wall_layout", "missing v"))?,
            )
            .map_err(|_| BoxError::input("wall_layout", "invalid v"))?;
            let horizontal = serde_json::from_value(
                o.get("h")
                    .or_else(|| o.get("horizontal"))
                    .cloned()
                    .ok_or_else(|| BoxError::input("wall_layout", "missing h"))?,
            )
            .map_err(|_| BoxError::input("wall_layout", "invalid h"))?;
            Some(WallLayout {
                xs,
                ys,
                vertical,
                horizontal,
            })
        }
    };
    if let Some(partition) = s.remove("partition").filter(|v| !v.is_null()) {
        if wall_layout.is_some() {
            return Err(BoxError::input(
                "partition",
                "definition contains both partition and wall_layout",
            ));
        }
        wall_layout = Some(partition_to_layout(&partition, width, depth, thickness)?);
    }
    let wall_links = match s.remove("wall_links") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_wall_links(value)?),
    };
    let opt_num = |m: &mut Map<String, Value>, k: &str| -> Result<Option<f64>, BoxError> {
        match m.remove(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Number(v)) => Ok(v.as_f64()),
            _ => Err(BoxError::input(k, "invalid number")),
        }
    };
    let lid = take_bool(&mut s, "lid", true)?;
    let style = match s
        .remove("lid_style")
        .and_then(|v| v.as_str().map(str::to_owned))
        .as_deref()
    {
        None => {
            if lid {
                LidStyle::Flat
            } else {
                LidStyle::None
            }
        }
        Some("none") => LidStyle::None,
        Some("flat") => LidStyle::Flat,
        Some("overthetop") => LidStyle::OverTheTop,
        Some("ontop") => LidStyle::OnTop,
        Some("flatbrim") => LidStyle::FlatBrim,
        Some("flatfang") => LidStyle::FlatFang,
        Some("inset") => LidStyle::Inset,
        Some(v) => {
            return Err(BoxError::Unsupported {
                message: format!("legacy lid {v} is unsupported"),
            })
        }
    };
    let handle = match s
        .remove("lid_handle")
        .and_then(|v| v.as_str().map(str::to_owned))
        .as_deref()
    {
        None | Some("none") => LidHandle::None,
        Some("long_rounded") => LidHandle::LongRounded,
        Some("long_trapezoid") => LidHandle::LongTrapezoid,
        Some("long_doublerounded") => LidHandle::LongDoubleRounded,
        Some("knob") => LidHandle::Knob,
        Some(v) => {
            return Err(BoxError::Unsupported {
                message: format!("legacy handle {v} is unsupported"),
            })
        }
    };
    let openings = match s.remove("inset_openings") {
        None => vec![],
        Some(Value::Array(v)) => v
            .into_iter()
            .map(|x| match x.as_str() {
                Some("center") => Ok(InsetOpening::Center),
                Some("top") => Ok(InsetOpening::Top),
                Some("bottom") => Ok(InsetOpening::Bottom),
                Some("left") => Ok(InsetOpening::Left),
                Some("right") => Ok(InsetOpening::Right),
                _ => Err(BoxError::input("inset_openings", "invalid opening")),
            })
            .collect::<Result<_, _>>()?,
        _ => return Err(BoxError::input("inset_openings", "not a list")),
    };
    let definition = BoxDefinition {
        front_height: None,
        floor_rise: None,
        width,
        depth,
        height,
        thickness,
        compartments,
        columns,
        rows,
        divider_height,
        removed,
        wall_layout,
        wall_links,
        finger_width: opt_num(&mut s, "finger_width")?,
        finger_space: opt_num(&mut s, "finger_space")?,
        joint_clearance: take_num(&mut s, "joint_clearance", 0.0)?,
        lid_style: style,
        lid_handle: handle,
        lid_clearance: take_num(&mut s, "lid_clearance", 0.1)?,
        lid_play: take_num(&mut s, "lid_play", 0.3)?,
        lid_height: take_num(&mut s, "lid_height", 12.0)?,
        brim_height: take_num(&mut s, "brim_height", 3.0)?,
        handle_height: take_num(&mut s, "handle_height", 24.0)?,
        fitted_handles: take_bool(&mut s, "fitted_handles", false)?,
        handle_width: take_num(&mut s, "handle_width", 0.0)?,
        handle_axis: match take_num(&mut s, "handle_axis", 0.0)? {
            90.0 => HandleAxis::Vertical,
            _ => HandleAxis::Horizontal,
        },
        handle_clearance: take_num(&mut s, "handle_clearance", 0.0)?,
        fang_size: take_num(&mut s, "fang_size", 0.0)?,
        inset_openings: openings,
        inset_slot_placement: Default::default(),
        inset_hole_diameter: take_num(&mut s, "inset_hole_diameter", 20.0)?,
        inset_slot_length: take_num(&mut s, "inset_slot_length", 30.0)?,
        inset_slot_width: take_num(&mut s, "inset_slot_width", 10.0)?,
        inset_slot_inset: take_num(&mut s, "inset_slot_inset", 15.0)?,
        assembly_references: take_bool(&mut s, "assembly_references", false)?,
        reference_height: take_num(&mut s, "reference_height", 3.0)?,
        reference_margin: take_num(&mut s, "reference_margin", 2.0)?,
        split: None,
    };
    // Legacy split plans contain panel-identity-specific seam positions. Importing them
    // against newly generated IDs would be unsafe; the host must request re-planning.
    if s.remove("split").is_some_and(|v| !v.is_null()) {
        return Err(BoxError::Unsupported {
            message:
                "saved legacy seam plans require explicit re-planning in the standalone editor"
                    .into(),
        });
    }
    if !s.is_empty() {
        return Err(BoxError::Unsupported {
            message: format!(
                "legacy fields require an explicit migration: {}",
                s.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
        });
    }
    Ok(GenerateRequest {
        schema: SCHEMA_V1,
        operation_id: operation_id.into(),
        document_id: document_id.into(),
        document_revision,
        generation,
        definition,
    })
}

#[derive(Clone, Copy)]
struct LegacyDivider {
    axis: Axis,
    position: f64,
    low: f64,
    high: f64,
}

fn partition_to_layout(
    value: &Value,
    width: f64,
    depth: f64,
    t: f64,
) -> Result<WallLayout, BoxError> {
    fn visit(
        value: &Value,
        b: [f64; 4],
        t: f64,
        out: &mut Vec<LegacyDivider>,
    ) -> Result<(), BoxError> {
        let a = value
            .as_array()
            .ok_or_else(|| BoxError::input("partition", "node must be an array"))?;
        if a.is_empty() {
            return Ok(());
        }
        if a.len() != 4 {
            return Err(BoxError::input(
                "partition",
                "node must be empty or contain axis, ratio and two children",
            ));
        }
        let axis = match a[0].as_str() {
            Some("v") => Axis::X,
            Some("h") => Axis::Y,
            _ => return Err(BoxError::input("partition", "invalid axis")),
        };
        let ratio = a[1]
            .as_f64()
            .ok_or_else(|| BoxError::input("partition", "invalid ratio"))?;
        if !ratio.is_finite() || ratio <= 0.0 || ratio >= 1.0 {
            return Err(BoxError::input("partition", "ratio must be inside 0..1"));
        }
        let [x0, y0, x1, y1] = b;
        let (first, second, position) = match axis {
            Axis::X => {
                let face = x0 + ratio * (x1 - x0 - t);
                ([x0, y0, face, y1], [face + t, y0, x1, y1], face + t / 2.0)
            }
            Axis::Y => {
                let face = y0 + ratio * (y1 - y0 - t);
                ([x0, y0, x1, face], [x0, face + t, x1, y1], face + t / 2.0)
            }
        };
        out.push(LegacyDivider {
            axis,
            position,
            low: if axis == Axis::X { y0 } else { x0 },
            high: if axis == Axis::X { y1 } else { x1 },
        });
        visit(&a[2], first, t, out)?;
        visit(&a[3], second, t, out)
    }
    let mut dividers = Vec::new();
    visit(value, [0.0, 0.0, width, depth], t, &mut dividers)?;
    let mut xs: Vec<_> = dividers
        .iter()
        .filter(|d| d.axis == Axis::X)
        .map(|d| d.position)
        .collect();
    let mut ys: Vec<_> = dividers
        .iter()
        .filter(|d| d.axis == Axis::Y)
        .map(|d| d.position)
        .collect();
    xs.sort_by(f64::total_cmp);
    ys.sort_by(f64::total_cmp);
    xs.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
    ys.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
    let mut vertical = vec![vec![false; xs.len() + 2]; ys.len() + 1];
    let mut horizontal = vec![vec![false; xs.len() + 1]; ys.len() + 2];
    for row in &mut vertical {
        row[0] = true;
        *row.last_mut().unwrap() = true
    }
    horizontal[0].fill(true);
    horizontal.last_mut().unwrap().fill(true);
    let xbands: Vec<_> = std::iter::once(0.0)
        .chain(xs.iter().map(|x| x + t / 2.0))
        .zip(xs.iter().map(|x| x - t / 2.0).chain(std::iter::once(width)))
        .collect();
    let ybands: Vec<_> = std::iter::once(0.0)
        .chain(ys.iter().map(|y| y + t / 2.0))
        .zip(ys.iter().map(|y| y - t / 2.0).chain(std::iter::once(depth)))
        .collect();
    for d in dividers {
        match d.axis {
            Axis::X => {
                let col = xs
                    .iter()
                    .position(|x| (*x - d.position).abs() < 1e-8)
                    .unwrap()
                    + 1;
                for (row, (a, b)) in ybands.iter().enumerate() {
                    if d.low - 1e-8 < (a + b) / 2.0 && (a + b) / 2.0 < d.high + 1e-8 {
                        vertical[row][col] = true
                    }
                }
            }
            Axis::Y => {
                let row = ys
                    .iter()
                    .position(|y| (*y - d.position).abs() < 1e-8)
                    .unwrap()
                    + 1;
                for (col, (a, b)) in xbands.iter().enumerate() {
                    if d.low - 1e-8 < (a + b) / 2.0 && (a + b) / 2.0 < d.high + 1e-8 {
                        horizontal[row][col] = true
                    }
                }
            }
        }
    }
    Ok(WallLayout {
        xs: xs.into_iter().map(|x| x / width).collect(),
        ys: ys.into_iter().map(|y| y / depth).collect(),
        vertical,
        horizontal,
    })
}

fn parse_wall_links(value: Value) -> Result<WallLinks, BoxError> {
    let o = value
        .as_object()
        .ok_or_else(|| BoxError::input("wall_links", "invalid object"))?;
    let parse = |v: &Value| -> Result<WallReference, BoxError> {
        let a = v
            .as_array()
            .ok_or_else(|| BoxError::input("wall_links", "reference must be an array"))?;
        if a.len() != 4 {
            return Err(BoxError::input(
                "wall_links",
                "reference must contain axis, position, low, high",
            ));
        }
        Ok(WallReference {
            axis: match a[0].as_str() {
                Some("v") => Axis::X,
                Some("h") => Axis::Y,
                _ => return Err(BoxError::input("wall_links", "invalid reference axis")),
            },
            position: a[1]
                .as_f64()
                .ok_or_else(|| BoxError::input("wall_links", "invalid position"))?,
            low: a[2]
                .as_f64()
                .ok_or_else(|| BoxError::input("wall_links", "invalid low"))?,
            high: a[3]
                .as_f64()
                .ok_or_else(|| BoxError::input("wall_links", "invalid high"))?,
        })
    };
    let groups = o
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| BoxError::input("wall_links", "missing groups"))?
        .iter()
        .map(|g| {
            g.as_array()
                .ok_or_else(|| BoxError::input("wall_links", "group must be an array"))?
                .iter()
                .map(&parse)
                .collect()
        })
        .collect::<Result<_, BoxError>>()?;
    let free = o
        .get("free")
        .and_then(Value::as_array)
        .ok_or_else(|| BoxError::input("wall_links", "missing free"))?
        .iter()
        .map(parse)
        .collect::<Result<_, _>>()?;
    Ok(WallLinks { groups, free })
}
