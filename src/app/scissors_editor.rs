//! Continuous Page-local scissors, with bounded immutable preparation and explicit clicks.
use super::*;
use crate::path_editing::{self, PathEditProposal, PathSource, TrimPartition};
use kurbo::{BezPath, Line, ParamCurveNearest, PathEl, PathSeg, Point, Shape};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Clone)]
struct Captured {
    sources: Vec<PathSource>,
    blocked: std::collections::HashSet<u64>,
    styles: std::collections::HashMap<u64, JoinStyle>,
}

#[derive(Clone, PartialEq)]
struct JoinStyle {
    layer: crate::document::LayerId,
    assigned: bool,
    color: [u8; 3],
    fill: Option<[u8; 3]>,
    stroke: f64,
}
impl From<&crate::document::Object> for JoinStyle {
    fn from(object: &crate::document::Object) -> Self {
        Self {
            layer: object.layer_id,
            assigned: object.processing_assigned,
            color: object.color,
            fill: object.fill,
            stroke: object.stroke_width_mm,
        }
    }
}
type PartitionCache = (u64, usize, Arc<TrimPartition>);

#[derive(Clone, Debug)]
struct JoinedProposal {
    proposal: PathEditProposal,
    contributors: Vec<Vec<u64>>,
}

#[derive(Clone, Debug)]
struct Prepared {
    target: u64,
    partition: Arc<TrimPartition>,
    proposal: PathEditProposal,
    joined: Result<JoinedProposal, String>,
    whole: bool,
    hover_guard: Option<StableLineHover>,
}

