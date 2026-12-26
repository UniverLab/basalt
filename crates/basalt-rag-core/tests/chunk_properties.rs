//! Property checks of the splitter for every strategy: nothing of the document is lost, no
//! passage exceeds the limit, and the same input gives the same passages.

use basalt_rag_core::chunk::{Chars, Splitter};
use basalt_rag_core::contract::{Chunker, Content, Cut, Measure, Strategy};
use basalt_rag_core::plan::Limits;

static CHARS: Chars = Chars;

/// A small xorshift generator, so the cases are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const WORDS: &[&str] = &["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta"];

/// A document of sections, paragraphs and sentences made from `rng`.
fn document(rng: &mut Rng) -> String {
    let mut text = String::new();
    for section in 0..rng.below(4) + 1 {
        if section > 0 {
            text.push_str(&format!("\n\n## Section {section}\n\n"));
        }
        for _ in 0..rng.below(4) + 1 {
            let words = rng.below(30) + 1;
            for w in 0..words {
                let pick = usize::try_from(rng.below(7)).unwrap_or(0);
                let word = WORDS.get(pick).copied().unwrap_or("alpha");
                text.push_str(word);
                if w + 1 < words && rng.below(9) == 0 {
                    text.push_str(". ");
                } else {
                    text.push(' ');
                }
            }
            text.push_str("\n\n");
        }
    }
    text
}

fn cut(strategy: Strategy, max: usize, overlap: usize) -> Cut<'static> {
    Cut {
        limits: Limits {
            max_chars: max,
            overlap_chars: overlap,
        },
        strategy,
        threshold: 0.9,
        measure: &CHARS,
        sentence_vectors: None,
        parent_max: None,
        context: false,
        model: None,
    }
}

/// A measure that is not characters: whitespace-separated pieces, standing in for tokens.
struct Pieces;

impl Measure for Pieces {
    fn size(&self, text: &str) -> basalt_rag_core::Result<usize> {
        Ok(text.split_whitespace().count())
    }
}

static PIECES: Pieces = Pieces;

/// The characters of a text without white space: what the passages must give back in order.
/// A line over the limit is cut inside a word, so whole words are not compared.
fn visible(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A fixed vector per sentence, so `semantic` has something to cut with.
fn vectors_for(text: &str) -> Vec<Vec<f32>> {
    let sentences = basalt_rag_core::chunk::sentence_texts(text, true).unwrap_or_default();
    sentences
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let angle = [0.0_f32, 1.1, 2.2].get(i % 3).copied().unwrap_or(0.0);
            vec![angle.cos(), angle.sin(), 0.2]
        })
        .collect()
}

#[test]
fn every_strategy_keeps_all_words_in_order_and_respects_the_limit() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..40 {
        let text = document(&mut rng);
        let max = 40 + (case * 13) % 200;
        let overlap = 0;
        for strategy in [
            Strategy::Markdown,
            Strategy::Recursive,
            Strategy::Fixed,
            Strategy::Semantic,
        ] {
            let vectors = vectors_for(&text);
            for measure in [&CHARS as &dyn Measure, &PIECES as &dyn Measure] {
                let mut settings = cut(strategy, max, overlap);
                settings.measure = measure;
                if strategy == Strategy::Semantic {
                    settings.sentence_vectors = Some(&vectors);
                }
                let content = Content::Text {
                    markdown: true,
                    text: text.clone(),
                    fields: Vec::new(),
                    fields_ok: true,
                };
                let passages = Splitter.chunk(&content, &settings).unwrap();
                assert!(passages
                    .iter()
                    .all(|p| measure.size(&p.text).is_ok_and(|n| n <= max)));
                let joined: String = passages.iter().map(|p| visible(&p.text)).collect();
                assert_eq!(joined, visible(&text), "case {case} strategy {strategy:?}");
            }
        }
    }
}

#[test]
fn the_same_input_gives_the_same_passages() {
    let mut rng = Rng(42);
    let text = document(&mut rng);
    let vectors = vectors_for(&text);
    for strategy in [Strategy::Fixed, Strategy::Semantic, Strategy::Recursive] {
        let mut settings = cut(strategy, 120, 30);
        if strategy == Strategy::Semantic {
            settings.sentence_vectors = Some(&vectors);
        }
        let content = Content::Text {
            markdown: true,
            text: text.clone(),
            fields: Vec::new(),
            fields_ok: true,
        };
        let first = Splitter.chunk(&content, &settings).unwrap();
        let second = Splitter.chunk(&content, &settings).unwrap();
        assert_eq!(first, second);
    }
}
