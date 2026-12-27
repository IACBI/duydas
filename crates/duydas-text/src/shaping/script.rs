//! Scripts, languages, and splitting text into runs by script and font.

use std::ops::Range;

use crate::font::Font;
use crate::shaping_tables::{
    CAN_BE_EMOJI, DEFAULT_IGNORABLE, EMOJI_PRESENTATION, SCRIPT_CODES, SCRIPT_COMMON,
    SCRIPT_INHERITED, SCRIPT_UNKNOWN, char_info,
};

use super::normalize::{Shaper, decomposition, is_variation_selector, normalize, space_kind};
use crate::bidi::Direction;

/// A Unicode script (the Script property, UAX #24).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Script(u8);

impl Default for Script {
    fn default() -> Self {
        Self::COMMON
    }
}

impl Script {
    /// Characters shared by several scripts, such as digits, spaces and punctuation.
    pub const COMMON: Self = Self(SCRIPT_COMMON);
    /// Combining marks that take the script of the character they follow.
    pub const INHERITED: Self = Self(SCRIPT_INHERITED);
    /// Unassigned code points.
    pub const UNKNOWN: Self = Self(SCRIPT_UNKNOWN);

    /// The script of a character.
    pub fn of(c: char) -> Self {
        Self((char_info(c) & 0xFF) as u8)
    }

    /// The script with this ISO 15924 code, such as `Latn` or `Jpan`'s parts `Hani`, `Hira`
    /// and `Kana`; case does not matter.
    pub fn from_iso15924(code: &str) -> Option<Self> {
        SCRIPT_CODES
            .iter()
            .position(|c| c.eq_ignore_ascii_case(code.as_bytes()))
            .and_then(|i| u8::try_from(i).ok())
            .map(Self)
    }

    /// The script's ISO 15924 code.
    pub fn iso15924(self) -> &'static str {
        std::str::from_utf8(&SCRIPT_CODES[usize::from(self.0)]).unwrap_or("Zzzz")
    }

    /// Whether this is a real script rather than Common, Inherited or Unknown.
    /// The direction the script is written in horizontally, as HarfBuzz 10.4.0 lists it:
    /// right to left for Arabic, Hebrew, Syriac, Thaana, N'Ko, Adlam and the other
    /// right-to-left scripts, none for those written either way (Old Hungarian, Old Italic,
    /// Runic, Tifinagh), and left to right for the rest, Common and Inherited included.
    pub fn horizontal_direction(self) -> Option<Direction> {
        const RIGHT_TO_LEFT: &[&str] = &[
            "Arab", "Hebr", "Syrc", "Thaa", "Cprt", "Khar", "Phnx", "Nkoo", "Lydi", "Avst", "Armi",
            "Phli", "Prti", "Sarb", "Orkh", "Samr", "Mand", "Merc", "Mero", "Mani", "Mend", "Nbat",
            "Narb", "Palm", "Phlp", "Hatr", "Adlm", "Rohg", "Sogo", "Sogd", "Elym", "Chrs", "Yezi",
            "Ougr", "Gara",
        ];
        match self.iso15924() {
            code if RIGHT_TO_LEFT.contains(&code) => Some(Direction::RightToLeft),
            "Hung" | "Ital" | "Runr" | "Tfng" => None,
            _ => Some(Direction::LeftToRight),
        }
    }

    pub fn is_specific(self) -> bool {
        !matches!(self.0, SCRIPT_COMMON | SCRIPT_INHERITED | SCRIPT_UNKNOWN)
    }

    /// The OpenType script tag; `None` for Common, Inherited and Unknown, which use the
    /// font's default script.
    pub(crate) fn opentype_tag(self) -> Option<[u8; 4]> {
        if !self.is_specific() {
            return None;
        }
        Some(match &SCRIPT_CODES[usize::from(self.0)] {
            b"Hira" | b"Kana" | b"Hrkt" => *b"kana",
            b"Laoo" => *b"lao ",
            b"Yiii" => *b"yi  ",
            b"Nkoo" => *b"nko ",
            b"Vaii" => *b"vai ",
            code => code.map(|b| b.to_ascii_lowercase()),
        })
    }
}

/// A language, for the font's language-specific forms (OpenType language systems), such as
/// Turkish dotted i in ligatures or Japanese glyph shapes in a Pan-CJK font.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Language([Option<[u8; 4]>; 2]);

