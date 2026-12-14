//! Resolve the complete saved test before any editor operation can change it.

use crate::calibration::StoredCalibration;
use crate::document::{Document, GeneratorSource, GroupId, JobId, PageId};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct Publication {
    pub job_id: JobId,
    pub groups: Vec<GroupId>,
    pub pages: Vec<PageId>,
    pub stored: StoredCalibration,
    pub page_size_mm: [f64; 2],
}

#[cfg(test)]
pub(crate) fn resolve(doc: &Document, group_id: GroupId) -> Result<Publication, String> {
    resolve_with_cancel(doc, group_id, &AtomicBool::new(false))
}

pub(crate) fn resolve_with_cancel(
    doc: &Document,
    group_id: GroupId,
    cancel: &AtomicBool,
) -> Result<Publication, String> {
    let group = doc
        .groups
        .iter()
        .find(|g| g.id == group_id)
        .ok_or("The saved test group no longer exists")?;
    let Some(GeneratorSource::Calibration(stored)) = &group.source else {
        return Err("The selected group is not a saved test".into());
    };
    stored.validate().map_err(|e| e.to_string())?;
    let page = group
        .location
        .page_id()
        .and_then(|id| doc.pages.iter().find(|p| p.id == id))
        .ok_or("The saved test must belong to a Page")?;
    crate::calibration_integrity::verify_job(doc, page.job_id, cancel)?;
    let mut members = Vec::new();
    for candidate in &doc.groups {
        if cancel.load(Ordering::Relaxed) {
            return Err("Calibration integrity verification cancelled".into());
        }
        let Some(GeneratorSource::Calibration(source)) = &candidate.source else {
            continue;
        };
        let candidate_page = candidate
            .location
            .page_id()
            .and_then(|id| doc.pages.iter().find(|p| p.id == id));
        let Some(candidate_page) = candidate_page.filter(|p| p.job_id == page.job_id) else {
            continue;
        };
        let belongs = match (&stored.publication, &source.publication) {
            (Some(expected), Some(actual)) => expected.instance_id == actual.instance_id,
            (None, None) => stored.config == source.config,
            _ => false,
        };
        if !belongs {
            continue;
        }
        source.validate().map_err(|e| e.to_string())?;
        if source.config != stored.config || source.results != stored.results {
            return Err(
                "The saved test pages disagree. Restore the complete test before editing".into(),
            );
        }
        let index = match (&stored.publication, &source.publication) {
            (Some(expected), Some(actual)) => {
                if candidate_page.size != actual.page_size_mm {
                    return Err("A saved test Page was resized. Restore its recorded size or create a separate test".into());
                }
                if actual.page_count != expected.page_count
                    || actual.page_size_mm != expected.page_size_mm
                    || actual.margin_mm != expected.margin_mm
                {
                    return Err("The saved test layout records disagree".into());
                }
                actual.page_index
            }
            _ => 0,
        };
        members.push((index, candidate.id, candidate_page.id));
    }
    members.sort_unstable();
    let expected_count = stored.publication.as_ref().map_or(1, |p| p.page_count);
    let distinct_pages: BTreeSet<_> = members.iter().map(|(_, _, p)| *p).collect();
    if members.len() != expected_count
        || distinct_pages.len() != expected_count
        || members
            .iter()
            .enumerate()
            .any(|(expected, (actual, _, _))| expected != *actual)
    {
        return Err(if stored.publication.is_none() {
            "This legacy test has ambiguous page ownership. Keep it unchanged and create a separate test"
        } else {
            "The saved test is incomplete or contains copied pages. Restore the complete test before editing"
        }.into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Calibration integrity verification cancelled".into());
    }
    Ok(Publication {
        job_id: page.job_id,
        groups: members.iter().map(|(_, id, _)| *id).collect(),
        pages: members.iter().map(|(_, _, id)| *id).collect(),
        page_size_mm: stored
            .publication
            .as_ref()
            .map_or(page.size, |p| p.page_size_mm),
        stored: (**stored).clone(),
    })
}

#[cfg(test)]
pub(crate) fn expected(
    doc: &Document,
    group_id: GroupId,
    source: &StoredCalibration,
) -> Result<Publication, String> {
    expected_with_cancel(doc, group_id, source, &AtomicBool::new(false))
}

pub(crate) fn expected_with_cancel(
    doc: &Document,
    group_id: GroupId,
    source: &StoredCalibration,
    cancel: &AtomicBool,
) -> Result<Publication, String> {
    let publication = resolve_with_cancel(doc, group_id, cancel)?;
    if &publication.stored != source {
        return Err("The saved test changed. Reopen it before continuing".into());
    }
    Ok(publication)
}
