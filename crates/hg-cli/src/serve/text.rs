//! The methods of `hgem serve` that use the search model by itself: its vectors and its tokens.

use hiddengems_core::chunk::Tokenizer;
use hiddengems_core::contract::{EmbedInput, TaskHint};
use tonic::Status;

use super::pb::embed_text_request::Purpose;
use super::pb::{
    EmbedImageRequest, EmbedImageResponse, EmbedTextRequest, EmbedTextResponse, Embedding,
    SplitTextRequest, SplitTextResponse, TokenizeRequest, TokenizeResponse, TruncateTextRequest,
    TruncateTextResponse,
};
use super::{Stack, handlers};

/// The largest picture that `EmbedImage` takes.
pub(super) const MAX_IMAGE_BYTES: usize = 50 * 1024 * 1024;
/// The longest caption that `EmbedImage` takes.
const MAX_CAPTION_BYTES: usize = 64 * 1024;

/// The character chunker that replaces a missing tokenizer cannot encode.
fn tokenizer(stack: &Stack) -> Result<&Tokenizer, Status> {
    match &stack.token_chunker {
        Some(chunker) => Ok(chunker.tokenizer()),
        None => Err(Status::failed_precondition(
            "no tokenizer installed; run `hgem models download embeddinggemma-2-onnx`",
        )),
    }
}

pub(super) fn tokenize(
    stack: &Stack,
    request: &TokenizeRequest,
) -> Result<TokenizeResponse, Status> {
    let tokens = tokenizer(stack)?
        .encode(&request.text)
        .map_err(|error| handlers::status(&error))?;
    Ok(TokenizeResponse { tokens })
}

pub(super) fn split_text(
    stack: &Stack,
    request: &SplitTextRequest,
) -> Result<SplitTextResponse, Status> {
    let (max_tokens, overlap) = handlers::chunk_params(stack, request.chunking)?;
    let passages = stack.chunker.chunk(&request.text, max_tokens, overlap);
    Ok(SplitTextResponse { passages })
}

/// A text that already fits comes back as it is, not decoded from its tokens.
pub(super) fn truncate_text(
    stack: &Stack,
    request: TruncateTextRequest,
) -> Result<TruncateTextResponse, Status> {
    if request.max_tokens == 0 {
        return Err(Status::invalid_argument("max_tokens must be at least 1"));
    }
    let tokenizer = tokenizer(stack)?;
    let tokens = tokenizer
        .encode(&request.text)
        .map_err(|error| handlers::status(&error))?;
    let text = match tokens.get(..request.max_tokens as usize) {
        Some(kept) if kept.len() < tokens.len() => tokenizer
            .decode(kept)
            .map_err(|error| handlers::status(&error))?,
        _ => request.text,
    };
    Ok(TruncateTextResponse { text })
}

pub(super) async fn embed_text(
    stack: &Stack,
    request: EmbedTextRequest,
) -> Result<EmbedTextResponse, Status> {
    // Before the model runs, which can cost money.
    check_dimensions(stack, request.dimensions)?;
    let (hint, is_query) = match Purpose::try_from(request.purpose) {
        Ok(Purpose::Unspecified | Purpose::Passage) => (TaskHint::Document, false),
        Ok(Purpose::Search) => (TaskHint::Query, true),
        Ok(Purpose::Question) => (TaskHint::QuestionAnswering, true),
        Err(_) => {
            return Err(Status::invalid_argument(format!(
                "unknown purpose {}",
                request.purpose
            )));
        }
    };
    let tokens = tokenizer(stack)
        .ok()
        .and_then(|tokenizer| tokenizer.encode(&request.text).ok())
        .map(|tokens| tokens.len() as u32);
    let values = stack
        .embed(EmbedInput {
            text: Some(request.text),
            image: None,
            audio: None,
            hint,
            is_query,
        })
        .await?;
    Ok(EmbedTextResponse {
        embedding: Some(shortened(stack.provider.id(), values, request.dimensions)?),
        tokens,
    })
}

pub(super) async fn embed_image(
    stack: &Stack,
    request: EmbedImageRequest,
) -> Result<EmbedImageResponse, Status> {
    if stack.provider.vision_capacity().is_none() {
        return Err(Status::failed_precondition(
            "the search model of this server does not see pictures",
        ));
    }
    if request.image.is_empty() {
        return Err(Status::invalid_argument("image must not be empty"));
    }
    if request.image.len() > MAX_IMAGE_BYTES {
        return Err(Status::invalid_argument(format!(
            "image is larger than {MAX_IMAGE_BYTES} bytes"
        )));
    }
    if request.caption.len() > MAX_CAPTION_BYTES {
        return Err(Status::invalid_argument(format!(
            "caption is longer than {MAX_CAPTION_BYTES} bytes"
        )));
    }
    check_dimensions(stack, request.dimensions)?;
    let values = stack
        .embed(EmbedInput {
            text: (!request.caption.trim().is_empty()).then_some(request.caption),
            image: Some(request.image),
            audio: None,
            hint: TaskHint::Document,
            is_query: false,
        })
        .await?;
    Ok(EmbedImageResponse {
        embedding: Some(shortened(stack.provider.id(), values, request.dimensions)?),
    })
}

fn check_dimensions(stack: &Stack, dimensions: u32) -> Result<(), Status> {
    let whole = stack.provider.dimensions();
    if dimensions > whole {
        return Err(Status::invalid_argument(format!(
            "dimensions {dimensions} is more than the {whole} of the model"
        )));
    }
    Ok(())
}

/// The first `dimensions` values (0: all), scaled back to length 1 (invariant 2). Models made for
/// this (Matryoshka) put what matters most first. The result is another embedding space, so the
/// name of the model says so, and no index takes it by mistake.
fn shortened(model: String, mut values: Vec<f32>, dimensions: u32) -> Result<Embedding, Status> {
    let kept = dimensions as usize;
    if kept == 0 || kept >= values.len() {
        return Ok(Embedding { model, values });
    }
    values.truncate(kept);
    let norm = values.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm <= f32::EPSILON {
        return Err(Status::internal(
            "the shortened vector is zero and has no direction",
        ));
    }
    for value in &mut values {
        *value /= norm;
    }
    let name = model
        .rsplit_once('@')
        .map_or(model.as_str(), |(name, _)| name);
    Ok(Embedding {
        model: format!("{name}@{dimensions}"),
        values,
    })
}
