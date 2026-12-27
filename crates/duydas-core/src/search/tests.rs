use super::*;

/// The words of a text, with a line where they do not follow each other.
fn split(text: &str) -> String {
    let mut last = None;
    let mut out = String::new();
    for word in words([text]) {
        if let Some(last) = last {
            let follows = word.position.is_some() && word.position == last;
            out += if follows { " " } else { " | " };
        }
        last = Some(word.position.map(|position| position + 1));
        out += &word.text;
    }
    out
}

/// What the database does.
fn finds(query: &str, texts: &[&str]) -> bool {
    let words = words(texts.iter().copied());
    let query = Query::new(query).expect("a query");
    query.terms().iter().all(|term| match term {
        Term::Begins(any) => words
            .iter()
            .any(|word| any.iter().any(|start| word.text.starts_with(start))),
        Term::Is(it) => words.iter().any(|word| word.text == *it),
        Term::Follow(parts) => words.iter().any(|first| {
            (0..).zip(parts).all(|(n, part)| {
                let position = first.position.map(|position| position + n);
                let mut there = words.iter().filter(|word| word.position.is_some());
                there.any(|word| word.position == position && word.text == *part)
            })
        }),
    })
}

#[test]
fn words_are_folded() {
    for (text, expected) in [
        ("Merhaba, dünya!", "merhaba | dunya"),
        (
            "ISPARTA Isparta ısparta İsparta",
            "isparta | isparta | isparta | isparta",
        ),
        ("ŞÇĞÜÖ şçğüö âîû", "scguo | scguo | aiu"),
        // With marks of their own, and in the forms of Vietnamese.
        ("s\u{327}eker I\u{307}zmir", "seker | izmir"),
        ("Tiếng Việt", "tieng | viet"),
        (
            "Straße STRASSE STRAẞE ﬁn",
            "strasse | strasse | strasse | fin",
        ),
        ("ΣΊΣΥΦΟΣ α\u{301}ά ΐ ᾶ", "σισυφοσ | αα | ι | α"),
        ("Йод и\u{306}од ёж", "иод | иод | еж"),
        ("İzmir'deki 3.5 a_b", "izmir | deki | 3 | 5 | a | b"),
        ("ＡＢＣ１２３", "abc123"),
        ("co\u{ad}op 🎉 👩\u{200d}💻", "coop"),
        ("한국어를", "한국어를"),
        // In parts, and what has too many of them.
        (
            "\u{1112}\u{1161}\u{11ab}\u{1100}\u{116e}\u{11a8} \u{1112}\u{1175}\u{11c2}",
            "한국 | 힣",
        ),
        ("각\u{11a8} 가\u{11a7}", "각\u{11a8} | 가\u{11a7}"),
        ("", ""),
        (" \n!?…", ""),
    ] {
        assert_eq!(split(text), expected, "{text:?}");
    }
}

#[test]
fn text_without_spaces_is_split_into_every_two_characters() {
    for (text, expected) in [
        ("検索機能", "検索 索機 機能 能"),
        ("検索。機能", "検索 索 | 機能 能"),
        ("字", "字"),
        // Both kinds of kana, narrow ones, and voiced marks of their own.
        ("ニュース", "にゅ ゅー ーす す"),
        ("ﾆｭｰｽ", "にゅ ゅー ーす す"),
        (
            "ガギ ｶﾞｷﾞ か\u{3099}き\u{3099}",
            "がぎ ぎ | がぎ ぎ | がぎ ぎ",
        ),
        ("パ ﾊﾟ ヴ ｳﾞ あ\u{3099}", "ぱ | ぱ | ゔ | ゔ | あ"),
        ("ヾ ヽ\u{3099} ゝ\u{3099}", "ゞ | ゞ | ゞ"),
        ("ヷ ﾜﾞ ワ\u{3099} ヸ ヰ\u{3099}", "ヷ | ヷ | ヷ | ヸ | ヸ"),
        ("ヹ ヱ\u{3099} ヺ ｦﾞ", "ヹ | ヹ | ヺ | ヺ"),
        ("Rustで3年", "rust | で | 3 | 年"),
        ("佐々木", "佐々 々木 木"),
        // One of the forms of a character, as in names.
        ("葛\u{e0100}城", "葛城 城"),
        ("สวัสดี", "สว วั ัส สด ดี ี"),
    ] {
        assert_eq!(split(text), expected, "{text:?}");
    }
}

