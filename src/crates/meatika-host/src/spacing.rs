// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Room between the words of a language that writes none.
//!
//! Khmer runs its words together, and everything a caption does to a word -
//! lighting it as it is said, breaking a line after so many, setting how far
//! apart they stand - goes by the spaces between them. [`spaced`] puts them
//! in, by a dictionary, and leaves every other script as it is written.

use icu_segmenter::WordSegmenter;
use icu_segmenter::options::WordBreakInvariantOptions;

/// A Khmer letter, vowel or sign: what words are made of, and not the
/// punctuation or the digits of its block.
fn khmer(c: char) -> bool {
    matches!(c, '\u{1780}'..='\u{17d3}' | '\u{17dd}')
}

/// Whether `text` has Khmer in it.
pub fn has_khmer(text: &str) -> bool {
    text.chars().any(khmer)
}

/// `text` with a space between its Khmer words. A space already there
/// stays the one it is, and so does a line break; a zero-width space, which
/// is how some keyboards mark a word's end, becomes one that shows.
pub fn spaced(text: &str) -> String {
    if !has_khmer(text) {
        return text.to_owned();
    }
    let segmenter = WordSegmenter::new_dictionary(WordBreakInvariantOptions::default());
    let mut out = String::with_capacity(text.len() * 5 / 4);
    for (index, marked) in text.split('\u{200b}').enumerate() {
        if index > 0 && !out.is_empty() && !out.ends_with(char::is_whitespace) && !marked.is_empty()
        {
            out.push(' ');
        }
        let mut from = 0;
        for to in segmenter.segment_str(marked) {
            let piece = &marked[from..to];
            from = to;
            // Between two words, and never before a mark that belongs to
            // the word it follows.
            if out.chars().next_back().is_some_and(khmer) && piece.chars().next().is_some_and(khmer)
            {
                out.push(' ');
            }
            out.push_str(piece);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khmer_words_are_set_apart() {
        assert_eq!(spaced("ខ្ញុំស្រឡាញ់ប្រទេសកម្ពុជា"), "ខ្ញុំ ស្រឡាញ់ ប្រទេស កម្ពុជា");
        assert_eq!(spaced("ខ្ញុំទៅសាលារៀន។"), "ខ្ញុំ ទៅ សាលារៀន។");
    }

    #[test]
    fn spaces_line_breaks_and_other_scripts_stay() {
        assert_eq!(spaced("Hello, everyone"), "Hello, everyone");
        assert_eq!(spaced("ខ្ញុំ ទៅ\nសាលារៀន"), "ខ្ញុំ ទៅ\nសាលារៀន");
        assert_eq!(spaced("ខ្ញុំ\u{200b}ទៅ"), "ខ្ញុំ ទៅ");
        // Set apart once, it stays as it is.
        let once = spaced("ខ្ញុំស្រឡាញ់ប្រទេសកម្ពុជា ABC 2026");
        assert_eq!(spaced(&once), once);
    }
}
