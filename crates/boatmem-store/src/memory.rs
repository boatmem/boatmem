use super::*;
use serde::Deserialize;

mod read;
pub(crate) use read::search as search_documents;
pub(crate) mod reflection_write;
pub use reflection_write::{
    ObservationInputRef, ObserveInput, ObserveReceipt, RejectObservationInput,
};
mod write;
pub use read::*;
pub use write::{RememberInput, RememberReceipt};
pub(crate) use write::{
    ensure_indexes, ensure_reflection_indexes, materialize, recognized_index, seed_dependencies,
};
