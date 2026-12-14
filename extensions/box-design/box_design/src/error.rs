use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Error, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BoxError {
    #[error("invalid box definition at {field}: {message}")]
    InvalidInput { field: String, message: String },
    #[error("unsupported box construction: {message}")]
    Unsupported { message: String },
    #[error("box generation cancelled")]
    Cancelled,
    #[error("resource limit exceeded: {message}")]
    ResourceLimit { message: String },
    #[error("generated geometry failed validation: {message}")]
    InvalidGeometry { message: String },
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },
}

impl BoxError {
    pub(crate) fn input(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::InvalidInput {
            field: field.into(),
            message: message.into(),
        }
    }
}
