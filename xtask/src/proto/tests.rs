use super::{SOURCES, Schema, generate, parse, read};

const HEAD: &str = "syntax = \"proto3\";\npackage duydas.v1;\n";

fn refused(body: &str) -> String {
    match parse(&format!("{HEAD}{body}"), "duydas.v1", None) {
        Ok(schema) => panic!("taken: {body}\n{schema:?}"),
        Err(error) => error,
    }
}

#[test]
fn the_schemas_are_taken() {
    let mut enums = 0;
    for source in &SOURCES {
        let path = crate::workspace_root().join(source.schema);
        let text = std::fs::read_to_string(path).expect("the schema");
        let schema = read(&crate::workspace_root(), source).expect("parsed");
        // Nothing is left out. A schema need not have an enum.
        let count = |word: &str| text.lines().filter(|line| line.starts_with(word)).count();
        assert_eq!(
            schema.messages.len(),
            count("message "),
            "{}",
            source.schema
        );
        assert_eq!(schema.enums.len(), count("enum "), "{}", source.schema);
        assert!(!schema.messages.is_empty());
        enums += schema.enums.len();
    }
    assert!(enums > 0);
}

#[test]
fn comments_labels_and_numbers_reach_the_types() {
    let text = format!(
        "{HEAD}// Lost.\n\n// A thing.\n// Two lines.\nmessage Thing {{\n  reserved 2;\n  \
         reserved \"old\";\n  // Its flag.\n  bool flag = 1;\n  optional uint32 much = 3;\n  \
         repeated string names = 4;\n  Colour colour = 536870911;\n  Other other = 5;\n}}\n\
         message Other {{}}\nenum Colour {{\n  COLOUR_UNSPECIFIED = 0;\n  COLOUR_DARK_RED = 7;\n}}\n"
    );
    let schema = parse(&text, "duydas.v1", None).expect("parsed");
    let types = generate(&schema, &SOURCES[0]);
    for part in [
        "/// A thing.\n/// Two lines.\n#[derive(Clone, Debug, Default, PartialEq, Eq)]\npub struct Thing",
        "/// Its flag.\npub flag: bool,",
        "pub much: Option<u32>,",
        "pub names: Vec<String>,",
        "pub colour: Colour,",
        "pub other: Option<Other>,",
        "if self.colour != Colour::UNSPECIFIED",
        "(536870911, Value::Varint(value)) => self.colour = Colour(value as i32)",
        "(5, Value::Bytes(value)) => self.other.get_or_insert_default().merge(value)?",
        "pub const DARK_RED: Self = Self(7);",
    ] {
        assert!(types.contains(part), "{part}\n{types}");
    }
    assert!(!types.contains("Lost"));
}

#[test]
fn what_would_break_the_protocol_is_refused() {
    for (body, error) in [
        (
            "message A {\n bool a = 1;\n bool b = 1;\n}",
            "5: the number 1 is taken",
        ),
        (
            "message A {\n bool a = 1;\n bool a = 2;\n}",
            "5: the name a is taken",
        ),
        (
            "message A {\n reserved 3;\n bool a = 3;\n}",
            "the number 3 is taken",
        ),
        (
            "message A {\n bool a = 3;\n reserved 3;\n}",
            "the number 3 is taken",
        ),
        (
            "message A {\n reserved \"a\";\n bool a = 3;\n}",
            "the name a is taken",
        ),
        (
            "message A {\n bool a = 1;\n oneof k {\n bool b = 1;\n }\n}",
            "the number 1 is taken",
        ),
        (
            "message A {\n bool a = 1;\n oneof a {\n bool b = 2;\n }\n}",
            "the name a is taken",
        ),
        ("message A { bool a = 0; }", "cannot be the number"),
        ("message A { bool a = 536870912; }", "cannot be the number"),
        ("message A { bool a = 19000; }", "cannot be the number"),
        ("message A { bool a = 19999; }", "cannot be the number"),
        ("message A {}\nmessage A {}", "the name A is taken"),
        (
            "message A {}\nenum A { A_UNSPECIFIED = 0; }",
            "the name A is taken",
        ),
        (
            "message AKind {}\nmessage A { oneof kind { bool a = 1; } }",
            "AKind is taken",
        ),
        ("enum E { E_ONE = 1; }", "the first value is E_UNSPECIFIED"),
        (
            "enum E { E_UNSPECIFIED = 1; }",
            "the first value is E_UNSPECIFIED",
        ),
        ("enum E { E_NONE = 0; }", "the first value is E_UNSPECIFIED"),
        ("enum E { E_UNSPECIFIED = 0; ONE = 1; }", "begins with E_"),
        (
            "enum E { E_UNSPECIFIED = 0; E_A = 0; }",
            "the number 0 is taken",
        ),
        (
            "enum E { E_UNSPECIFIED = 0; reserved 1; E_A = 1; }",
            "the number 1 is taken",
        ),
        ("enum E { E_UNSPECIFIED = 0; E_A = 2147483648; }", "int32"),
        ("enum E {}", "at least one value"),
        ("message A { reserved 0; }", "cannot be the number"),
        ("message A { reserved 536870912; }", "cannot be the number"),
        (
            "enum E { E_UNSPECIFIED = 0; reserved 2147483648; }",
            "int32",
        ),
        // Another tool would read 8.
        ("message A { bool a = 010; }", "010 is not a number"),
        ("message A { reserved 010; }", "010 is not a number"),
        // The same names in JSON.
        (
            "message A { bool a_1 = 1; bool a1 = 2; }",
            "a_1 is not a name",
        ),
        ("message A { bool a__b = 1; }", "a__b is not a name"),
        ("message A { bool a_ = 1; }", "a_ is not a name"),
        ("message A { a.b c = 1; }", "a.b is not a name"),
        ("message A { bool a.b = 1; }", "a.b is not a name"),
        ("enum A { A_UNSPECIFIED = 0; A_X_1 = 1; }", "begins with A_"),
        (
            "enum A { A_UNSPECIFIED = 0; A_B_X = 1; }\nenum AB { A_B_UNSPECIFIED = 0; A_B_X = 1; }",
            "the name A_B_X is taken",
        ),
    ] {
        let got = refused(body);
        assert!(got.contains(error), "{body}: {got}");
    }
}

