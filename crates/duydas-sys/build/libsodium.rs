//! The part of libsodium that is Argon2id (ADR 0068), from its vendored sources, with the glue
//! that `duydas_sys::crypto::password` calls through.

use std::env;
use std::path::Path;

use crate::compiler::{self, Compiler, Flags, Source, Target};

const SOURCES: [&str; 18] = [
    "crypto_generichash/blake2b/ref/blake2b-compress-avx2.c",
    "crypto_generichash/blake2b/ref/blake2b-compress-ref.c",
    "crypto_generichash/blake2b/ref/blake2b-compress-sse41.c",
    "crypto_generichash/blake2b/ref/blake2b-compress-ssse3.c",
    "crypto_generichash/blake2b/ref/blake2b-ref.c",
    "crypto_generichash/blake2b/ref/generichash_blake2b.c",
    "crypto_pwhash/argon2/argon2-core.c",
    "crypto_pwhash/argon2/argon2-encoding.c",
    "crypto_pwhash/argon2/argon2-fill-block-avx2.c",
    "crypto_pwhash/argon2/argon2-fill-block-avx512f.c",
    "crypto_pwhash/argon2/argon2-fill-block-neon.c",
    "crypto_pwhash/argon2/argon2-fill-block-ref.c",
    "crypto_pwhash/argon2/argon2-fill-block-ssse3.c",
    "crypto_pwhash/argon2/argon2.c",
    "crypto_pwhash/argon2/blake2b-long.c",
    "sodium/codecs.c",
    "sodium/runtime.c",
    "sodium/utils.c",
];

/// Builds it from `libsodium`, the vendored tree, and `ours`, the folder with the glue.
pub(crate) fn build(libsodium: &Path, ours: &Path, target: &Target, compiler: &Compiler) {
    let root = libsodium.join("src/libsodium");
    // As its configure script has it: BLAKE2b's state is reached through a pointer of another type.
    let extra: &'static [&'static str] = if compiler.msvc {
        &[]
    } else {
        &["-fno-strict-aliasing", "-fno-strict-overflow"]
    };
    let mut sources: Vec<Source> = SOURCES
        .iter()
        .map(|file| Source {
            path: root.join(file),
            extra,
        })
        .collect();
    sources.push(Source {
        path: ours.join("argon2.c"),
        extra,
    });

    // What libsodium's configure script finds out. A processor's extensions are used only if it
    // says that it has them, and each file asks the compiler for its own.
    let mut defines = vec!["CONFIGURED=1", "SODIUM_STATIC=1"];
    if target.arch == "x86_64" {
        defines.extend([
            "HAVE_MMINTRIN_H=1",
            "HAVE_EMMINTRIN_H=1",
            "HAVE_PMMINTRIN_H=1",
            "HAVE_TMMINTRIN_H=1",
            "HAVE_SMMINTRIN_H=1",
            "HAVE_AVXINTRIN_H=1",
            "HAVE_AVX2INTRIN_H=1",
            "HAVE_AVX512FINTRIN_H=1",
        ]);
        if !compiler.msvc {
            defines.extend(["HAVE_CPUID=1", "HAVE_AVX_ASM=1"]);
        }
    }
    // So that Argon2's memory goes back to the system after each password. What `free` keeps would
    // stay readable in the process, and make guessing cheaper. Windows gives back blocks of this
    // size by itself.
    if target.os != "windows" {
        defines.extend(["HAVE_SYS_MMAN_H=1", "HAVE_MMAP=1"]);
    }
    if env::var("CARGO_CFG_TARGET_ENDIAN").is_ok_and(|endian| endian == "little") {
        defines.push("NATIVE_LITTLE_ENDIAN=1");
    }
    let flags = Flags {
        defines: defines.into_iter().map(String::from).collect(),
        includes: vec![
            root.join("include"),
            root.join("include/sodium"),
            root.join("crypto_pwhash/argon2"),
        ],
    };
    compiler::build(compiler, "duydas_libsodium", libsodium, &sources, &flags);
}
