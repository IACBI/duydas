//! Finding the target's C compiler and archiver, and building a static library with them.
//!
//! There is no `cc` crate (ADR 0021). A compiler can be named with `CC_<target>` or `CC`, and an
//! archiver with `AR_<target>` or `AR`. Otherwise MSVC is found through vswhere, as Rust finds
//! its linker, and elsewhere `cc` and `ar` are used.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::var;

/// What the build is for, from cargo's environment.
pub(crate) struct Target {
    pub(crate) name: String,
    pub(crate) arch: String,
    pub(crate) os: String,
    pub(crate) msvc: bool,
    crt_static: bool,
}

impl Target {
    pub(crate) fn from_env() -> Self {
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
    pub(crate) fn keys(&self, tool: &str) -> [String; 2] {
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
pub(crate) struct Compiler {
    cc: PathBuf,
    ar: PathBuf,
    /// cl or clang-cl; otherwise gcc or clang.
    pub(crate) msvc: bool,
    pub(crate) clang_cl: bool,
    env: Vec<(OsString, OsString)>,
    /// Flags for every file.
    flags: Vec<String>,
}

impl Compiler {
    pub(crate) fn find(target: &Target) -> Result<Self, String> {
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

    fn compile(&self, source: &Source, object: &Path, flags: &Flags) -> Result<(), String> {
        let mut command = self.command(&self.cc);
        // cl's messages in English, which the build log reads as.
        command.env("VSLANG", "1033");
        command.args(&self.flags).args(source.extra);
        let define = if self.msvc { "/D" } else { "-D" };
        for d in &flags.defines {
            command.arg(format!("{define}{d}"));
        }
        let include = if self.msvc { "/I" } else { "-I" };
        for dir in &flags.includes {
            command.arg(format!("{include}{}", dir.display()));
        }
        if self.msvc {
            command.arg(format!("/Fo{}", object.display()));
        } else {
            command.arg("-o").arg(object);
        }
        command.arg(&source.path);
        let output = command
            .output()
            .map_err(|e| format!("{} could not run: {e}", self.cc.display()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{} failed on {}:\n{}{}",
                self.cc.display(),
                source.path.display(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ))
        }
    }

    /// Archives the objects in `dir` as the library `name`, for the linker.
    fn archive(&self, out: &Path, dir: &Path, objects: &[PathBuf], name: &str) {
        let mut command = self.command(&self.ar);
        // Names relative to the objects' directory keep the command line short.
        command.current_dir(dir);
        let file = if self.msvc {
            let file = out.join(format!("{name}.lib"));
            command
                .arg("/nologo")
                .arg(format!("/OUT:{}", file.display()));
            file
        } else {
            let file = out.join(format!("lib{name}.a"));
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
pub(crate) struct Source {
    pub(crate) path: PathBuf,
    pub(crate) extra: &'static [&'static str],
}

/// What every file of a library is compiled with, beyond the compiler's own flags.
pub(crate) struct Flags {
    /// `NAME` or `NAME=value`.
    pub(crate) defines: Vec<String>,
    /// Searched in this order.
    pub(crate) includes: Vec<PathBuf>,
}

/// Compiles the sources on as many threads as cargo allows into the static library `name`,
/// and tells cargo to link it. `root` is what object names are made relative to.
pub(crate) fn build(
    compiler: &Compiler,
    name: &str,
    root: &Path,
    sources: &[Source],
    flags: &Flags,
) {
    let out = PathBuf::from(var("OUT_DIR"));
    let dir = out.join(name);
    // Objects of an earlier build would otherwise end up in the archive.
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a directory for the objects");
    let extension = if compiler.msvc { "obj" } else { "o" };
    let objects: Vec<PathBuf> = sources
        .iter()
        .map(|source| {
            // A file from outside the tree (glue of our own) goes by its name alone.
            let relative = source
                .path
                .strip_prefix(root)
                .unwrap_or_else(|_| Path::new(source.path.file_name().expect("a source file")));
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
                    if let Err(why) = compiler.compile(source, &objects[i], flags) {
                        failures.lock().expect("failures").push(why);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().expect("failures");
    assert!(
        failures.is_empty(),
        "{name} did not build:\n{}",
        failures.join("\n")
    );
    compiler.archive(&out, &dir, &objects, name);
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={name}");
}
