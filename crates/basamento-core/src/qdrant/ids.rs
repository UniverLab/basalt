//! Identifiers and sparse vectors. Point ids are 63-bit hashes (Qdrant takes unsigned 64-bit
//! ids); words become 32-bit term ids with their counts. Tokens are folded the way the SQLite
//! word index folds them: lower case, accents removed.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A point id: the first 63 bits of the SHA-256 of `parts`, each part length-prefixed.
#[must_use]
pub fn id_of(parts: &[&str]) -> i64 {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.len().to_le_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let bytes: [u8; 8] = digest
        .as_slice()
        .get(..8)
        .and_then(|head| <[u8; 8]>::try_from(head).ok())
        .unwrap_or([0; 8]);
    i64::try_from(u64::from_be_bytes(bytes) >> 1).unwrap_or(0)
}

/// A new random id for one write: hex, 32 characters.
#[must_use]
pub fn new_generation() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let digest = Sha256::digest(format!("{nanos}:{}:{count}", std::process::id()).as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// A letter with its accent removed, for the common Latin letters; others are kept.
fn strip_accent(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        other => other,
    }
}

/// The folded words of `text`: runs of letters and digits, lower case, without accents.
#[must_use]
pub fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| {
            word.chars()
                .flat_map(char::to_lowercase)
                .map(strip_accent)
                .collect()
        })
        .collect()
}

/// Whether `text` holds every one of `terms`, folded the same way as [`tokens`]. Terms that
/// are already folded words, as [`tokens`] returns them, are compared as they are.
#[must_use]
pub fn has_all_terms(text: &str, terms: &[String]) -> bool {
    let words = tokens(text);
    terms.iter().all(|term| words.contains(term))
}

/// The 32-bit term id of a folded word: the first four bytes of its SHA-256.
#[must_use]
pub fn term_id(token: &str) -> u32 {
    let digest = Sha256::digest(token.as_bytes());
    digest
        .as_slice()
        .get(..4)
        .and_then(|head| <[u8; 4]>::try_from(head).ok())
        .map_or(0, u32::from_be_bytes)
}

/// The sparse vector of `text`: term ids in increasing order, each with its count of words.
#[must_use]
pub fn sparse_of(text: &str) -> (Vec<u32>, Vec<f32>) {
    let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
    for token in tokens(text) {
        *counts.entry(term_id(&token)).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(term, count)| (term, count as f32))
        .unzip()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_folded_and_split_like_the_word_index() {
        assert_eq!(
            tokens("Calibración, ÑANDÚ 2"),
            vec!["calibracion", "nandu", "2"]
        );
        assert!(tokens(" -- ").is_empty());
    }

    #[test]
    fn a_passage_holds_every_term_once_both_are_folded() {
        let terms = tokens("Calibración alfa");
        assert!(has_all_terms("alfa, CALIBRACION", &terms));
        assert!(!has_all_terms("calibracion", &terms));
        assert!(has_all_terms("anything", &[]));
    }

    #[test]
    fn a_word_and_its_accented_form_share_a_term() {
        assert_eq!(sparse_of("calibración"), sparse_of("CALIBRACION"));
        let (terms, counts) = sparse_of("pan pan vino");
        assert_eq!(terms.len(), 2);
        assert!(counts.contains(&2.0));
    }

    #[test]
    fn ids_are_stable_and_fit_a_signed_word() {
        assert_eq!(id_of(&["a", "b"]), id_of(&["a", "b"]));
        assert_ne!(id_of(&["a", "b"]), id_of(&["ab"]));
        assert!(id_of(&["x"]) >= 0);
        assert_ne!(new_generation(), new_generation());
    }
}
