//! How messages are found by what they say (ADR 0112).
//!
//! The server keeps the [`words()`] of each message, and looks for those of a [`Query`].
//! Both go through the same folding, so that people find what they mean however it is written:
//! `ISPARTA`, `Isparta` and `ısparta`, `şeker` and `seker`, `ニュース` and `にゅーす`.
//!
//! Whoever changes what [`words()`] gives has to have the server make those of all messages anew.

mod letters;

use letters::LETTERS;

/// The most characters that a search may have.
pub const LONGEST_QUERY: usize = 200;
/// Characters of a word that count. Longer ones are found by their beginning.
const LONGEST_WORD: usize = 40;

/// A word of a message, or a part of a text without spaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    /// Folded. It has only letters and digits.
    pub text: String,
    /// Where it is among the parts of texts without spaces, from 1 on. What does not follow directly
    /// has a gap before it. No other word needs a place, and a database has only so many of them.
    pub position: Option<u32>,
}

/// Something that a message has to have, to be found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
    /// A word that begins with one of these.
    Begins(Vec<String>),
    /// Exactly this word.
    Is(String),
    /// These, one directly after the other.
    Follow(Vec<String>),
}

/// What somebody looks for. A message is found if it has all of it, in any order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    terms: Vec<Term>,
}

/// Why nothing can be found with a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryError {
    /// It has neither letters nor digits.
    Empty,
    /// It has more than [`LONGEST_QUERY`] characters.
    TooLong,
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "there is no word to search for",
            Self::TooLong => "the search is too long",
        })
    }
}

impl std::error::Error for QueryError {}

/// The words of a message and of the names of its files.
pub fn words<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut next = 1;
    for run in texts.into_iter().flat_map(runs) {
        match run {
            Run::Spaced(text) => words.push(Word {
                text,
                position: None,
            }),
            Run::Unspaced(chars) => {
                for at in 0..chars.len() {
                    words.push(Word {
                        text: chars[at..].iter().take(2).collect(),
                        position: Some(next),
                    });
                    next += 1;
                }
                // Something is between this and what comes after it.
                next += 1;
            }
        }
    }
    words
}

impl Query {
    /// What `text` asks for.
    ///
    /// # Errors
    ///
    /// If nothing can be found with it.
    pub fn new(text: &str) -> Result<Self, QueryError> {
        if text.chars().nth(LONGEST_QUERY).is_some() {
            return Err(QueryError::TooLong);
        }
        let mut terms = Vec::new();
        for run in runs(text) {
            let term = match run {
                Run::Spaced(word) => spaced(word),
                Run::Unspaced(chars) if chars.len() == 1 => {
                    Term::Begins(vec![chars.iter().collect()])
                }
                Run::Unspaced(chars) => {
                    Term::Follow(chars.windows(2).map(|two| two.iter().collect()).collect())
                }
            };
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
        if terms.is_empty() {
            return Err(QueryError::Empty);
        }
        Ok(Self { terms })
    }

    /// A message has to have all of these.
    pub fn terms(&self) -> &[Term] {
        &self.terms
    }
}

/// Turkish puts endings after a word, and so do many languages, so its beginning is enough. But
/// nearly every message has a word that begins with a certain letter.
fn spaced(word: String) -> Term {
    if word.chars().nth(1).is_none() {
        return Term::Is(word);
    }
    // Before a vowel, the last letter of `kitap`, `kağıt` and `çocuk` is another one: `kitabı`,
    // `kağıdı`, `çocuğu`. In words with one vowel it mostly stays, as in `top` and `topu`.
    let vowels = word.chars().filter(|c| "aeiou".contains(*c)).count();
    let softer = match word.chars().next_back() {
        Some('p') => 'b',
        Some('t') => 'd',
        Some('k') => 'g',
        _ => return Term::Begins(vec![word]),
    };
    if vowels < 2 {
        return Term::Begins(vec![word]);
    }
    let start = &word[..word.len() - 1];
    let mut begins = vec![word.clone()];
    for vowel in ['a', 'e', 'i', 'u'] {
        // As much of it as a message has of a word.
        let softened = start.chars().chain([softer, vowel]);
        let softened: String = softened.take(LONGEST_WORD).collect();
        if !begins.contains(&softened) {
            begins.push(softened);
        }
    }
    Term::Begins(begins)
}

/// A piece of text without anything but letters and digits in it.
#[derive(Debug)]
enum Run {
    /// In a script that has spaces between words.
    Spaced(String),
    /// In one that does not, where only a dictionary knows the words. These are found by every two
    /// characters that follow each other.
    Unspaced(Vec<char>),
}

fn runs(text: &str) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut now: Vec<char> = Vec::new();
    let mut end = |now: &mut Vec<char>| {
        let run = std::mem::take(now);
        match run.first() {
            None => {}
            Some(c) if is_unspaced(*c) => runs.push(Run::Unspaced(run)),
            Some(_) => runs.push(Run::Spaced(run.iter().take(LONGEST_WORD).collect())),
        }
    };
    for c in fold(text) {
        let is_other = |last: &char| is_unspaced(*last) != is_unspaced(c);
        if !(c.is_alphanumeric() || is_unspaced(c)) || now.last().is_some_and(is_other) {
            end(&mut now);
        }
        if c.is_alphanumeric() || is_unspaced(c) {
            now.push(c);
        }
    }
    end(&mut now);
    runs
}

