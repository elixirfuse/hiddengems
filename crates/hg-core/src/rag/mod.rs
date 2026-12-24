//! The RAG generation pipeline (IDX-13): the answer side of the index.
//!
//! - [`enhance`]: [`EnhancePipeline`] — scribble-enhancer note enrichment (AUD-8)
//!   scoped to an event's indexed documents with deduplicated excerpts and
//!   `<earlier>` re-runs.
//! - [`insight`]: questions about one meeting, from its whole transcript (AUD-9).
//! - [`pipeline`]: [`AnswerPipeline`] — retrieve (query embedding + brute-force search)
//!   -> numbered context block ([`context`]) -> [`GenerationProvider`], with the
//!   two-tier `NO_ANSWER_FOUND` handoff, callback streaming, Context Memo
//!   history compression, and a JSON-mode path with a deterministic repair pass
//!   ([`json_repair`]).
//! - [`prompts`]: what the steps above say to the model.
//!
//! The providers themselves (local GGUF, OpenAI, Gemini) are IDX-14 (`hg-providers`);
//! this module is pure logic over the contracts and the store, so it tests fully
//! offline with mock providers.

pub mod context;
mod date;
pub mod enhance;
mod grounded;
pub mod insight;
pub mod json_repair;
pub mod pipeline;
pub mod prompts;

pub use context::{
    CitationResolver, ContextBlock, Excerpt, ResolvedAnswer, ResolvedCitation, build_context_block,
};
pub use enhance::{EnhanceOptions, EnhanceOutcome, EnhancePipeline, EnhanceRequest, NoteStyle};
pub use json_repair::{repair, repair_parse};
pub use pipeline::{AnswerOptions, AnswerOutcome, AnswerPipeline};
pub use prompts::general::NO_ANSWER_FOUND;
