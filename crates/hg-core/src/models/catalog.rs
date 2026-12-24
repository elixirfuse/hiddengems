//! The model catalog (08-models HF map / roadmap "Open-Source Model Catalog"): the model
//! sets `hgem models` knows about, whether or not they are installed. Entries with pinned
//! [`RemoteFile`]s are downloadable (`hgem models download <id>` checks each
//! file against its pinned SHA-256); entries without pins are listed for visibility only —
//! their upstream files move, so there is nothing stable to verify.
//!
//! The generation tiers mirror `generation::preflight::TIERS` (hg-providers); they are
//! restated here as static data so hg-core stays free of provider dependencies.

use super::{
    COREML_COMMIT, COREML_MODEL_NAME, LOCAL_MODEL_NAME, ONNX_COMMIT, RemoteFile, VISION_MODEL_NAME,
    embeddinggemma2_coreml, embeddinggemma2_onnx, embeddinggemma2_vision,
};

/// One known model set: identity (`id` == the directory slug under the models dir),
/// what it is for, and the files a download fetches. Owns its strings so callers can
/// construct entries (tests, custom catalogs) without leaking statics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelEntry {
    /// Catalog id and directory name under the models dir, e.g.
    /// `embeddinggemma-2-onnx`.
    pub id: String,
    /// The ref shown and recorded for the set: the main repo's commit when the files are
    /// pinned. Downloads use each file's own [`RemoteFile::commit`].
    pub revision: String,
    /// `embedding` / `generation` / `audio` (08-models roles).
    pub role: String,
    /// One-line description shown by `hgem models list`.
    pub description: String,
    /// The pinned remote files. Empty = nothing pinned for download yet (the entry is
    /// still listed, and removal / gc still work on its directory).
    pub files: Vec<RemoteFile>,
}

impl ModelEntry {
    /// A catalog-shaped entry from static parts.
    pub fn new(
        id: &'static str,
        revision: &'static str,
        role: &'static str,
        description: &'static str,
        files: Vec<RemoteFile>,
    ) -> Self {
        Self {
            id: id.to_owned(),
            revision: revision.to_owned(),
            role: role.to_owned(),
            description: description.to_owned(),
            files,
        }
    }

    /// Whether `hgem models download <id>` can fetch this set.
    pub fn downloadable(&self) -> bool {
        !self.files.is_empty()
    }
}

/// The answer model a new user gets: the largest that a laptop runs well.
pub const ANSWER_MODEL_NAME: &str = "gemma-3-4b-it-gguf";
/// Finds speech in a recording. Needed even when another computer transcribes it.
pub const VAD_MODEL_NAME: &str = "silero-vad";
/// Turns speech into text.
pub const PARAKEET_MODEL_NAME: &str = "parakeet";
/// Says who spoke, after a meeting.
pub const SPEAKERS_MODEL_NAME: &str = "speakers";
/// Turns speech into text in the languages Parakeet does not know.
pub const WHISPER_MODEL_NAME: &str = "whisper";

const GEMMA_4_12B_COMMIT: &str = "fc034cfff751157913579611efad8462ac1be606";
const GEMMA_3_1B_COMMIT: &str = "f0b45be0aac41bd6a100a4b5734cad5f67255bfb";
const GEMMA_3_4B_COMMIT: &str = "5a3566e716d80f709ed7b79817eaf7733d2a1fce";
const VAD_COMMIT: &str = "e71cae966052b992a7eca6b17738916ce0eca4ec";
const PARAKEET_COMMIT: &str = "1024c48eabd5238be40858ec784ddd2c67ab0a5a";
const TURNS_COMMIT: &str = "6dc29320cd91b7f89552bd27cf2042faebc65f70";
const FINGERPRINT_COMMIT: &str = "f0c48c298fd835726c27956a5d617bad7115627e";
const WHISPER_COMMIT: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

