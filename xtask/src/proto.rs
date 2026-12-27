//! `cargo xtask proto-gen [--check]`: generates duydas-proto's types from the schema in
//! `proto/duydas/v1`, and those that its tests try the generator with.
//!
//! It knows the part of proto3 that the schema uses (ADR 0066) and refuses the rest. `--check`
//! fails if a committed file differs from what its schema gives, instead of writing it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

struct Source {
    schema: &'static str,
    package: &'static str,
    title: &'static str,
    output: &'static str,
    /// Another schema of the same package whose messages it may use, as Protobuf's tools find it,
    /// with the module of its types.
    import: Option<Import>,
}

#[derive(Clone, Copy)]
struct Import {
    path: &'static str,
    schema: &'static str,
    module: &'static str,
}

const SOURCES: [Source; 4] = [
    Source {
        schema: "proto/duydas/v1/gateway.proto",
        package: "duydas.v1",
        title: "The messages of protocol version 1.",
        output: "crates/duydas-proto/src/v1.rs",
        import: None,
    },
    Source {
        schema: "proto/duydas/v1/requests.proto",
        package: "duydas.v1",
        title: "The bodies of the requests over HTTPS, and of their answers, in protocol version 1.",
        output: "crates/duydas-proto/src/requests.rs",
        import: Some(Import {
            path: "duydas/v1/gateway.proto",
            schema: "proto/duydas/v1/gateway.proto",
            module: "v1",
        }),
    },
    Source {
        schema: "proto/duydas/device/record.proto",
        package: "duydas.device",
        title: "What the client keeps on the device.",
        output: "crates/duydas-proto/src/device.rs",
        import: None,
    },
    Source {
        schema: "crates/duydas-proto/src/tests/shapes.proto",
        package: "duydas.shapes",
        title: "Messages that try the generator.",
        output: "crates/duydas-proto/src/tests/shapes.rs",
        import: None,
    },
];

/// Names that the generated code uses for something else.
const TAKEN: [&str; 12] = [
    "DecodeError",
    "Err",
    "Message",
    "None",
    "Ok",
    "Option",
    "Result",
    "Self",
    "Some",
    "String",
    "Value",
    "Vec",
];

/// Words that Rust keeps for itself, now or later.
const KEYWORDS: [&str; 51] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

pub(crate) fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let check = match args {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err("proto-gen takes only --check".into()),
    };
    for source in &SOURCES {
        let output = source.output;
        let schema = read(root, source)?;
        let generated = rustfmt(root, &generate(&schema, source))?;
        let file = root.join(output);
        if check {
            let committed = std::fs::read_to_string(&file).unwrap_or_default();
            if committed.replace("\r\n", "\n") != generated {
                return Err(format!(
                    "{output} is out of date: run cargo xtask proto-gen"
                ));
            }
            println!("{output} is up to date");
        } else {
            std::fs::write(&file, generated).map_err(|e| format!("{output}: {e}"))?;
            println!("wrote {output}");
        }
    }
    Ok(())
}

fn read(root: &Path, source: &Source) -> Result<Schema, String> {
    let read = |path: &str| {
        std::fs::read_to_string(root.join(path)).map_err(|error| format!("{path}: {error}"))
    };
    let other = match source.import {
        Some(import) => {
            let other = parse(&read(import.schema)?, source.package, None);
            Some((
                import.path,
                other.map_err(|e| format!("{}:{e}", import.schema))?,
            ))
        }
        None => None,
    };
    let other = other.as_ref().map(|(path, schema)| (*path, schema));
    parse(&read(source.schema)?, source.package, other)
        .map_err(|e| format!("{}:{e}", source.schema))
}

fn rustfmt(root: &Path, source: &str) -> Result<String, String> {
    let dir = root.join("target");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join("proto-gen.rs");
    std::fs::write(&file, source).map_err(|e| format!("{}: {e}", file.display()))?;
    let status = Command::new("rustfmt")
        .args(["--edition", "2024", "--config-path"])
        .arg(root.join("rustfmt.toml"))
        .arg(&file)
        .status()
        .map_err(|e| format!("rustfmt: {e}"))?;
    if !status.success() {
        return Err("rustfmt failed on the generated types".into());
    }
    let formatted =
        std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(formatted.replace("\r\n", "\n"))
}

