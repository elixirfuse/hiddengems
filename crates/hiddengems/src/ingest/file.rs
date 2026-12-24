//! One file on its way into the index: read, parse, and decide whether anything changed.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems_core::chunk::{CharChunker, TokenChunker, Tokenizer};
use hiddengems_core::config::{Config, EXTERNAL_PROVIDER, IndexingConfig};
use hiddengems_core::contract::{
    Chunker, EmbeddingProvider, ImageAsset, ParsedDocument, SourceRecord, SourceType,
};
use hiddengems_core::error::{Error, ParseErrorKind, Result};
use hiddengems_core::index::{
    CooldownPolicy, IndexOptions, IndexPipeline, NoThrottle, SkipReason, ThrottlePolicy,
    VisualPdfSupport,
};
use hiddengems_core::parse::{ParserRegistry, has_magic_signature};
use hiddengems_core::store::Store;

use crate::folders::is_online_only;

use super::helpers::{
    document_id_for, now_ms, payload_hash, read_header, read_whole, source_type_for,
};
use super::stamp::{Stamps, reader};
use super::{Failure, FileOutcome};

mod moved;

/// What one run needs for every file.
pub(super) struct Indexer {
    pub(super) pipeline: IndexPipeline,
    pub(super) stamps: Stamps,
    store: Arc<Store>,
    registry: ParserRegistry,
    /// Folded into the hash of every PDF, so that enabling OCR later re-indexes a scan
    /// that had no text before (review finding 6).
    pdf_fingerprint: String,
    /// See [`crate::vision::tokens`].
    vision: Option<u32>,
    engines: VisualPdfSupport,
    /// The paths that the caller named.
    named: Vec<PathBuf>,
    /// Those of them that are folders, and the watched ones, without symbolic links.
    folders: Vec<PathBuf>,
}

/// A parsed file that has to be indexed.
pub(super) struct Document {
    pub(super) record: SourceRecord,
    pub(super) embedded_images: Vec<ImageAsset>,
    pub(super) uri: String,
    pub(super) content_hash: String,
    /// The index holds an earlier version.
    pub(super) seen_before: bool,
    pub(super) unread_pages: usize,
}

pub(super) enum Prepared {
    Done(FileOutcome),
    Document(Box<Document>),
}

impl Indexer {
    /// Blocks, see [`pipeline`].
    pub(super) fn new(
        config: &Config,
        store: Arc<Store>,
        embedder: Arc<dyn EmbeddingProvider>,
        named: Vec<PathBuf>,
    ) -> Result<Self> {
        let watched = store.watched_folders()?.into_iter().map(PathBuf::from);
        let real = named
            .iter()
            .filter_map(|path| std::fs::canonicalize(path).ok());
        let folders = watched.chain(real.filter(|path| path.is_dir())).collect();
        let pipeline = pipeline(config, Arc::clone(&store), embedder);
        let pdf_fingerprint = pdf_fingerprint(config);
        let reader = reader(config, pipeline.chunk_unit(), &pdf_fingerprint);
        Ok(Self {
            pipeline,
            stamps: Stamps::new(Arc::clone(&store), reader)?,
            store,
            registry: ParserRegistry::with_defaults(),
            pdf_fingerprint,
            vision: crate::vision::tokens(config),
            engines: visual_pdf_support(config),
            named,
            folders,
        })
    }

    /// Reads and parses `path`. Blocks.
    pub(super) fn prepare(&self, path: &Path) -> Prepared {
        let mut seen_before = false;
        self.try_prepare(path, &mut seen_before)
            .unwrap_or_else(|error| {
                Prepared::Done(FileOutcome::Failed(Failure {
                    document_id: None,
                    error,
                    earlier_version_kept: seen_before,
                }))
            })
    }

