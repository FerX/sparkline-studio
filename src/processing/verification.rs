//! Read-only evidence. Checks never substitute for the authoritative planner.
use super::*;
use std::collections::BTreeMap;

const MAX_ROWS: usize = 256;
const MAX_CONTOURS: usize = 65536;
const MAX_VERTICES: usize = 2_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Unassigned,
    Outside,
    Image,
    Vector,
    Open,
    Collapsed,
    Duplicate,
    HiddenOutput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Finding {
    pub layer: u64,
    pub object: u64,
    pub other: Option<(u64, u64)>,
    pub kind: Kind,
}
#[derive(Clone, Default, Debug)]
pub(crate) struct Report {
    pub rows: Vec<Finding>,
    pub excluded: usize,
    pub truncated: bool,
    pub partial: bool,
    pub duplicates: usize,
}
impl Report {
    fn push(&mut self, layer: u64, object: u64, kind: Kind, other: Option<(u64, u64)>) {
        if kind == Kind::Duplicate {
            self.duplicates += 1;
        }
        if self.rows.len() < MAX_ROWS {
            self.rows.push(Finding {
                layer,
                object,
                kind,
                other,
            });
        } else {
            self.truncated = true;
        }
    }
    pub fn needs_confirmation(&self) -> bool {
        self.duplicates > 0 || self.partial
    }

    // Only failed preparations need the additional source geometry pass.
    pub(crate) fn inspect(
        &mut self,
        doc: &Document,
        scope: &scope::PreparationScope,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.sources(doc, doc, scope, true, cancel)
    }
    pub(super) fn sources(
        &mut self,
        doc: &Document,
        source: &Document,
        scope: &scope::PreparationScope,
        failed: bool,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let mut hidden = std::collections::BTreeSet::new();
        // Expansion preserves object identity and order, but assigns temporary layers.
        for (o, original) in doc.active_objects().zip(source.active_objects()) {
            debug_assert_eq!(o.id, original.id);
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            if matches!(scope,scope::PreparationScope::Selected{roots} if !roots.contains(&o.id)) {
                continue;
            }
            if !o.visible
                || o.is_no_go()
                || o.processing_policy == ArtworkProcessingPolicy::ReferenceOnly
            {
                self.excluded += 1;
                continue;
            }
            let mut issue = |kind| self.push(original.layer_id, o.id, kind, None);
            if !o.processing_assigned {
                if failed {
                    issue(Kind::Unassigned)
                }
                continue;
            }
            let Some(l) = doc.layer(o.layer_id) else {
                continue;
            };
            let family = artwork_family(&o.geometry);
            let count = powered_stage_count(l, family);
            if !l.is_processing_output()
                || count == Some(0)
                || !l
                    .program
                    .stages()
                    .iter()
                    .any(|s| s.enabled && s.recipe.power_percent > 0.)
            {
                self.excluded += 1;
                continue;
            }
            if count.is_none() {
                if failed {
                    issue(if family == ProcessingFamily::Image {
                        Kind::Image
                    } else {
                        Kind::Vector
                    })
                }
                continue;
            }
            if !l.view_enabled && hidden.insert(original.layer_id) {
                issue(Kind::HiddenOutput)
            }
            if !failed {
                continue;
            }
            if source_bounds(doc, o).is_err() {
                issue(Kind::Outside);
                continue;
            }
            if family == ProcessingFamily::Image {
                continue;
            }
            let powered = |mode| {
                l.program
                    .stages()
                    .iter()
                    .any(|s| s.enabled && s.recipe.power_percent > 0. && s.recipe.mode == mode)
            };
            if let Ok(parts) = split_subpaths(&o.path()) {
                if powered(LayerMode::Fill)
                    && parts
                        .iter()
                        .any(|p| !matches!(p.elements().last(), Some(PathEl::ClosePath)))
                {
                    issue(Kind::Open)
                }
                if powered(LayerMode::Line)
                    && parts.iter().any(|p| {
                        finalized_line_points(p, doc.page_size()[1], cancel)
                            .is_err_and(|e| e == COLLAPSED_LINE)
                    })
                {
                    issue(Kind::Collapsed)
                }
            }
        }
        Ok(())
    }