/// BCP 47 primary language subtags (and a few ISO 639-2 codes) with their OpenType language
/// system tags, sorted by subtag.
const LANGUAGES: &[(&str, [u8; 4])] = &[
    ("af", *b"AFK "),
    ("ar", *b"ARA "),
    ("az", *b"AZE "),
    ("aze", *b"AZE "),
    ("ba", *b"BSH "),
    ("be", *b"BEL "),
    ("bg", *b"BGR "),
    ("bn", *b"BEN "),
    ("bs", *b"BOS "),
    ("ca", *b"CAT "),
    ("crh", *b"CRT "),
    ("cs", *b"CSY "),
    ("cv", *b"CHU "),
    ("cy", *b"WEL "),
    ("da", *b"DAN "),
    ("de", *b"DEU "),
    ("el", *b"ELL "),
    ("en", *b"ENG "),
    ("eng", *b"ENG "),
    ("eo", *b"NTO "),
    ("es", *b"ESP "),
    ("et", *b"ETI "),
    ("eu", *b"EUQ "),
    ("fa", *b"FAR "),
    ("fi", *b"FIN "),
    ("fr", *b"FRA "),
    ("ga", *b"IRI "),
    ("gag", *b"GAG "),
    ("gd", *b"GAE "),
    ("gl", *b"GAL "),
    ("gu", *b"GUJ "),
    ("he", *b"IWR "),
    ("hi", *b"HIN "),
    ("hr", *b"HRV "),
    ("hu", *b"HUN "),
    ("hy", *b"HYE "),
    ("id", *b"IND "),
    ("is", *b"ISL "),
    ("it", *b"ITA "),
    ("ja", *b"JAN "),
    ("jpn", *b"JAN "),
    ("ka", *b"KAT "),
    ("kaa", *b"KRK "),
    ("kk", *b"KAZ "),
    ("km", *b"KHM "),
    ("kn", *b"KAN "),
    ("ko", *b"KOR "),
    ("ku", *b"KUR "),
    ("ky", *b"KIR "),
    ("lt", *b"LTH "),
    ("lv", *b"LVI "),
    ("mk", *b"MKD "),
    ("ml", *b"MAL "),
    ("mn", *b"MNG "),
    ("mo", *b"MOL "),
    ("mr", *b"MAR "),
    ("ms", *b"MLY "),
    ("mt", *b"MTS "),
    ("nb", *b"NOR "),
    ("nl", *b"NLD "),
    ("nn", *b"NYN "),
    ("no", *b"NOR "),
    ("pl", *b"PLK "),
    ("pt", *b"PTG "),
    ("ro", *b"ROM "),
    ("ru", *b"RUS "),
    ("sk", *b"SKY "),
    ("sl", *b"SLV "),
    ("sq", *b"SQI "),
    ("sr", *b"SRB "),
    ("sv", *b"SVE "),
    ("ta", *b"TAM "),
    ("te", *b"TEL "),
    ("th", *b"THA "),
    ("tk", *b"TKM "),
    ("tr", *b"TRK "),
    ("tt", *b"TAT "),
    ("tur", *b"TRK "),
    ("uk", *b"UKR "),
    ("ur", *b"URD "),
    ("uz", *b"UZB "),
    ("vi", *b"VIT "),
];

// The binary search needs the language list sorted; checked when the crate compiles.
const _: () = {
    let mut i = 1;
    let mut sorted = true;
    while i < LANGUAGES.len() {
        let (a, b) = (LANGUAGES[i - 1].0.as_bytes(), LANGUAGES[i].0.as_bytes());
        let mut k = 0;
        let mut less = a.len() < b.len();
        while k < a.len() && k < b.len() {
            if a[k] != b[k] {
                less = a[k] < b[k];
                break;
            }
            k += 1;
        }
        sorted &= less;
        i += 1;
    }
    assert!(sorted, "LANGUAGES is sorted by subtag");
};

impl Language {
    /// The language of a BCP 47 tag such as `tr-TR`, `ja` or `zh-Hant-TW`. A language
    /// without an OpenType language system gets the font's default forms.
    pub fn from_bcp47(tag: &str) -> Self {
        let mut subtags = tag.split(['-', '_']);
        let primary = subtags.next().unwrap_or("").to_ascii_lowercase();
        if primary == "zh" {
            return Self::chinese(subtags);
        }
        Self([
            LANGUAGES
                .binary_search_by_key(&primary.as_str(), |&(s, _)| s)
                .ok()
                .map(|i| LANGUAGES[i].1),
            None,
        ])
    }

