//! `EmbedImage`, with and without a model that sees.

use std::sync::Arc;

use hg_cli::serve::pb::{EmbedImageRequest, GetServerInfoRequest};
use hiddengems_core::Result;
use hiddengems_core::contract::{EmbedInput, EmbeddingProvider};
use hiddengems_providers::MockEmbedder;
use tonic::Code;

use crate::{MODEL, empty, spawn_server, stack};

struct Seeing;

#[tonic::async_trait]
impl EmbeddingProvider for Seeing {
    fn id(&self) -> String {
        MODEL.into()
    }
    fn dimensions(&self) -> u32 {
        8
    }
    fn max_batch(&self) -> usize {
        8
    }
    fn vision_capacity(&self) -> Option<u32> {
        Some(280)
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        let label = |input: &EmbedInput| input.text.clone().unwrap_or_else(|| "image".into());
        Ok(inputs
            .iter()
            .map(|input| MockEmbedder::vector_for(&label(input)))
            .collect())
    }
}

fn picture(bytes: usize, caption: &str, dimensions: u32) -> EmbedImageRequest {
    EmbedImageRequest {
        image: vec![1; bytes],
        caption: caption.into(),
        dimensions,
    }
}

#[tokio::test]
async fn a_picture_gets_a_vector_from_a_model_that_sees() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let mut stack = stack(&config, store);
    stack.provider = Arc::new(Seeing);
    let (mut client, _shutdown) = spawn_server(&config, stack).await;
    let info = client.get_server_info(GetServerInfoRequest {}).await;
    assert!(info.unwrap().into_inner().embeds_images);

    for request in [
        picture(0, "", 0),
        picture(4, &"a".repeat(65 * 1024), 0),
        picture(4, "", 9),
    ] {
        let refused = client.embed_image(request).await.unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
    }

    // More than the 4 MB that tonic takes by itself.
    let whole = client.embed_image(picture(5 * 1024 * 1024, "sunset", 0));
    let whole = whole.await.unwrap().into_inner().embedding.unwrap();
    assert_eq!(whole.model, MODEL);
    assert_eq!(whole.values, MockEmbedder::vector_for("sunset"));
    let short = client.embed_image(picture(4, " ", 4)).await.unwrap();
    let short = short.into_inner().embedding.unwrap();
    assert_eq!(
        (short.model.as_str(), short.values.len()),
        ("mock/hash@4", 4)
    );
}

#[tokio::test]
async fn a_model_that_does_not_see_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;
    let refused = client.embed_image(picture(4, "", 0)).await.unwrap_err();
    assert_eq!(refused.code(), Code::FailedPrecondition, "{refused:?}");
    assert!(refused.message().contains("pictures"), "{refused:?}");
}
