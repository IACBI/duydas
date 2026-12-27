//! `cargo xtask wayland-gen [--check]`: generates duydas-sys's Wayland protocol tables
//! (message signatures, opcodes and enum values) from the protocols' XML.
//!
//! The XML files are downloaded once into `target/wayland-protocols` with curl, at pinned
//! revisions. `--check` fails if the committed file differs from what they produce, instead
//! of writing it.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const OUTPUT: &str = "crates/duydas-sys/src/window/wayland/protocol.rs";

const WAYLAND: &str = "https://gitlab.freedesktop.org/wayland/wayland/-/raw/1.23.1";
const PROTOCOLS: &str = "https://gitlab.freedesktop.org/wayland/wayland-protocols/-/raw/1.46";
const WLROOTS: &str = "https://gitlab.freedesktop.org/wlroots/wlroots/-/raw/0.18.2";
const WLR_PROTOCOLS: &str = "https://gitlab.freedesktop.org/wlroots/wlr-protocols/-/raw/1106a4a1c57562ddd438c547da4c0d6dc150d624";

/// Each protocol file: its base URL, its path there, and whether only the tests use it.
const SOURCES: &[(&str, &str, bool)] = &[
    (WAYLAND, "protocol/wayland.xml", false),
    (PROTOCOLS, "stable/xdg-shell/xdg-shell.xml", false),
    (PROTOCOLS, "stable/viewporter/viewporter.xml", false),
    (
        PROTOCOLS,
        "staging/fractional-scale/fractional-scale-v1.xml",
        false,
    ),
    (PROTOCOLS, "staging/cursor-shape/cursor-shape-v1.xml", false),
    (
        PROTOCOLS,
        "staging/xdg-activation/xdg-activation-v1.xml",
        false,
    ),
    (
        PROTOCOLS,
        "unstable/xdg-decoration/xdg-decoration-unstable-v1.xml",
        false,
    ),
    (
        PROTOCOLS,
        "unstable/text-input/text-input-unstable-v3.xml",
        false,
    ),
    (WLROOTS, "protocol/input-method-unstable-v2.xml", true),
    (WLROOTS, "protocol/virtual-keyboard-unstable-v1.xml", true),
    (
        WLR_PROTOCOLS,
        "unstable/wlr-virtual-pointer-unstable-v1.xml",
        true,
    ),
    (
        WLR_PROTOCOLS,
        "unstable/wlr-screencopy-unstable-v1.xml",
        true,
    ),
    (
        WLR_PROTOCOLS,
        "unstable/wlr-data-control-unstable-v1.xml",
        true,
    ),
];

/// Interfaces another protocol's messages refer to that are not generated: their objects are
/// never created here, so their arguments are only object ids.
const EXTERNAL: &[&str] = &["zwp_tablet_tool_v2"];

pub(crate) fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let check = args.iter().any(|a| a == "--check");
    let dir = root.join("target").join("wayland-protocols");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut protocols = Vec::new();
    for &(base, path, test_only) in SOURCES {
        let xml = fetch(&dir, base, path)?;
        let protocol = parse(&xml).map_err(|e| format!("{path}: {e}"))?;
        protocols.push((format!("{base}/{path}"), protocol, test_only));
    }
    let generated = generate(&protocols)?;
    let formatted = rustfmt(root, &dir, &generated)?;
    let output = root.join(OUTPUT);
    if check {
        let committed = std::fs::read_to_string(&output).unwrap_or_default();
        if committed != formatted {
            return Err(format!(
                "{OUTPUT} is out of date: run cargo xtask wayland-gen"
            ));
        }
        println!("{OUTPUT} is up to date");
        return Ok(());
    }
    std::fs::write(&output, formatted).map_err(|e| format!("{}: {e}", output.display()))?;
    println!("wrote {OUTPUT}");
    Ok(())
}

/// Downloads a protocol file once; its local name includes the revision.
fn fetch(dir: &Path, base: &str, path: &str) -> Result<String, String> {
    let name: String = format!("{base}/{path}")
        .trim_start_matches("https://gitlab.freedesktop.org/")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let file = dir.join(name);
    if !file.exists() {
        let url = format!("{base}/{path}");
        let status = Command::new("curl")
            .args(["-sSfL", "-o"])
            .arg(&file)
            .arg(&url)
            .status()
            .map_err(|e| format!("curl: {e}"))?;
        if !status.success() {
            let _ = std::fs::remove_file(&file);
            return Err(format!("could not download {url}"));
        }
    }
    std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))
}