    fn try_prepare(&self, path: &Path, seen_before: &mut bool) -> Result<Prepared> {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let mime = mime.essence_str();
        // A format nothing reads is a skip, not a failure: folders mix files. For unknown
        // or extensionless names, sniff a short header first so extensionless PDFs, images,
        // RTFs and Office packages are still indexed without reading arbitrary binaries.
        let extension = ParserRegistry::extension_of(&name);
        let known_by_name = self.registry.find(mime, &extension).is_some();
        // One document per canonical URI: the realpath of the file.
        let uri = std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .into_owned();
        let seen = self.store.file_location(&uri)?;
        *seen_before = seen.is_some();
        if !known_by_name {
            // Opening a file that is only online downloads it, too much for a guess. A stray one
            // that cannot be opened is no failure either: nothing says that it is a document.
            let online = std::fs::metadata(path).is_ok_and(|meta| is_online_only(&meta));
            let wanted = *seen_before || self.named.iter().any(|named| named == path);
            let header = if online {
                Vec::new()
            } else {
                match read_header(path) {
                    Err(error) if wanted => return Err(error),
                    header => header.unwrap_or_default(),
                }
            };
            if !has_magic_signature(&header) {
                return Ok(Prepared::Done(FileOutcome::Skipped {
                    document_id: document_id_for(&path.to_string_lossy(), path),
                    reason: SkipReason::UnsupportedFormat,
                }));
            }
        }
        let bytes = read_whole(path, &name)?;
        let (parsed, mime) = match self.registry.parse_by_content(&bytes, &name, mime) {
            Ok(result) => result,
            Err(Error::Parse(ref error))
                if !known_by_name && error.kind == ParseErrorKind::Unsupported =>
            {
                return Ok(Prepared::Done(FileOutcome::Skipped {
                    document_id: document_id_for(&uri, Path::new(&uri)),
                    reason: SkipReason::UnsupportedFormat,
                }));
            }
            Err(error) => return Err(error),
        };
        let mime = mime.as_str();
        let content_hash = payload_hash(
            &parsed,
            mime,
            &self.pdf_fingerprint,
            self.vision_for(&parsed, mime),
        );

        if let Some(seen) = &seen
            && seen.content_hash == content_hash
            // Same bytes under another model or chunk size are stale (invariant 7).
            && self.pipeline.indexed_with_current_settings(&seen.document_id)?
        {
            let title = parsed.title.as_deref().unwrap_or(&name);
            self.store.rename_source(&seen.document_id, title)?;
            return Ok(Prepared::Done(FileOutcome::Skipped {
                document_id: seen.document_id.clone(),
                reason: SkipReason::FileUnchanged,
            }));
        }
        // Move/rename: if an identical document existed at another path that is now gone,
        // relocate its record without re-embedding.
        if seen.is_none()
            && let Some(document_id) = self.try_relocate(
                &content_hash,
                &uri,
                parsed.title.as_deref().unwrap_or(&name),
            )?
        {
            return Ok(Prepared::Done(FileOutcome::Skipped {
                document_id,
                reason: SkipReason::FileUnchanged,
            }));
        }
        let unread_pages = self.unread_pages(&parsed, &name);

        // One URI is one document. A new id would leave the old document in the index, and
        // the typed path can differ from the canonical one (symlink, letter case).
        let document_id = match seen {
            Some(seen) => seen.document_id,
            None => self.new_document_id(&uri)?,
        };
        let source_type = source_type_for(mime);
        let (image, embedded_images) = match source_type {
            SourceType::Image | SourceType::Pdf => (
                parsed.images.into_iter().next().map(|asset| asset.bytes),
                Vec::new(),
            ),
            _ => (None, parsed.images),
        };
        let record = SourceRecord {
            document_id,
            source_link: uri.clone(),
            source_type,
            timestamp: now_ms(),
            document_name: parsed.title.or(Some(name)),
            // The bytes of a picture or PDF, to embed and hash. The store does not keep them.
            image,
            content: parsed.text,
            mime_type: Some(mime.to_owned()),
            user_id: String::new(),
            embedding_model_id: self.pipeline.embedding_model_id(),
        };
        Ok(Prepared::Document(Box::new(Document {
            record,
            embedded_images,
            uri,
            content_hash,
            seen_before: *seen_before,
            unread_pages,
        })))
    }
}

impl Indexer {
    /// The tokens each picture in the file gets, when it is embedded by its looks.
    fn vision_for(&self, parsed: &ParsedDocument, mime: &str) -> Option<u32> {
        let shown = match source_type_for(mime) {
            SourceType::Image => true,
            SourceType::Pdf => {
                parsed.meta["visual_pages"].as_u64() > Some(0) && !self.engines.is_empty()
            }
            _ => !parsed.images.is_empty(),
        };
        self.vision.filter(|_| shown)
    }

    /// The pages that search cannot find, with a warning: a document that is searchable in part
    /// looks complete. One without any text is reported as skipped.
    fn unread_pages(&self, parsed: &ParsedDocument, name: &str) -> usize {
        let lost = parsed.meta["picture_pages"].as_u64().unwrap_or(0);
        let seen = !self.engines.is_empty() && self.vision.is_some();
        let reads_scans = seen || self.engines.ocr.is_some();
        if lost == 0 || parsed.text.is_empty() || reads_scans {
            return 0;
        }
        tracing::warn!(
            "`{name}`: {lost} of {} pages are pictures without text, so search cannot find \
                 what they say. Reading them needs the model `embeddinggemma-2-vision`, or the `ocr` \
                 feature and tesseract",
            parsed.meta["pages"]
        );
        lost as usize
    }
}

