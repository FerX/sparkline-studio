//! Disjoint artwork ownership: a Page frame or a Job-owned workspace pool.
use super::{JobId, PageId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(untagged, deny_unknown_fields)]
pub enum ArtworkLocation {
    Page(PageId),
    Unplaced { unplaced_job: JobId },
}
impl From<PageId> for ArtworkLocation {
    fn from(page: PageId) -> Self {
        Self::Page(page)
    }
}
impl ArtworkLocation {
    pub fn page_id(self) -> Option<PageId> {
        match self {
            Self::Page(id) => Some(id),
            Self::Unplaced { .. } => None,
        }
    }
    pub fn is_page(self, page: PageId) -> bool {
        self == Self::Page(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disjoint_legacy_integer_and_strict_pool_object_never_alias() {
        assert_eq!(
            serde_json::from_str::<ArtworkLocation>("0").unwrap(),
            ArtworkLocation::Page(0)
        );
        let pool = ArtworkLocation::Unplaced { unplaced_job: 0 };
        assert_ne!(pool, ArtworkLocation::Page(0));
        assert_eq!(
            serde_json::to_string(&pool).unwrap(),
            r#"{"unplaced_job":0}"#
        );
        assert_eq!(
            serde_json::from_str::<ArtworkLocation>(r#"{"unplaced_job":0}"#).unwrap(),
            pool
        );
        for bad in [
            r#"{"unplaced_job":0,"page":1}"#,
            r#"{"unplaced_job":-1}"#,
            r#"{"unplaced_job":"0"}"#,
            "null",
            "-1",
            "1.5",
            r#"{"page_id":0}"#,
        ] {
            assert!(
                serde_json::from_str::<ArtworkLocation>(bad).is_err(),
                "{bad}"
            );
        }
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use crate::document::{Document, Geometry};

    #[test]
    fn owner_frames_and_membership_keep_processing_page_scoped() {
        let mut doc = Document::default();
        doc.pages[0].origin = [-37.25, 215.125];
        let page = ArtworkLocation::Page(doc.active_page);
        let pool = ArtworkLocation::Unplaced {
            unplaced_job: doc.active_job,
        };
        let id = doc.add("Detached", Geometry::Rectangle, [35., 45.], [60., 30.]);
        assert_eq!(doc.location_origin(page), Some([-37.25, 215.125]));
        assert_eq!(doc.location_origin(pool), Some([0., 0.]));
        doc.move_objects_to_unplaced(&[id]).unwrap();
        assert_eq!(doc.objects_at(page).count(), 0);
        assert_eq!(doc.objects_at(pool).next().unwrap().id, id);
        assert_eq!(doc.active_objects().count(), 0);
        assert_eq!(doc.location_origin(ArtworkLocation::Page(u64::MAX)), None);
        assert_eq!(
            doc.location_origin(ArtworkLocation::Unplaced {
                unplaced_job: u64::MAX
            }),
            None
        );
    }
}