fn rustfmt(root: &Path, dir: &Path, source: &str) -> Result<String, String> {
    let file: PathBuf = dir.join("protocol.rs");
    std::fs::write(&file, source).map_err(|e| format!("{}: {e}", file.display()))?;
    let status = Command::new("rustfmt")
        .args(["--edition", "2024", "--config-path"])
        .arg(root.join("rustfmt.toml"))
        .arg(&file)
        .status()
        .map_err(|e| format!("rustfmt: {e}"))?;
    if !status.success() {
        return Err("rustfmt failed on the generated tables".into());
    }
    std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))
}

#[derive(Debug, Default)]
struct Protocol {
    name: String,
    interfaces: Vec<Interface>,
}

#[derive(Debug, Default)]
struct Interface {
    name: String,
    version: u32,
    requests: Vec<Message>,
    events: Vec<Message>,
    enums: Vec<Enum>,
}

#[derive(Debug, Default)]
struct Message {
    name: String,
    since: u32,
    destructor: bool,
    args: Vec<Arg>,
}

#[derive(Debug, Default)]
struct Arg {
    kind: String,
    interface: Option<String>,
    nullable: bool,
}

#[derive(Debug, Default)]
struct Enum {
    name: String,
    entries: Vec<(String, u32)>,
}

/// One XML tag: its name, attributes, and whether it opens, closes or both.
#[derive(Debug)]
struct Tag {
    name: String,
    attrs: HashMap<String, String>,
    opens: bool,
    closes: bool,
}

/// The tags of an XML document, in order. Text, comments and declarations are skipped: the
/// protocol files keep everything generated from in attributes.
fn tags(xml: &str) -> Result<Vec<Tag>, String> {
    let mut tags = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        if let Some(after) = rest.strip_prefix("<!--") {
            let end = after.find("-->").ok_or("unterminated comment")?;
            rest = &after[end + 3..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let end = after.find("]]>").ok_or("unterminated CDATA")?;
            rest = &after[end + 3..];
            continue;
        }
        let end = rest.find('>').ok_or("unterminated tag")?;
        let body = &rest[1..end];
        rest = &rest[end + 1..];
        if body.starts_with('?') || body.starts_with('!') {
            continue;
        }
        let (closes_only, body) = match body.strip_prefix('/') {
            Some(body) => (true, body),
            None => (false, body),
        };
        let (self_closing, body) = match body.strip_suffix('/') {
            Some(body) => (true, body),
            None => (false, body),
        };
        let body = body.trim();
        let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let name = body[..name_end].to_owned();
        let attrs = attributes(&body[name_end..])?;
        tags.push(Tag {
            name,
            attrs,
            opens: !closes_only,
            closes: closes_only || self_closing,
        });
    }
    Ok(tags)
}

fn attributes(mut text: &str) -> Result<HashMap<String, String>, String> {
    let mut attrs = HashMap::new();
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return Ok(attrs);
        }
        let eq = text.find('=').ok_or("attribute without a value")?;
        let name = text[..eq].trim().to_owned();
        let after = text[eq + 1..].trim_start();
        let quote = after.chars().next().ok_or("attribute without a value")?;
        if quote != '"' && quote != '\'' {
            return Err(format!("unquoted attribute {name}"));
        }
        let value_end = after[1..].find(quote).ok_or("unterminated attribute")? + 1;
        attrs.insert(name, unescape(&after[1..value_end]));
        text = &after[value_end + 1..];
    }
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn number(text: &str) -> Result<u32, String> {
    let parsed = match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.map_err(|_| format!("not a number: {text}"))
}

fn attr<'a>(tag: &'a Tag, name: &str) -> Result<&'a str, String> {
    tag.attrs
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("<{}> without {name}", tag.name))
}

