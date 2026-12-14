//! Admission of explicit live originals for saved variable-series refresh.
use super::{VariableBinding, VariableKind};
use crate::document::{ContentSource, Document, Object};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureFailure {
    Missing,
    WrongPage,
    WrongKind,
    Cancelled,
}
impl CaptureFailure {
    pub fn key(self) -> &'static str {
        match self {
            Self::Missing => "variable.source.missing",
            Self::WrongPage => "variable.source.page",
            Self::WrongKind => "variable.source.kind",
            Self::Cancelled => "variable.source.cancelled",
        }
    }
}
impl std::fmt::Display for CaptureFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "An original series source no longer exists",
            Self::WrongPage => "An original series source moved away from its template Page",
            Self::WrongKind => "An original series source no longer matches its Text/Code binding",
            Self::Cancelled => "Series source capture cancelled",
        })
    }
}
pub fn capture(
    document: &Document,
    page: u64,
    originals: &[Object],
    bindings: &[VariableBinding],
    cancel: &AtomicBool,
) -> Result<Vec<Object>, CaptureFailure> {
    if cancel.load(Ordering::Acquire) {
        return Err(CaptureFailure::Cancelled);
    }
    let live: HashMap<_, _> = document.objects.iter().map(|o| (o.id, o)).collect();
    let mut sources = Vec::with_capacity(originals.len());
    for original in originals {
        if cancel.load(Ordering::Acquire) {
            return Err(CaptureFailure::Cancelled);
        }
        let current = live.get(&original.id).ok_or(CaptureFailure::Missing)?;
        if !current.location.is_page(page) {
            return Err(CaptureFailure::WrongPage);
        }
        let kind = match current.content_source {
            Some(ContentSource::Text(_)) => Some(VariableKind::Text),
            Some(ContentSource::Code(_)) => Some(VariableKind::Code),
            _ => None,
        };
        if bindings
            .iter()
            .filter(|b| b.source_object_id == original.id && !b.field_id.is_empty())
            .any(|b| Some(b.kind) != kind)
        {
            return Err(CaptureFailure::WrongKind);
        }
        sources.push((*current).clone());
    }
    if cancel.load(Ordering::Acquire) {
        return Err(CaptureFailure::Cancelled);
    }
    Ok(sources)
}
