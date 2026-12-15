//! Builds the vendored libopus (ADR 0045) with the target's C compiler.
//!
//! There is no `cc` crate (ADR 0021), so this finds the compiler itself and compiles what
//! upstream's CMake build compiles with its default options: the float API with hardening, SSE
//! and SSE2 with SSE4.1 and AVX2 chosen at run time on x86-64, NEON on AArch64, and none of the
//! deep-learning features (DRED, deep PLC, OSCE), whose sources are not vendored.
//!
//! A compiler can be named with `CC_<target>` or `CC`, and an archiver with `AR_<target>`
//! or `AR`. Otherwise MSVC is found through vswhere, as Rust finds its linker, and elsewhere
//! `cc` and `ar` are used.

use std::collections::HashMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const VENDOR: &str = "vendor/opus";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={VENDOR}");
    let opus = PathBuf::from(var("CARGO_MANIFEST_DIR")).join(VENDOR);
    let out = PathBuf::from(var("OUT_DIR"));
    write_defines(&opus, &out);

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
                "cargo:warning=libopus is not built for {}: {why}. Set CC_{} to build it.",
                target.name,
                target.name.replace('-', "_")
            );
            return;
        }
        Err(why) => panic!("libopus needs a C compiler: {why}"),
    };

    let sources = sources(&opus, &target, &compiler);
    let objects = out.join("opus");
    // Objects of an earlier build would otherwise end up in the archive.
    let _ = fs::remove_dir_all(&objects);
    fs::create_dir_all(&objects).expect("a directory for the objects");
    let built = compile(&compiler, &opus, &target, &sources, &objects);
    let library = compiler.archive(&out, &objects, &built);
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={library}");
    if target.os != "windows" && target.os != "macos" {
        println!("cargo:rustc-link-lib=m");
    }
}

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("cargo sets {name}"))
}

/// What the build is for, from cargo's environment.
struct Target {
    name: String,
    arch: String,
    os: String,
    msvc: bool,
    crt_static: bool,
}

impl Target {
    fn from_env() -> Self {
        Target {
            name: var("TARGET"),
            arch: var("CARGO_CFG_TARGET_ARCH"),
            os: var("CARGO_CFG_TARGET_OS"),
            msvc: env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc"),
            crt_static: env::var("CARGO_CFG_TARGET_FEATURE")
                .is_ok_and(|features| features.split(',').any(|f| f == "crt-static")),
        }
    }

    /// The variables that name a tool for this target, most specific first.
    fn keys(&self, tool: &str) -> [String; 2] {
        [
            format!("{tool}_{}", self.name),
            format!("{tool}_{}", self.name.replace('-', "_")),
        ]
    }

    fn tool(&self, name: &str) -> Option<OsString> {
        let [dashed, underscored] = self.keys(name);
        [dashed, underscored, name.to_owned()]
            .into_iter()
            .find_map(|key| env::var_os(key).filter(|value| !value.is_empty()))
    }
}

/// A compiler and archiver, and the environment they run in.
struct Compiler {
    cc: PathBuf,
    ar: PathBuf,
    /// cl or clang-cl; otherwise gcc or clang.
    msvc: bool,
    clang_cl: bool,
    env: Vec<(OsString, OsString)>,
    /// Flags for every file.
    flags: Vec<String>,
}

impl Compiler {
    fn find(target: &Target) -> Result<Self, String> {
        let mut env = Vec::new();
        let path = env::var_os("PATH");
        let named = target.tool("CC");
        let host = var("HOST");
        let (cc, search) = match named {
            Some(cc) => (PathBuf::from(cc), path),
            None if target.msvc => {
                // A developer prompt's cl, if the prompt is for the target's architecture: one
                // for another (the plain prompt is for x86) gives objects the linker refuses.
                let prompt = which(Path::new("cl"), path.as_deref()).filter(|_| {
                    env::var_os("INCLUDE").is_some()
                        && env::var("VSCMD_ARG_TGT_ARCH").ok().as_deref() == msvc_arch(&target.arch)
                });
                match prompt {
                    Some(cl) => (cl, path),
                    None => {
                        env = visual_studio(target)?;
                        let path = env
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
                            .map(|(_, value)| value.clone());
                        (PathBuf::from("cl"), path)
                    }
                }
            }
            // The host's compiler builds for another target only on a Mac, for the other Mac.
            None if target.name != host
                && !(target.os == "macos" && host.ends_with("apple-darwin")) =>
            {
                return Err("no compiler is named for it".into());
            }
            None => (PathBuf::from("cc"), path),
        };
        let cc = which(&cc, search.as_deref())
            .ok_or_else(|| format!("{} is not found", cc.display()))?;
        let stem = cc
            .file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let clang_cl = stem == "clang-cl";
        let msvc = target.msvc && (stem == "cl" || clang_cl);
        let ar = match target.tool("AR") {
            Some(ar) => PathBuf::from(ar),
            None if msvc => PathBuf::from(if clang_cl { "llvm-lib" } else { "lib" }),
            None => PathBuf::from("ar"),
        };
        let ar = match cc.parent().and_then(|dir| which(&dir.join(&ar), None)) {
            Some(beside) if msvc => beside,
            _ => which(&ar, search.as_deref())
                .ok_or_else(|| format!("{} is not found", ar.display()))?,
        };
        // The archiver runs in the objects' directory, where a relative path would not lead.
        let ar = std::path::absolute(&ar).map_err(|e| format!("{}: {e}", ar.display()))?;
        let mut compiler = Compiler {
            cc,
            ar,
            msvc,
            clang_cl,
            env,
            flags: Vec::new(),
        };
        compiler.flags = compiler.common_flags(target)?;
        Ok(compiler)
    }

