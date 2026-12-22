//! Builds the vendored C libraries with the target's C compiler: libopus (ADR 0045), Mbed TLS
//! with TF-PSA-Crypto (ADR 0049), and Argon2id from libsodium (ADR 0068).

#[path = "build/compiler.rs"]
mod compiler;
#[path = "build/libsodium.rs"]
mod libsodium;
#[path = "build/mbedtls.rs"]
mod mbedtls;
#[path = "build/opus.rs"]
mod opus;

use std::env;
use std::path::PathBuf;

use compiler::{Compiler, Target};

fn main() {
    let root = PathBuf::from(var("CARGO_MANIFEST_DIR"));
    for dir in ["build.rs", "build", "vendor", "crypto"] {
        println!("cargo:rerun-if-changed={dir}");
    }
    let opus = root.join("vendor/opus");
    let mbedtls = root.join("vendor/mbedtls");
    let out = PathBuf::from(var("OUT_DIR"));
    opus::write_defines(&opus, &out);
    mbedtls::write_statuses(&mbedtls, &out);

    let target = Target::from_env();
    for name in ["MACOSX_DEPLOYMENT_TARGET", "VSCMD_ARG_TGT_ARCH", "INCLUDE"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    for name in ["CC", "AR"] {
        println!("cargo:rerun-if-env-changed={name}");
        for key in target.keys(name) {
            println!("cargo:rerun-if-env-changed={key}");
        }
    }
    let compiler = match Compiler::find(&target) {
        Ok(compiler) => compiler,
        // Checking a crate for another target (`cargo check --target`) needs no C; linking it
        // does, and fails on the missing symbols.
        Err(why) if target.name != var("HOST") => {
            println!(
                "cargo:warning=libopus, Mbed TLS and libsodium are not built for {}: {why}. Set \
                 CC_{} to build them.",
                target.name,
                target.name.replace('-', "_")
            );
            return;
        }
        Err(why) => panic!("libopus, Mbed TLS and libsodium need a C compiler: {why}"),
    };
    opus::build(&opus, &target, &compiler);
    let ours = root.join("crypto");
    // Before Mbed TLS, as a linker may look for what is missing only in what comes after.
    libsodium::build(&root.join("vendor/libsodium"), &ours, &target, &compiler);
    mbedtls::build(&mbedtls, &ours, &target, &compiler);
}

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("cargo sets {name}"))
}
