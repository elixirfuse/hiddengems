//! Which pages of a PDF search does not find.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use hiddengems_core::contract::{Parser, SourceType};
use hiddengems_core::error::Result;
use hiddengems_core::parse::{PdfParser, visual_pages};

use super::helpers::read_whole;
use crate::{Engine, blocking};

impl Engine {
    /// The pages of a PDF in the index that are pictures without text, such as scans, and that
    /// nothing has read. Reads the file again, because the index does not keep this. Empty for
    /// other documents, and when the file is gone.
    pub async fn unread_pages(&self, document_id: &str) -> Result<Vec<usize>> {
        let (store, id) = (Arc::clone(&self.store), document_id.to_owned());
        blocking(move || {
            let source = store.source(&id)?.map(|source| source.record);
            let Some(source) = source.filter(|source| source.source_type == SourceType::Pdf) else {
                return Ok(Vec::new());
            };
            let path = Path::new(&source.source_link);
            if !path.is_file() {
                return Ok(Vec::new());
            }
            let parsed = PdfParser.parse(&read_whole(path, &source.source_link)?, &id)?;
            // The others without text are as good as blank.
            let pictures: HashSet<u64> = parsed.meta["image_pages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|page| page.as_u64())
                .collect();
            let read: HashSet<u64> = store
                .chunks_of(&id)?
                .iter()
                .filter_map(|chunk| chunk.metadata["page"].as_u64())
                .collect();
            let mut pages = visual_pages(&parsed.meta);
            pages.retain(|page| {
                let page = *page as u64;
                pictures.contains(&page) && !read.contains(&page)
            });
            Ok(pages)
        })
        .await
    }
}
