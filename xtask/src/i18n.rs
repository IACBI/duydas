use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use duydas_i18n::UiLocale;
use duydas_i18n::schema::{self, MessageInfo};

const SOURCE_LOCALE: &str = "en-US";

/// Directories whose Rust code renders UI and must not contain literal UI strings.
const UI_CODE_DIRS: &[&str] = &["apps/duydas-desktop/src", "crates/duydas-ui/src"];

/// Functions and methods that take display text. A string literal as their first argument is a
/// hardcoded UI string.
const TEXT_SINKS: &[&str] = &[
    "text",
    "button",
    "label",
    "tip",
    "announce",
    "choose_files",
    "text_input",
    "placeholder",
    "title",
    "set_title",
];

pub(crate) fn check(root: &Path, strict: bool) -> Result<(), String> {
    let locales_dir = root.join("locales");
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let locales = load_locales(&locales_dir, &mut errors)?;
    for locale in UiLocale::SHIPPED {
        if !locales.contains_key(locale.tag()) {
            errors.push(format!(
                "shipped locale {} has no locales/{} directory",
                locale.tag(),
                locale.tag()
            ));
        }
    }
    // Full Fluent validation (duplicate terms, resolver-level problems) on top of the schema diff.
    if let Err(bundle_errors) = duydas_i18n::validate_shipped_bundles() {
        errors.extend(bundle_errors);
    }
    let source = locales
        .get(SOURCE_LOCALE)
        .ok_or_else(|| format!("missing source locale {SOURCE_LOCALE}"))?;

    for (tag, messages) in &locales {
        if tag == SOURCE_LOCALE {
            continue;
        }
        for (id, src) in source {
            let Some(msg) = messages.get(id) else {
                errors.push(format!("{tag}: missing message `{id}`"));
                continue;
            };
            if src.has_value != msg.has_value {
                errors.push(format!(
                    "{tag}: `{id}` value presence differs from {SOURCE_LOCALE}"
                ));
            }
            if src.attributes != msg.attributes {
                errors.push(format!(
                    "{tag}: `{id}` attributes {:?} differ from {SOURCE_LOCALE} {:?}",
                    msg.attributes, src.attributes
                ));
            }
            for var in msg.variables.difference(&src.variables) {
                errors.push(format!(
                    "{tag}: `{id}` uses ${var}, which {SOURCE_LOCALE} never passes"
                ));
            }
            for var in src.variables.difference(&msg.variables) {
                // A number that only chooses the plural form has its text beside it, and a language
                // with one form shows that alone.
                if msg.variables.contains(&format!("{var}Text")) {
                    continue;
                }
                warnings.push(format!("{tag}: `{id}` does not use ${var}"));
            }
        }
        for id in messages.keys().filter(|id| !source.contains_key(*id)) {
            errors.push(format!("{tag}: `{id}` does not exist in {SOURCE_LOCALE}"));
        }
    }

    let code = collect_rust_sources(root);
    let program: Vec<_> = code
        .iter()
        .filter(|(path, _)| !is_test(path.strip_prefix(root).unwrap_or(path)))
        .map(|(_, text)| without_tests(&strip_comments(text)))
        .collect();
    for id in source.keys() {
        let variant = format!("Key::{}", schema::variant_name(id));
        let used = program.iter().any(|text| {
            text.match_indices(&variant).any(|(i, _)| {
                // `Key::Foo` must not match `Key::FooBar`.
                !text[i + variant.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        });
        if !used {
            warnings.push(format!("unused message `{id}` ({variant})"));
        }
    }

    for (path, text) in &code {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if !UI_CODE_DIRS.iter().any(|dir| rel.starts_with(dir)) {
            continue;
        }
        let code = strip_comments(text);
        for offset in literal_sink_calls(&code) {
            let line_no = code[..offset].matches('\n').count() + 1;
            errors.push(format!(
                "{rel}:{line_no}: hardcoded UI string; add an FTL message and use Key::…"
            ));
        }
    }

    for w in &warnings {
        println!("warning: {w}");
    }
    for e in &errors {
        println!("error: {e}");
    }
    let total_keys = source.len();
    println!(
        "i18n-check: {} locales, {total_keys} messages, {} errors, {} warnings",
        locales.len(),
        errors.len(),
        warnings.len()
    );
    if !errors.is_empty() || (strict && !warnings.is_empty()) {
        return Err("localization check failed".into());
    }
    Ok(())
}

/// Byte offsets where one of [`TEXT_SINKS`] is called with a string literal as its first
/// argument: `text("Hi")`, `text::<Theme>("Hi")`, `.placeholder(\n r#"Hi"#)`, but not
/// `context("Hi")` or `text(l.tr(..))`. Expects comments already blanked by [`strip_comments`].
fn literal_sink_calls(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let mut hits = Vec::new();
    for sink in TEXT_SINKS {
        for (start, _) in code.match_indices(sink) {
            let before = start.checked_sub(1).map(|i| bytes[i]);
            if before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
                continue;
            }
            let mut rest = &code[start + sink.len()..];
            if let Some(generics) = rest.strip_prefix("::<") {
                let Some(end) = matching_angle(generics) else {
                    continue;
                };
                rest = &generics[end..];
            }
            let Some(args) = rest.strip_prefix('(') else {
                continue;
            };
            let arg = args.trim_start();
            let raw = arg.strip_prefix('r').map(|r| r.trim_start_matches('#'));
            if arg.starts_with('"') || raw.is_some_and(|r| r.starts_with('"')) {
                hits.push(start);
            }
        }
    }
    hits.sort_unstable();
    hits
}

/// Index just past the `>` closing a turbofish whose opening `<` was already consumed.
fn matching_angle(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Replaces `//` and `/* */` comments with spaces, so offsets and line numbers survive, and leaves
/// string and char literals intact.
fn strip_comments(src: &str) -> String {
    blank(src, false)
}

/// Replaces comments with spaces, and what is between the quotes of literals if `literals` says so.
fn blank(src: &str, literals: bool) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let (length, is_comment) = if rest.starts_with("//") {
            (rest.find('\n').unwrap_or(rest.len()), true)
        } else if rest.starts_with("/*") {
            (block_comment(rest), true)
        } else if let Some(length) = literal(rest) {
            (length, false)
        } else {
            // The whole word, whose last letter could look like the beginning of a raw string.
            let word = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            out.push_str(&rest[..word.max(c.len_utf8())]);
            rest = &rest[word.max(c.len_utf8())..];
            continue;
        };
        let (piece, after) = rest.split_at(length);
        for c in piece.chars() {
            if (is_comment || literals) && c != '\n' {
                out.extend(std::iter::repeat_n(' ', c.len_utf8()));
            } else {
                out.push(c);
            }
        }
        rest = after;
    }
    out
}

/// How long the block comment is that `code` begins with. They can be in each other.
fn block_comment(code: &str) -> usize {
    let (mut depth, mut i) = (0_usize, 0);
    while i < code.len() {
        let rest = &code.as_bytes()[i..];
        if rest.starts_with(b"/*") {
            depth += 1;
            i += 2;
        } else if rest.starts_with(b"*/") {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    code.len()
}

/// How long the string or char literal is that `code` begins with, if there is one.
fn literal(code: &str) -> Option<usize> {
    let quoted = |quote: char| {
        let mut is_escaped = false;
        let end = code[1..].find(|c| {
            let is_end = c == quote && !is_escaped;
            is_escaped = c == '\\' && !is_escaped;
            is_end
        });
        end.map_or(code.len(), |end| end + 2)
    };
    if code.starts_with('"') {
        return Some(quoted('"'));
    }
    if let Some(char) = code.strip_prefix('\'') {
        // Otherwise it is a lifetime.
        let is_char = char.starts_with('\\') || char.chars().nth(1) == Some('\'');
        return is_char.then(|| quoted('\''));
    }
    let raw = code.strip_prefix(['b', 'c']).unwrap_or(code);
    let raw = raw.strip_prefix('r')?;
    let text = raw.trim_start_matches('#');
    let end = format!("\"{}", "#".repeat(raw.len() - text.len()));
    let text = text.strip_prefix('"')?;
    let length = text.find(&end).map_or(text.len(), |at| at + end.len());
    Some(code.len() - text.len() + length)
}

type LocaleMessages = BTreeMap<String, MessageInfo>;

fn load_locales(
    dir: &Path,
    errors: &mut Vec<String>,
) -> Result<BTreeMap<String, LocaleMessages>, String> {
    let mut locales = BTreeMap::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let tag = entry.file_name().to_string_lossy().into_owned();
        let mut messages = LocaleMessages::new();
        let mut files: Vec<PathBuf> = fs::read_dir(entry.path())
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "ftl"))
            .collect();
        files.sort();
        let mut seen = BTreeSet::new();
        for file in files {
            let name = format!(
                "{tag}/{}",
                file.file_name().unwrap_or_default().to_string_lossy()
            );
            let text = fs::read_to_string(&file).map_err(|e| format!("{name}: {e}"))?;
            match schema::collect_messages(&text) {
                Ok(parsed) => {
                    for msg in parsed {
                        if !seen.insert(msg.id.clone()) {
                            errors.push(format!("{name}: duplicate message `{}`", msg.id));
                        }
                        messages.insert(msg.id.clone(), msg);
                    }
                }
                Err(parse_errors) => {
                    for e in parse_errors {
                        errors.push(format!("{name}: {e}"));
                    }
                }
            }
        }
        locales.insert(tag, messages);
    }
    Ok(locales)
}