    fn common_flags(&self, target: &Target) -> Result<Vec<String>, String> {
        let mut flags: Vec<String> = Vec::new();
        if self.msvc {
            flags.extend(["/nologo", "/c", "/O2", "/GS", "/std:c11", "/W3"].map(String::from));
            flags.push(if target.crt_static { "/MT" } else { "/MD" }.into());
            flags.push("/D_CRT_SECURE_NO_WARNINGS".into());
        } else {
            flags.extend(
                [
                    "-c",
                    "-O2",
                    "-fPIC",
                    "-fvisibility=hidden",
                    "-fstack-protector-strong",
                    // As upstream's CMake build does; undefined first, for compilers that
                    // define it themselves.
                    "-U_FORTIFY_SOURCE",
                    "-D_FORTIFY_SOURCE=2",
                ]
                .map(String::from),
            );
            if target.os == "macos" {
                let arch = match target.arch.as_str() {
                    "aarch64" => "arm64",
                    other => other,
                };
                flags.extend(["-arch".into(), arch.into()]);
                flags.push(format!(
                    "-mmacosx-version-min={}",
                    deployment_target(target)?
                ));
            }
        }
        Ok(flags)
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        command
    }

    fn compile(
        &self,
        source: &Path,
        object: &Path,
        defines: &[String],
        extra: &[&str],
    ) -> Result<(), String> {
        let mut command = self.command(&self.cc);
        // cl's messages in English, which the build log reads as.
        command.env("VSLANG", "1033");
        command.args(&self.flags).args(extra);
        let define = if self.msvc { "/D" } else { "-D" };
        for d in defines {
            command.arg(format!("{define}{d}"));
        }
        let include = if self.msvc { "/I" } else { "-I" };
        let opus = source
            .ancestors()
            .find(|dir| dir.join("package_version").is_file());
        let opus = opus.expect("sources inside the vendored tree");
        command.arg(format!("{include}{}", opus.display()));
        for dir in ["include", "celt", "silk", "silk/float", "silk/fixed"] {
            command.arg(format!("{include}{}", opus.join(dir).display()));
        }
        if self.msvc {
            command.arg(format!("/Fo{}", object.display()));
        } else {
            command.arg("-o").arg(object);
        }
        command.arg(source);
        let output = command
            .output()
            .map_err(|e| format!("{} could not run: {e}", self.cc.display()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{} failed on {}:\n{}{}",
                self.cc.display(),
                source.display(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ))
        }
    }

    /// Archives the objects in `dir`; returns the library's name for the linker.
    fn archive(&self, out: &Path, dir: &Path, objects: &[PathBuf]) -> &'static str {
        let mut command = self.command(&self.ar);
        // Names relative to the objects' directory keep the command line short.
        command.current_dir(dir);
        let file = if self.msvc {
            let file = out.join("opus.lib");
            command
                .arg("/nologo")
                .arg(format!("/OUT:{}", file.display()));
            file
        } else {
            let file = out.join("libopus.a");
            command.arg("crs").arg(&file);
            file
        };
        let _ = fs::remove_file(&file);
        let output = command
            .args(objects.iter().filter_map(|object| object.file_name()))
            .output()
            .unwrap_or_else(|e| panic!("{} could not run: {e}", self.ar.display()));
        assert!(
            output.status.success(),
            "{} failed:\n{}{}",
            self.ar.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        "opus"
    }
}

/// The program's path, looked up in `path` when it is a bare name.
fn which(program: &Path, path: Option<&OsStr>) -> Option<PathBuf> {
    let candidates = |file: PathBuf| {
        let exe = (cfg!(windows) && file.extension().is_none()).then(|| file.with_extension("exe"));
        [Some(file), exe].into_iter().flatten()
    };
    if program.components().count() > 1 {
        return candidates(program.to_owned()).find(|file| file.is_file());
    }
    env::split_paths(path?)
        .flat_map(|dir| candidates(dir.join(program)))
        .find(|file| file.is_file())
}