#[derive(Debug, Default)]
struct Schema {
    messages: Vec<Message>,
    enums: Vec<Enum>,
    /// The messages of the other schema that it uses.
    imported: BTreeSet<String>,
}

#[derive(Debug)]
struct Message {
    name: String,
    doc: Vec<String>,
    members: Vec<Member>,
    line: usize,
}

#[derive(Debug)]
enum Member {
    Field(Field),
    OneOf {
        name: String,
        doc: Vec<String>,
        fields: Vec<Field>,
    },
}

#[derive(Debug)]
struct Field {
    name: String,
    doc: Vec<String>,
    kind: Kind,
    label: Label,
    number: u32,
    redact: bool,
    line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Label {
    Plain,
    Optional,
    Repeated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Bool,
    Uint32,
    Uint64,
    Text,
    Bytes,
    Enum(String),
    Message(String),
}

#[derive(Debug)]
struct Enum {
    name: String,
    doc: Vec<String>,
    /// The value's name in the schema and in Rust, its number and its comment.
    values: Vec<(String, String, u32, Vec<String>)>,
}

#[derive(Debug)]
struct Token {
    text: String,
    line: usize,
    /// The comment lines right above it.
    doc: Vec<String>,
}

fn tokens(source: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut doc: Vec<String> = Vec::new();
    for (index, text) in source.lines().enumerate() {
        let line = index + 1;
        let mut rest = text.trim();
        if rest.is_empty() {
            doc.clear();
        }
        while !rest.is_empty() {
            if let Some(comment) = rest.strip_prefix("//") {
                if rest.len() < text.trim().len() {
                    return Err(format!("{line}: a comment goes above what it is about"));
                }
                doc.push(comment.trim().to_owned());
                break;
            }
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
            let first = rest.chars().next().unwrap_or_default();
            let len = if word(first) {
                rest.find(|c| !word(c)).unwrap_or(rest.len())
            } else if first == '"' {
                let end = rest[1..]
                    .find('"')
                    .ok_or(format!("{line}: a string without an end"))?;
                end + 2
            } else if "{}[]=;".contains(first) {
                1
            } else {
                return Err(format!("{line}: {first:?} is not known here"));
            };
            tokens.push(Token {
                text: rest[..len].to_owned(),
                line,
                doc: std::mem::take(&mut doc),
            });
            rest = rest[len..].trim_start();
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token>>,
    line: usize,
}

impl Parser {
    fn next(&mut self) -> Result<Token, String> {
        let token = self
            .tokens
            .next()
            .ok_or(format!("{}: the file ends too early", self.line))?;
        self.line = token.line;
        Ok(token)
    }

    fn expect(&mut self, text: &str) -> Result<(), String> {
        let token = self.next()?;
        if token.text == text {
            return Ok(());
        }
        Err(self.error(&format!("{text} belongs here, not {}", token.text)))
    }

    fn accept(&mut self, text: &str) -> bool {
        self.tokens.next_if(|token| token.text == text).is_some()
    }

    fn error(&self, message: &str) -> String {
        format!("{}: {message}", self.line)
    }

    fn name(&mut self, upper: bool) -> Result<String, String> {
        let token = self.next()?;
        self.checked(token.text, upper)
    }

    /// CamelCase or snake_case, as the names in Rust are made from them, and none that has
    /// another meaning there.
    fn checked(&self, name: String, upper: bool) -> Result<String, String> {
        let first = name.chars().next().unwrap_or_default();
        let fits = if upper {
            first.is_ascii_uppercase() && name.chars().all(|c| c.is_ascii_alphanumeric())
        } else {
            first.is_ascii_lowercase() && !name.contains(|c: char| c.is_ascii_uppercase())
        };
        if !fits || !words_apart(&name) {
            return Err(self.error(&format!("{name} is not a name for this")));
        }
        if TAKEN.contains(&name.as_str()) || KEYWORDS.contains(&name.as_str()) {
            return Err(self.error(&format!("{name} means something else in Rust")));
        }
        Ok(name)
    }

    fn number(&mut self) -> Result<u32, String> {
        let token = self.next()?;
        number(&token.text).map_err(|e| self.error(&e))
    }

    fn field(&mut self, first: Token, in_oneof: bool) -> Result<Field, String> {
        let line = first.line;
        let (label, kind) = match first.text.as_str() {
            "optional" | "repeated" if in_oneof => {
                return Err(self.error("a member of a oneof has no label"));
            }
            "optional" => (Label::Optional, self.next()?.text),
            "repeated" => (Label::Repeated, self.next()?.text),
            _ => (Label::Plain, first.text),
        };
        let kind = match kind.as_str() {
            "bool" => Kind::Bool,
            "uint32" => Kind::Uint32,
            "uint64" => Kind::Uint64,
            "string" => Kind::Text,
            "bytes" => Kind::Bytes,
            // `resolve` finds out whether it is an enum.
            _ => Kind::Message(self.checked(kind, true)?),
        };
        let name = self.name(false)?;
        self.expect("=")?;
        let number = self.number()?;
        field_number(number).map_err(|e| self.error(&e))?;
        let redact = self.accept("[");
        if redact {
            for text in ["debug_redact", "=", "true", "]"] {
                self.expect(text)?;
            }
        }
        self.expect(";")?;
        Ok(Field {
            name,
            doc: first.doc,
            kind,
            label,
            number,
            redact,
            line,
        })
    }

    /// The name or the number after `reserved`.
    fn reserved(
        &mut self,
        used: &mut Used,
        fits: fn(u32) -> Result<(), String>,
    ) -> Result<(), String> {
        let token = self.next()?;
        if let Some(name) = token.text.strip_prefix('"') {
            used.name(name.trim_end_matches('"'))
        } else {
            number(&token.text).and_then(|number| {
                fits(number)?;
                used.number(number)
            })
        }
        .map_err(|e| self.error(&e))?;
        self.expect(";")
    }

    fn message(&mut self, doc: Vec<String>) -> Result<Message, String> {
        let name = self.name(true)?;
        let line = self.line;
        self.expect("{")?;
        let mut used = Used::default();
        let mut members = Vec::new();
        loop {
            let token = self.next()?;
            match token.text.as_str() {
                "}" => break,
                "reserved" => self.reserved(&mut used, field_number)?,
                "oneof" => {
                    let doc = token.doc;
                    let name = self.name(false)?;
                    used.name(&name).map_err(|e| self.error(&e))?;
                    self.expect("{")?;
                    let mut fields = Vec::new();
                    loop {
                        let token = self.next()?;
                        if token.text == "}" {
                            break;
                        }
                        let field = self.field(token, true)?;
                        used.field(&field).map_err(|e| self.error(&e))?;
                        if field.redact {
                            return Err(self.error("a member of a oneof cannot be redacted here"));
                        }
                        fields.push(field);
                    }
                    if fields.is_empty() {
                        return Err(self.error("a oneof has at least one member"));
                    }
                    members.push(Member::OneOf { name, doc, fields });
                }
                _ => {
                    let field = self.field(token, false)?;
                    used.field(&field).map_err(|e| self.error(&e))?;
                    members.push(Member::Field(field));
                }
            }
        }
        Ok(Message {
            name,
            doc,
            members,
            line,
        })
    }

    fn enumeration(&mut self, doc: Vec<String>) -> Result<Enum, String> {
        let name = self.name(true)?;
        self.expect("{")?;
        let prefix = format!("{}_", upper_snake(&name));
        let mut used = Used::default();
        let mut values = Vec::new();
        loop {
            let token = self.next()?;
            match token.text.as_str() {
                "}" => break,
                "reserved" => {
                    self.reserved(&mut used, enum_number)?;
                    continue;
                }
                _ => {}
            }
            let short = token.text.strip_prefix(&prefix).filter(|short| {
                short.starts_with(|c: char| c.is_ascii_uppercase())
                    && !short.contains(|c: char| c.is_ascii_lowercase())
                    && words_apart(short)
            });
            let short = short
                .ok_or_else(|| self.error(&format!("the name of a value begins with {prefix}")))?
                .to_owned();
            self.expect("=")?;
            let number = self.number()?;
            enum_number(number).map_err(|e| self.error(&e))?;
            if values.is_empty() && (number != 0 || short != "UNSPECIFIED") {
                return Err(self.error(&format!("the first value is {prefix}UNSPECIFIED = 0")));
            }
            used.number(number)
                .and_then(|()| used.name(&token.text))
                .map_err(|e| self.error(&e))?;
            self.expect(";")?;
            values.push((token.text, short, number, token.doc));
        }
        if values.is_empty() {
            return Err(self.error("an enum has at least one value"));
        }
        Ok(Enum { name, doc, values })
    }
}

/// A number as it is usually written: `010` would be 8 to other tools.
fn number(text: &str) -> Result<u32, String> {
    let zeros = text.len() > 1 && text.starts_with('0');
    text.parse()
        .ok()
        .filter(|_| !zeros)
        .ok_or(format!("{text} is not a number"))
}

fn field_number(number: u32) -> Result<(), String> {
    if (1..1 << 29).contains(&number) && !(19_000..20_000).contains(&number) {
        Ok(())
    } else {
        Err(format!("{number} cannot be the number of a field"))
    }
}

fn enum_number(number: u32) -> Result<(), String> {
    i32::try_from(number)
        .map(|_| ())
        .map_err(|_| format!("{number} is not an int32"))
}

/// Whether each `_` stands between two words that begin with a letter. Otherwise names that
/// differ here could be the same in Rust or in Protobuf's JSON.
fn words_apart(name: &str) -> bool {
    name.split('_')
        .all(|word| word.starts_with(|c: char| c.is_ascii_alphabetic()))
        && !name.contains('.')
}

/// The names and numbers a message or an enum has given out already.
#[derive(Default)]
struct Used {
    names: BTreeSet<String>,
    numbers: BTreeSet<u32>,
}

impl Used {
    fn name(&mut self, name: &str) -> Result<(), String> {
        if self.names.insert(name.to_owned()) {
            Ok(())
        } else {
            Err(format!("the name {name} is taken"))
        }
    }

    fn number(&mut self, number: u32) -> Result<(), String> {
        if self.numbers.insert(number) {
            Ok(())
        } else {
            Err(format!("the number {number} is taken"))
        }
    }

    fn field(&mut self, field: &Field) -> Result<(), String> {
        self.name(&field.name)?;
        self.number(field.number)
    }
}

/// `other` is a schema that may be imported, and the path under which it is. That may not import
/// another one itself.
fn parse(source: &str, package: &str, other: Option<(&str, &Schema)>) -> Result<Schema, String> {
    let mut parser = Parser {
        tokens: tokens(source)?.into_iter().peekable(),
        line: 1,
    };
    for text in ["syntax", "=", "\"proto3\"", ";", "package", package, ";"] {
        parser.expect(text)?;
    }
    let mut schema = Schema::default();
    let mut names = Used::default();
    let mut there = BTreeSet::new();
    if parser.accept("import") {
        let path = parser.next()?.text;
        let known = other.filter(|(known, _)| path == format!("\"{known}\""));
        let (_, other) =
            known.ok_or_else(|| parser.error(&format!("{path} cannot be imported here")))?;
        parser.expect(";")?;
        // They share the package, so no name can be in both.
        for message in &other.messages {
            names.name(&message.name)?;
            there.insert(message.name.clone());
        }
        for item in &other.enums {
            names.name(&item.name)?;
            for (value, ..) in &item.values {
                names.name(value)?;
            }
        }
    }
    while parser.tokens.peek().is_some() {
        let token = parser.next()?;
        let name = match token.text.as_str() {
            "message" => {
                let message = parser.message(token.doc)?;
                for member in &message.members {
                    if let Member::OneOf { name, .. } = member {
                        names
                            .name(&oneof_type(&message.name, name))
                            .map_err(|e| parser.error(&e))?;
                    }
                }
                schema.messages.push(message);
                schema.messages.last().map(|m| m.name.clone())
            }
            "enum" => {
                let item = parser.enumeration(token.doc)?;
                // In Protobuf the values stand beside the enum, not within it.
                for (value, ..) in &item.values {
                    names.name(value).map_err(|e| parser.error(&e))?;
                }
                schema.enums.push(item);
                schema.enums.last().map(|e| e.name.clone())
            }
            other => return Err(parser.error(&format!("{other} is not known here"))),
        };
        names
            .name(&name.unwrap_or_default())
            .map_err(|e| parser.error(&e))?;
    }
    resolve(&mut schema, &there)?;
    Ok(schema)
}

/// Tells enums from messages, and refuses what the types cannot express. `there` are the messages
/// of the other schema.
fn resolve(schema: &mut Schema, there: &BTreeSet<String>) -> Result<(), String> {
    let enums: BTreeSet<String> = schema.enums.iter().map(|e| e.name.clone()).collect();
    let messages: BTreeSet<String> = schema.messages.iter().map(|m| m.name.clone()).collect();
    let mut uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for message in &mut schema.messages {
        for field in message.members.iter_mut().flat_map(Member::fields_mut) {
            let error = |text: String| Err(format!("{}: {text}", field.line));
            if let Kind::Message(name) = &field.kind {
                if enums.contains(name) {
                    field.kind = Kind::Enum(name.clone());
                } else if messages.contains(name) {
                    uses.entry(message.name.clone())
                        .or_default()
                        .insert(name.clone());
                } else if there.contains(name) {
                    // Those do not know the messages here, so none can hold itself through them.
                    schema.imported.insert(name.clone());
                } else {
                    return error(format!("there is no {name}"));
                }
            }
            let listed = matches!(field.kind, Kind::Text | Kind::Bytes | Kind::Message(_));
            if field.label == Label::Repeated && !listed {
                return error("lists of numbers are not known here".into());
            }
            let hidden = matches!(field.kind, Kind::Text | Kind::Bytes);
            if field.redact && (!hidden || field.label != Label::Plain) {
                return error("only a plain string or bytes can be redacted here".into());
            }
        }
    }
    // A message within itself would let a few bytes nest as deep as they like.
    let mut left = messages;
    while !left.is_empty() {
        let before = left.len();
        left = left
            .iter()
            .filter(|name| uses.get(*name).is_some_and(|used| !used.is_disjoint(&left)))
            .cloned()
            .collect();
        if left.len() == before {
            let line = schema
                .messages
                .iter()
                .find(|m| left.contains(&m.name))
                .map_or(1, |m| m.line);
            let names: Vec<String> = left.into_iter().collect();
            return Err(format!(
                "{line}: a message holds itself, among {}",
                names.join(", ")
            ));
        }
    }
    Ok(())
}

impl Member {
    fn fields(&self) -> &[Field] {
        match self {
            Self::Field(field) => std::slice::from_ref(field),
            Self::OneOf { fields, .. } => fields,
        }
    }

    fn fields_mut(&mut self) -> &mut [Field] {
        match self {
            Self::Field(field) => std::slice::from_mut(field),
            Self::OneOf { fields, .. } => fields,
        }
    }
}

fn upper_snake(name: &str) -> String {
    let mut out = String::new();
    for (index, c) in name.chars().enumerate() {
        if index > 0 && c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

fn camel(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|c| c.to_ascii_uppercase())
                .into_iter()
                .chain(chars)
                .collect::<String>()
        })
        .collect()
}

fn oneof_type(message: &str, name: &str) -> String {
    format!("{message}{}", camel(name))
}

impl Kind {
    fn rust(&self) -> &str {
        match self {
            Self::Bool => "bool",
            Self::Uint32 => "u32",
            Self::Uint64 => "u64",
            Self::Text => "String",
            Self::Bytes => "Vec<u8>",
            Self::Enum(name) | Self::Message(name) => name,
        }
    }

    /// Whether `value` is not the default, which is not written.
    fn is_set(&self, value: &str) -> String {
        match self {
            Self::Bool => value.to_owned(),
            Self::Uint32 | Self::Uint64 => format!("{value} != 0"),
            Self::Text | Self::Bytes => format!("!{value}.is_empty()"),
            Self::Enum(name) => format!("{value} != {name}::UNSPECIFIED"),
            Self::Message(_) => unreachable!("a message is an Option"),
        }
    }

    /// The function of `wire` for it, and its argument from `value`. `place` is a reference.
    fn writer(&self, value: &str, place: bool) -> (&'static str, String) {
        let star = if place { "*" } else { "" };
        match self {
            Self::Bool | Self::Uint32 => ("number", format!("u64::from({star}{value})")),
            Self::Uint64 => ("number", format!("{star}{value}")),
            // An int32 below zero is written as 64 bits.
            Self::Enum(_) => ("number", format!("i64::from({value}.0) as u64")),
            Self::Text => ("bytes", format!("{value}.as_bytes()")),
            Self::Bytes if place => ("bytes", value.to_owned()),
            Self::Bytes => ("bytes", format!("&{value}")),
            Self::Message(_) if place => ("message", value.to_owned()),
            Self::Message(_) => ("message", format!("&{value}")),
        }
    }

    fn len(&self, number: u32, value: &str, place: bool) -> String {
        let (function, argument) = self.writer(value, place);
        match self {
            Self::Text | Self::Bytes => format!("wire::bytes_len({number}, {value}.len())"),
            _ => format!("wire::{function}_len({number}, {argument})"),
        }
    }

    fn put(&self, number: u32, value: &str, place: bool) -> String {
        let (function, argument) = self.writer(value, place);
        format!("wire::put_{function}(out, {number}, {argument})")
    }

    /// The pattern of `Value` it is read from, and the value in Rust.
    fn reader(&self) -> (&'static str, String) {
        match self {
            Self::Bool => ("Varint", "value != 0".into()),
            // As Protobuf has it, the upper bits of a number that is too large are dropped.
            Self::Uint32 => ("Varint", "value as u32".into()),
            Self::Uint64 => ("Varint", "value".into()),
            Self::Enum(name) => ("Varint", format!("{name}(value as i32)")),
            Self::Text => ("Bytes", "wire::text(value)?".into()),
            Self::Bytes => ("Bytes", "value.to_vec()".into()),
            Self::Message(name) => ("Bytes", format!("{name}::decode(value)?")),
        }
    }
}

fn docs(out: &mut String, doc: &[String]) {
    for line in doc {
        let _ = writeln!(out, "/// {line}");
    }
}

fn generate(schema: &Schema, source: &Source) -> String {
    let Source {
        title,
        schema: path,
        ..
    } = source;
    // The lints are about messages with one field or none.
    let mut out = format!(
        "//! {title}\n//!\n\
         //! Generated by `cargo xtask proto-gen` from `{path}`: do not edit.\n\n\
         #![allow(unused_mut, unused_variables, clippy::let_and_return, \
         clippy::match_single_binding, clippy::single_match)]\n\n\
         use std::fmt;\n\n"
    );
    if let (Some(import), false) = (source.import, schema.imported.is_empty()) {
        let names: Vec<&str> = schema.imported.iter().map(String::as_str).collect();
        let _ = writeln!(
            out,
            "use crate::{}::{{{}}};",
            import.module,
            names.join(", ")
        );
    }
    out.push_str("use crate::wire::{self, DecodeError, Message, Value};\n");
    for message in &schema.messages {
        generate_message(&mut out, message);
    }
    for item in &schema.enums {
        generate_enum(&mut out, item);
    }
    out
}

fn generate_message(out: &mut String, message: &Message) {
    let name = &message.name;
    let redacts = message.members.iter().any(|m| m.fields()[0].redact);
    out.push('\n');
    docs(out, &message.doc);
    let debug = if redacts { "" } else { "Debug, " };
    let _ = writeln!(
        out,
        "#[derive(Clone, {debug}Default, PartialEq, Eq)]\npub struct {name} {{"
    );
    let (mut lens, mut puts, mut merges) = (String::new(), String::new(), String::new());
    for member in &message.members {
        match member {
            Member::Field(field) => {
                docs(out, &field.doc);
                generate_field(out, field, &mut lens, &mut puts, &mut merges);
            }
            Member::OneOf {
                name: oneof,
                doc,
                fields,
            } => {
                docs(out, doc);
                let kind = oneof_type(name, oneof);
                let _ = writeln!(out, "pub {oneof}: Option<{kind}>,");
                let (mut len_arms, mut put_arms) = (String::new(), String::new());
                for field in fields {
                    let (number, variant) = (field.number, camel(&field.name));
                    let len = field.kind.len(number, "value", true);
                    let put = field.kind.put(number, "value", true);
                    let _ = writeln!(len_arms, "Some({kind}::{variant}(value)) => {len},");
                    let _ = writeln!(put_arms, "Some({kind}::{variant}(value)) => {put},");
                    let (pattern, value) = field.kind.reader();
                    let set = format!("self.{oneof} = Some({kind}::{variant}({value}))");
                    if matches!(field.kind, Kind::Message(_)) {
                        // The same message again adds to the one before.
                        let _ = writeln!(
                            merges,
                            "({number}, Value::{pattern}(value)) => match &mut self.{oneof} {{\
                             Some({kind}::{variant}(message)) => message.merge(value)?,\
                             _ => {set}, }},"
                        );
                    } else {
                        let _ = writeln!(merges, "({number}, Value::{pattern}(value)) => {set},");
                    }
                }
                let _ = writeln!(
                    lens,
                    "len += match &self.{oneof} {{ {len_arms} None => 0 }};"
                );
                let _ = writeln!(puts, "match &self.{oneof} {{ {put_arms} None => {{}} }}");
            }
        }
    }
    let _ = writeln!(
        out,
        "}}\n\nimpl Message for {name} {{\n\
         fn encoded_len(&self) -> usize {{ let mut len = 0; {lens} len }}\n\n\
         fn encode_to(&self, out: &mut Vec<u8>) {{ {puts} }}\n\n\
         fn merge_field(&mut self, number: u32, value: Value<'_>) -> Result<(), DecodeError> {{\n\
         match (number, value) {{ {merges} _ => {{}} }}\nOk(())\n}}\n}}"
    );
    if redacts {
        let mut fields = String::new();
        for member in &message.members {
            let (name, redact) = match member {
                Member::Field(field) => (&field.name, field.redact),
                Member::OneOf { name, .. } => (name, false),
            };
            let value = if redact {
                format!("wire::Redacted(self.{name}.len())")
            } else {
                format!("self.{name}")
            };
            let _ = write!(fields, ".field(\"{name}\", &{value})");
        }
        let _ = writeln!(
            out,
            "\nimpl fmt::Debug for {name} {{\n\
             fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {{\n\
             f.debug_struct(\"{name}\"){fields}.finish()\n}}\n}}"
        );
    }
    for member in &message.members {
        if let Member::OneOf {
            name: oneof,
            fields,
            ..
        } = member
        {
            let _ = writeln!(
                out,
                "\n/// What [`{name}::{oneof}`] can be.\n\
                 #[derive(Clone, Debug, PartialEq, Eq)]\npub enum {} {{",
                oneof_type(name, oneof)
            );
            for field in fields {
                docs(out, &field.doc);
                let _ = writeln!(out, "{}({}),", camel(&field.name), field.kind.rust());
            }
            out.push_str("}\n");
        }
    }
}

fn generate_field(
    out: &mut String,
    field: &Field,
    lens: &mut String,
    puts: &mut String,
    merges: &mut String,
) {
    let Field {
        name, kind, number, ..
    } = field;
    let rust = kind.rust();
    let place = format!("self.{name}");
    let (pattern, value) = kind.reader();
    let (ty, open, set) = match (field.label, kind) {
        (Label::Repeated, _) => (
            format!("Vec<{rust}>"),
            format!("for value in &{place}"),
            format!("{place}.push({value})"),
        ),
        (_, Kind::Message(_)) => (
            format!("Option<{rust}>"),
            format!("if let Some(value) = &{place}"),
            format!("{place}.get_or_insert_default().merge(value)?"),
        ),
        (Label::Optional, _) => (
            format!("Option<{rust}>"),
            format!("if let Some(value) = &{place}"),
            format!("{place} = Some({value})"),
        ),
        (Label::Plain, _) => (
            rust.to_owned(),
            format!("if {}", kind.is_set(&place)),
            format!("{place} = {value}"),
        ),
    };
    let plain = field.label == Label::Plain && !matches!(kind, Kind::Message(_));
    let (value, by_ref) = if plain {
        (place.as_str(), false)
    } else {
        ("value", true)
    };
    let _ = writeln!(out, "pub {name}: {ty},");
    let len = kind.len(*number, value, by_ref);
    let put = kind.put(*number, value, by_ref);
    let _ = writeln!(lens, "{open} {{ len += {len}; }}");
    let _ = writeln!(puts, "{open} {{ {put}; }}");
    let _ = writeln!(merges, "({number}, Value::{pattern}(value)) => {set},");
}

fn generate_enum(out: &mut String, item: &Enum) {
    let name = &item.name;
    out.push('\n');
    docs(out, &item.doc);
    let _ = writeln!(
        out,
        "///\n/// A number that this version does not know is kept as it is.\n\
         #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]\npub struct {name}(pub i32);\n\n\
         impl {name} {{"
    );
    let mut arms = String::new();
    for (_, short, number, doc) in &item.values {
        docs(out, doc);
        let _ = writeln!(out, "pub const {short}: Self = Self({number});");
        let _ = writeln!(arms, "Self::{short} => f.write_str(\"{short}\"),");
    }
    let _ = writeln!(
        out,
        "}}\n\nimpl fmt::Debug for {name} {{\n\
         fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {{\n\
         match *self {{ {arms} Self(number) => write!(f, \"{name}({{number}})\"), }}\n}}\n}}"
    );
}

#[cfg(test)]
mod tests;
