//! Browser-only virtual collection inside the reserved SparkLine namespace.
use super::*;
use crate::fill::pattern::Motif;

// Real installed collection prefixes cannot contain a colon.
pub(crate) const MOTIF_COLLECTION: &str = "sparkline:motifs";

impl Motif {
    pub(crate) fn symbol_id(self) -> String {
        format!("sparkline:{}", self.label().replace('.', "-"))
    }
}

impl SymbolCatalog {
    pub(crate) fn for_browser(labels: impl Fn(&str) -> (String, String)) -> Self {
        let mut catalog = Self::builtins();
        for motif in Motif::ALL {
            let key = motif.label();
            let (title, italian) = labels(key);
            let stored = original(key, &title, "SparkLine Patterns");
            catalog.entries.insert(
                stored.id.clone(),
                SymbolEntry {
                    stored,
                    category: format!("Patterns Motivi {italian}"),
                    source: SymbolSource::Builtin(key),
                },
            );
        }
        catalog
    }
}

fn from_key(key: &str) -> Option<Motif> {
    Motif::ALL.into_iter().find(|m| m.label() == key)
}

impl SymbolEntry {
    pub(crate) fn motif(&self) -> Option<Motif> {
        match &self.source {
            SymbolSource::Builtin(key) => from_key(key),
            _ => None,
        }
    }

    pub(crate) fn browser_collection(&self) -> &str {
        if self.motif().is_some() {
            MOTIF_COLLECTION
        } else {
            self.stored
                .id
                .split_once(':')
                .map_or("", |(prefix, _)| prefix)
        }
    }
}

pub(super) fn paths(key: &str) -> Option<Vec<BezPath>> {
    let motif = from_key(key)?;
    Some(
        motif
            .strokes()
            .into_iter()
            .map(|line| {
                let mm = |[x, y]: [f64; 2]| (x * 20., y * 20.);
                let mut path = BezPath::new();
                path.move_to(mm(line[0]));
                for &p in &line[1..] {
                    path.line_to(mm(p));
                }
                if line.first() == line.last() {
                    path.close_path();
                }
                path
            })
            .collect(),
    )
}

#[test]
fn motif815_browser_shares_thirty_distinct_tiles_without_changing_original_symbols() {
    use crate::fill::pattern::Motif;
    let catalog = SymbolCatalog::for_browser(|k| (k.into(), k.into()));
    let cancel = AtomicBool::new(false);
    assert_eq!(Motif::ALL.len(), 30);
    assert_eq!(catalog.len(), SymbolCatalog::builtins().len() + 30);
    let mut ids = std::collections::BTreeSet::new();
    let mut shapes = std::collections::BTreeSet::new();
    for motif in Motif::ALL {
        let id = motif.symbol_id();
        assert!(ids.insert(id.clone()));
        let entry = catalog.get(&id).unwrap();
        entry.stored.validate().unwrap();
        assert_eq!(entry.motif(), Some(motif));
        assert_eq!(entry.browser_collection(), MOTIF_COLLECTION);
        let image = entry.thumbnail_rgba(&cancel).unwrap();
        assert!(image.chunks_exact(4).any(|p| p[3] > 0));
        assert!(shapes.insert(image), "{id}");
        let placed = catalog.place(&id, 20., &cancel).unwrap();
        assert_eq!(placed.paths.len(), motif.strokes().len());
        assert_eq!(placed.stored, entry.stored);
        for line in motif.strokes() {
            assert!(line.len() >= 2);
            assert!(line.iter().flatten().all(|v| (0. ..=1.).contains(v)));
            assert!(line.windows(2).all(|pair| pair[0] != pair[1]));
        }
    }
    assert_eq!(
        catalog
            .get("sparkline:triangle")
            .unwrap()
            .browser_collection(),
        "sparkline"
    );
    assert_eq!(catalog.get("sparkline:triangle").unwrap().motif(), None);
}
