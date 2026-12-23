//! Whole words with their frequency, the positive evidence an edit needs.
//! Built by bench/layout_lexicon.py from FrequencyWords, see data/layout-NOTICE.txt.
//! Read-only, searched in place: no allocation per lookup, nothing learned at runtime.
use std::sync::OnceLock;

const LONGEST: usize = 24;

pub(super) struct Lexicon {
    pub lang: &'static str,
    alphabet: Vec<char>,
    offsets: Vec<u32>,
    blocks: &'static [u8],
}

fn all() -> &'static [Lexicon] {
    static ALL: OnceLock<Vec<Lexicon>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut bytes = &include_bytes!("../../../data/layout-words.bin")[..];
        let mut all = Vec::new();
        let u32_at = |b: &[u8], i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
        while !bytes.is_empty() {
            let lang = std::str::from_utf8(&bytes[..2]).unwrap();
            let letters = bytes[2] as usize;
            let alphabet = bytes[3..3 + 2 * letters]
                .chunks(2)
                .map(|c| char::from_u32(u16::from_be_bytes([c[0], c[1]]) as u32).unwrap())
                .collect();
            let mut at = 3 + 2 * letters;
            let count = u32_at(bytes, at) as usize;
            at += 4;
            let offsets = (0..count).map(|i| u32_at(bytes, at + 4 * i)).collect();
            at += 4 * count;
            let size = u32_at(bytes, at) as usize;
            at += 4;
            all.push(Lexicon {
                lang,
                alphabet,
                offsets,
                blocks: &bytes[at..at + size],
            });
            bytes = &bytes[at + size..];
        }
        all
    })
}

pub(super) fn lexicon(lang: &str) -> Option<&'static Lexicon> {
    all().iter().find(|l| l.lang == lang)
}

/// Letter codes of a lowercase word, on the stack.
#[derive(Clone, Copy)]
struct Key {
    codes: [u8; LONGEST + 1],
    len: usize,
}

impl Key {
    fn as_slice(&self) -> &[u8] {
        &self.codes[..self.len]
    }
}

impl Lexicon {
    fn key(&self, word: &str) -> Option<Key> {
        let mut key = Key {
            codes: [0; LONGEST + 1],
            len: 0,
        };
        for c in word.chars().flat_map(char::to_lowercase) {
            if key.len == LONGEST {
                return None;
            }
            let code = self.alphabet.iter().position(|&a| a == c)?;
            key.codes[key.len] = code as u8 + 1;
            key.len += 1;
        }
        (key.len > 0).then_some(key)
    }

    /// Calls `visit` with each word from the start of `block` on, in order, until it returns false.
    fn walk(&self, mut block: usize, mut visit: impl FnMut(&[u8], u8) -> bool) {
        let mut word = [0u8; LONGEST];
        while block < self.offsets.len() {
            let mut at = self.offsets[block] as usize;
            let end = self
                .offsets
                .get(block + 1)
                .map_or(self.blocks.len(), |&o| o as usize);
            while at < end {
                let (shared, rest) = (self.blocks[at] as usize, self.blocks[at + 1] as usize);
                word[shared..shared + rest].copy_from_slice(&self.blocks[at + 2..at + 2 + rest]);
                let zipf = self.blocks[at + 2 + rest];
                at += 3 + rest;
                if !visit(&word[..shared + rest], zipf) {
                    return;
                }
            }
            block += 1;
        }
    }