fn parse(xml: &str) -> Result<Protocol, String> {
    let mut protocol = Protocol::default();
    let mut interface: Option<Interface> = None;
    let mut message: Option<(bool, Message)> = None;
    let mut enumeration: Option<Enum> = None;
    for tag in tags(xml)? {
        if tag.opens {
            match tag.name.as_str() {
                "protocol" => protocol.name = attr(&tag, "name")?.to_owned(),
                "interface" => {
                    interface = Some(Interface {
                        name: attr(&tag, "name")?.to_owned(),
                        version: number(attr(&tag, "version")?)?,
                        ..Interface::default()
                    });
                }
                "request" | "event" => {
                    let since = tag.attrs.get("since").map_or(Ok(1), |s| number(s))?;
                    message = Some((
                        tag.name == "request",
                        Message {
                            name: attr(&tag, "name")?.to_owned(),
                            since,
                            destructor: tag.attrs.get("type").is_some_and(|t| t == "destructor"),
                            args: Vec::new(),
                        },
                    ));
                }
                "arg" => {
                    let (_, message) = message.as_mut().ok_or("<arg> outside a message")?;
                    message.args.push(Arg {
                        kind: attr(&tag, "type")?.to_owned(),
                        interface: tag.attrs.get("interface").cloned(),
                        nullable: tag.attrs.get("allow-null").is_some_and(|v| v == "true"),
                    });
                }
                "enum" => {
                    enumeration = Some(Enum {
                        name: attr(&tag, "name")?.to_owned(),
                        entries: Vec::new(),
                    });
                }
                "entry" => {
                    let enumeration = enumeration.as_mut().ok_or("<entry> outside an enum")?;
                    let value = number(attr(&tag, "value")?)?;
                    enumeration
                        .entries
                        .push((attr(&tag, "name")?.to_owned(), value));
                }
                _ => {}
            }
        }
        if tag.closes {
            match tag.name.as_str() {
                "interface" => {
                    protocol
                        .interfaces
                        .push(interface.take().ok_or("stray </interface>")?);
                }
                "request" | "event" => {
                    let (request, message) = message.take().ok_or("stray message end")?;
                    let interface = interface.as_mut().ok_or("message outside an interface")?;
                    if request {
                        interface.requests.push(message);
                    } else {
                        interface.events.push(message);
                    }
                }
                "enum" => {
                    let enumeration = enumeration.take().ok_or("stray </enum>")?;
                    let interface = interface.as_mut().ok_or("enum outside an interface")?;
                    interface.enums.push(enumeration);
                }
                _ => {}
            }
        }
    }
    Ok(protocol)
}

/// The libwayland-style signature of a message's arguments: `?` before a nullable one,
/// and a new id without an interface as its interface name, version and id (`sun`).
fn signature(message: &Message) -> Result<String, String> {
    let mut signature = String::new();
    for arg in &message.args {
        if arg.nullable {
            signature.push('?');
        }
        signature.push_str(match (arg.kind.as_str(), &arg.interface) {
            ("int", _) => "i",
            ("uint", _) => "u",
            ("fixed", _) => "f",
            ("string", _) => "s",
            ("object", _) => "o",
            ("new_id", Some(_)) => "n",
            ("new_id", None) => "sun",
            ("array", _) => "a",
            ("fd", _) => "h",
            (other, _) => return Err(format!("{}: unknown argument type {other}", message.name)),
        });
    }
    Ok(signature)
}

fn upper(name: &str) -> String {
    name.to_ascii_uppercase()
}

