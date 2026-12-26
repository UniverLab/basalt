//! The embedding models Basamento downloads: each one's pinned files and how it runs.
//!
//! Every entry names a Hugging Face revision and the SHA-256 of each file in it, so a file
//! that changes upstream is refused rather than trusted. Ids are reserved: an own model
//! (`[embed.local.<name>]`) cannot take one of them.

use super::fetch::{Asset, MODEL, TOKENIZER};
use super::MODEL_ID;

/// How the token vectors of a text become one vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pooling {
    /// The mean of the unmasked token vectors.
    Mean,
    /// The vector of the first token.
    Cls,
}

impl Pooling {
    /// The name the configuration uses for this pooling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mean => "mean",
            Self::Cls => "cls",
        }
    }

    /// The pooling a configuration name stands for, or `None` for an unknown name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "mean" => Some(Self::Mean),
            "cls" => Some(Self::Cls),
            _ => None,
        }
    }
}

/// One model Basamento can download and run.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    /// The Hugging Face id, which is also the name in `basamento.toml`.
    pub id: &'static str,
    /// Licence of the model's weights, as the model card states it.
    pub licence: &'static str,
    /// Length of each vector the model returns.
    pub dimensions: usize,
    /// Longest input the model accepts, in tokens.
    pub max_tokens: usize,
    /// How token vectors become one vector.
    pub pooling: Pooling,
    /// Text put before each query; empty for none.
    pub query_prefix: &'static str,
    /// Text put before each passage; empty for none.
    pub passage_prefix: &'static str,
    /// The ONNX model file.
    pub model: Asset,
    /// The tokenizer file.
    pub tokenizer: Asset,
}

/// Every catalogue model. The first one is the default.
pub const CATALOGUE: &[Entry] = &[
    Entry {
        id: MODEL_ID,
        licence: "MIT",
        dimensions: 384,
        max_tokens: 512,
        pooling: Pooling::Mean,
        query_prefix: "query: ",
        passage_prefix: "passage: ",
        model: MODEL,
        tokenizer: TOKENIZER,
    },
    Entry {
        id: "intfloat/multilingual-e5-base",
        licence: "MIT",
        dimensions: 768,
        max_tokens: 512,
        pooling: Pooling::Mean,
        query_prefix: "query: ",
        passage_prefix: "passage: ",
        model: Asset {
            name: "model.onnx",
            url: "https://huggingface.co/intfloat/multilingual-e5-base/resolve/d128750597153bb5987e10b1c3493a34e5a4502a/onnx/model.onnx",
            file: "multilingual-e5-base.onnx",
            bytes: 1_110_059_084,
            sha256: "84a4d426f7e87a6bf5bf195f0bae2c4a7d15f675b23ca96f42fab8326d7a77aa",
        },
        tokenizer: Asset {
            name: "tokenizer.json",
            url: "https://huggingface.co/intfloat/multilingual-e5-base/resolve/d128750597153bb5987e10b1c3493a34e5a4502a/onnx/tokenizer.json",
            file: "multilingual-e5-base-tokenizer.json",
            bytes: 17_082_660,
            sha256: "62c24cdc13d4c9952d63718d6c9fa4c287974249e16b7ade6d5a85e7bbb75626",
        },
    },
    Entry {
        id: "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2",
        licence: "Apache-2.0",
        dimensions: 384,
        max_tokens: 128,
        pooling: Pooling::Mean,
        query_prefix: "",
        passage_prefix: "",
        model: Asset {
            name: "model.onnx",
            url: "https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2/resolve/e8f8c211226b894fcb81acc59f3b34ba3efd5f42/onnx/model.onnx",
            file: "paraphrase-multilingual-minilm-l12-v2.onnx",
            bytes: 470_301_610,
            sha256: "10f7a088420252b26caf819236ca2c9d2987afd0fc06fec7553b542a5655a05a",
        },
        tokenizer: Asset {
            name: "tokenizer.json",
            url: "https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2/resolve/e8f8c211226b894fcb81acc59f3b34ba3efd5f42/tokenizer.json",
            file: "paraphrase-multilingual-minilm-l12-v2-tokenizer.json",
            bytes: 9_081_518,
            sha256: "2c3387be76557bd40970cec13153b3bbf80407865484b209e655e5e4729076b8",
        },
    },
];

/// The catalogue entry with this id, if there is one.
#[must_use]
pub fn find(id: &str) -> Option<&'static Entry> {
    CATALOGUE.iter().find(|entry| entry.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_hex_sha256(text: &str) -> bool {
        text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
    }

    #[test]
    fn the_default_entry_is_the_e5_small_model_unchanged() {
        let first = CATALOGUE.first().expect("the catalogue is not empty");
        assert_eq!(first.id, MODEL_ID);
        assert_eq!(first.model.file, MODEL.file);
        assert_eq!(first.tokenizer.file, TOKENIZER.file);
        assert_eq!((first.dimensions, first.max_tokens), (384, 512));
        assert_eq!(first.pooling, Pooling::Mean);
        assert_eq!(
            (first.query_prefix, first.passage_prefix),
            ("query: ", "passage: ")
        );
    }

    #[test]
    fn every_entry_pins_a_revision_and_hashes_of_its_two_files() {
        for entry in CATALOGUE {
            for asset in [entry.model, entry.tokenizer] {
                assert!(
                    asset.url.starts_with("https://huggingface.co/"),
                    "{}",
                    entry.id
                );
                assert!(asset.url.contains("/resolve/"), "{}", entry.id);
                assert!(asset.bytes > 0, "{} {}", entry.id, asset.name);
                assert!(is_hex_sha256(asset.sha256), "{} {}", entry.id, asset.name);
            }
            assert!(
                entry.model.url.ends_with("/onnx/model.onnx"),
                "{}",
                entry.id
            );
            assert!(
                entry.tokenizer.url.ends_with("/tokenizer.json"),
                "{}",
                entry.id
            );
            assert!(entry.dimensions > 0 && entry.max_tokens > 0);
        }
    }

    #[test]
    fn every_entry_has_its_own_file_names() {
        let mut names: Vec<&str> = CATALOGUE
            .iter()
            .flat_map(|entry| [entry.model.file, entry.tokenizer.file])
            .collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "two files would share one stored name");
    }

    #[test]
    fn the_catalogue_lists_the_three_pinned_models() {
        let ids: Vec<&str> = CATALOGUE.iter().map(|entry| entry.id).collect();
        assert_eq!(
            ids,
            [
                "intfloat/multilingual-e5-small",
                "intfloat/multilingual-e5-base",
                "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2",
            ]
        );
        let base = find("intfloat/multilingual-e5-base").expect("listed");
        assert_eq!((base.dimensions, base.licence), (768, "MIT"));
        let minilm =
            find("sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2").expect("listed");
        assert_eq!((minilm.max_tokens, minilm.licence), (128, "Apache-2.0"));
        assert!(minilm.query_prefix.is_empty() && minilm.passage_prefix.is_empty());
        assert!(find("someone/other-model").is_none());
    }

    #[test]
    fn pooling_names_round_trip() {
        assert_eq!(Pooling::parse("cls"), Some(Pooling::Cls));
        assert_eq!(Pooling::Mean.as_str(), "mean");
        assert_eq!(Pooling::parse("max"), None);
    }
}