    /// The last block whose first word is not after `key`.
    fn block(&self, key: &[u8]) -> usize {
        let head = |b: usize| {
            let at = self.offsets[b] as usize;
            &self.blocks[at + 2..at + 2 + self.blocks[at + 1] as usize]
        };
        let (mut low, mut high) = (0, self.offsets.len());
        while low < high {
            let middle = (low + high) / 2;
            if head(middle) <= key {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low.saturating_sub(1)
    }

    fn find(&self, key: &[u8]) -> Option<u8> {
        let mut found = None;
        self.walk(self.block(key), |word, zipf| {
            if word == key {
                found = Some(zipf);
            }
            word < key
        });
        found
    }

    /// Zipf frequency of a word: log10 of its occurrences per billion words.
    pub fn zipf(&self, word: &str) -> Option<f32> {
        let key = self.key(word)?;
        self.find(key.as_slice()).map(|z| z as f32 / 20.0)
    }

    /// Whether a longer word starts with `word`: then it may be unfinished.
    pub fn extends(&self, word: &str) -> bool {
        let Some(key) = self.key(word) else {
            return false;
        };
        let key = key.as_slice();
        let mut longer = false;
        self.walk(self.block(key), |word, _| {
            if word <= key {
                return true;
            }
            longer = word.starts_with(key);
            false
        });
        longer
    }

    /// The most frequent word one typo away from `word` (a letter missing, added,
    /// replaced or two neighbours swapped), as its Zipf frequency. The word itself
    /// does not count.
    pub fn near(&self, word: &str) -> Option<f32> {
        let key = self.key(word)?;
        let n = key.len;
        let letters = self.alphabet.len() as u8;
        let mut best: Option<u8> = None;
        let mut try_key = |k: &Key| {
            if let Some(z) = self.find(k.as_slice()) {
                best = Some(best.map_or(z, |b| b.max(z)));
            }
        };
        let mut k = key;
        for i in 0..n {
            // A letter missing.
            if n > 1 {
                let mut d = Key {
                    codes: [0; LONGEST + 1],
                    len: n - 1,
                };
                d.codes[..i].copy_from_slice(&key.codes[..i]);
                d.codes[i..n - 1].copy_from_slice(&key.codes[i + 1..n]);
                try_key(&d);
            }
            // Two neighbours swapped.
            if i + 1 < n && key.codes[i] != key.codes[i + 1] {
                k.codes.swap(i, i + 1);
                try_key(&k);
                k.codes.swap(i, i + 1);
            }
            // A letter replaced.
            for c in 1..=letters {
                if c != key.codes[i] {
                    k.codes[i] = c;
                    try_key(&k);
                }
            }
            k.codes[i] = key.codes[i];
        }
        // A letter added.
        if n < LONGEST {
            for i in 0..=n {
                let mut a = Key {
                    codes: [0; LONGEST + 1],
                    len: n + 1,
                };
                a.codes[..i].copy_from_slice(&key.codes[..i]);
                a.codes[i + 1..=n].copy_from_slice(&key.codes[i..n]);
                for c in 1..=letters {
                    a.codes[i] = c;
                    try_key(&a);
                }
            }
        }
        best.map(|z| z as f32 / 20.0)
    }
}

#[cfg(test)]
impl Lexicon {
    /// Every word with its Zipf frequency, in order.
    pub fn each(&self, mut visit: impl FnMut(&str, f32)) {
        self.walk(0, |word, zipf| {
            let text: String = word
                .iter()
                .map(|&c| self.alphabet[c as usize - 1])
                .collect();
            visit(&text, zipf as f32 / 20.0);
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_frequencies_typos_and_prefixes() {
        let (en, ru, uk) = (
            lexicon("en").unwrap(),
            lexicon("ru").unwrap(),
            lexicon("uk").unwrap(),
        );
        for l in all() {
            assert!(l.offsets.is_sorted());
        }
        assert!(en.zipf("you").unwrap() > 7.0);
        assert!(en.zipf("You").unwrap() > 7.0);
        assert!(en.zipf("fluffy").is_some());
        assert_eq!(en.zipf("flufy"), None);
        assert!(en.near("flufy").unwrap() >= en.zipf("fluffy").unwrap());
        assert_eq!(ru.zipf("адган"), None);
        assert!(ru.zipf("привет").unwrap() > 5.0 && uk.zipf("привіт").unwrap() > 5.0);
        assert_eq!(ru.zipf("привіт"), None);
        assert_eq!(en.zipf("привет"), None);
        // Typos of every kind.
        for typo in ["helo", "helllo", "hlelo", "hwllo"] {
            assert!(
                en.near(typo).unwrap() >= en.zipf("hello").unwrap(),
                "{typo}"
            );
        }
        assert!(en.extends("hel") && en.extends("compu") && !en.extends("ghbdtn"));
        assert!(!en.extends("zzzzzzzzzzzzzzzzzzzzzzzz"));
        assert!(ru.extends("прив") && !ru.extends("руддщ"));
        // The first and last words of a table.
        for l in all() {
            let mut first = None;
            l.walk(0, |w, _| {
                first = Some(
                    w.iter()
                        .map(|&c| l.alphabet[c as usize - 1])
                        .collect::<String>(),
                );
                false
            });
            assert!(l.zipf(&first.unwrap()).is_some(), "{}", l.lang);
        }
    }
}
