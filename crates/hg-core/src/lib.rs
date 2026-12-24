//! `hiddengems-core`: domain types, shared contracts, config and the store.
//!
//! The authority for what lives here is `scratch/docs/20-rust-spec.md` (invariants and
//! contracts) and the task list in `scratch/docs/21-track-file-indexing.md`.

pub mod chunk;
pub mod config;
pub mod contract;
pub mod error;
pub mod index;
#[cfg(feature = "docmap")]
pub mod map;
pub mod models;
#[cfg(feature = "onnx")]
pub mod onnx;
pub mod parse;
pub mod prefix;
pub mod program;
pub mod rag;
pub mod retrieval;
pub mod store;

pub use error::{Error, Result};
