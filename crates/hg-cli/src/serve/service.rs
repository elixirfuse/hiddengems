//! The generated service trait: a list of the methods, whose bodies are in
//! [`super::handlers`] (documents and search) and [`super::text`] (the search model).

use tonic::{Request, Response, Status};

use super::pb::hidden_gems_server::HiddenGems;
use super::pb::{
    DeleteDocumentRequest, DeleteDocumentResponse, EmbedImageRequest, EmbedImageResponse,
    EmbedTextRequest, EmbedTextResponse, GetServerInfoRequest, GetServerInfoResponse,
    PutDocumentRequest, PutDocumentResponse, SearchRequest, SearchResponse, SplitTextRequest,
    SplitTextResponse, TokenizeRequest, TokenizeResponse, TruncateTextRequest,
    TruncateTextResponse,
};
use super::{Service, handlers, text};

type Answer<T> = Result<Response<T>, Status>;

#[tonic::async_trait]
impl HiddenGems for Service {
    async fn get_server_info(
        &self,
        _request: Request<GetServerInfoRequest>,
    ) -> Answer<GetServerInfoResponse> {
        Ok(Response::new(handlers::server_info(&self.stack)))
    }

    async fn put_document(
        &self,
        request: Request<PutDocumentRequest>,
    ) -> Answer<PutDocumentResponse> {
        handlers::put_document(&self.stack, request.into_inner())
            .await
            .map(Response::new)
    }

    async fn delete_document(
        &self,
        request: Request<DeleteDocumentRequest>,
    ) -> Answer<DeleteDocumentResponse> {
        handlers::delete_document(&self.stack, &request.into_inner()).map(Response::new)
    }

    async fn search(&self, request: Request<SearchRequest>) -> Answer<SearchResponse> {
        handlers::search(&self.stack, request.into_inner())
            .await
            .map(Response::new)
    }

    async fn embed_text(&self, request: Request<EmbedTextRequest>) -> Answer<EmbedTextResponse> {
        text::embed_text(&self.stack, request.into_inner())
            .await
            .map(Response::new)
    }

    async fn embed_image(&self, request: Request<EmbedImageRequest>) -> Answer<EmbedImageResponse> {
        text::embed_image(&self.stack, request.into_inner())
            .await
            .map(Response::new)
    }

    async fn tokenize(&self, request: Request<TokenizeRequest>) -> Answer<TokenizeResponse> {
        text::tokenize(&self.stack, &request.into_inner()).map(Response::new)
    }

    async fn split_text(&self, request: Request<SplitTextRequest>) -> Answer<SplitTextResponse> {
        text::split_text(&self.stack, &request.into_inner()).map(Response::new)
    }

    async fn truncate_text(
        &self,
        request: Request<TruncateTextRequest>,
    ) -> Answer<TruncateTextResponse> {
        text::truncate_text(&self.stack, request.into_inner()).map(Response::new)
    }
}
