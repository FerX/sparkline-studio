//! Host-owned symbol presentation. Provider text never supplies preview geometry.
use crate::assistant::chat::SymbolChoice;
use crate::symbols::{StoredSymbol, SymbolCatalog};
use eframe::egui;
use kurbo::PathEl;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
pub(super) struct SymbolPreview {
    pub stored: StoredSymbol,
    footprint: [f64; 2],
    lines: Vec<Vec<[f64; 2]>>,
}

pub(super) fn resolve(
    choices: &[SymbolChoice],
    catalog: &SymbolCatalog,
    cancel: &AtomicBool,
) -> Result<Vec<SymbolPreview>, String> {
    if choices.len() > 6 {
        return Err("Too many symbol choices".into());
    }
    let mut ids = std::collections::HashSet::new();
    let mut result = Vec::new();
    for reference in choices {
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol preview cancelled".into());
        }
        if !ids.insert(&reference.symbol_id) {
            return Err("Duplicate symbol choice".into());
        }
        let entry = catalog
            .get(&reference.symbol_id)
            .ok_or("Symbol choice is not installed")?;
        if entry.stored.content_sha256 != reference.content_sha256 {
            return Err("Symbol choice source has changed".into());
        }
        let proposal = catalog.place(&reference.symbol_id, 20.0, cancel)?;
        let mut lines = Vec::new();
        let mut count = 0;
        for path in &proposal.paths {
            let mut points = Vec::new();
            kurbo::flatten(path.elements().iter().copied(), 0.08, |element| {
                // A display budget never changes source geometry or silently truncates a preview.
                if count > 20_000 || cancel.load(Ordering::Relaxed) {
                    return;
                }
                match element {
                    PathEl::MoveTo(p) => {
                        if !points.is_empty() {
                            lines.push(std::mem::take(&mut points));
                        }
                        points.push([p.x, p.y]);
                        count += 1;
                    }
                    PathEl::LineTo(p) => {
                        points.push([p.x, p.y]);
                        count += 1;
                    }
                    PathEl::ClosePath => {
                        if let Some(first) = points.first().copied() {
                            points.push(first);
                            count += 1;
                        }
                    }
                    _ => unreachable!("Flatten emits only line elements"),
                }
            });
            if count > 20_000 {
                return Err("Symbol preview exceeds supported display complexity".into());
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("Symbol preview cancelled".into());
            }
            if !points.is_empty() {
                lines.push(points);
            }
        }
        result.push(SymbolPreview {
            stored: proposal.stored,
            footprint: proposal.footprint_mm,
            lines,
        });
    }
    Ok(result)
}

impl SymbolPreview {
    pub fn paint(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(64., 64.), egui::Sense::hover());
        let target = rect.shrink(5.);
        let scale = (target.width() as f64 / self.footprint[0])
            .min(target.height() as f64 / self.footprint[1]);
        let origin = target.center()
            - egui::vec2(
                (self.footprint[0] * scale) as f32,
                (self.footprint[1] * scale) as f32,
            ) / 2.;
        for line in &self.lines {
            if line.len() > 1 {
                let points = line
                    .iter()
                    .map(|p| origin + egui::vec2((p[0] * scale) as f32, (p[1] * scale) as f32))
                    .collect();
                ui.painter().add(egui::Shape::line(
                    points,
                    egui::Stroke::new(1.5, ui.visuals().hyperlink_color),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn previews_resolve_real_source_and_refuse_mismatch_or_cancel() {
        let catalog = SymbolCatalog::builtins();
        let entry = catalog.get("sparkline:star").unwrap();
        let reference = SymbolChoice {
            symbol_id: entry.stored.id.clone(),
            content_sha256: entry.stored.content_sha256.clone(),
        };
        let preview = resolve(
            std::slice::from_ref(&reference),
            &catalog,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(preview[0].stored, entry.stored);
        assert!(!preview[0].lines.is_empty());
        assert!(resolve(
            std::slice::from_ref(&reference),
            &catalog,
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(resolve(
            &[reference.clone(), reference.clone()],
            &catalog,
            &AtomicBool::new(false)
        )
        .is_err());
        let mut changed = reference;
        changed.content_sha256 = "0".repeat(64);
        assert!(resolve(&[changed], &catalog, &AtomicBool::new(false)).is_err());
    }
}