/// Whether a character is of a script that has no spaces between words. Korean has them.
fn is_unspaced(c: char) -> bool {
    matches!(c,
        // Signs of repetition, a closing mark and a zero that go with Chinese characters.
        '\u{3005}'..='\u{3007}'
        // Hiragana, and what of Katakana has no Hiragana, with the sign for long vowels.
        | '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309e}'
        | '\u{30a1}'..='\u{30fa}' | '\u{30fc}'..='\u{30fe}' | '\u{31f0}'..='\u{31ff}'
        // Chinese characters.
        | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}'
        // Thai, Lao, Burmese and Khmer, without their digits and punctuation.
        | '\u{e01}'..='\u{e3a}' | '\u{e40}'..='\u{e4e}'
        | '\u{e81}'..='\u{ece}' | '\u{edc}'..='\u{edf}'
        | '\u{1000}'..='\u{103f}' | '\u{1050}'..='\u{108f}'
        | '\u{1780}'..='\u{17d3}')
}

/// The text without what people leave out or write differently: case, the marks of letters
/// and the dot of `i`, the width of characters, and whether kana are Hiragana or Katakana.
fn fold(text: &str) -> Vec<char> {
    let mut folded: Vec<char> = Vec::with_capacity(text.len());
    for c in text.chars() {
        match c {
            // Marks of their own after a letter, characters that say how the one before looks, and
            // those that join or may end a line.
            '\u{300}'..='\u{36f}'
            | '\u{ad}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{2060}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{e0100}'..='\u{e01ef}' => continue,
            _ => {}
        }
        let c = wide(c);
        if let (Some(last), '\u{3099}' | '\u{309a}') = (folded.last_mut(), c) {
            *last = voiced(*last, c);
            continue;
        }
        if let Some(last) = folded.last_mut()
            && let Some(syllable) = syllable(*last, c)
        {
            *last = syllable;
            continue;
        }
        // Capital letters first: `ı` and `ſ` have one that is also another letter's.
        for c in c.to_uppercase().flat_map(char::to_lowercase) {
            match c {
                // From `İ`, or from a letter that has no capital as one character.
                '\u{300}'..='\u{36f}' => {}
                // Its capital has no other small one.
                'ß' => folded.extend(['s', 's']),
                '\u{30a1}'..='\u{30f6}' | '\u{30fd}'..='\u{30fe}' => {
                    folded.extend(char::from_u32(u32::from(c) - 0x60));
                }
                _ => {
                    let at = LETTERS.binary_search_by_key(&c, |(letter, _)| *letter);
                    folded.push(at.map_or(c, |at| LETTERS[at].1));
                }
            }
        }
    }
    folded
}

/// The usual form of the narrow and wide characters of old Japanese encodings.
fn wide(c: char) -> char {
    /// From U+FF66 on.
    const NARROW: [char; 58] = [
        'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー', 'ア', 'イ', 'ウ', 'エ',
        'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ', 'チ', 'ツ', 'テ',
        'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ', 'ム', 'メ',
        'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン', '\u{3099}', '\u{309a}',
    ];
    match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
        '\u{ff66}'..='\u{ff9f}' => NARROW[c as usize - 0xff66],
        _ => c,
    }
}

/// A Korean syllable from a part and the next one, as macOS writes the names of files. Unicode has
/// all of them in the order of their parts.
fn syllable(first: char, next: char) -> Option<char> {
    const LEADS: u32 = 0x1100;
    const VOWELS: u32 = 0x1161;
    /// Before the first one, as a syllable can do without.
    const TAILS: u32 = 0x11a7;
    const SYLLABLES: u32 = 0xac00;
    let (first, next) = (u32::from(first), u32::from(next));
    let number = match (first, next) {
        (0x1100..=0x1112, 0x1161..=0x1175) => ((first - LEADS) * 21 + next - VOWELS) * 28,
        (SYLLABLES..=0xd7a3, 0x11a8..=0x11c2) if (first - SYLLABLES).is_multiple_of(28) => {
            first - SYLLABLES + next - TAILS
        }
        _ => return None,
    };
    char::from_u32(SYLLABLES + number)
}

/// A Hiragana with the mark that follows it, if there is such a one.
fn voiced(kana: char, mark: char) -> char {
    let up = match (kana, mark) {
        ('う', '\u{3099}') => return 'ゔ',
        // These have no Hiragana.
        ('わ', '\u{3099}') => return 'ヷ',
        ('ゐ', '\u{3099}') => return 'ヸ',
        ('ゑ', '\u{3099}') => return 'ヹ',
        ('を', '\u{3099}') => return 'ヺ',
        ('は' | 'ひ' | 'ふ' | 'へ' | 'ほ', '\u{309a}') => 2,
        (
            'か' | 'き' | 'く' | 'け' | 'こ' | 'さ' | 'し' | 'す' | 'せ' | 'そ' | 'た' | 'ち'
            | 'つ' | 'て' | 'と' | 'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' | 'ゝ',
            '\u{3099}',
        ) => 1,
        _ => 0,
    };
    char::from_u32(u32::from(kana) + up).unwrap_or(kana)
}

#[cfg(test)]
mod tests;
