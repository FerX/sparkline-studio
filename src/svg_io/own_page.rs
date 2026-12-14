//! A file import lands on a Page of its own, sized as the file's document, with
//! the artwork where the file puts it.

use super::{adopt_reviewed, Substitution, SvgProposal};
use crate::document::{Document, JobId};

/// Adopts a reviewed proposal onto a Page sized as the file's document.
///
/// With `job`, the Page is added to that Job: later files of the same import.
/// Without it, an active Job that holds nothing yet takes the file on its only
/// Page; otherwise a new Job named after the file is created. Returns the Job
/// used, or `job` unchanged when the file's document size cannot be a Page: the
/// artwork is then centred on the active Page, as `adopt_reviewed` does.
pub fn adopt_on_own_page(
    mut proposal: SvgProposal,
    document: &mut Document,
    name: &str,
    job: Option<JobId>,
) -> Result<(Option<JobId>, usize, Vec<Substitution>), String> {
    let mut draft = document.clone();
    // The reader measures in single precision: 300 mm arrives as 300.000002.
    // The Page takes the size to the micrometre; the artwork is not rounded.
    let size = proposal
        .document_size_mm
        .map(|side| (side * 1000.).round() / 1000.);
    // Room for what the file draws above or to the left of its page, so the
    // artwork does not land on the Pages already there.
    let reach = proposal.source_origin.map(|start| (-start).max(0.));
    let Ok(used) = own_page(&mut draft, size, reach, name, job) else {
        let (count, substitutions) = adopt_reviewed(proposal, document)?;
        return Ok((job, count, substitutions));
    };
    proposal.target_job = draft.active_job;
    proposal.target_page = draft.active_page;
    proposal.target_page_size = draft.page_size();
    proposal.origin = proposal.source_origin;
    // On a Page of its own the file needs no group around everything.
    if std::mem::take(&mut proposal.file_group) {
        super::groups::drop_file_group(&mut proposal.groups, &mut proposal.paths);
    }
    let (count, substitutions) = adopt_reviewed(proposal, &mut draft)?;
    *document = draft;
    Ok((Some(used), count, substitutions))
}

/// Adopts a reviewed proposal on the active Page, as pasted artwork lands:
/// centred on `center` (Page millimetres), or on the Page without one. The Page
/// is not resized and no Job or Page is added.
pub fn adopt_on_active_page(
    mut proposal: SvgProposal,
    document: &mut Document,
    center: Option<[f64; 2]>,
) -> Result<(usize, Vec<Substitution>), String> {
    if let Some(center) = center.filter(|center| center.iter().all(|value| value.is_finite())) {
        proposal.origin = [
            center[0] - proposal.size[0] / 2.,
            center[1] - proposal.size[1] / 2.,
        ];
    }
    adopt_reviewed(proposal, document)
}