/// The environment of the Visual Studio developer prompt for the target, from vcvarsall.bat.
fn visual_studio(target: &Target) -> Result<Vec<(OsString, OsString)>, String> {
    let installer = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .ok_or("ProgramFiles(x86) is not set")?
        .join("Microsoft Visual Studio/Installer/vswhere.exe");
    let found = Command::new(&installer)
        .args([
            "-latest",
            "-prerelease",
            "-products",
            "*",
            "-requiresAny",
            "-requires",
        ])
        .args([
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "Microsoft.VisualStudio.Component.VC.Tools.ARM64",
        ])
        .args(["-property", "installationPath", "-utf8"])
        .output()
        .map_err(|e| format!("vswhere could not run ({}): {e}", installer.display()))?;
    let install = String::from_utf8_lossy(&found.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    if install.is_empty() {
        return Err("Visual Studio with the C++ tools is not installed".into());
    }
    let vcvars = Path::new(&install).join("VC/Auxiliary/Build/vcvarsall.bat");
    let arch = |rust: &str| msvc_arch(rust).ok_or(format!("no Visual Studio tools for {rust}"));
    let host = arch(var("HOST").split('-').next().unwrap_or(""))?;
    let wanted = arch(&target.arch)?;
    let arg = if host == wanted {
        host.to_owned()
    } else {
        format!("{host}_{wanted}")
    };
    let output = vcvarsall(&vcvars, &arg)?;
    // cmd /u writes UTF-16; only what the compiler and archiver need is taken.
    let units: Vec<u16> = output
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let env: Vec<_> = String::from_utf16_lossy(&units)
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| {
            ["INCLUDE", "LIB", "LIBPATH", "PATH"]
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
        })
        .map(|(key, value)| (OsString::from(key), OsString::from(value)))
        .collect();
    if !env
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("INCLUDE"))
    {
        return Err(format!("{} {arg} set no INCLUDE", vcvars.display()));
    }
    Ok(env)
}

/// Visual Studio's name for a Rust target architecture.
fn msvc_arch(rust: &str) -> Option<&'static str> {
    match rust {
        "x86_64" => Some("x64"),
        "aarch64" => Some("arm64"),
        "x86" => Some("x86"),
        _ => None,
    }
}

#[cfg(windows)]
fn vcvarsall(vcvars: &Path, arch: &str) -> Result<Vec<u8>, String> {
    use std::os::windows::process::CommandExt;
    // cmd parses its own command line: the whole of it goes in quotes, as /s expects.
    let output = Command::new("cmd")
        .raw_arg(format!(
            "/d /u /s /c \"\"{}\" {arch} >nul && set\"",
            vcvars.display()
        ))
        .output()
        .map_err(|e| format!("cmd could not run: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("{} {arch} failed", vcvars.display()))
    }
}

#[cfg(not(windows))]
fn vcvarsall(_: &Path, _: &str) -> Result<Vec<u8>, String> {
    Err("Visual Studio runs on Windows only".into())
}

/// The macOS version rustc links for, so the objects do not ask for a newer one.
fn deployment_target(target: &Target) -> Result<String, String> {
    if let Ok(version) = env::var("MACOSX_DEPLOYMENT_TARGET") {
        return Ok(version);
    }
    let output = Command::new(var("RUSTC"))
        .args(["--print", "deployment-target", "--target", &target.name])
        .output()
        .map_err(|e| format!("rustc could not run: {e}"))?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        // `MACOSX_DEPLOYMENT_TARGET=11.0`; older releases printed `deployment_target=11.0`.
        .find_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            key.to_ascii_lowercase()
                .ends_with("deployment_target")
                .then(|| value.to_owned())
        })
        .ok_or_else(|| "rustc printed no deployment target".into())
}

/// A source file and the flags it needs beyond the rest.
struct Source {
    path: PathBuf,
    extra: &'static [&'static str],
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

/// Compiles the sources on as many threads as cargo allows; returns the objects.
fn compile(
    compiler: &Compiler,
    opus: &Path,
    target: &Target,
    sources: &[Source],
    dir: &Path,
) -> Vec<PathBuf> {
    let defines = defines(opus, target, compiler);
    let extension = if compiler.msvc { "obj" } else { "o" };
    let objects: Vec<PathBuf> = sources
        .iter()
        .map(|source| {
            let relative = source.path.strip_prefix(opus).expect("a vendored source");
            let name = relative.to_string_lossy().replace(['/', '\\'], "_");
            dir.join(Path::new(&name).with_extension(extension))
        })
        .collect();
    let jobs = env::var("NUM_JOBS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1usize)
        .clamp(1, sources.len().max(1));
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = sources.get(i) else { break };
                    if let Err(why) =
                        compiler.compile(&source.path, &objects[i], &defines, source.extra)
                    {
                        failures.lock().expect("failures").push(why);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().expect("failures");
    assert!(
        failures.is_empty(),
        "libopus did not build:\n{}",
        failures.join("\n")
    );
    objects
}

/// Rust constants for the integer `#define`s of opus_defines.h, so the binding uses the
/// header's values rather than copies of them.
fn write_defines(opus: &Path, out: &Path) {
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