fn generate(protocols: &[(String, Protocol, bool)]) -> Result<String, String> {
    let mut known: HashSet<&str> = EXTERNAL.iter().copied().collect();
    for (_, protocol, _) in protocols {
        known.extend(protocol.interfaces.iter().map(|i| i.name.as_str()));
    }
    let mut out = String::new();
    out.push_str(
        "//! Wayland protocol tables: message signatures, opcodes and enum values.\n//!\n",
    );
    out.push_str(
        "//! Generated by `cargo xtask wayland-gen` from the protocols' XML (MIT-licensed; the\n",
    );
    out.push_str("//! copyright notices are in the files):\n//!\n");
    for (url, _, test_only) in protocols {
        let note = if *test_only { " (tests only)" } else { "" };
        let _ = writeln!(out, "//! - <{url}>{note}");
    }
    out.push_str("//!\n//! Do not edit by hand.\n\n");
    out.push_str("#![allow(\n    dead_code,\n    reason = \"whole protocols are generated; the backend uses part of each\"\n)]\n\n");
    out.push_str("use super::wire::{Interface, Message};\n");
    for (_, protocol, test_only) in protocols {
        let cfg = if *test_only { "#[cfg(test)]\n" } else { "" };
        let _ = writeln!(out, "\n// {}", protocol.name);
        for interface in &protocol.interfaces {
            let _ = write!(
                out,
                "\n{cfg}pub(crate) static {}: Interface = Interface {{\n    name: \"{}\",\n    version: {},\n    requests: &[\n",
                upper(&interface.name),
                interface.name,
                interface.version
            );
            for message in &interface.requests {
                message_entry(&mut out, message, &known)?;
            }
            out.push_str("    ],\n    events: &[\n");
            for message in &interface.events {
                message_entry(&mut out, message, &known)?;
            }
            out.push_str("    ],\n};\n");
            let _ = write!(out, "\n{cfg}pub(crate) mod {} {{\n", interface.name);
            for (opcode, message) in interface.requests.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "    pub(crate) const {}: u16 = {opcode};",
                    upper(&message.name)
                );
            }
            for enumeration in &interface.enums {
                for (entry, value) in &enumeration.entries {
                    let _ = writeln!(
                        out,
                        "    pub(crate) const {}_{}: u32 = {value};",
                        upper(&enumeration.name),
                        upper(entry)
                    );
                }
            }
            if !interface.events.is_empty() {
                out.push_str("    pub(crate) mod event {\n");
                for (opcode, message) in interface.events.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "        pub(crate) const {}: u16 = {opcode};",
                        upper(&message.name)
                    );
                }
                out.push_str("    }\n");
            }
            out.push_str("}\n");
        }
    }
    Ok(out)
}

fn message_entry(out: &mut String, message: &Message, known: &HashSet<&str>) -> Result<(), String> {
    let signature = signature(message)?;
    let creates = message
        .args
        .iter()
        .find(|arg| arg.kind == "new_id")
        .and_then(|arg| arg.interface.as_deref());
    for arg in &message.args {
        if let Some(interface) = &arg.interface
            && !known.contains(interface.as_str())
        {
            return Err(format!(
                "{} refers to unknown interface {interface}",
                message.name
            ));
        }
    }
    let new = match creates {
        Some(interface) => format!("Some(&{})", upper(interface)),
        None => "None".to_owned(),
    };
    let _ = writeln!(
        out,
        "        Message::new(\"{}\", \"{signature}\", {}, {new}, {}),",
        message.name, message.since, message.destructor
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_attributes_are_read() {
        let xml = r#"<?xml version="1.0"?><!-- <interface name="no"> --><protocol name="p">
            <interface name="a" version="3"><request name="r" since="2">
            <arg name="x" type="new_id" interface="a"/><arg name="s" type="string" allow-null="true"/>
            </request><event name="e" type="destructor"/>
            <enum name="k"><entry name="one" value="0x10" summary="a &amp; b"/></enum></interface></protocol>"#;
        let protocol = parse(xml).expect("parses");
        assert_eq!(protocol.name, "p");
        let interface = &protocol.interfaces[0];
        assert_eq!((interface.name.as_str(), interface.version), ("a", 3));
        assert_eq!(
            signature(&interface.requests[0]).expect("a signature"),
            "n?s"
        );
        assert_eq!(interface.requests[0].since, 2);
        assert!(interface.events[0].destructor);
        assert_eq!(interface.enums[0].entries, [("one".to_owned(), 16)]);
    }

    #[test]
    fn a_new_id_without_an_interface_names_it() {
        let message = Message {
            name: "bind".into(),
            since: 1,
            destructor: false,
            args: vec![
                Arg {
                    kind: "uint".into(),
                    interface: None,
                    nullable: false,
                },
                Arg {
                    kind: "new_id".into(),
                    interface: None,
                    nullable: false,
                },
            ],
        };
        assert_eq!(signature(&message).expect("a signature"), "usun");
    }
}
