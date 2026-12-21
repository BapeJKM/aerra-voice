//! Dictionary hints for sherpa-onnx transducer models.
//!
//! Whisper reads the user's dictionary as an initial prompt. Transducer models take the same
//! terms as per-stream hotwords during modified beam search. The models ship no BPE model, so
//! each term is pretokenized here: every word gets the U+2581 word-start marker and is split
//! into the longest pieces found in the model's `tokens.txt`. A term that cannot be split is
//! skipped; hints never make recognition fail.
#![cfg_attr(not(feature = "parakeet"), allow(dead_code))]

use std::collections::HashSet;

const WORD_START: char = '\u{2581}';

/// Most terms handed to one stream; the worker already sends at most this many.
pub(super) const MAX_TERMS: usize = 32;

/// Hotword boost per model, measured on FLEURS clips (see `docs/hotwords.md`), or `None` when
/// the model decodes too slowly with hotwords. GigaAM needs the patched sherpa-onnx that the
/// Windows installer ships (`sherpa/README.md`); upstream is 3-4 times slower with any hint.
pub(super) fn score(model: &str) -> Option<f32> {
    match model {
        super::GIGAAM_ID => cfg!(windows).then_some(1.5),
        _ => Some(1.5),
    }
}

/// Beam width. On GigaAM two paths were both faster and slightly more accurate than four; the
/// other models were measured with four.
pub(super) fn paths(model: &str) -> i32 {
    if model == super::GIGAAM_ID { 2 } else { 4 }
}

/// Dictionary terms as the model should get them. GigaAM gets single words: after the first word
/// of an unfinished phrase it kept the phrase's boost by skipping the speech that followed
/// ("Ottoman Empire" in the dictionary, "Ottoman's early decades..." reduced to "Ottoman").
pub(super) fn terms(model: &str, dictionary: &[String]) -> Vec<String> {
    if model != super::GIGAAM_ID {
        return dictionary.to_vec();
    }
    let mut words: Vec<String> = Vec::new();
    for word in dictionary.iter().flat_map(|term| term.split_whitespace()) {
        if !words.iter().any(|known| known == word) {
            words.push(word.to_owned());
        }
    }
    words
}

pub(super) struct Vocabulary(HashSet<String>);

impl Vocabulary {
    /// Reads `tokens.txt` (`<token> <id>` per line). Special tokens such as `<unk>` are left
    /// out so a term can never select them.
    pub(super) fn parse(tokens: &str) -> Self {
        Self(
            tokens
                .lines()
                .filter_map(|line| line.rsplit_once(' ').map(|(token, _)| token))
                .filter(|token| !token.is_empty() && !(token.starts_with('<') && token.ends_with('>')))
                .map(str::to_owned)
                .collect(),
        )
    }

    pub(super) fn load(path: &std::path::Path) -> Self {
        Self::parse(&std::fs::read_to_string(path).unwrap_or_default())
    }

    /// Splits one term into model tokens, or `None` when any piece is missing.
    pub(super) fn tokenize(&self, term: &str) -> Option<Vec<&str>> {
        let mut out = Vec::new();
        for word in term.split_whitespace() {
            let word = format!("{WORD_START}{word}");
            let mut rest = word.as_str();
            while !rest.is_empty() {
                let piece = rest
                    .char_indices()
                    .map(|(index, c)| index + c.len_utf8())
                    .rev()
                    .find_map(|end| self.0.get(&rest[..end]))?;
                // The hotword parser reads `:score` and `#phrase` fields by their first character.
                if piece.starts_with([':', '#']) {
                    return None;
                }
                out.push(piece.as_str());
                rest = &rest[piece.len()..];
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// One hotword line per term that tokenizes, in the order given.
    pub(super) fn hotwords(&self, terms: &[String]) -> String {
        terms
            .iter()
            .take(MAX_TERMS)
            .filter_map(|term| self.tokenize(term))
            .map(|tokens| tokens.join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocabulary() -> Vocabulary {
        Vocabulary::parse(
            "<unk> 0\n<|nospeech|> 1\n\u{2581} 2\n\u{2581}Ae 3\nrra 4\n\u{2581}Aer 5\nr 6\na 7\n\
             \u{2581}New 8\n\u{2581}York 9\n\u{2581}Ки 10\nїв 11\n:x 12\n\u{2581}C 13\n",
        )
    }

    #[test]
    fn tokenizer_takes_the_longest_known_piece() {
        let v = vocabulary();
        assert_eq!(v.tokenize("Aerra"), Some(vec!["\u{2581}Aer", "r", "a"]));
        assert_eq!(v.tokenize("Київ"), Some(vec!["\u{2581}Ки", "їв"]));
        assert_eq!(v.tokenize(" New   York "), Some(vec!["\u{2581}New", "\u{2581}York"]));
    }

    #[test]
    fn terms_that_cannot_be_tokenized_are_skipped() {
        let v = vocabulary();
        assert_eq!(v.tokenize("Zed"), None);
        assert_eq!(v.tokenize("New Zed"), None);
        assert_eq!(v.tokenize("<unk>"), None);
        assert_eq!(v.tokenize("C:x"), None);
        assert_eq!(v.tokenize("  "), None);
        let terms = ["Zed", "Aerra", "", "C:x", "New York", "a\0b"].map(String::from);
        assert_eq!(
            v.hotwords(&terms),
            "\u{2581}Aer r a\n\u{2581}New \u{2581}York"
        );
    }

    #[test]
    fn gigaam_gets_separate_words_instead_of_phrases() {
        let dictionary = ["Aerra", "Aerra AI", "New York"].map(String::from);
        assert_eq!(terms(super::super::GIGAAM_ID, &dictionary), ["Aerra", "AI", "New", "York"]);
        assert_eq!(terms(super::super::PARAKEET_ULTRA_ID, &dictionary), dictionary);
    }

    #[test]
    fn hotwords_are_capped() {
        let v = vocabulary();
        let terms = vec!["York".to_owned(); MAX_TERMS + 5];
        assert_eq!(v.hotwords(&terms).lines().count(), MAX_TERMS);
        assert_eq!(v.hotwords(&[]), "");
    }

    #[test]
    fn gigaam_takes_hotwords_only_with_the_patched_runtime() {
        assert_eq!(score(super::super::GIGAAM_ID), cfg!(windows).then_some(1.5));
        assert_eq!(score(super::super::PARAKEET_ULTRA_ID), Some(1.5));
        assert_eq!(score(super::super::PARAKEET_PSY2_ID), Some(1.5));
    }
}