/// The known model sets, catalog order (embedding first, then generation tiers
/// largest-first like the roadmap table).
pub fn catalog() -> Vec<ModelEntry> {
    vec![
        ModelEntry::new(
            LOCAL_MODEL_NAME,
            ONNX_COMMIT,
            "embedding",
            "EmbeddingGemma 2 ONNX, 768-d text embeddings (onnx-community/embeddinggemma-2-ONNX + google/embeddinggemma-2 tokenizer.model)",
            embeddinggemma2_onnx(),
        ),
        ModelEntry::new(
            VISION_MODEL_NAME,
            ONNX_COMMIT,
            "embedding",
            "Vision encoder of EmbeddingGemma 2 (onnx-community/embeddinggemma-2-ONNX); makes photos and scanned pages searchable by what they show, beside the ONNX set",
            embeddinggemma2_vision(),
        ),
        ModelEntry::new(
            COREML_MODEL_NAME,
            COREML_COMMIT,
            "embedding",
            "EmbeddingGemma 2 for the Apple Neural Engine (FluidInference/embeddinggemma-2-coreml); speeds up search in the desktop app on Apple silicon with macOS 15, beside the ONNX set",
            embeddinggemma2_coreml(),
        ),
        ModelEntry::new(
            "gemma-4-12b-it-gguf",
            GEMMA_4_12B_COMMIT,
            "generation",
            "Gemma 4 12B Q4_K_M GGUF, 7.1 GB (unsloth/gemma-4-12b-it-GGUF); better answers of `hgem ask`, for computers with 16 GB of memory or more",
            vec![RemoteFile {
                repo: "unsloth/gemma-4-12b-it-GGUF",
                commit: GEMMA_4_12B_COMMIT,
                path: "gemma-4-12b-it-Q4_K_M.gguf",
                local: "model.gguf",
                size: 7_121_861_440,
                sha256: "0a270ec9fe6b34f4a0d33992b6135117b484ebc4766ab76b51d4ae8c457e4c42",
            }],
        ),
        ModelEntry::new(
            ANSWER_MODEL_NAME,
            GEMMA_3_4B_COMMIT,
            "generation",
            "Gemma 3 4B Q4_K_M GGUF, 2.5 GB (unsloth/gemma-3-4b-it-GGUF); writes the answers of `hgem ask`",
            vec![RemoteFile {
                repo: "unsloth/gemma-3-4b-it-GGUF",
                commit: GEMMA_3_4B_COMMIT,
                path: "gemma-3-4b-it-Q4_K_M.gguf",
                local: "model.gguf",
                size: 2_489_894_016,
                sha256: "04a43a22e8d2003deda5acc262f68ec1005fa76c735a9962a8c77042a74a7d19",
            }],
        ),
        ModelEntry::new(
            "gemma-3-1b-it-gguf",
            GEMMA_3_1B_COMMIT,
            "generation",
            "Gemma 3 1B Q4_K_M GGUF, 0.8 GB (unsloth/gemma-3-1b-it-GGUF); simple answers of `hgem ask`, for computers with little memory",
            vec![RemoteFile {
                repo: "unsloth/gemma-3-1b-it-GGUF",
                commit: GEMMA_3_1B_COMMIT,
                path: "gemma-3-1b-it-Q4_K_M.gguf",
                local: "model.gguf",
                size: 806_058_272,
                sha256: "8270790f3ab69fdfe860b7b64008d9a19986d8df7e407bb018184caa08798ebd",
            }],
        ),
        ModelEntry::new(
            VAD_MODEL_NAME,
            VAD_COMMIT,
            "audio",
            "Silero VAD v5 ONNX (onnx-community/silero-vad); finds speech in a recording",
            vec![RemoteFile {
                repo: "onnx-community/silero-vad",
                commit: VAD_COMMIT,
                path: "onnx/model.onnx",
                local: "silero_vad.onnx",
                size: 2_243_022,
                sha256: "a4a068cd6cf1ea8355b84327595838ca748ec29a25bc91fc82e6c299ccdc5808",
            }],
        ),
        ModelEntry::new(
            PARAKEET_MODEL_NAME,
            PARAKEET_COMMIT,
            "audio",
            "Parakeet Ultra int8 ONNX, 25 European languages (Olicorne/parakeet-tdt-0.6b-v3-ultra-onnx, from moondream/parakeet-ultra, CC-BY-4.0); turns speech into text with the time of each word",
            parakeet(),
        ),
        ModelEntry::new(
            SPEAKERS_MODEL_NAME,
            TURNS_COMMIT,
            "audio",
            "NVIDIA Nemotron-3-Diarization ONNX (altunenes/parakeet-rs, OpenMDW-1.1) says who speaks when, up to 8 voices; WeSpeaker ResNet34-LM ONNX (Wespeaker/wespeaker-voxceleb-resnet34-LM, CC-BY-4.0) recognizes a voice in the next meeting",
            vec![
                RemoteFile {
                    repo: "altunenes/parakeet-rs",
                    commit: TURNS_COMMIT,
                    path: "nemotron-3-diarization/nemotron3_diar_v3.onnx",
                    local: "nemotron3_diar_v3.onnx",
                    size: 402_167_515,
                    sha256: "c32d6056f1ca52bdd50a74e1e7c66d91e5147bc29f19ffa4c39cbe5452397d15",
                },
                RemoteFile {
                    repo: "Wespeaker/wespeaker-voxceleb-resnet34-LM",
                    commit: FINGERPRINT_COMMIT,
                    path: "voxceleb_resnet34_LM.onnx",
                    local: "voxceleb_resnet34_LM.onnx",
                    size: 26_530_309,
                    sha256: "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068",
                },
            ],
        ),
        ModelEntry::new(
            WHISPER_MODEL_NAME,
            WHISPER_COMMIT,
            "audio",
            "Whisper small q5_1, multilingual (ggerganov/whisper.cpp); turns speech into text",
            vec![RemoteFile {
                repo: "ggerganov/whisper.cpp",
                commit: WHISPER_COMMIT,
                path: "ggml-small-q5_1.bin",
                local: "ggml-small-q5_1.bin",
                size: 190_085_487,
                sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
            }],
        ),
    ]
}