/// Whether a file, from the root of the repository, is only for tests or an example.
fn is_test(path: &Path) -> bool {
    let is_apart = |part: &std::ffi::OsStr| part == "tests" || part == "examples";
    path.iter().any(is_apart)
        || path
            .file_stem()
            .map(|name| name.to_string_lossy())
            .is_some_and(|name| name == "tests" || name.ends_with("_tests"))
}

/// Code without what is only built for tests: modules, functions and `impl`s, whose comments
/// [`strip_comments`] has taken out.
fn without_tests(code: &str) -> String {
    const MARK: &str = "#[cfg(test)]";
    let bare = blank(code, true);
    let (mut out, mut done) = (String::with_capacity(code.len()), 0);
    for (at, _) in bare.match_indices(MARK) {
        // Not the `;` in the type of an array.
        let mut inside = 0_usize;
        let begin = bare[at..].find(|c| {
            match c {
                '(' | '[' => inside += 1,
                ')' | ']' => inside = inside.saturating_sub(1),
                _ => {}
            }
            inside == 0 && matches!(c, '{' | ';')
        });
        let Some(begin) = begin.map(|i| at + i) else {
            break;
        };
        let item = &bare[at + MARK.len()..begin];
        let mut words = item.split(|c: char| !c.is_alphanumeric() && c != '_');
        if at < done || !words.any(|word| ["mod", "fn", "impl"].contains(&word)) {
            continue;
        }
        let mut depth = 0_usize;
        let end = bare[begin..].find(|c| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            depth == 0
        });
        out.push_str(&code[done..at]);
        done = end.map_or(code.len(), |end| begin + end + 1);
        done += usize::from(code[done..].starts_with('\n'));
    }
    out.push_str(&code[done..]);
    out
}