/// The indexing pipeline `config` describes. Blocks: loads the tokenizer, and looks for the
/// PDF engines.
pub(crate) fn pipeline(
    config: &Config,
    store: Arc<Store>,
    embedder: Arc<dyn EmbeddingProvider>,
) -> IndexPipeline {
    // Characters are the fallback without a tokenizer file (IDX-3).
    let chunker: Arc<dyn Chunker> = match Tokenizer::open_default(Some(&config.models_dir())) {
        Ok(tokenizer) => Arc::new(TokenChunker::new(tokenizer)),
        Err(error) => {
            // Much shorter passages, until an ingest with the tokenizer cuts them again.
            tracing::warn!(
                "passages are cut after {} characters, not tokens: {error}",
                config.chunking.max_tokens_per_chunk
            );
            Arc::new(CharChunker::new())
        }
    };
    IndexPipeline::new(
        store,
        embedder,
        chunker,
        throttle(config),
        IndexOptions {
            max_tokens_per_chunk: config.chunking.max_tokens_per_chunk,
            chunk_overlap: config.chunking.chunk_overlap,
            vision_tokens_per_image: config.indexing.vision_tokens_per_image,
            pdf_render_dpi: config.indexing.pdf_render_dpi,
            ocr_language: config.indexing.ocr_language.clone(),
            ..IndexOptions::default()
        },
    )
    .with_visual_pdf(visual_pdf_support(config))
}

/// What the PDF engines of this run can do. Blocks: looks for them.
pub(super) fn pdf_fingerprint(config: &Config) -> String {
    visual_pdf_support(config).capability_fingerprint(
        config.indexing.pdf_render_dpi,
        &config.indexing.ocr_language,
    )
}

/// The pauses keep this computer cool, so they would only waste time while another one does
/// the work, or the Neural Engine, which stays cool by itself. Pauses chosen in the configuration are kept: they may spare that server.
pub(crate) fn throttle(config: &Config) -> Box<dyn ThrottlePolicy> {
    let default = IndexingConfig::default();
    let elsewhere = config.embedding_provider.trim() == EXTERNAL_PROVIDER
        || crate::embedder::core_ml_prepared(config) == Some(true);
    let default_pauses = config.indexing.batches_before_cooldown == default.batches_before_cooldown
        && config.indexing.cooldown_ms == default.cooldown_ms;
    if elsewhere && default_pauses {
        Box::new(NoThrottle)
    } else {
        Box::new(CooldownPolicy::from_config(&config.indexing))
    }
}

/// The visual-PDF engines for this run (IDX-11). Pages can always be drawn, which only
/// pays off when something looks at them: otherwise a scan is reported as skipped.
fn visual_pdf_support(config: &Config) -> VisualPdfSupport {
    let support = installed_engines(config);
    if support.is_empty() && (support.ocr.is_some() || crate::vision::tokens(config).is_some()) {
        #[cfg(target_os = "macos")]
        let renderer = crate::mac_pages::MacPages;
        #[cfg(not(target_os = "macos"))]
        let renderer = hiddengems_core::parse::pdf_visual::RustPageRenderer;
        return VisualPdfSupport::new(Arc::new(renderer), support.ocr);
    }
    support
}

/// Without the `ocr` feature there are none and scanned PDFs keep the graceful skip; with it,
/// pdfium and tesseract are discovered at runtime (env -> `<data_dir>/lib` -> beside the
/// binary -> system), and a missing engine only means the corresponding step skips.
#[cfg(feature = "ocr")]
fn installed_engines(config: &Config) -> VisualPdfSupport {
    use hiddengems_core::parse::pdf_visual::{PdfiumPageRenderer, TesseractCliOcr};
    use hiddengems_core::parse::{OcrEngine, PageRenderer};

    // Discovery shares one process-wide renderer (concurrency follow-up): the returned
    // Arc is the same instance for every caller.
    let renderer = PdfiumPageRenderer::discover(&config.data_dir);
    let ocr = TesseractCliOcr::discover();
    VisualPdfSupport {
        renderer: renderer.map(|pdfium| pdfium as Arc<dyn PageRenderer>),
        ocr: ocr.map(|tesseract| Arc::new(tesseract) as Arc<dyn OcrEngine>),
    }
}

#[cfg(not(feature = "ocr"))]
fn installed_engines(_config: &Config) -> VisualPdfSupport {
    VisualPdfSupport::default()
}

#[cfg(test)]
use hiddengems_core::index::hex_digest;

#[cfg(test)]
mod tests;
