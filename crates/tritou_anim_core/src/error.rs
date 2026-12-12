use thiserror::Error;

#[derive(Debug, Error)]
pub enum AnimError {
    #[error("invalid GLB file: {0}")]
    InvalidGlb(String),
    #[error("unsupported glTF content: {0}")]
    Unsupported(String),
    #[error("unknown part \"{name}\". Available parts: {available}")]
    UnknownPart { name: String, available: String },
    #[error("part name \"{0}\" is used by several nodes; rename them so each part is unique")]
    AmbiguousPart(String),
    #[error("invalid operation: {0}")]
    InvalidOp(String),
    #[error("invalid script: {0}")]
    InvalidScript(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, AnimError>;
