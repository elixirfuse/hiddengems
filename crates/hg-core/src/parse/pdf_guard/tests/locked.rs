//! Encrypted files. Restricting printing or copying encrypts a file too, with an empty
//! password; the content is as untrusted as any other.

use std::sync::Arc;

use pdf_extract::encryption::crypt_filters::{Aes128CryptFilter, Aes256CryptFilter, CryptFilter};
use pdf_extract::{EncryptionState, EncryptionVersion, Permissions, StringFormat};

use super::*;

#[derive(Clone, Copy, Debug)]
enum Cipher {
    Rc4Short,
    Rc4,
    Aes128,
    Aes256,
}

const CIPHERS: [Cipher; 4] = [
    Cipher::Rc4Short,
    Cipher::Rc4,
    Cipher::Aes128,
    Cipher::Aes256,
];

/// The document as a file that opens with `user_password`.
fn locked(mut doc: Document, cipher: Cipher, user_password: &str) -> Vec<u8> {
    let id = Object::String(b"0123456789abcdef".to_vec(), StringFormat::Hexadecimal);
    doc.trailer.set("ID", vec![id.clone(), id]);
    let permissions = Permissions::empty();
    let owner_password = "owner";
    let filters = |filter: Arc<dyn CryptFilter>| [(b"StdCF".to_vec(), filter)].into();
    let state = EncryptionState::try_from(match cipher {
        Cipher::Rc4Short => EncryptionVersion::V1 {
            document: &doc,
            owner_password,
            user_password,
            permissions,
        },
        Cipher::Rc4 => EncryptionVersion::V2 {
            document: &doc,
            owner_password,
            user_password,
            key_length: 128,
            permissions,
        },
        Cipher::Aes128 => EncryptionVersion::V4 {
            document: &doc,
            encrypt_metadata: true,
            crypt_filters: filters(Arc::new(Aes128CryptFilter)),
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password,
            user_password,
            permissions,
        },
        Cipher::Aes256 => EncryptionVersion::V5 {
            encrypt_metadata: true,
            crypt_filters: filters(Arc::new(Aes256CryptFilter)),
            file_encryption_key: &[7; 32],
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password,
            user_password,
            permissions,
        },
    });
    doc.encrypt(&state.unwrap()).unwrap();
    // `lopdf` leaves out a stream it takes for a stale object stream, so tests misspell it.
    let mut file = bytes(doc);
    if let Some(at) = file.windows(6).position(|word| word == b"ObjStX") {
        file[at + 5] = b'm';
    }
    file
}

fn object_stream(content: Vec<u8>, first: i64) -> Stream {
    let mut stream = compressed(content);
    stream.dict.set("Type", name("ObjStX"));
    stream.dict.set("N", 1);
    stream.dict.set("First", first);
    stream
}

fn needs_a_password(file: &[u8]) {
    match extract_pages(file, "a.pdf") {
        Err(Error::Parse(error)) => {
            assert_eq!(error.kind, ParseErrorKind::Unsupported, "{error}");
            assert_eq!(error.message, ENCRYPTED_PDF);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_file_that_opens_without_a_password_is_read() {
    for cipher in CIPHERS {
        // The font is in an object stream, whose content is encrypted as a whole.
        let doc = document(plain(&[&show("F2", PROSE)]), |doc, fonts| {
            let font = "900 0 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
                 /Encoding /WinAnsiEncoding >>";
            doc.add_object(object_stream(font.into(), 6));
            fonts.set("F2", Object::Reference((900, 0)));
        });
        let file = locked(doc, cipher, "");
        let hidden = |text: &str| !file.windows(text.len()).any(|word| word == text.as_bytes());
        assert!(hidden("ordinary"), "{cipher:?}: the test file is encrypted");
        let pages = extract_pages(&file, "a.pdf").unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].contains(PROSE), "{cipher:?}: {pages:?}");
    }
}

#[test]
fn a_file_that_needs_a_password_is_refused() {
    for cipher in CIPHERS {
        let doc = document(plain(&[&show("F1", PROSE)]), |_, _| {});
        needs_a_password(&locked(doc, cipher, "secret"));
    }
}

#[test]
fn an_update_that_forgets_the_encryption_does_not_yield_noise() {
    let doc = document(plain(&[&show("F1", PROSE)]), |_, _| {});
    let mut file = locked(doc, Cipher::Aes128, "secret");
    let tail = String::from_utf8_lossy(&file[file.len() - 40..]).into_owned();
    let before: usize = tail
        .lines()
        .rev()
        .find_map(|line| line.parse().ok())
        .unwrap();
    let text = String::from_utf8_lossy(&file);
    let root = text[text.rfind("/Root ").unwrap() + 6..]
        .split('R')
        .next()
        .unwrap()
        .to_owned();
    let at = file.len();
    file.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 99 /Root {root}R /Prev {before} >>\n\
             startxref\n{at}\n%%EOF\n"
        )
        .as_bytes(),
    );
    needs_a_password(&file);
}

#[test]
fn encrypted_object_streams_are_measured_after_decryption() {
    let numbers = [b"9 0 [".to_vec(), b"0 ".repeat(9_000_000), b"]".to_vec()].concat();
    for heavy in [b" ".repeat(70_000_000), numbers] {
        let mut doc = document(plain(&[&show("F1", PROSE)]), |_, _| {});
        doc.add_object(object_stream(heavy, 4));
        too_big(&locked(doc, Cipher::Aes128, ""));
    }
}

#[test]
fn encrypted_pages_are_measured_after_decryption() {
    let prose = show("F1", PROSE);
    let mut contents = plain(&[&prose, b"", &prose]);
    contents[1] = compressed(b"q Q\n".repeat(25_000_000));
    let file = locked(document(contents, |_, _| {}), Cipher::Aes256, "");
    only_the_middle_page_is_lost(&extract_pages(&file, "a.pdf").unwrap());
}

#[test]
fn a_page_that_cannot_be_decrypted_costs_only_itself() {
    let prose = show("F1", PROSE);
    let doc = document(plain(&[&prose, &prose, &prose]), |_, _| {});
    let mut file = locked(doc, Cipher::Aes128, "");
    // One changed byte near the end breaks the padding of the second page.
    let ends = file.windows(10).enumerate();
    let mut ends = ends.filter(|(_, word)| *word == b"\nendstream");
    let last = ends.nth(1).unwrap().0 - 1;
    file[last] ^= 0x55;
    only_the_middle_page_is_lost(&extract_pages(&file, "a.pdf").unwrap());
}
