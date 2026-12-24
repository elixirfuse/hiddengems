//! What the loader has read so far, in bytes of memory.
//!
//! In an honest file objects lie side by side, so together they are as large as the file.
//! A small one can list a large object a million times, or hold streams that each contain
//! all the later ones.

use pdf_extract::{Dictionary, Object};

use super::too_large;
use crate::error::Result;

/// An `Object` with its place in a list or dictionary.
const OBJECT_BYTES: u64 = 100;
/// Two bytes in the file make an object, and object streams have a limit of their own that
/// this must not undercut. Honest files stay far below it.
const BASE_BYTES: u64 = 1024 * 1024 * 1024;
const BYTES_PER_FILE_BYTE: u64 = 256;
/// Streams are as large in memory as in the file, so they need less room for the same file.
const STREAM_WEIGHT: u64 = 4;

pub(super) struct Memory<'a> {
    left: u64,
    name: &'a str,
}

impl<'a> Memory<'a> {
    pub(super) fn new(file_bytes: usize, name: &'a str) -> Self {
        let left = BASE_BYTES + file_bytes as u64 * BYTES_PER_FILE_BYTE;
        Self { left, name }
    }

    pub(super) fn spend(&mut self, object: &Object) -> Result<()> {
        self.take(size(object))
    }

    /// Counts the content of a stream that was counted without it.
    pub(super) fn spend_stream(&mut self, bytes: usize) -> Result<()> {
        self.take(bytes as u64 * STREAM_WEIGHT)
    }

    fn take(&mut self, bytes: u64) -> Result<()> {
        let left = self.left.checked_sub(bytes);
        self.left =
            left.ok_or_else(|| too_large(self.name, "pdf objects overlap past their budget"))?;
        Ok(())
    }
}

/// Recursion is safe here: the parser that built the object has a nesting limit.
fn size(object: &Object) -> u64 {
    OBJECT_BYTES
        + match object {
            Object::Name(bytes) | Object::String(bytes, _) => bytes.len() as u64,
            Object::Array(items) => items.iter().map(size).sum(),
            Object::Dictionary(dict) => entries(dict),
            Object::Stream(stream) => {
                entries(&stream.dict) + stream.content.len() as u64 * STREAM_WEIGHT
            }
            _ => 0,
        }
}

fn entries(dict: &Dictionary) -> u64 {
    let entry = |(key, value): (&Vec<u8>, &Object)| key.len() as u64 + size(value);
    dict.iter().map(entry).sum()
}
