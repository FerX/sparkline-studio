//! Strict admission prevents the renderer's recovery from becoming silent import loss.
use crate::protocol::{MAX_INPUT, MAX_INSTRUCTIONS};
use hayro_interpret::hayro_syntax::{
    content::{UntypedIter, validate_import_content},
    object::{Dict, Name, Object, Stream},
    page::Page,
};
#[derive(Default)]
pub struct Budget {
    pub resources: usize,
    pub instructions: usize,
    pub stream_bytes: usize,
    pub pixels: u64,
    pub objects: usize,
    pub elements: usize,
}
fn content(
    bytes: &[u8],
    resources: &Dict<'_>,
    budget: &mut Budget,
) -> Result<Vec<Vec<u8>>, String> {
    let mut used = Vec::new();
    budget.stream_bytes = budget
        .stream_bytes
        .checked_add(bytes.len())
        .ok_or("PDF decoded stream size overflow")?;
    if budget.stream_bytes > MAX_INPUT {
        return Err("PDF decoded content exceeds 64 MiB".into());
    }
    budget.instructions +=
        validate_import_content(bytes, MAX_INSTRUCTIONS.saturating_sub(budget.instructions))?;
    let mut ops = UntypedIter::new(bytes);
    while let Some(op) = ops.next() {
        let operator = op.operator.as_ref();
        if matches!(operator, b"BMC" | b"BDC")
            && matches!(op.operands().next(),Some(Object::Name(tag)) if tag.as_ref()==b"OC")
        {
            return Err("PDF optional-content visibility groups cannot yet be preserved".into());
        }
        if operator == b"sh" {
            return Err("PDF gradient shading is not supported yet".into());
        }
        if matches!(operator, b"SCN" | b"scn")
            && op.operands().any(|o| matches!(o, Object::Name(_)))
        {
            return Err("PDF pattern paints are not supported yet".into());
        }
        let category = match operator {
            b"Do" => b"XObject".as_slice(),
            b"Tf" => b"Font",
            b"gs" => b"ExtGState",
            b"CS" | b"cs" => b"ColorSpace",
            _ => continue,
        };
        let Some(Object::Name(name)) = op.operands().next() else {
            return Err("PDF resource operand is invalid".into());
        };
        if category == b"ColorSpace"
            && matches!(
                name.as_ref(),
                b"DeviceRGB" | b"DeviceGray" | b"DeviceCMYK" | b"Pattern"
            )
        {
            continue;
        }
        let group = resources
            .get::<Dict<'_>>(category)
            .ok_or("PDF references a missing resource dictionary")?;
        if !group.contains_key(name.as_ref()) {
            return Err("PDF references a missing named resource".into());
        }
        if category == b"XObject" {
            used.push(name.as_ref().to_vec());
        }
        if category == b"ExtGState" {
            let state = group
                .get::<Dict<'_>>(name.as_ref())
                .ok_or("PDF graphics-state resource is invalid")?;
            for key in state.keys() {
                if !matches!(
                    key.as_ref(),
                    b"Type"
                        | b"LW"
                        | b"LC"
                        | b"LJ"
                        | b"ML"
                        | b"D"
                        | b"CA"
                        | b"ca"
                        | b"BM"
                        | b"SMask"
                ) {
                    return Err("PDF graphics-state effect is not supported yet".into());
                }
            }
        }
    }
    Ok(used)
}
fn resources<'a>(
    dict: &Dict<'a>,
    used: &[Vec<u8>],
    budget: &mut Budget,
    depth: usize,
) -> Result<(), String> {
    if depth > 16 {
        return Err("PDF Form resource nesting exceeds 16 levels".into());
    }
    let Some(objects) = dict.get::<Dict<'_>>(b"XObject") else {
        return Ok(());
    };
    if objects.len() > 100_000 {
        return Err("PDF resource count limit exceeded".into());
    }
    for name in used {
        let stream = objects
            .get::<Stream<'_>>(name.as_slice())
            .ok_or("PDF XObject resource is invalid")?;
        if stream.dict().contains_key(b"OC") {
            return Err("PDF optional-content visibility groups cannot yet be preserved".into());
        }
        budget.resources += 1;
        if budget.resources > 10_000 {
            return Err("PDF resource visit limit exceeded".into());
        }
        let subtype = stream
            .dict()
            .get::<Name<'_>>(b"Subtype")
            .ok_or("PDF XObject subtype is missing")?;
        match subtype.as_ref() {
            b"Image" => {}
            b"Form" => {
                let bbox = stream
                    .dict()
                    .get::<[f64; 4]>(b"BBox")
                    .ok_or("PDF Form has an invalid bounding box")?;
                if bbox.iter().any(|v| !v.is_finite()) {
                    return Err("PDF Form bounding box is nonfinite".into());
                }
                if stream.dict().contains_key(b"Matrix")
                    && stream.dict().get::<[f64; 6]>(b"Matrix").is_none()
                {
                    return Err("PDF Form matrix is invalid".into());
                }
                if let Some(group) = stream.dict().get::<Dict<'_>>(b"Group")
                    && (group.get::<bool>(b"I").unwrap_or(false)
                        || group.get::<bool>(b"K").unwrap_or(false))
                {
                    return Err("PDF isolated or knockout groups are not supported yet".into());
                }
                let decoded = stream
                    .decoded_data()
                    .map_err(|_| "PDF Form stream cannot be decoded")?;
                let child = stream
                    .dict()
                    .get::<Dict<'_>>(b"Resources")
                    .unwrap_or_else(|| dict.clone());
                let used = content(&decoded, &child, budget)?;
                resources(&child, &used, budget, depth + 1)?;
            }
            _ => return Err("PDF XObject subtype is not supported".into()),
        }
    }
    Ok(())
}
pub fn page(page: &Page<'_>, budget: &mut Budget) -> Result<(), String> {
    if page.raw().contains_key(b"Annots") {
        return Err("PDF annotations require appearance review and are not supported yet".into());
    }
    let mut dict = page.raw().clone();
    let mut resource_dict = Dict::empty();
    for depth in 0..64 {
        if let Some(res) = dict.get::<Dict<'_>>(b"Resources") {
            resource_dict = res;
            break;
        }
        let Some(parent) = dict.get::<Dict<'_>>(b"Parent") else {
            break;
        };
        dict = parent;
        if depth == 63 {
            return Err("PDF resources inheritance limit exceeded".into());
        }
    }
    let mut used = Vec::new();
    if page.raw().contains_key(b"Contents") {
        let contents = page
            .raw()
            .get::<Object<'_>>(b"Contents")
            .ok_or("PDF page content reference is invalid")?;
        let mut combined = Vec::new();
        let mut append = |stream: Stream<'_>| -> Result<(), String> {
            let bytes = stream
                .decoded_data()
                .map_err(|_| "PDF content stream cannot be decoded")?;
            if combined.len().saturating_add(bytes.len()).saturating_add(1)
                > MAX_INPUT.saturating_sub(budget.stream_bytes)
            {
                return Err("PDF decoded content exceeds 64 MiB".into());
            }
            combined.extend_from_slice(&bytes);
            combined.push(b'\n');
            Ok(())
        };
        match contents {
            Object::Stream(s) => append(s)?,
            Object::Array(a) => {
                let mut count = 0;
                for object in a.iter::<Object<'_>>() {
                    count += 1;
                    let Object::Stream(s) = object else {
                        return Err("PDF content array contains a non-stream element".into());
                    };
                    append(s)?;
                }
                if count != a.raw_iter().count() {
                    return Err("PDF content array has an unresolved reference".into());
                }
            }
            _ => return Err("PDF page content is not a stream or array".into()),
        }
        used = content(&combined, &resource_dict, budget)?;
    }
    resources(&resource_dict, &used, budget, 0)
}