#[test]
fn what_the_types_do_not_know_is_refused() {
    for (body, error) in [
        (
            "message A { sint32 a = 1; }",
            "sint32 is not a name for this",
        ),
        ("message A { Lost a = 1; }", "3: there is no Lost"),
        ("message A { repeated uint64 a = 1; }", "lists of numbers"),
        (
            "message A { repeated E a = 1; }\nenum E { E_UNSPECIFIED = 0; }",
            "lists of numbers",
        ),
        ("message A { oneof k {} }", "at least one member"),
        ("message A { oneof k { optional bool a = 1; } }", "no label"),
        (
            "message A { oneof k { repeated string a = 1; } }",
            "no label",
        ),
        (
            "message A { oneof k { string a = 1 [debug_redact = true]; } }",
            "cannot be redacted",
        ),
        (
            "message A { uint64 a = 1 [debug_redact = true]; }",
            "only a plain string",
        ),
        (
            "message A { optional string a = 1 [debug_redact = true]; }",
            "only a plain string",
        ),
        (
            "message A { string a = 1 [deprecated = true]; }",
            "debug_redact belongs here",
        ),
        (
            "message A { string camelCase = 1; }",
            "camelCase is not a name",
        ),
        ("message lower {}", "lower is not a name"),
        ("message Message {}", "3: Message means something else"),
        (
            "enum Value { VALUE_UNSPECIFIED = 0; }",
            "Value means something else",
        ),
        ("message Self {}", "Self means something else"),
        (
            "message A {\n string type = 1;\n}",
            "4: type means something else",
        ),
        (
            "message A { oneof self { bool a = 1; } }",
            "self means something else",
        ),
        (
            "message A { oneof k { bool self = 1; } }",
            "self means something else",
        ),
        ("message A { message B {} }", "message is not a name"),
        (
            "message A { A a = 1; }",
            "3: a message holds itself, among A",
        ),
        (
            "message C { repeated A a = 1; }\nmessage A { oneof k { B b = 1; } }\n\
             message B { optional A a = 1; }",
            "a message holds itself, among A, B, C",
        ),
        (
            "import \"other.proto\";",
            "\"other.proto\" cannot be imported",
        ),
        (
            "message A {}\nimport \"a.proto\";",
            "import is not known here",
        ),
        (
            "message A { bool a = 1; // after\n}",
            "a comment goes above",
        ),
        ("message A { string a = 1 [x = \"open]; }", "without an end"),
        ("message A { bool a = 1;", "the file ends too early"),
        ("message A { bool a = -1; }", "'-' is not known here"),
    ] {
        let got = refused(body);
        assert!(got.contains(error), "{body}: {got}");
    }
    assert!(parse("syntax = \"proto2\";", "duydas.v1", None).is_err());
    assert!(parse("syntax = \"proto3\";\npackage other.v1;", "duydas.v1", None).is_err());
}

#[test]
fn another_schema_can_be_imported() {
    let other = "message Thing {}\nenum E { E_UNSPECIFIED = 0; E_F_UNSPECIFIED = 1; }";
    let other = parse(&format!("{HEAD}{other}"), "duydas.v1", None).expect("parsed");
    let parsed = |body: &str| -> Result<Schema, String> {
        let text = format!("{HEAD}import \"a/b.proto\";\n{body}");
        parse(&text, "duydas.v1", Some(("a/b.proto", &other)))
    };
    let schema = parsed("message A { repeated Thing a = 1; }").expect("taken");
    let types = generate(&schema, &SOURCES[1]);
    assert!(types.contains("use crate::v1::{Thing};"), "{types}");
    assert!(types.contains("pub a: Vec<Thing>,"), "{types}");
    // What it does not use is not there.
    let schema = parsed("message A { bool a = 1; }").expect("taken");
    assert!(!generate(&schema, &SOURCES[1]).contains("crate::v1"));
    for (body, error) in [
        ("message Thing {}", "the name Thing is taken"),
        ("message E {}", "the name E is taken"),
        (
            "enum EF { E_F_UNSPECIFIED = 0; }",
            "the name E_F_UNSPECIFIED is taken",
        ),
        ("message A { E a = 1; }", "there is no E"),
        ("import \"a/b.proto\";", "import is not known here"),
    ] {
        let got = parsed(body).err().unwrap_or_default();
        assert!(got.contains(error), "{body}: {got}");
    }
}