    pub(super) fn compare(
        &mut self,
        doc: &Document,
        units: &[PreparedUnit],
        fragments: Option<&[Vec<crate::common_line::Fragment>]>,
        cancel: &AtomicBool,
        remaining: usize,
    ) -> Result<(), String> {
        let mut seen = BTreeMap::new();
        let mut budget = MAX_VERTICES;
        for (i, u) in units.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let PreparedPayload::PlainLine {
                points,
                feed,
                power,
                pass,
            } = &u.payload
            else {
                continue;
            };
            let meta = &u.provenance;
            if *pass != 1 || meta.global_repeat != 0 || fragments.is_some_and(|f| f[i].is_empty()) {
                continue;
            }
            let Some(layer) = doc.layer(meta.layer_id) else {
                continue;
            };
            if !layer
                .program
                .stages()
                .iter()
                .any(|s| s.id == meta.stage_id && s.recipe.mode == LayerMode::Line)
            {
                continue;
            }
            if seen.len() >= MAX_CONTOURS.min(remaining / 256) || points.len() > budget {
                self.partial = true;
                break;
            }
            budget -= points.len();
            // The common-line planner keeps a subset of a run. Only compare
            // complete contours, never infer a second cut from a removed edge.
            if let Some(f) = fragments {
                let lengths = |a: GridPoint, b: GridPoint| {
                    (i64::from(a[0]) - i64::from(b[0])).abs()
                        + (i64::from(a[1]) - i64::from(b[1])).abs()
                };
                if f[i].iter().map(|x| lengths(x.start, x.end)).sum::<i64>()
                    != points.windows(2).map(|p| lengths(p[0], p[1])).sum::<i64>()
                {
                    continue;
                }
            }
            let key = (signature(points, cancel)?, *feed, *power, layer.air_assist);
            let current = (meta.layer_id, u.run.source_id);
            let first = *seen.entry(key).or_insert(current);
            if first.1 != current.1 {
                self.push(first.0, first.1, Kind::Duplicate, Some(current));
            }
        }
        Ok(())
    }
}

// Least cyclic rotation in linear time. Open chains only allow reversal.
fn signature(points: &[GridPoint], cancel: &AtomicBool) -> Result<[u8; 32], String> {
    let closed = points.first() == points.last();
    let n = points.len() - usize::from(closed);
    let direction = |reverse: bool| -> Result<[u8; 32], String> {
        let get = |i: usize| points[if reverse { n - 1 - i % n } else { i % n }];
        let (mut a, mut b, mut k) = (0, 1, 0);
        while closed && a < n && b < n && k < n {
            if (a + b + k) % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match get(a + k).cmp(&get(b + k)) {
                std::cmp::Ordering::Equal => {
                    k += 1;
                    continue;
                }
                std::cmp::Ordering::Less => {
                    b += k + 1;
                    if b == a {
                        b += 1
                    }
                }
                std::cmp::Ordering::Greater => {
                    a += k + 1;
                    if a == b {
                        a += 1
                    }
                }
            }
            k = 0;
        }
        let start = a.min(b);
        let mut digest = Sha256::new();
        digest.update([u8::from(closed)]);
        for i in 0..n {
            if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let [x, y] = get(start + i);
            digest.update(x.to_le_bytes());
            digest.update(y.to_le_bytes());
        }
        Ok(digest.finalize().into())
    };
    Ok(direction(false)?.min(direction(true)?))
}

#[test]
fn verify806_closed_rotations_and_reversals_only() {
    let c = AtomicBool::new(false);
    let s = |p: &[GridPoint]| signature(p, &c).unwrap();
    let a = [0, 0];
    let b = [1, 0];
    let d = [1, 1];
    assert_eq!(s(&[a, b, d, a]), s(&[d, b, a, d]));
    assert_eq!(s(&[a, b, a, d, a]), s(&[a, d, a, b, a]));
    assert_eq!(s(&[a, b, d]), s(&[d, b, a]));
    assert_ne!(s(&[a, b, d]), s(&[b, d, a]));
    assert_ne!(s(&[a, b, d]), s(&[a, b, d, a]));
}