#[test]
fn what_people_mean_is_found() {
    for (query, text) in [
        ("kitap", "Kitaplarımı getirdim"),
        ("kitap", "kitabı aldın mı"),
        ("çocuk", "ÇOCUĞUM geldi"),
        ("kağıt", "bir kağıda yaz"),
        ("agac", "ağacın altında"),
        ("ışık", "ISIĞI kapat"),
        ("isik", "ışık"),
        ("istanbul", "İSTANBUL'da yağmur"),
        ("istanbul yağmur", "Yağmurlu bir İstanbul"),
        ("検索", "全文検索機能を作る"),
        ("検", "全文検索"),
        ("能", "機能"),
        ("にゅーす", "今日のニュース"),
        ("検索 作る", "作るのは検索"),
        ("meeting 会議", "明日の会議 (Meeting)"),
        ("v2", "V2.1 çıktı"),
        ("c", "C++ ve Rust"),
    ] {
        assert!(finds(query, &[text]), "{query:?} in {text:?}");
    }
    for (query, text) in [
        ("ev", "sevmek"),
        ("kitap", "kitle"),
        ("istanbul yağmur", "İstanbul güzel"),
        // Its characters are there, but not after each other.
        ("索検", "検索"),
        ("検能", "検索機能"),
        ("文検", "本文。検索"),
        ("か", "が"),
        ("c", "cuma"),
        // One vowel: `tob` is not a form of `top`.
        ("top", "toba"),
    ] {
        assert!(!finds(query, &[text]), "{query:?} in {text:?}");
    }
    // The names of files are words too, and nothing goes over from one to the next.
    assert!(finds("fatura şubat", &["işte", "fatura-Şubat.pdf"]));
    assert!(!finds("検索", &["検", "索"]));
}

#[test]
fn a_query_says_something_and_is_short() {
    let new = Query::new;
    for empty in ["", "  ", "?!", "🎉", "\u{301}"] {
        assert_eq!(new(empty), Err(QueryError::Empty));
    }
    let long = "ş".repeat(LONGEST_QUERY);
    assert!(new(&long).is_ok());
    assert_eq!(new(&format!("{long}a")), Err(QueryError::TooLong));
    // Once is enough.
    assert_eq!(new("rust Rust RUST").expect("one").terms().len(), 1);
    // Whoever writes a long word finds it.
    let word = "a".repeat(100);
    assert!(finds(&word, &[&word]));
    assert_eq!(words([&*word])[0].text.len(), LONGEST_WORD);
    let start = "a".repeat(LONGEST_WORD - 1);
    assert!(finds(&format!("{start}p"), &[&format!("{start}bak")]));
}

#[test]
fn letters_are_in_order_and_go_all_the_way() {
    assert!(LETTERS.is_sorted_by(|a, b| a.0 < b.0));
    for (letter, base) in LETTERS {
        let is_base = LETTERS.binary_search_by_key(&base, |(it, _)| *it).is_err();
        assert!(is_base && letter != base, "{letter}");
    }
}

/// PostgreSQL has places up to 16383.
#[test]
fn the_longest_message_has_few_enough_places() {
    let name = "\u{e01}".repeat(85);
    for text in ["検 ".repeat(4096), "検索".repeat(2730), "a ".repeat(8192)] {
        let texts = [&*text].into_iter().chain([&*name; 10]);
        let last = words(texts).last().and_then(|word| word.position);
        assert!(last.is_some_and(|last| last < 16383), "{last:?}");
    }
}

/// Folding what is folded changes nothing, and there is nothing in a word that the database's
/// language for searches would take for something else.
#[test]
fn every_character_can_be_in_a_message() {
    let all: String = ('\0'..=char::MAX).collect();
    for word in words([&*all]) {
        assert!(!word.text.is_empty() && word.text.chars().count() <= LONGEST_WORD);
        assert!(!word.text.contains(['\'', '\\', ':', ' ', '\0']));
    }
    for c in '\0'..=char::MAX {
        let once: String = fold(&c.to_string()).into_iter().collect();
        let twice: String = fold(&once).into_iter().collect();
        assert_eq!(once, twice, "U+{:04X}", u32::from(c));
    }
}