    /// Chinese, as HarfBuzz tags it: an explicit script subtag first (Simplified or
    /// Traditional), then the region (Taiwan, Hong Kong, Macao), Simplified otherwise. Macao
    /// falls back to Hong Kong forms when the font has none of its own.
    fn chinese<'a>(subtags: impl Iterator<Item = &'a str>) -> Self {
        let (mut script, mut region) = (None, None);
        for subtag in subtags.take_while(|s| !s.eq_ignore_ascii_case("x")) {
            let subtag = subtag.to_ascii_lowercase();
            match subtag.as_str() {
                "hans" | "hant" if script.is_none() => script = Some(subtag),
                "tw" | "hk" | "mo" if region.is_none() => region = Some(subtag),
                _ => {}
            }
        }
        let macao = [Some(*b"ZHTM"), Some(*b"ZHH ")];
        Self(match (script.as_deref(), region.as_deref()) {
            (Some("hans"), _) => [Some(*b"ZHS "), None],
            (_, Some("hk")) => [Some(*b"ZHH "), None],
            (_, Some("mo")) => macao,
            (Some("hant"), _) | (_, Some("tw")) => [Some(*b"ZHT "), None],
            _ => [Some(*b"ZHS "), None],
        })
    }

    /// The OpenType language system tag, if the language has one.
    pub fn opentype_tag(self) -> Option<[u8; 4]> {
        self.0[0]
    }

    /// The language system tags to try in order: the tag, then a fallback for the few
    /// languages HarfBuzz gives one.
    pub(crate) fn opentype_tags(self) -> [Option<[u8; 4]>; 2] {
        self.0
    }
}

/// A run of text with one script and one font.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// Byte range in the text.
    pub range: Range<usize>,
    /// Index of the font in the fallback list.
    pub font: usize,
    /// The run's script; Common or Inherited characters take the script around them.
    pub script: Script,
}

/// Splits `text` into runs to shape, each with one script and the font that draws it.
///
/// Each grapheme cluster gets the first font in `fonts` that covers all its characters
/// (default-ignorable characters and variation selectors aside; a character also counts as
/// covered when the font has its canonical decomposition, unless a variation selector
/// follows it, and a letter with marks when shaping composes them into a glyph the font has,
/// such as e and U+0301 into é, or a Hebrew letter and point into a presentation form when
/// the font does not position marks). Coverage is judged as shaping left to right in the
/// default language with no extra features: a character is not counted as covered by its
/// mirror image ([`itemize_with`] takes the direction). A cluster of Common or Inherited
/// characters, such as a space or a digit, stays with the font before it when that font
/// covers it. A cluster no font covers goes to the first font that has its first character,
/// so a letter keeps its font when only a mark after it is missing; failing that, it stays
/// with the font before it (the first font at the start), and shows the missing-glyph box
/// for what the font lacks. An emoji (a character that is one by itself, or one that can be and
/// that U+FE0F follows) goes to the first font with colored glyphs that covers it, if there is one, and
/// what follows it stays with the font before it. The fallback order is the caller's policy: put the
/// font whose shapes the text should take first, such as a Japanese font before a Chinese
/// one for Japanese text.
///
/// Returns no runs when `fonts` is empty.
pub fn itemize(text: &str, fonts: &[&Font]) -> Vec<Run> {
    itemize_with(text, fonts, Direction::LeftToRight)
}

/// [`itemize`] for text of one direction, such as a run of one embedding level (see
/// [`crate::bidi`]). Right to left, a character also counts as covered by a font that has
/// its mirror image, which shaping draws in its place.
pub fn itemize_with(text: &str, fonts: &[&Font], direction: Direction) -> Vec<Run> {
    let rtl = direction == Direction::RightToLeft;
    let mut runs: Vec<Run> = Vec::new();
    if fonts.is_empty() {
        return runs;
    }
    let scripts = resolve_scripts(text);
    // Both walk the text in order, so the script run is found by moving forward.
    let mut script_run = 0;
    let mut start = 0;
    let mut previous: Option<usize> = None;
    for grapheme in crate::graphemes(text) {
        let range = start..start + grapheme.len();
        start = range.end;
        let neutral = grapheme.chars().all(|c| !Script::of(c).is_specific());
        while scripts
            .get(script_run)
            .is_some_and(|(r, _)| r.end <= range.start)
        {
            script_run += 1;
        }
        let script = scripts
            .get(script_run)
            .filter(|(r, _)| r.contains(&range.start))
            .map_or(Script::COMMON, |&(_, s)| s);
        // Coverage counts what `shape` maps for this script: Hangul jamo compose there, and
        // Hebrew points into presentation forms.
        let tag = script.opentype_tag();
        let colored = || {
            let covers = |f: &&Font| f.is_colored() && covers(f, grapheme, tag, rtl);
            fonts.iter().position(covers)
        };
        let font = is_emoji(grapheme)
            .then(colored)
            .flatten()
            .or_else(|| previous.filter(|&f| neutral && covers(fonts[f], grapheme, tag, rtl)))
            .or_else(|| fonts.iter().position(|f| covers(f, grapheme, tag, rtl)))
            .or_else(|| {
                let base = grapheme.chars().next()?;
                fonts.iter().position(|f| has_char(f, base, rtl))
            })
            .or(previous)
            .unwrap_or(0);
        // A font for emoji may have digits and a space too, but they are not what text looks like.
        if !fonts[font].is_colored() {
            previous = Some(font);
        }
        match runs.last_mut() {
            Some(run) if run.font == font && run.script == script => run.range.end = range.end,
            _ => runs.push(Run {
                range,
                font,
                script,
            }),
        }
    }
    runs
}