/// Makes the Page for a file and activates it.
fn own_page(
    draft: &mut Document,
    size: [f64; 2],
    reach: [f64; 2],
    name: &str,
    job: Option<JobId>,
) -> Result<JobId, String> {
    if let Some(job) = job {
        let mut origin = crate::workspace_canvas::suggest_page_origin(draft, job);
        origin[0] += reach[0];
        let page = draft.add_page(job, name, size, origin)?;
        draft.set_active_page(page)?;
        return Ok(job);
    }
    let active = draft.active_job;
    let pages = draft.pages.iter().filter(|p| p.job_id == active).count();
    let empty = !draft
        .objects
        .iter()
        .any(|object| draft.location_job(object.location) == Some(active));
    if pages != 1 || !empty {
        let mut origin = crate::workspace_canvas::suggest_job_origin(draft, size);
        origin[1] += reach[1];
        draft.add_job(name)?;
        let page = draft.active_page;
        if let Some(page) = draft.pages.iter_mut().find(|p| p.id == page) {
            page.origin = origin;
        }
    }
    draft.resize_page(draft.active_page, size, None)?;
    draft.validate()?;
    Ok(draft.active_job)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;
    use crate::svg_io::{propose, RasterPolicy};

    const FILE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="300mm" height="200mm" viewBox="0 0 300 200"><path d="M250 150H290V190" fill="none" stroke="#ff0000"/></svg>"##;

    fn adopt(document: &mut Document, job: Option<JobId>) -> Option<JobId> {
        let proposal = propose(FILE, document, RasterPolicy::Complete, None).unwrap();
        adopt_on_own_page(proposal, document, "drawing", job)
            .unwrap()
            .0
    }

    #[test]
    fn an_empty_job_takes_the_file_page_and_keeps_the_file_position_736() {
        let mut document = Document::default();
        let job = document.active_job;
        assert_eq!(adopt(&mut document, None), Some(job));
        assert_eq!((document.jobs.len(), document.pages.len()), (1, 1));
        assert_eq!(document.page_size(), [300., 200.]);
        let object = document.objects.last().unwrap();
        assert!(
            (object.origin[0] - 250.).abs() < 1e-4,
            "{:?}",
            object.origin
        );
        assert!(
            (object.origin[1] - 150.).abs() < 1e-4,
            "{:?}",
            object.origin
        );
        assert!((object.size[0] - 40.).abs() < 1e-4 && (object.size[1] - 40.).abs() < 1e-4);
    }

    #[test]
    fn a_job_in_use_is_left_alone_and_the_file_gets_a_new_job_736() {
        let mut document = Document::default();
        document.add("Mine", Geometry::Rectangle, [1., 2.], [3., 4.]);
        let before = document.clone();
        let job = adopt(&mut document, None).unwrap();
        assert_ne!(job, before.active_job);
        assert_eq!(document.active_job, job);
        assert_eq!(document.jobs.last().unwrap().name, "drawing");
        assert_eq!(document.page_size(), [300., 200.]);
        // The earlier Job, its Page and its artwork are untouched.
        assert_eq!(document.pages[0], before.pages[0]);
        assert_eq!(document.objects[0], before.objects[0]);
        let page = document.active_page_record().unwrap();
        assert!(page.origin[1] >= before.pages[0].origin[1] + before.pages[0].size[1]);
        let object = document.objects.last().unwrap();
        assert_eq!(document.location_job(object.location), Some(job));
        assert!((object.origin[0] - 250.).abs() < 1e-4);
        // A later file of the same import adds a Page to that Job.
        assert_eq!(adopt(&mut document, Some(job)), Some(job));
        assert_eq!(document.jobs.len(), 2);
        let pages: Vec<_> = document.pages.iter().filter(|p| p.job_id == job).collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(
            (pages[1].name.as_str(), pages[1].size),
            ("drawing", [300., 200.])
        );
        assert_eq!(document.active_page, pages[1].id);
        document.validate().unwrap();
    }

    #[test]
    fn layers_and_the_file_are_not_groups_and_overflow_gets_room_737() {
        // An Inkscape layer around a real group; artwork 30 mm above and 50 mm
        // left of the file's page.
        let file = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" width="100mm" height="80mm" viewBox="0 0 100 80"><g id="layer1" inkscape:groupmode="layer" inkscape:label="Layer"><g id="pair"><path d="M-50 -30H10V10" fill="none" stroke="#ff0000"/><path d="M20 20H60" fill="none" stroke="#ff0000"/></g><path d="M70 70H90" fill="none" stroke="#ff0000"/></g></svg>"##;
        let mut document = Document::default();
        document.add("Mine", Geometry::Rectangle, [1., 2.], [3., 4.]);
        let first = document.pages[0].clone();
        let proposal = propose(file, &document, RasterPolicy::Complete, None).unwrap();
        adopt_on_own_page(proposal, &mut document, "drawing", None).unwrap();
        // Only the file's own group remains, at the top level.
        let groups: Vec<_> = document
            .groups
            .iter()
            .map(|g| (g.name.as_str(), g.parent_id))
            .collect();
        assert_eq!(groups, [("pair", None)]);
        assert_eq!(document.groups[0].member_ids.len(), 2);
        // The new Page sits low enough for the artwork above it to clear the
        // Pages already there.
        let page = document.active_page_record().unwrap();
        let top_of_artwork = page.origin[1] - 30.;
        assert!(
            top_of_artwork >= first.origin[1] + first.size[1] + 19.99,
            "{top_of_artwork}"
        );
        // The next Job goes below that artwork too, wherever it reaches.
        let bottom = page.origin[1] + page.size[1];
        let next = crate::workspace_canvas::suggest_job_origin(&document, [10., 10.]);
        assert!(next[1] >= bottom + 19.99);
        // A second file of the same import keeps clear of what reaches right
        // of the Page, and leaves room for its own reach to the left.
        let job = document.active_job;
        let right = page.origin[0] + page.size[0];
        let proposal = propose(file, &document, RasterPolicy::Complete, None).unwrap();
        adopt_on_own_page(proposal, &mut document, "again", Some(job)).unwrap();
        let second = document.active_page_record().unwrap();
        assert!(
            second.origin[0] - 50. >= right + 19.99,
            "{:?}",
            second.origin
        );
        document.validate().unwrap();
    }

    #[test]
    fn a_file_too_large_for_a_page_is_centred_on_the_active_page_736() {
        let huge = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20000mm" height="100mm" viewBox="0 0 20000 100"><path d="M0 0H40V40" fill="none" stroke="#ff0000"/></svg>"##;
        let mut document = Document::default();
        let before = document.clone();
        let proposal = propose(huge, &document, RasterPolicy::Complete, None).unwrap();
        let (job, count, _) = adopt_on_own_page(proposal, &mut document, "huge", None).unwrap();
        assert_eq!((job, count), (None, 1));
        assert_eq!(document.pages, before.pages);
        let object = document.objects.last().unwrap();
        let page = document.page_size();
        assert!((object.origin[0] - (page[0] - 40.) / 2.).abs() < 1e-4);
    }
}