#[derive(Clone, Debug)]
struct StableLineHover {
    line: Line,
    obstacles: Vec<kurbo::Rect>,
    hit_mm: f64,
}
impl StableLineHover {
    fn contains(&self, point: Point, hit_mm: f64) -> bool {
        if hit_mm != self.hit_mm || !point.x.is_finite() || !point.y.is_finite() {
            return false;
        }
        let distance = self.line.nearest(point, 1e-9).distance_sq.sqrt();
        // Geometric tolerance and subpath ambiguity margin, not a mouse debounce.
        let margin = 0.002 + hit_mm * 0.001;
        distance + margin < hit_mm
            && self.obstacles.iter().all(|rect| {
                let dx = (rect.x0 - point.x).max(0.).max(point.x - rect.x1);
                let dy = (rect.y0 - point.y).max(0.).max(point.y - rect.y1);
                dx.hypot(dy) > distance + margin
            })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    Existing(crate::document::LayerId),
    Palette(crate::palette::PaletteKey),
}
impl Destination {
    fn existing(self, doc: &Document) -> Option<crate::document::LayerId> {
        doc.active_job_layers()
            .find(|layer| match self {
                Self::Existing(id) => layer.id == id,
                Self::Palette(key) => layer.palette_key == Some(key),
            })
            .map(|layer| layer.id)
    }
    fn resolve(
        self,
        doc: &mut Document,
        defaults: &crate::layer_defaults::LayerProgramDefaults,
    ) -> Result<crate::document::LayerId, String> {
        match self {
            Self::Existing(_) => self
                .existing(doc)
                .ok_or_else(|| "Scissors destination layer is unavailable".into()),
            Self::Palette(key) => doc.resolve_palette_layer_with_defaults(key, defaults),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct ClickIntent {
    point: Point,
    no_join: bool,
    preserve: bool,
    destination: Destination,
}
struct PreserveReview {
    ready: Prepared,
    intent: ClickIntent,
    focus_cancel: bool,
}
struct Work {
    rx: mpsc::Receiver<(u64, Result<Option<Prepared>, String>)>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
pub(super) struct ScissorsEditor {
    revision: u64,
    page: u64,
    capture: Arc<Captured>,
    generation: u64,
    pointer: Option<Point>,
    hit_mm: f64,
    clicked: Option<ClickIntent>,
    destination: Destination,
    confirmation: Option<PreserveReview>,
    pending: Option<(u64, Point, f64)>,
    work: Option<Work>,
    cache: Option<PartitionCache>,
    ready: Option<Prepared>,
    error: Option<String>,
}

fn capture(doc: &Document) -> Result<Captured, String> {
    let mut sources = Vec::new();
    let mut styles = std::collections::HashMap::new();
    let mut segments = 0usize;
    let mut blocked = std::collections::HashSet::new();
    for object in doc.objects.iter().filter(|o| {
        doc.artwork_visible(o)
            && o.location == doc.active_page.into()
            && !matches!(o.geometry, crate::document::Geometry::Image { .. })
    }) {
        let path = object.path();
        segments += path.segments().count();
        if sources.len() >= 100 || segments > 4096 {
            return Err(
                "Scissors supports up to 100 visible vectors and 4096 segments per Page".into(),
            );
        }
        if doc.groups.iter().any(|g| g.member_ids.contains(&object.id))
            || crate::linked_artwork::dependency_closure(&doc.linked_artwork, &[object.id]).len()
                > 1
        {
            blocked.insert(object.id);
        }
        styles.insert(object.id, JoinStyle::from(object));
        sources.push(PathSource {
            object_id: object.id,
            path,
        });
    }
    Ok(Captured {
        sources,
        blocked,
        styles,
    })
}

fn prepare(
    capture: &Captured,
    point: Point,
    hit_mm: f64,
    cache: Option<PartitionCache>,
    cancel: &AtomicBool,
) -> Result<Option<Prepared>, String> {
    if !point.x.is_finite() || !point.y.is_finite() || !hit_mm.is_finite() || hit_mm <= 0. {
        return Err("Scissors hit position must be finite".into());
    }
    let mut nearest = None;
    for source in capture.sources.iter().rev() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scissors cancelled".into());
        }
        if !source
            .path
            .bounding_box()
            .inflate(hit_mm, hit_mm)
            .contains(point)
        {
            continue;
        }
        if let Some((subpath, distance)) =
            path_editing::nearest_scissors_subpath(&source.path, point, hit_mm)?
        {
            if nearest.as_ref().is_none_or(|(_, _, d)| distance < *d) {
                nearest = Some((source, subpath, distance));
            }
        }
    }
    let Some((target, subpath, _)) = nearest else {
        return Ok(None);
    };
    if capture.blocked.contains(&target.object_id) {
        return Err("Make grouped or linked artwork independent before trimming".into());
    }
    let partition = if let Some((_, _, partition)) =
        cache.filter(|(id, wire, _)| *id == target.object_id && *wire == subpath)
    {
        partition
    } else {
        let cutters = capture
            .sources
            .iter()
            .filter(|s| s.object_id != target.object_id)
            .cloned()
            .collect::<Vec<_>>();
        let compound = target
            .path
            .elements()
            .iter()
            .filter(|el| matches!(el, PathEl::MoveTo(_)))
            .count()
            > 1;
        let partition = if compound {
            path_editing::prepare_scissors_subpath(target, subpath, &cutters, 0.001, cancel)?
        } else {
            path_editing::prepare_scissors(target, &cutters, 0.001, cancel)?
        };
        Arc::new(partition.with_source_sides(cancel)?)
    };
    let proposal = partition.proposal_at(point, cancel)?;
    let joined = joined_proposal(capture, &proposal, target.object_id, cancel);
    let hover_guard = if proposal.removed.len() == 1 {
        let mut segments = proposal.removed[0].segments();
        if let (Some(PathSeg::Line(line)), None) = (segments.next(), segments.next()) {
            let mut obstacles = partition.hover_obstacles(point, cancel)?;
            obstacles.extend(
                capture
                    .sources
                    .iter()
                    .filter(|s| s.object_id != target.object_id)
                    .flat_map(|s| s.path.segments().map(|segment| segment.bounding_box())),
            );
            Some(StableLineHover {
                line,
                obstacles,
                hit_mm,
            })
        } else {
            None
        }
    } else {
        None
    };
    Ok(Some(Prepared {
        target: target.object_id,
        whole: partition.removes_whole_target(),
        partition,
        joined,
        proposal,
        hover_guard,
    }))
}

/// Compose only connected components containing retained target artwork.
fn joined_proposal(
    capture: &Captured,
    proposal: &PathEditProposal,
    target: u64,
    cancel: &AtomicBool,
) -> Result<JoinedProposal, String> {
    use crate::scissors_join::{auto_join, JoinPart};
    if proposal.replacements.is_empty() {
        return Ok(JoinedProposal {
            proposal: proposal.clone(),
            contributors: Vec::new(),
        });
    }
    let style = capture
        .styles
        .get(&target)
        .ok_or("Scissors source style is missing")?;
    let mut parts = Vec::new();
    let mut owners = Vec::new();
    for path in &proposal.replacements {
        for wire in path.subpaths() {
            let path = BezPath::from_vec(wire.to_vec());
            if path.segments().next().is_some() {
                parts.push(JoinPart { path, seed: true });
                owners.push(None);
            }
        }
    }
    let seed_count = parts.len();
    for peer in &capture.sources {
        if peer.object_id == target
            || capture.blocked.contains(&peer.object_id)
            || capture.styles.get(&peer.object_id) != Some(style)
            || peer.path.subpaths().count() != 1
        {
            continue;
        }
        parts.push(JoinPart {
            path: peer.path.clone(),
            seed: false,
        });
        owners.push(Some(peer.object_id));
    }
    let components = auto_join(&parts, 1e-7, cancel)?;
    let mut joined = proposal.clone();
    joined.replacements.clear();
    let mut consumed = std::collections::BTreeSet::new();
    let mut contributors = Vec::new();
    for component in components {
        if !component.indices.iter().any(|i| parts[*i].seed) {
            continue;
        }
        let mut component_owners = vec![target];
        for index in &component.indices {
            if let Some(owner) = owners[*index] {
                consumed.insert(owner);
                if !component_owners.contains(&owner) {
                    component_owners.push(owner);
                }
            }
        }
        contributors.push(component_owners);
        joined.replacements.push(component.path);
    }
    if joined.replacements.is_empty() || seed_count == 0 {
        return Err("Scissors auto-join produced no retained artwork".into());
    }
    // Keep compound ownership rather than splitting unrelated original contours.
    if proposal.replacements.len() == 1 && seed_count > 1 {
        let mut combined = BezPath::new();
        for path in &joined.replacements {
            combined.extend(path.iter());
        }
        joined.replacements = vec![combined];
        contributors = vec![std::iter::once(target)
            .chain(consumed.iter().copied())
            .collect()];
    }
    joined.source_ids.extend(consumed);
    Ok(JoinedProposal {
        proposal: joined,
        contributors,
    })
}

impl ScissorsEditor {
    fn new(doc: &Document, revision: u64) -> Result<Self, String> {
        Ok(Self {
            revision,
            page: doc.active_page,
            capture: Arc::new(capture(doc)?),
            generation: 0,
            pointer: None,
            hit_mm: 0.,
            clicked: None,
            destination: Destination::Existing(doc.active_layer_id()),
            confirmation: None,
            pending: None,
            work: None,
            cache: None,
            ready: None,
            error: None,
        })
    }
    fn hover(&mut self, point: Option<Point>, hit_mm: f64) {
        if self.confirmation.is_some() {
            return;
        }
        if point.is_none() {
            self.clicked = None;
        }
        if self.clicked.is_some() && point.is_some() {
            return;
        }
        if point == self.pointer && hit_mm == self.hit_mm {
            return;
        }
        self.hit_mm = hit_mm;
        if let Some(point) = point {
            if self
                .ready
                .as_ref()
                .and_then(|ready| ready.hover_guard.as_ref())
                .is_some_and(|guard| guard.contains(point, hit_mm))
            {
                self.pointer = Some(point);
                return;
            }
        }
        self.pointer = point;
        self.generation += 1;
        self.ready = None;
        self.error = None;
        self.pending = point.map(|p| (self.generation, p, hit_mm));
        // Coalesce motion without starving the bounded in-flight partition.
        // Losing pointer ownership still cancels immediately.
        if point.is_none() {
            if let Some(work) = &self.work {
                work.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
    fn poll(&mut self) {
        if let Some(work) = &self.work {
            match work.rx.try_recv() {
                Ok((generation, result)) => {
                    self.work = None;
                    // Immutable capture belongs to this editor revision. Cache geometry
                    // from superseded motion, never its click authorization or overlay.
                    if let Ok(Some(value)) = &result {
                        self.cache = Some((
                            value.target,
                            value.partition.target_subpath(),
                            value.partition.clone(),
                        ));
                    }
                    if generation == self.generation {
                        match result {
                            Ok(value) => {
                                if let Some(value) = &value {
                                    self.cache = Some((
                                        value.target,
                                        value.partition.target_subpath(),
                                        value.partition.clone(),
                                    ));
                                }
                                self.ready = value;
                            }
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.work = None;
                    self.error =
                        Some("Scissors preparation stopped; move the pointer to retry".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.work.is_none() {
            if let Some((generation, point, hit)) = self.pending.take() {
                let capture = self.capture.clone();
                let cache = self.cache.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let token = cancel.clone();
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send((generation, prepare(&capture, point, hit, cache, &token)));
                });
                self.work = Some(Work { rx, cancel });
            }
        }
    }
}

/// Publish canonical local curves while retaining the source object's page pose.
fn adopt_scissors_paths(
    doc: &mut Document,
    proposal: &PathEditProposal,
    target: u64,
    contributors: &[Vec<u64>],
) -> Result<(), String> {
    if proposal.source_ids.first() != Some(&target) {
        return Err("Scissors proposal does not match its source".into());
    }
    let template = doc
        .objects
        .iter()
        .find(|o| o.id == target)
        .ok_or("Scissors source no longer exists")?;
    let style = JoinStyle::from(template);
    for id in proposal.source_ids.iter().skip(1) {
        let peer = doc
            .objects
            .iter()
            .find(|o| o.id == *id)
            .ok_or("Scissors joined source no longer exists")?;
        if JoinStyle::from(peer) != style
            || peer.location != template.location
            || !doc.artwork_visible(peer)
            || peer.path().subpaths().count() != 1
            || doc.groups.iter().any(|g| g.member_ids.contains(id))
            || crate::linked_artwork::dependency_closure(&doc.linked_artwork, &[*id]).len() > 1
        {
            return Err("Scissors joined source is no longer compatible".into());
        }
    }
    let contributor_sets = if contributors.is_empty() {
        if proposal.source_ids != [target] {
            return Err("Scissors joined attribution is missing".into());
        }
        vec![vec![target]; proposal.replacements.len()]
    } else {
        contributors.to_vec()
    };
    if contributor_sets.len() != proposal.replacements.len() {
        return Err("Scissors joined attribution does not match its results".into());
    }
    let declared = proposal
        .source_ids
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut used = std::collections::BTreeSet::new();
    let mut imports = Vec::new();
    let mut replacement_policies = Vec::new();
    for ids in &contributor_sets {
        if !ids.contains(&target)
            || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
            || ids.iter().any(|id| !declared.contains(id))
        {
            return Err("Scissors joined attribution is invalid".into());
        }
        let mut sources = Vec::new();
        let mut policies = Vec::new();
        for id in ids {
            used.insert(*id);
            let contributor = doc
                .objects
                .iter()
                .find(|o| o.id == *id)
                .ok_or("Scissors contributor no longer exists")?;
            sources.extend(contributor.effective_imported_sources());
            policies.push(contributor.processing_policy);
        }
        imports.push(sources);
        replacement_policies.push(
            crate::document::ArtworkProcessingPolicy::combine_for_geometry(policies)
                .map_err(str::to_owned)?,
        );
    }
    if used != declared {
        return Err("Scissors joined attribution is incomplete".into());
    }
    let pose = template.placement;
    let inverse = pose.inverse()?;
    let next_id = doc.next_id;
    let mut draft = doc.clone();
    crate::commands::path_editing::adopt_paths_with_policies(
        &mut draft,
        proposal,
        &replacement_policies,
    )?;
    for (index, world) in proposal.replacements.iter().enumerate() {
        let id = if index == 0 {
            target
        } else {
            next_id
                .checked_add((index - 1) as u64)
                .ok_or("Object identity space exhausted")?
        };
        let object = draft
            .objects
            .iter_mut()
            .find(|o| o.id == id)
            .ok_or("Scissors replacement is incomplete")?;
        object.placement = pose;
        crate::commands::replace_local_path(object, inverse.map_path(world.clone()))?;
        object.set_imported_contributors(imports[index].clone())?;
        object.processing_policy = replacement_policies[index];
    }
    draft.validate()?;
    *doc = draft;
    Ok(())
}

fn publish_scissors(
    doc: &Document,
    ready: &Prepared,
    intent: ClickIntent,
    defaults: &crate::layer_defaults::LayerProgramDefaults,
    retained_suffix: &str,
) -> Result<Document, String> {
    let template = doc
        .objects
        .iter()
        .find(|o| o.id == ready.target)
        .cloned()
        .ok_or("Scissors source no longer exists")?;
    let (proposal, contributors) = if intent.no_join {
        (&ready.proposal, &[][..])
    } else {
        let joined = ready.joined.as_ref().map_err(Clone::clone)?;
        (&joined.proposal, joined.contributors.as_slice())
    };
    let mut draft = doc.clone();
    let destination = if intent.preserve {
        Some(intent.destination.resolve(&mut draft, defaults)?)
    } else {
        None
    };
    if ready.whole {
        draft = crate::commands::propose(
            &draft,
            &[ready.target],
            crate::commands::ArtworkCommand::Delete,
        )?
        .document;
    } else {
        adopt_scissors_paths(&mut draft, proposal, ready.target, contributors)?;
    }
    if let Some(layer) = destination {
        let mut removed = BezPath::new();
        for path in &ready.proposal.removed {
            removed.extend(path.iter());
        }
        if removed.segments().next().is_none() {
            return Err("Scissors retained span is empty".into());
        }
        let mut object = template;
        object.id = draft.next_id;
        draft.next_id = draft
            .next_id
            .checked_add(1)
            .ok_or("Object identity space exhausted")?;
        object.name = format!("{} · {retained_suffix}", object.name);
        object.layer_id = layer;
        object.processing_assigned = true;
        object.content_source = None;
        object.manual_bridge_anchors.clear();
        let local = object.placement.inverse()?.map_path(removed);
        crate::commands::replace_local_path(&mut object, local)?;
        draft.objects.push(object);
    }
    draft.validate()?;
    Ok(draft)
}

fn localized_error(ctx: &egui::Context, error: &str) -> Option<String> {
    let key = match error {
        "Make grouped or linked artwork independent before trimming" => {
            Some("scissors.independent")
        }
        "Scissors supports up to 100 visible vectors and 4096 segments per Page" => {
            Some("scissors.limit")
        }
        "Scissors preparation stopped; move the pointer to retry" => Some("scissors.worker_error"),
        "Scissors hit is ambiguous between overlapping subpaths" => Some("scissors.ambiguous"),
        "The cutter touches the target but does not form a separating trim interval" => {
            Some("scissors.touch_only")
        }
        "The target has no separating intersections with the selected cutters" => {
            Some("scissors.no_separation")
        }
        _ => None,
    };
    key.map(|key| super::localization::text(ctx, key))
}
impl Studio {
    pub(super) fn scissors_text(&self, key: &str) -> String {
        super::localization::text_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            key,
        )
    }
    pub(super) fn open_scissors(&mut self) {
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::Scissors);
        match ScissorsEditor::new(&self.doc, self.revision) {
            Ok(editor) => {
                self.scissors_editor = Some(editor);
                self.notice = self.scissors_text("scissors.hint");
            }
            Err(error) => self.fail_notice("scissors.open_failed", error),
        }
    }
    pub(super) fn scissors_tick(&mut self, ctx: &egui::Context) {
        if self
            .scissors_editor
            .as_ref()
            .is_some_and(|e| e.revision != self.revision || e.page != self.doc.active_page)
        {
            self.scissors_editor = None;
            self.notice = self.scissors_text("scissors.stale");
            return;
        }
        let mut new_error = false;
        if let Some(editor) = &mut self.scissors_editor {
            let before = editor.error.clone();
            editor.poll();
            new_error = editor.error.is_some() && editor.error != before;
            if editor.work.is_some() || editor.pending.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
        if new_error {
            self.notice = self.scissors_feedback(ctx);
        }
        let completed_click = self.scissors_editor.as_mut().and_then(|editor| {
            if editor.work.is_some() || editor.pending.is_some() {
                return None;
            }
            let intent = editor.clicked.take()?;
            editor.ready.as_ref().map(|_| intent)
        });
        if let Some(intent) = completed_click {
            self.request_scissors_click(intent);
        }
    }
    pub(super) fn scissors_hover(&mut self, point: Option<Point>) {
        if let Some(editor) = &mut self.scissors_editor {
            editor.hover(point, 8. / f64::from(self.zoom));
        }
    }
    pub(super) fn scissors_feedback(&self, ctx: &egui::Context) -> String {
        let Some(editor) = &self.scissors_editor else {
            return String::new();
        };
        let key = if editor.work.is_some() || editor.pending.is_some() {
            "scissors.busy"
        } else if let Some(error) = &editor.error {
            return localized_error(ctx, error)
                .unwrap_or_else(|| super::localization::text(ctx, "scissors.hover_unavailable"));
        } else if let Some(ready) = &editor.ready {
            if ready.whole {
                "scissors.whole_ready"
            } else {
                "scissors.ready"
            }
        } else {
            "scissors.seek"
        };
        super::localization::text(ctx, key)
    }
    pub(super) fn scissors_removed_paths(&self) -> Option<&[BezPath]> {
        self.scissors_editor
            .as_ref()?
            .ready
            .as_ref()
            .map(|p| p.proposal.removed.as_slice())
    }
    pub(super) fn scissors_palette_active(
        &self,
        key: Option<crate::palette::PaletteKey>,
        id: Option<crate::document::LayerId>,
    ) -> Option<bool> {
        self.scissors_editor
            .as_ref()
            .map(|editor| match editor.destination {
                Destination::Existing(existing) => id == Some(existing),
                Destination::Palette(selected) => key == Some(selected),
            })
    }
    pub(super) fn scissors_select_destination(
        &mut self,
        key: Option<crate::palette::PaletteKey>,
        id: Option<crate::document::LayerId>,
    ) {
        let Some(editor) = &mut self.scissors_editor else {
            return;
        };
        if editor.confirmation.is_some() {
            return;
        }
        if let Some(key) = key {
            editor.destination = Destination::Palette(key);
        } else if let Some(id) =
            id.filter(|id| self.doc.active_job_layers().any(|layer| layer.id == *id))
        {
            editor.destination = Destination::Existing(id);
        }
    }
    pub(super) fn scissors_confirmation_open(&self) -> bool {
        self.scissors_editor
            .as_ref()
            .is_some_and(|editor| editor.confirmation.is_some())
    }
    pub(super) fn scissors_click(&mut self, point: Point, no_join: bool, preserve: bool) {
        let Some(editor) = &self.scissors_editor else {
            return;
        };
        self.request_scissors_click(ClickIntent {
            point,
            no_join,
            preserve,
            destination: editor.destination,
        });
    }
    fn request_scissors_click(&mut self, intent: ClickIntent) {
        let Some(editor) = &mut self.scissors_editor else {
            return;
        };
        if editor.confirmation.is_some()
            || editor.revision != self.revision
            || editor.page != self.doc.active_page
        {
            return;
        }
        if editor.pointer != Some(intent.point) {
            editor.hover(Some(intent.point), 8. / f64::from(self.zoom));
            editor.clicked = Some(intent);
            return;
        }
        let Some(ready) = editor.ready.clone() else {
            if editor.work.is_some() || editor.pending.is_some() {
                editor.clicked = Some(intent);
            } else {
                self.notice = self.scissors_text("scissors.click_unavailable");
            }
            return;
        };
        self.apply_prepared_scissors(ready, intent, false);
    }
    fn apply_prepared_scissors(&mut self, ready: Prepared, intent: ClickIntent, confirmed: bool) {
        let Some(editor) = &mut self.scissors_editor else {
            return;
        };
        if editor.revision != self.revision || editor.page != self.doc.active_page {
            return;
        }
        if !intent.no_join {
            if let Err(error) = &ready.joined {
                self.fail_notice("scissors.join_failed", error.clone());
                return;
            }
        }
        let Some(source) = self.doc.objects.iter().find(|o| o.id == ready.target) else {
            return;
        };
        if intent.preserve
            && !confirmed
            && intent.destination.existing(&self.doc) == Some(source.layer_id)
        {
            editor.clicked = None;
            editor.confirmation = Some(PreserveReview {
                ready,
                intent,
                focus_cancel: true,
            });
            return;
        }
        let destination = editor.destination;
        let before = self.doc.clone();
        match publish_scissors(
            &self.doc,
            &ready,
            intent,
            &self.preferences.layer_defaults,
            &self.scissors_text("scissors.retained_name"),
        ) {
            Ok(draft) => self.doc = draft,
            Err(error) => {
                self.fail_notice("scissors.publish_failed", error);
                return;
            }
        }
        if self.commit_change(before) {
            self.selection.clear();
            self.selected = None;
            self.scissors_editor = ScissorsEditor::new(&self.doc, self.revision).ok();
            if let Some(editor) = &mut self.scissors_editor {
                editor.destination = destination;
            }
            self.notice = self.scissors_text("scissors.applied");
        }
    }
    fn resolve_scissors_confirmation(&mut self, accept: bool) {
        let review = self
            .scissors_editor
            .as_mut()
            .and_then(|editor| editor.confirmation.take());
        if let Some(review) = review {
            if accept {
                self.apply_prepared_scissors(review.ready, review.intent, true);
            } else {
                self.notice = self.scissors_text("scissors.preserve_cancelled");
            }
        }
    }
    pub(super) fn scissors_confirmation_modal(&mut self, ctx: &egui::Context) {
        if !self.scissors_confirmation_open() {
            return;
        }
        if self.scissors_editor.as_ref().is_some_and(|editor| {
            editor.revision != self.revision || editor.page != self.doc.active_page
        }) {
            self.scissors_editor = None;
            self.notice = self.scissors_text("scissors.stale");
            return;
        }
        let focus_cancel = self
            .scissors_editor
            .as_mut()
            .unwrap()
            .confirmation
            .as_mut()
            .unwrap();
        let first_frame = std::mem::take(&mut focus_cancel.focus_cancel);
        let mut accept = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::new("scissors-preserve-review"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(380.);
                ui.heading(super::localization::text(ctx, "scissors.preserve_title"));
                ui.label(super::localization::text(ctx, "scissors.preserve_warning"));
                ui.separator();
                ui.horizontal(|ui| {
                    let response =
                        ui.button(super::localization::text(ctx, "scissors.preserve_cancel"));
                    if first_frame {
                        response.request_focus();
                    }
                    cancel = response.clicked();
                    accept = ui
                        .button(super::localization::text(ctx, "scissors.preserve_confirm"))
                        .clicked();
                });
            });
        cancel |= response.should_close();
        if cancel {
            self.resolve_scissors_confirmation(false);
        } else if accept {
            self.resolve_scissors_confirmation(true);
        }
    }
}

#[cfg(test)]
#[path = "scissors_editor_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "scissors_qualification_tests.rs"]
mod qualification_tests;

#[cfg(test)]
mod localization_tests {
    use super::*;
    use crate::preferences::LanguagePreference;

    #[test]
    fn rejected_open_is_bilingual_and_does_not_change_the_document() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            for index in 0..101 {
                studio.doc.add(
                    &format!("Vector {index}"),
                    crate::document::Geometry::Rectangle,
                    [f64::from(index), 0.],
                    [1., 1.],
                );
            }
            let before = studio.doc.clone();
            let revision = studio.revision;

            studio.open_scissors();

            assert!(studio.scissors_editor.is_none());
            assert_eq!(studio.notice, studio.notice_text("scissors.open_failed"));
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert_eq!(studio.revision, revision);
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn inline_preparation_errors_only_inline_known_translations() {
        let context = egui::Context::default();
        assert_eq!(
            localized_error(
                &context,
                "Make grouped or linked artwork independent before trimming"
            ),
            Some(localization::text(&context, "scissors.independent"))
        );
        assert_eq!(
            localized_error(&context, "native path intersection failed at edge 17"),
            None
        );
    }
}

#[cfg(test)]
mod layer_visibility_tests {
    use super::*;
    #[test]
    fn hidden_layer_is_excluded_from_continuous_capture() {
        let mut doc = Document::default();
        doc.add(
            "Box",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        assert_eq!(capture(&doc).unwrap().sources.len(), 1);
        doc.set_layer_visibility(doc.active_layer_id(), false)
            .unwrap();
        assert!(capture(&doc).unwrap().sources.is_empty());
    }
}
