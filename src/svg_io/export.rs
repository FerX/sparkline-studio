//! Page-local SVG writing in document paint order.
use super::{groups, object_svg, source_export_includes};
use crate::document::{Document, Group};
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_SVG_EXPORT_BYTES: usize = 384 * 1024 * 1024;

pub fn export(document: &Document) -> Result<String, String> {
    export_checked(document, || Ok(()))
}

pub(crate) fn export_checked(
    document: &Document,
    checkpoint: impl Fn() -> Result<(), String>,
) -> Result<String, String> {
    checkpoint()?;
    document.validate()?;
    let mut memberships = HashMap::<u64, Vec<&Group>>::new();
    for group in document
        .groups
        .iter()
        .filter(|g| g.location == document.active_page.into())
    {
        checkpoint()?;
        // The validated table lists ancestors before descendants.
        for &id in &group.member_ids {
            memberships.entry(id).or_default().push(group);
        }
    }

    let group_format = if document
        .active_objects()
        .any(|object| source_export_includes(object) && memberships.contains_key(&object.id))
    {
        format!(
            " {}=\"{}\"",
            groups::EXPORT_GROUPS_ATTRIBUTE,
            groups::EXPORT_GROUPS_VERSION
        )
    } else {
        String::new()
    };
    let [width, height] = document.page_size();
    let mut output = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}mm\" height=\"{height}mm\" viewBox=\"0 0 {width} {height}\"{group_format}>");
    let mut open: &[&Group] = &[];
    let mut fragment = 0;
    let mut named = HashSet::new();
    for object in document.active_objects() {
        checkpoint()?;
        let markup = object_svg(object);
        if markup.is_empty() {
            continue;
        }
        let chain = memberships.get(&object.id).map_or(&[][..], Vec::as_slice);
        let common = open
            .iter()
            .zip(chain)
            .take_while(|(a, b)| a.id == b.id)
            .count();
        for _ in common..open.len() {
            append(&mut output, "</g>")?;
        }
        for group in &chain[common..] {
            fragment += 1;
            write_group(&mut output, group, fragment, named.insert(group.id))?;
        }
        append(&mut output, &markup)?;
        open = chain;
    }
    for _ in open {
        append(&mut output, "</g>")?;
    }
    append(&mut output, "</svg>")?;
    checkpoint()?;
    Ok(output)
}

fn write_group(
    output: &mut String,
    group: &Group,
    fragment: usize,
    include_name: bool,
) -> Result<(), String> {
    // A logical group can reopen after other objects have painted. Each SVG id stays unique.
    let start = format!(
        "<g id=\"group-{fragment}\" {}=\"{}\"",
        groups::EXPORT_GROUP_ID,
        group.id
    );
    append(output, &start)?;
    if include_name {
        append(output, " data-name=\"")?;
        write_name(output, &group.name)?;
        append(output, "\"")?;
    }
    append(output, ">")
}

fn write_name(output: &mut String, name: &str) -> Result<(), String> {
    for character in name.chars() {
        let mut utf8 = [0; 4];
        let value = match character {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\t' => "&#9;",
            '\n' => "&#10;",
            '\r' => "&#13;",
            '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}' => {
                character.encode_utf8(&mut utf8)
            }
            _ => return Err("An SVG group name contains a character unsupported by XML".into()),
        };
        append(output, value)?;
    }
    Ok(())
}

fn append(output: &mut String, markup: &str) -> Result<(), String> {
    if markup.len() > MAX_SVG_EXPORT_BYTES - output.len() {
        return Err("SVG export exceeds the 384 MiB publication limit".into());
    }
    output.push_str(markup);
    Ok(())
}
