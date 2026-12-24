//! epub extraction (IDX-12): `META-INF/container.xml` points at the OPF package
//! document; the OPF's manifest + spine give the reading order, each spine document's
//! XHTML runs through the html parser's text extraction, and the joined
//! chapter texts are the document (blank line between chapters, in spine order).
//! Titles/creators come
//! from the OPF's `dc:title` / `dc:creator`. Everything opens through the bounded
//! wrapper, so zip bombs, oversized entries and zip-slip names refuse exactly like the
//! office packages; chapter hrefs resolve within the archive only (a spine entry that
//! leaves the archive is skipped, never followed). A package none of whose chapters can
//! be found is `Malformed`, and one whose chapters are encrypted (DRM) is `Unsupported`;
//! an encryption manifest that only covers fonts is ordinary font obfuscation.

use std::collections::{HashMap, HashSet};

use crate::contract::ParsedDocument;
use crate::error::{Error, ParseErrorKind, Result};
use crate::parse::html::{self, NodeBudget};
use crate::parse::office::xml_text::{
    XmlEvent, first_attribute, first_element_text, for_each_event,
};
use crate::parse::zip_safe::{SafeZip, ZipLimits};

use super::malformed;

const CONTAINER: &str = "META-INF/container.xml";
const ENCRYPTION: &str = "META-INF/encryption.xml";

/// Parses an already-zip-sniffed epub file.
pub(super) fn parse(bytes: &[u8], limits: &ZipLimits, name: &str) -> Result<ParsedDocument> {
    let mut archive = SafeZip::open(bytes, limits.clone(), name)?;
    let opf = rootfile(&mut archive, name)?;
    let opf_xml = archive
        .read(&opf, name)
        .map_err(|error| relocate(error, name, "OPF package document"))?;
    let title = first_element_text(&opf_xml, "title", name)?;
    let creator = first_element_text(&opf_xml, "creator", name)?;
    let spine = spine_order(&opf_xml, name)?;
    if spine.is_empty() {
        return Err(malformed(name, "no spine documents in the epub package"));
    }
    let base = opf_dir(&opf);
    let entries: HashSet<String> = archive.names().iter().cloned().collect();
    // Dangling references are dropped here, never followed outside the archive.
    let paths: Vec<String> = spine
        .iter()
        .filter_map(|href| locate(&entries, &base, href))
        .collect();
    if paths.is_empty() {
        return Err(malformed(
            name,
            "no spine document of the epub package is in the archive",
        ));
    }
    refuse_encrypted(&mut archive, &entries, &paths, name)?;
    let mut chapters = Vec::new();
    let mut budget = NodeBudget::default();
    for path in &paths {
        let bytes = archive
            .read(path, name)
            .map_err(|error| relocate(error, name, path))?;
        let xhtml = html::decode_html(&bytes, name)?;
        let text = html::extract(&xhtml, true, &mut budget, name)?.text;
        if !text.is_empty() {
            chapters.push(text);
        }
    }
    let images = crate::parse::embedded_images::extract_from_zip(&mut archive, &[""], name);
    let embedded_images = images.len();
    Ok(ParsedDocument {
        text: chapters.join("\n\n"),
        images,
        title,
        meta: serde_json::json!({
            "parser": "epub",
            "chapters": chapters.len(),
            "spine": spine.len(),
            "embedded_images": embedded_images,
            "creator": creator,
            "rejected_zip_entries": archive.rejected_entries(),
        }),
    })
}

/// Refuses when the encryption manifest covers a chapter: its bytes are ciphertext.
fn refuse_encrypted(
    archive: &mut SafeZip,
    entries: &HashSet<String>,
    chapters: &[String],
    name: &str,
) -> Result<()> {
    if !entries.contains(ENCRYPTION) {
        return Ok(());
    }
    let xml = archive.read(ENCRYPTION, name)?;
    let mut encrypted = HashSet::new();
    for_each_event(&xml, name, &mut |event| {
        if let XmlEvent::Start { local, attrs } | XmlEvent::Empty { local, attrs } = event
            && local == "CipherReference"
        {
            let uris = attrs.iter().filter(|(key, _)| key == "URI");
            // URIs in META-INF are relative to the archive root.
            encrypted.extend(uris.filter_map(|(_, uri)| locate(entries, "", uri)));
        }
        Ok(true)
    })?;
    if chapters.iter().any(|path| encrypted.contains(path)) {
        return Err(Error::Parse(crate::error::ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "encrypted (DRM-protected) epub packages are not supported",
        )));
    }
    Ok(())
}