/// Whether it is to be shown in color.
fn is_emoji(grapheme: &str) -> bool {
    let mut before = 0;
    let is_colored = |c| {
        let info = char_info(c);
        let is_asked_for = c == '\u{FE0F}' && before & CAN_BE_EMOJI != 0;
        before = info;
        is_asked_for || info & EMOJI_PRESENTATION != 0
    };
    !grapheme.contains('\u{FE0E}') && grapheme.chars().any(is_colored)
}

/// Splits `text` into runs of one script. Common and Inherited characters take the script
/// before them, or after them at the start of the text; text with no specific script is
/// Common.
fn resolve_scripts(text: &str) -> Vec<(Range<usize>, Script)> {
    let mut runs: Vec<(Range<usize>, Script)> = Vec::new();
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let script = Script::of(c);
        match runs.last_mut() {
            Some((range, current)) if !script.is_specific() || *current == script => {
                range.end = end;
            }
            Some((range, current)) if !current.is_specific() => {
                range.end = end;
                *current = script;
            }
            _ => runs.push((i..end, script)),
        }
    }
    runs
}

/// Whether `font` can draw every character of `grapheme` that needs a glyph, one by one
/// or as shaping maps them in text of the script tagged `script` (right to left, with the
/// mirror images shaping draws, if `rtl`), composing
/// a letter and its marks (Hangul jamo, for Hangul; points into presentation forms, for
/// Hebrew) into a glyph the font has. Shaping decides on presentation forms from the plan
/// for its language and features, which `itemize` does not know: this takes the default
/// language and features, which is what a font with a `mark` feature for every language
/// gives.
fn covers(font: &Font, grapheme: &str, script: Option<[u8; 4]>, rtl: bool) -> bool {
    let mapped = || {
        let shaper = match script {
            Some(tag) if tag == *b"hang" => Shaper::Hangul,
            Some(tag) if tag == *b"hebr" => super::hebrew_shaper(font),
            _ => Shaper::Default,
        };
        normalize(font, grapheme, shaper, rtl, false)
            .iter()
            .all(|ch| ch.glyph != 0 || char_info(ch.c) & DEFAULT_IGNORABLE != 0)
    };
    // A letter before a variation selector maps as it is, never decomposed (as in
    // HarfBuzz), so only what shaping maps counts.
    if grapheme.chars().any(is_variation_selector) {
        return mapped();
    }
    covers_each(font, grapheme, rtl) || !maps_as_itself(grapheme) && mapped()
}

/// Whether shaping maps `grapheme` only to what [`covers_each`] checks: a lone character
/// with no decomposition, outside Hangul (whose shaper composes and decomposes) and other
/// than U+2011 (which can take the hyphen's glyph). For most text a font lacks, this spares
/// the normalization.
fn maps_as_itself(grapheme: &str) -> bool {
    let mut chars = grapheme.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let hangul = matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}'
    );
    !hangul && c != '\u{2011}' && decomposition(c).is_none()
}

/// Whether `font` has `c` or, right to left, its mirror image.
fn has_char(font: &Font, c: char, rtl: bool) -> bool {
    font.glyph_index(c).is_some()
        || rtl && crate::bidi::mirror(c).is_some_and(|m| font.glyph_index(m).is_some())
}

fn covers_each(font: &Font, grapheme: &str, rtl: bool) -> bool {
    let mut chars = grapheme.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(&selector) = chars.peek()
            && is_variation_selector(selector)
            && font.glyph_variant(c, selector).is_some()
        {
            chars.next();
            continue;
        }
        if char_info(c) & DEFAULT_IGNORABLE != 0 {
            continue;
        }
        if !(covers_char(font, c, 0) || rtl && has_char(font, c, true)) {
            return false;
        }
    }
    true
}

fn covers_char(font: &Font, c: char, depth: u8) -> bool {
    if font.glyph_index(c).is_some() {
        return true;
    }
    if space_kind(c) != 0 && font.glyph_index(' ').is_some() {
        return true;
    }
    depth < 4
        && decomposition(c).is_some_and(|(a, b)| {
            covers_char(font, a, depth + 1) && b.is_none_or(|b| font.glyph_index(b).is_some())
        })
}
