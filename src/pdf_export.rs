//! Immutable source-artwork PDF plans and revision-authorized atomic publication.
#[cfg(test)]
mod tests;
mod writer;
use crate::document::{ArtworkLocation, ArtworkProcessingPolicy, Document};
use crate::plan_export::DestinationReview;
use kurbo::Rect;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

pub(crate) const MAX_BYTES: usize = 384 * 1024 * 1024;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    Selection,
    Page,
    Job,
    #[default]
    Project,
}
#[derive(Clone, Debug)]
pub(crate) struct Page {
    pub name: String,
    pub bounds: Rect,
    pub ids: Vec<u64>,
}
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub pages: Vec<Page>,
    pub omitted: usize,
}
#[derive(Default)]
pub(crate) struct Progress {
    pub completed: AtomicUsize,
    pub total: AtomicUsize,
}
impl Progress {
    pub fn counts(&self) -> (usize, usize) {
        (
            self.completed.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}
pub(crate) fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("PDF export cancelled".into())
    } else {
        Ok(())
    }
}
fn eligible(doc: &Document, object: &crate::document::Object) -> bool {
    !object.is_no_go()
        && object.processing_policy != ArtworkProcessingPolicy::ReferenceOnly
        && doc.artwork_visible(object)
}
pub(crate) fn plan(
    doc: &Document,
    scope: Scope,
    selected: &[u64],
    cancel: &AtomicBool,
) -> Result<Plan, String> {
    checkpoint(cancel)?;
    doc.validate()?;
    if scope == Scope::Selection {
        let wanted: HashSet<_> = selected.iter().copied().collect();
        if wanted.is_empty() || wanted.len() != selected.len() {
            return Err("Select artwork to export".into());
        }
        let objects: Vec<_> = doc
            .objects
            .iter()
            .filter(|o| wanted.contains(&o.id))
            .collect();
        if objects.len() != wanted.len() {
            return Err("PDF selection contains missing artwork".into());
        }
        let location = objects[0].location;
        if objects.iter().any(|o| o.location != location) {
            return Err("Select artwork in one Page or Unplaced collection".into());
        }
        let visible: Vec<_> = objects
            .iter()
            .copied()
            .filter(|o| eligible(doc, o))
            .collect();
        let mut bounds: Option<Rect> = None;
        for object in &visible {
            checkpoint(cancel)?;
            let mut ink = object.bounds();
            if object.stroke_width_mm > 0.
                && !matches!(object.geometry, crate::document::Geometry::Image { .. })
            {
                let outline = crate::geometry_services::stroke_outline(
                    &object.path(),
                    crate::geometry_services::StrokeOutlineOptions {
                        width_mm: object.stroke_width_mm,
                        tolerance_mm: 0.000001,
                        join: crate::geometry_services::LineJoin::Miter,
                        start_cap: crate::geometry_services::LineCap::Butt,
                        end_cap: crate::geometry_services::LineCap::Butt,
                        miter_limit: 4.,
                    },
                )
                .map_err(|e| e.to_string())?;
                ink = ink.union(outline.bounds.inset(outline.max_error_mm));
            }
            bounds = Some(bounds.map_or(ink, |old| old.union(ink)));
        }
        let bounds = bounds.ok_or("Selection has no exportable artwork")?;
        if bounds.width() <= 0. || bounds.height() <= 0. {
            return Err("Selection has no printable area".into());
        }
        return Ok(Plan {
            omitted: objects.len() - visible.len(),
            pages: vec![Page {
                name: "Selection".into(),
                bounds,
                ids: visible.iter().map(|o| o.id).collect(),
            }],
        });
    }
    let mut pages = Vec::new();
    let mut omitted = 0;
    for job in &doc.jobs {
        if scope != Scope::Project && job.id != doc.active_job {
            continue;
        }
        for page in doc
            .pages
            .iter()
            .filter(|p| p.job_id == job.id && (scope != Scope::Page || p.id == doc.active_page))
        {
            checkpoint(cancel)?;
            let mut ids = Vec::new();
            for object in doc.objects_at(ArtworkLocation::Page(page.id)) {
                if eligible(doc, object) {
                    ids.push(object.id);
                } else {
                    omitted += 1;
                }
            }
            pages.push(Page {
                name: format!("{} / {}", job.name, page.name),
                bounds: Rect::new(0., 0., page.size[0], page.size[1]),
                ids,
            });
        }
    }
    omitted += doc
        .objects
        .iter()
        .filter(|o| {
            matches!(o.location, ArtworkLocation::Unplaced { .. })
                && (scope == Scope::Project || doc.location_job(o.location) == Some(doc.active_job))
        })
        .count();
    if pages.is_empty() || pages.len() > 256 {
        return Err("PDF export requires 1..256 pages".into());
    }
    Ok(Plan { pages, omitted })
}
#[derive(Debug)]
pub(crate) struct Receipt {
    pub path: PathBuf,
    pub pages: usize,
    pub omitted: usize,
}
pub(crate) struct Staged {
    pub revision: u64,
    destination: DestinationReview,
    temporary: tempfile::TempPath,
    hash: [u8; 32],
    staged_identity: DestinationReview,
    pages: usize,
    omitted: usize,
}
fn digest_file(path: &Path, cancel: &AtomicBool) -> Result<[u8; 32], String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        checkpoint(cancel)?;
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().into())
}
#[cfg(test)]
pub(crate) fn stage(
    doc: Arc<Document>,
    scope: Scope,
    selected: Vec<u64>,
    revision: u64,
    target: PathBuf,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<Staged, String> {
    checkpoint(cancel)?;
    let destination = DestinationReview::capture(target, true)?;
    stage_reviewed(
        doc,
        scope,
        selected,
        revision,
        destination,
        cancel,
        progress,
    )
}
pub(crate) fn stage_reviewed(
    doc: Arc<Document>,
    scope: Scope,
    selected: Vec<u64>,
    revision: u64,
    destination: DestinationReview,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<Staged, String> {
    checkpoint(cancel)?;
    destination.validate_current()?;
    let plan = plan(&doc, scope, &selected, cancel)?;
    progress.total.store(plan.pages.len(), Ordering::Relaxed);
    let bytes = writer::encode(&doc, &plan, cancel, progress)?;
    if bytes.len() > MAX_BYTES {
        return Err("PDF export exceeds the 384 MiB limit".into());
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(".sparkline-pdf-")
        .suffix(".tmp")
        .tempfile_in(
            destination
                .target()
                .parent()
                .ok_or("Missing PDF destination directory")?,
        )
        .map_err(|e| e.to_string())?;
    for chunk in bytes.chunks(65536) {
        checkpoint(cancel)?;
        temporary.write_all(chunk).map_err(|e| e.to_string())?;
    }
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    let temporary = temporary.into_temp_path();
    let hash = Sha256::digest(&bytes).into();
    let staged_identity = DestinationReview::capture(temporary.to_path_buf(), true)?;
    if digest_file(&temporary, cancel)? != hash {
        return Err("Staged PDF verification failed".into());
    }
    Ok(Staged {
        revision,
        destination,
        temporary,
        hash,
        staged_identity,
        pages: plan.pages.len(),
        omitted: plan.omitted,
    })
}
impl Staged {
    pub fn publish(self, current_revision: u64, cancel: &AtomicBool) -> Result<Receipt, String> {
        checkpoint(cancel)?;
        if current_revision != self.revision {
            return Err("Document changed; no PDF published".into());
        }
        self.staged_identity.validate_current()?;
        if digest_file(&self.temporary, cancel)? != self.hash {
            return Err("Staged PDF changed before publication".into());
        }
        self.staged_identity.validate_current()?;
        self.destination.publish_staged(&self.temporary, cancel)?;
        Ok(Receipt {
            path: self.destination.target().to_owned(),
            pages: self.pages,
            omitted: self.omitted,
        })
    }
}
