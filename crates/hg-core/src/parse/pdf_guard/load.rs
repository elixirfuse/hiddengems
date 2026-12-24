//! Reads the objects of a document. `lopdf`'s own loader follows references while it reads:
//! for a stream whose length is stored elsewhere it unpacks that object stream, unmeasured,
//! or parses that object again, once per stream. It also offers no hook for encrypted files.
//! So its parser only gets one object at a time here, and this decides what to follow.
//!
//! In order: objects from the file, then lengths, decryption, and object streams, whose size
//! is only known once they are decrypted.

use std::collections::BTreeMap;

use pdf_extract::encryption::{EncryptionState, decrypt_object};
use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream};

use super::memory::Memory;
use super::weight::{MAX_TOKENS, decoded_size, tokens};
use super::xref::{self, object_at, object_id, trim_start};
use super::{ENCRYPTED_PDF, rejected, too_large};
use crate::error::Result;

type Objects = BTreeMap<ObjectId, Object>;

/// Loads the document with every limit that has to apply while loading.
pub(super) fn load(bytes: &[u8], name: &str) -> Result<Document> {
    // Offsets count from the signature, not from junk ahead of it.
    let start = xref::find(bytes, b"%PDF-").unwrap_or(0);
    let bytes = &bytes[start..];
    let file = xref::read(bytes, name)?;
    let mut memory = Memory::new(bytes.len(), name);

    let mut objects = Objects::new();
    for offset in file.places.in_file() {
        let Some(slice) = bytes.get(offset..) else {
            continue;
        };
        if let (Some(id), Some(object)) = (object_id(slice), object_at(bytes, offset)) {
            memory.spend(&object)?;
            objects.insert(id, object);
        }
    }

    let mut doc = Document::new();
    doc.trailer = file.trailer;
    let key = match doc.trailer.remove(b"Encrypt") {
        Some(entry) => Some(unlock(&mut objects, entry, &doc.trailer, name)?),
        None => None,
    };
    let decrypt = |id: ObjectId, object: &mut Object| {
        if let Some(key) = &key {
            // One that fails stays as it is: some programs forget to encrypt a stream.
            let _ = decrypt_object(key, id, object);
        }
    };

    // The length of an object stream is never inside one.
    fill_lengths(bytes, &mut objects, &Objects::new(), &mut memory)?;
    // Objects in the file's own object streams cost memory in proportion to the file.
    let mut left = MAX_TOKENS.saturating_add(bytes.len() as u64 * 2);
    let mut packed = Objects::new();
    let containers = objects.iter().filter(|(_, object)| is_container(object));
    for id in containers.map(|(id, _)| *id).collect::<Vec<_>>() {
        let Some(mut container) = objects.remove(&id) else {
            continue;
        };
        decrypt(id, &mut container);
        let Object::Stream(stream) = container else {
            continue;
        };
        let content = measured(&stream, &mut left)
            .ok_or_else(|| too_large(name, "pdf object streams expand past their budget"))?;
        for (number, object) in unpack(&stream, &content) {
            // An older copy of an object that has moved since.
            if !file.places.allows(number, id.0) {
                continue;
            }
            memory.spend(&object)?;
            packed.entry((number, 0)).or_insert(object);
        }
    }
    fill_lengths(bytes, &mut objects, &packed, &mut memory)?;

    for (id, object) in &mut objects {
        decrypt(*id, object);
    }
    // What the file holds directly wins, and is the only part that was encrypted.
    packed.append(&mut objects);
    doc.objects = packed;
    Ok(doc)
}

/// The key of a document that opens without a password. Takes the entry's dictionary out of
/// `objects`: it is the one that is not encrypted.
fn unlock(
    objects: &mut Objects,
    entry: Object,
    trailer: &Dictionary,
    name: &str,
) -> Result<EncryptionState> {
    // Object number 0 is reserved, so no file can hold this.
    const ENTRY: ObjectId = (0, 3);
    let dict = match entry.as_reference() {
        Ok(id) => objects.remove(&id).unwrap_or(Object::Null),
        Err(_) => entry,
    };
    let mut doc = Document::new();
    doc.objects.insert(ENTRY, dict);
    doc.trailer = trailer.clone(); // the key depends on the `/ID` in it
    doc.trailer.set("Encrypt", ENTRY);
    doc.authenticate_password("")
        .and_then(|()| EncryptionState::decode(&doc, ""))
        .map_err(|_| rejected(name, ENCRYPTED_PDF))
}

/// Gives the streams whose length is another object their content.
fn fill_lengths(
    bytes: &[u8],
    objects: &mut Objects,
    packed: &Objects,
    memory: &mut Memory,
) -> Result<()> {
    let length = |stream: &Stream| -> Option<(usize, usize)> {
        let start = stream.start_position?;
        let id = stream.dict.get(b"Length").ok()?.as_reference().ok()?;
        let length = objects.get(&id).or_else(|| packed.get(&id))?;
        Some((start, usize::try_from(length.as_i64().ok()?).ok()?))
    };
    let found: Vec<_> = objects
        .iter()
        .filter_map(|(id, object)| Some((*id, length(object.as_stream().ok()?)?)))
        .collect();
    for (id, (start, length)) in found {
        let content = start
            .checked_add(length)
            .and_then(|end| bytes.get(start..end));
        if let (Some(content), Some(Object::Stream(stream))) = (content, objects.get_mut(&id)) {
            memory.spend_stream(content.len())?;
            stream.set_content(content.to_vec());
            stream.start_position = None;
        }
    }
    Ok(())
}

fn is_container(object: &Object) -> bool {
    let stream = object.as_stream();
    stream.is_ok_and(|stream| stream.dict.has_type(b"ObjStm"))
}

/// The content of an object stream, if it fits into what is left.
fn measured(stream: &Stream, left: &mut u64) -> Option<Vec<u8>> {
    decoded_size(stream)?;
    let content = stream
        .decompressed_content()
        .unwrap_or_else(|_| stream.content.clone());
    *left = left.checked_sub(tokens(&content))?;
    Some(content)
}

/// The objects in the content of an object stream. Each ends where the next one starts, so
/// an index that leads many numbers to one place does not have it read many times.
fn unpack(stream: &Stream, content: &[u8]) -> Vec<(u32, Object)> {
    let first = stream.dict.get(b"First").and_then(Object::as_i64).ok();
    let Some(first) = first.and_then(|first| usize::try_from(first).ok()) else {
        return Vec::new();
    };
    let index = content
        .get(..first)
        .and_then(|index| std::str::from_utf8(index).ok());
    let numbers: Vec<Option<u32>> = index
        .unwrap_or_default()
        .split_whitespace()
        .map(|number| number.parse().ok())
        .collect();
    let mut entries: Vec<(usize, u32)> = numbers
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|[number, offset]| Some((first.checked_add((*offset)? as usize)?, (*number)?)))
        .filter(|(start, _)| *start < content.len())
        .collect();
    entries.sort_by_key(|(start, _)| *start);
    entries.dedup_by_key(|(start, _)| *start);
    let ends = entries.iter().skip(1).map(|(start, _)| *start);
    let ends: Vec<usize> = ends.chain([content.len()]).collect();
    let mut objects = Vec::new();
    for ((start, number), end) in entries.into_iter().zip(ends) {
        // The parser only reads numbered objects.
        let object = [b"1 0 obj ", trim_start(&content[start..end])].concat();
        objects.extend(object_at(&object, 0).map(|object| (number, object)));
    }
    objects
}