/// Reads `META-INF/container.xml` and returns the rootfile's `full-path`.
fn rootfile(archive: &mut SafeZip, name: &str) -> Result<String> {
    if !archive.contains(CONTAINER) {
        return Err(Error::Parse(crate::error::ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not an epub package (no `META-INF/container.xml` entry)",
        )));
    }
    let container = archive.read(CONTAINER, name)?;
    let Some(opf) = first_attribute(&container, "rootfile", "full-path", name)? else {
        return Err(malformed(name, "container.xml names no rootfile"));
    };
    if !archive.contains(&opf) {
        return Err(malformed(
            name,
            format!("container.xml points at `{opf}`, which is not in the archive"),
        ));
    }
    Ok(opf)
}

/// The spine's hrefs in reading order (`itemref@idref` -> `item@href`).
fn spine_order(opf_xml: &[u8], name: &str) -> Result<Vec<String>> {
    let mut hrefs: HashMap<String, String> = HashMap::new(); // id -> href, from the manifest
    let mut idrefs: Vec<String> = Vec::new();
    for_each_event(opf_xml, name, &mut |event| {
        match event {
            XmlEvent::Start { local, attrs } | XmlEvent::Empty { local, attrs } => {
                let pick = |wanted: &str| {
                    attrs
                        .iter()
                        .find(|(key, _)| key == wanted)
                        .map(|(_, value)| value.clone())
                };
                if local == "item" {
                    if let (Some(id), Some(href)) = (pick("id"), pick("href")) {
                        hrefs.entry(id).or_insert(href);
                    }
                } else if local == "itemref"
                    && let Some(idref) = pick("idref")
                {
                    idrefs.push(idref);
                }
            }
            _ => {}
        }
        Ok(true)
    })?;
    Ok(idrefs
        .into_iter()
        .filter_map(|idref| hrefs.get(&idref).cloned())
        .collect())
}

/// The directory part of the OPF path ("" for root-level packages).
fn opf_dir(opf: &str) -> String {
    match opf.rsplit_once('/') {
        Some((dir, _)) => dir.to_owned(),
        None => String::new(),
    }
}

/// The archive entry a manifest URL names: fragment dropped, `%XX` decoded, resolved
/// against `base`. Some packagers store the escaped spelling as the entry name, so that
/// is tried second.
fn locate(entries: &HashSet<String>, base: &str, href: &str) -> Option<String> {
    let path = href.split('#').next().unwrap_or("");
    [percent_decode(path), Some(path.to_owned())]
        .into_iter()
        .flatten()
        .filter_map(|path| resolve(base, &path))
        .find(|path| entries.contains(path))
}

/// Decodes `%XX` escapes; `None` when the result is not UTF-8. A `%` that starts no
/// escape stays literal.
fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    while let Some(byte) = bytes.get(cursor) {
        let digit = |offset: usize| {
            let digit = bytes.get(cursor + offset)?;
            (*digit as char).to_digit(16)
        };
        if *byte == b'%'
            && let (Some(high), Some(low)) = (digit(1), digit(2))
        {
            out.push((high * 16 + low) as u8);
            cursor += 3;
        } else {
            out.push(*byte);
            cursor += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Resolves `href` against the OPF directory, lexical-only (`.`/`..` normalized);
/// `None` when the result escapes the archive root.
fn resolve(base: &str, href: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if !base.is_empty() {
        parts.extend(base.split('/'));
    }
    for segment in href.split('/') {
        match segment {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            "" => {}
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// Wraps a zip-level failure with which package part failed (readability only).
fn relocate(error: Error, name: &str, part: &str) -> Error {
    if let Error::Parse(parse) = &error
        && parse.kind == ParseErrorKind::Malformed
    {
        return malformed(
            name,
            format!(
                "reading {part} from the epub package failed: {}",
                parse.message
            ),
        );
    }
    error
}