fn collect_rust_sources(root: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for top in ["apps", "crates"] {
        walk(&root.join(top), &mut out);
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            walk(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && let Ok(text) = fs::read_to_string(&path)
        {
            out.push((path, text));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{is_test, literal_sink_calls, strip_comments, without_tests};

    fn hit(src: &str) -> bool {
        !literal_sink_calls(&strip_comments(src)).is_empty()
    }

    #[test]
    fn detects_literals_passed_to_text_sinks() {
        assert!(hit(r#"text("Hello")"#));
        assert!(hit(r#"    .placeholder( "Type here")"#));
        assert!(hit(r#"widgets::text::<Theme, Renderer>("Hi")"#));
        assert!(hit(r#"button("Send").on_press(m)"#));
        assert!(hit("text(\n    \"multi-line\"\n)"));
        assert!(hit(r##"text(r#"raw"#)"##));
        assert!(hit(r#"button(icon).tip("Send")"#));
    }

    #[test]
    fn tests_use_no_messages() {
        for path in [
            "a/tests/chat/mod.rs",
            "a/src/app/tests.rs",
            "a/src/pool_tests.rs",
        ] {
            assert!(is_test(Path::new(path)), "{path}");
        }
        assert!(!is_test(Path::new("a/src/contests.rs")));
        let code = "fn a() {}\n\n#[cfg(test)]\nmod tests {\n    fn b() {}\n}\n";
        assert_eq!(without_tests(code), "fn a() {}\n\n");
        let more = format!("{code}\nfn c() {{}}\n");
        assert_eq!(without_tests(&more), "fn a() {}\n\n\nfn c() {}\n");
        assert_eq!(without_tests("fn a() {}"), "fn a() {}");
    }

    #[test]
    fn all_that_is_only_for_tests_is_left_out() {
        for (code, is_used) in [
            (
                "#[cfg(test)]\npub(super) mod tests {\n    Key::A\n}\n",
                false,
            ),
            (
                "#[cfg(test)]\n#[allow(dead_code)]\nmod more {\n    Key::A\n}\n",
                false,
            ),
            (
                "mod a {\n    #[cfg(test)]\n    fn b() {\n        Key::A\n    }\n}\n",
                false,
            ),
            (
                "#[cfg(test)]\nmod a {\n    r#\"\n}\n\"#; Key::A\n}\n",
                false,
            ),
            (
                "#[cfg(test)]\nmod a {\n    ['}', '\\'', '\"']; Key::A\n}\n",
                false,
            ),
            (
                "#[cfg(test)]\nmod a {}\n#[cfg(test)]\nmod b {\n    Key::A\n}\n",
                false,
            ),
            ("#[cfg(test)]\nfn a(_: [u8; 4]) {\n    Key::A\n}\n", false),
            ("cr#\"\"//\"#; Key::A\n", true),
            ("#[cfg(test)]\nmod a;\nKey::A\n", true),
            ("#[cfg(test)]\nmod a {\n}\nKey::A\n", true),
            (
                "#[cfg(test)]\nmod a {\n    \"{\"\n} // tests\nKey::A\n",
                true,
            ),
            ("/*\n#[cfg(test)]\nmod tests {\n*/\nKey::A\n", true),
            ("r\"\n#[cfg(test)]\nmod tests {\n\"; Key::A\n", true),
            ("['\"', '\\\\']; (\"https://x\", Key::A)\n", true),
            ("fn a<'a>(b: &'a str) { \"a/*b\"; Key::A }\n", true),
            ("#[cfg(test)]\nuse a::{b, c};\nfn a() { Key::A }\n", true),
        ] {
            let program = without_tests(&strip_comments(code));
            assert_eq!(program.contains("Key::A"), is_used, "{code}");
        }
    }

    #[test]
    fn ignores_localized_unrelated_and_commented_calls() {
        assert!(!hit("text(l.tr(Key::SettingsTitle))"));
        assert!(!hit(r#"context("not ui")"#));
        assert!(!hit(r#"my_text("helper")"#));
        assert!(!hit("text(m.as_str())"));
        assert!(!hit(r#"// text("commented")"#));
        assert!(!hit(r#"/* text("block") */ let a = 1;"#));
        assert!(!hit(r#"let s = "text(\"inside a string\")";"#));
    }

    #[test]
    fn line_numbers_survive_comment_stripping() {
        let src = "/* one\ntwo */\nlet x = text(\"Hi\");\n";
        let code = strip_comments(src);
        let offset = literal_sink_calls(&code)[0];
        assert_eq!(code[..offset].matches('\n').count() + 1, 3);
    }
}
