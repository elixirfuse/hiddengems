//! The prompts, one module per step. They hold text only: [`super::pipeline`] and
//! [`super::enhance`] build the requests, [`super::context`] the excerpts.
//!
//! All wording is our own. Prompts of other products must not be copied here.
//!
//! - [`rag`]: answer from the user's files, with citations.
//! - [`general`]: answer from what the model knows, or `NO_ANSWER_FOUND`.
//! - [`memo`]: shorten a long conversation.
//! - [`enhance`]: write out short meeting notes (AUD-8).
//! - [`repair`]: ask a model to correct JSON. The pipeline does that without a model, in
//!   [`super::json_repair`].

pub mod enhance;
pub mod general;
pub mod memo;
pub mod rag;
pub mod repair;