fn parakeet() -> Vec<RemoteFile> {
    let file = |path, local, size, sha256| RemoteFile {
        repo: "Olicorne/parakeet-tdt-0.6b-v3-ultra-onnx",
        commit: PARAKEET_COMMIT,
        path,
        local,
        size,
        sha256,
    };
    vec![
        file(
            "int8/encoder-model.int8.onnx",
            "encoder-model.int8.onnx",
            649_431_593,
            "714047d70be4b612dce02e0ab2f9e0d6552f78adc421f408d154070796bc2dcf",
        ),
        file(
            "int8/decoder_joint-model.int8.onnx",
            "decoder_joint-model.int8.onnx",
            18_203_490,
            "667ffde2242a560923cba6bc7f69ef03d736f8a36ca9588f2e6f9fa818cf2fc1",
        ),
        file(
            "vocab.txt",
            "vocab.txt",
            93_939,
            "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
        ),
    ]
}

/// The catalog entry with `id`, if one exists.
pub fn entry(id: &str) -> Option<ModelEntry> {
    catalog().into_iter().find(|candidate| candidate.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_pins_one_model_for_each_job() {
        let catalog = catalog();
        let embedding = catalog
            .iter()
            .find(|entry| entry.id == LOCAL_MODEL_NAME)
            .unwrap();
        assert!(embedding.downloadable());
        assert_eq!(embedding.files.len(), 3);
        assert_eq!(embedding.revision, embedding.files[0].commit);
        let total: u64 = embedding.files.iter().map(|file| file.size).sum();
        assert_eq!(total, 421_421 + 1_084_170_240 + 4_689_013);

        let tiers: Vec<_> = catalog
            .iter()
            .filter(|entry| entry.role == "generation")
            .collect();
        assert_eq!(
            tiers
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            [
                "gemma-4-12b-it-gguf",
                "gemma-3-4b-it-gguf",
                "gemma-3-1b-it-gguf"
            ]
        );
        let pinned = |id: &str| entry(id).unwrap().downloadable();
        assert!(pinned(ANSWER_MODEL_NAME) && pinned(VAD_MODEL_NAME) && pinned(WHISPER_MODEL_NAME));
        assert!(pinned(PARAKEET_MODEL_NAME) && pinned(SPEAKERS_MODEL_NAME));
        assert!(catalog.iter().all(|entry| entry.downloadable()));
    }

    #[test]
    fn every_catalog_file_is_pinned_to_a_commit_and_a_hash() {
        let hex = |text: &str, len: usize| {
            text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        };
        for file in catalog().iter().flat_map(|entry| &entry.files) {
            assert!(hex(file.commit, 40), "{file:?}: a branch can move");
            assert!(hex(file.sha256, 64), "{file:?}");
            assert!(file.size > 0, "{file:?}");
            // Joined under the models dir, so it must not climb out of it.
            let ordinary = |part: &str| !matches!(part, "" | "." | "..") && !part.contains('\\');
            assert!(file.local.split('/').all(ordinary), "{file:?}");
        }
    }

    #[test]
    fn entry_lookup_is_exact() {
        assert!(entry("gemma-3-1b-it-gguf").is_some());
        assert!(entry("nope").is_none());
    }
}
