//! Builds the vendored C libraries with the target's C compiler: libopus (ADR 0045), and
//! Mbed TLS with TF-PSA-Crypto (ADR 0049).

#[path = "build/compiler.rs"]
mod compiler;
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
                "cargo:warning=libopus and Mbed TLS are not built for {}: {why}. Set CC_{} to \
                 build them.",
                target.name,
                target.name.replace('-', "_")
            );
            return;
        }
        Err(why) => panic!("libopus and Mbed TLS need a C compiler: {why}"),
    };
    opus::build(&opus, &target, &compiler);
    mbedtls::build(&mbedtls, &root.join("crypto"), &target, &compiler);
}

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("cargo sets {name}"))
}
