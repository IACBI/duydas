//! libopus (ADR 0045), from its vendored sources.
//!
//! Compiled as upstream's CMake build compiles it with its default options: the float API with
//! hardening, SSE and SSE2 with SSE4.1 and AVX2 chosen at run time on x86-64, NEON on AArch64,
//! and none of the deep-learning features (DRED, deep PLC, OSCE), whose sources are not
//! vendored.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::compiler::{self, Compiler, Flags, Source, Target};

/// Builds libopus from `opus`, the vendored tree.
pub(crate) fn build(opus: &Path, target: &Target, compiler: &Compiler) {
    let sources = sources(opus, target, compiler);
    let mut includes = vec![opus.to_owned()];
    for dir in ["include", "celt", "silk", "silk/float", "silk/fixed"] {
        includes.push(opus.join(dir));
    }
    let flags = Flags {
        defines: defines(opus, target, compiler),
        includes,
    };
    compiler::build(compiler, "opus", opus, &sources, &flags);
    if target.os != "windows" && target.os != "macos" {
        println!("cargo:rustc-link-lib=m");
    }
}

/// The upstream source lists, `NAME = a.c b.c` over continued lines.
fn source_lists(opus: &Path) -> HashMap<String, Vec<String>> {
    let mut lists = HashMap::new();
    for mk in ["celt_sources.mk", "silk_sources.mk", "opus_sources.mk"] {
        let text = fs::read_to_string(opus.join(mk)).unwrap_or_else(|e| panic!("{mk}: {e}"));
        let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
        for line in joined.lines() {
            if let Some((name, files)) = line.split_once('=') {
                let files = files.split_whitespace().map(str::to_owned).collect();
                lists.insert(name.trim().to_owned(), files);
            }
        }
    }
    lists
}

fn sources(opus: &Path, target: &Target, compiler: &Compiler) -> Vec<Source> {
    let lists = source_lists(opus);
    let list = |name: &str| {
        lists
            .get(name)
            .unwrap_or_else(|| panic!("{name} is not in the source lists"))
            .clone()
    };
    let mut groups: Vec<(Vec<String>, &'static [&'static str])> = vec![
        (list("CELT_SOURCES"), &[]),
        (list("SILK_SOURCES"), &[]),
        (list("SILK_SOURCES_FLOAT"), &[]),
        (list("OPUS_SOURCES"), &[]),
        (list("OPUS_SOURCES_FLOAT"), &[]),
    ];
    match target.arch.as_str() {
        "x86_64" => {
            // cl compiles SSE4.1 intrinsics anywhere; clang-cl, like clang, only when told to.
            let (sse4_1, avx2): (&'static [&'static str], &'static [&'static str]) =
                match (compiler.msvc, compiler.clang_cl) {
                    (true, false) => (&[], &["/arch:AVX2"]),
                    (true, true) => (&["-msse4.1"], &["/arch:AVX2"]),
                    _ => (&["-msse4.1"], &["-mavx2", "-mfma", "-mavx"]),
                };
            groups.extend([
                (list("CELT_SOURCES_X86_RTCD"), &[][..]),
                (list("SILK_SOURCES_X86_RTCD"), &[]),
                (list("CELT_SOURCES_SSE"), &[]),
                (list("CELT_SOURCES_SSE2"), &[]),
                (list("CELT_SOURCES_SSE4_1"), sse4_1),
                (list("SILK_SOURCES_SSE4_1"), sse4_1),
                (list("CELT_SOURCES_AVX2"), avx2),
                (list("SILK_SOURCES_AVX2"), avx2),
                (list("SILK_SOURCES_FLOAT_AVX2"), avx2),
            ]);
        }
        "aarch64" => groups.extend([
            (list("CELT_SOURCES_ARM_NEON_INTR"), &[][..]),
            (list("SILK_SOURCES_ARM_NEON_INTR"), &[]),
        ]),
        _ => {}
    }
    groups
        .into_iter()
        .flat_map(|(files, extra)| {
            files.into_iter().map(move |file| Source {
                path: opus.join(file),
                extra,
            })
        })
        .collect()
}

fn defines(opus: &Path, target: &Target, compiler: &Compiler) -> Vec<String> {
    let version = fs::read_to_string(opus.join("package_version")).expect("package_version");
    let version = version
        .trim()
        .strip_prefix("PACKAGE_VERSION=")
        .expect("PACKAGE_VERSION=\"…\"");
    let mut defines: Vec<String> = [
        "OPUS_BUILD",
        "ENABLE_HARDENING",
        "HAVE_LRINT",
        "HAVE_LRINTF",
    ]
    .map(String::from)
    .into();
    defines.push(format!("PACKAGE_VERSION={version}"));
    // MSVC has no variable-length arrays.
    defines.push(
        if compiler.msvc {
            "USE_ALLOCA"
        } else {
            "VAR_ARRAYS"
        }
        .into(),
    );
    match target.arch.as_str() {
        "x86_64" => {
            defines.extend(
                [
                    "OPUS_X86_MAY_HAVE_SSE",
                    "OPUS_X86_PRESUME_SSE",
                    "OPUS_X86_MAY_HAVE_SSE2",
                    "OPUS_X86_PRESUME_SSE2",
                    "OPUS_X86_MAY_HAVE_SSE4_1",
                    "OPUS_X86_MAY_HAVE_AVX2",
                    "OPUS_HAVE_RTCD",
                ]
                .map(String::from),
            );
            if !compiler.msvc {
                defines.push("CPU_INFO_BY_C".into());
            }
        }
        "aarch64" => defines.extend(
            [
                "OPUS_ARM_MAY_HAVE_NEON",
                "OPUS_ARM_PRESUME_NEON",
                "OPUS_ARM_MAY_HAVE_NEON_INTR",
                "OPUS_ARM_PRESUME_NEON_INTR",
            ]
            .map(String::from),
        ),
        _ => {}
    }
    defines
}

/// Rust constants for the integer `#define`s of opus_defines.h, so the binding uses the
/// header's values rather than copies of them.
pub(crate) fn write_defines(opus: &Path, out: &Path) {
    let header = fs::read_to_string(opus.join("include/opus_defines.h")).expect("opus_defines.h");
    let mut rust = String::from("// Generated by build.rs from opus_defines.h.\n");
    for line in header.lines() {
        let Some(rest) = line.strip_prefix("#define ") else {
            continue;
        };
        let mut words = rest.split_whitespace();
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        let value = value.trim_start_matches('(').trim_end_matches(')');
        if name.starts_with("OPUS_") && value.parse::<i32>().is_ok() {
            rust.push_str(&format!("pub(crate) const {name}: i32 = {value};\n"));
        }
    }
    fs::write(out.join("opus_defines.rs"), rust).expect("opus_defines.rs");
}
