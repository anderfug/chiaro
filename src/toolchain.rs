//! Locating clangd, cmake, make and the ARM cross compiler on Linux and macOS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::Config;

#[derive(Debug, Clone, Default)]
pub struct Toolchain {
    pub clangd: Option<PathBuf>,
    pub cmake: Option<PathBuf>,
    pub make: Option<PathBuf>,
    /// Where the default `--query-driver` globs point.
    arm_gcc: Option<PathBuf>,
    pub query_driver: String,
}

impl Toolchain {
    pub fn discover(cfg: &Config) -> Self {
        let mut tc = Self {
            clangd: find_tool("clangd", cfg.clangd.as_deref(), &clangd_candidates()),
            cmake: find_tool("cmake", cfg.cmake.as_deref(), &cmake_candidates()),
            make: find_tool("make", cfg.make.as_deref(), &make_candidates()),
            arm_gcc: find_tool("arm-none-eabi-gcc", None, &arm_gcc_candidates()),
            query_driver: String::new(),
        };
        tc.set_query_driver(cfg);
        log::info!("toolchain: {tc:?}");
        tc
    }

    /// `cfg`'s `query_driver` (it may be a project's), else the globs for
    /// the ARM gcc found.
    pub fn set_query_driver(&mut self, cfg: &Config) {
        self.query_driver = cfg
            .query_driver
            .clone()
            .unwrap_or_else(|| query_driver_globs(self.arm_gcc.as_deref()));
    }

    /// Arguments for clangd for a project whose compile database lives in
    /// `db_dir`. Compilers named in that database are added to
    /// `--query-driver`, so their built-in include paths are used too.
    pub fn clangd_args(&self, db_dir: &Path) -> Vec<String> {
        let mut args = vec![
            format!("--compile-commands-dir={}", db_dir.display()),
            "--background-index".into(),
            "--header-insertion=never".into(),
            "--clang-tidy=false".into(),
            "--pch-storage=memory".into(),
        ];
        let mut drivers: Vec<String> = Vec::new();
        if !self.query_driver.is_empty() {
            drivers.push(self.query_driver.clone());
        }
        for compiler in crate::makedb::compilers_in_db(&db_dir.join("compile_commands.json")) {
            let resolved = which::which(&compiler).unwrap_or_else(|_| PathBuf::from(&compiler));
            if resolved.is_absolute() {
                drivers.push(resolved.display().to_string());
                if let Ok(real) = std::fs::canonicalize(&resolved)
                    && real != resolved
                {
                    drivers.push(real.display().to_string());
                }
            }
        }
        if !drivers.is_empty() {
            args.push(format!("--query-driver={}", drivers.join(",")));
        }
        args
    }
}

fn make_candidates() -> Vec<PathBuf> {
    vec![
        "/usr/bin/make".into(),
        "/usr/bin/gmake".into(),
        "/usr/local/bin/gmake".into(),
        "/opt/homebrew/bin/gmake".into(),
    ]
}

/// First candidate that exists and actually runs (`--version` succeeds).
/// Running it weeds out broken shims, e.g. a pip `cmake` wrapper whose
/// Python module is gone.
fn find_tool(name: &str, explicit: Option<&Path>, extra: &[PathBuf]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Ok(all) = which::which_all(name) {
        candidates.extend(all);
    }
    candidates.extend(extra.iter().cloned());
    candidates.into_iter().find(|p| p.is_file() && runs(p))
}

fn runs(path: &Path) -> bool {
    Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn clangd_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    // Debian/Ubuntu versioned packages.
    for ver in (14..=30).rev() {
        v.push(PathBuf::from(format!("/usr/bin/clangd-{ver}")));
        v.push(PathBuf::from(format!("/usr/lib/llvm-{ver}/bin/clangd")));
    }
    // Homebrew: /usr/local on Intel Macs, /opt/homebrew on Apple Silicon.
    v.push("/usr/local/opt/llvm/bin/clangd".into());
    v.push("/opt/homebrew/opt/llvm/bin/clangd".into());
    if cfg!(target_os = "macos")
        && let Some(p) = xcrun_find("clangd")
    {
        v.push(p);
    }
    v
}

fn cmake_candidates() -> Vec<PathBuf> {
    vec![
        "/usr/bin/cmake".into(),
        "/usr/local/bin/cmake".into(),
        "/opt/homebrew/bin/cmake".into(),
        "/Applications/CMake.app/Contents/bin/cmake".into(),
    ]
}

fn arm_gcc_candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vec![
        "/usr/bin/arm-none-eabi-gcc".into(),
        "/usr/local/bin/arm-none-eabi-gcc".into(),
        "/opt/homebrew/bin/arm-none-eabi-gcc".into(),
    ];
    // Arm GNU Toolchain installer: /Applications/ArmGNUToolchain/<ver>/arm-none-eabi/bin
    // (macOS) or /opt/arm-gnu-toolchain-*/bin, newest version first.
    for (root, sub) in [
        ("/Applications/ArmGNUToolchain", "arm-none-eabi/bin"),
        ("/opt", "bin"),
    ] {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                root != "/opt"
                    || p.file_name().is_some_and(|n| {
                        n.to_string_lossy().contains("arm-none-eabi")
                            || n.to_string_lossy().starts_with("arm-gnu-toolchain")
                    })
            })
            .collect();
        dirs.sort();
        dirs.reverse();
        v.extend(
            dirs.into_iter()
                .map(|d| d.join(sub).join("arm-none-eabi-gcc")),
        );
    }
    v
}

/// Globs telling clangd which compiler drivers it may run to learn their
/// built-in include paths (newlib headers for arm-none-eabi-gcc).
fn query_driver_globs(arm_gcc: Option<&Path>) -> String {
    let mut globs: Vec<String> = Vec::new();
    if let Some(dir) = arm_gcc.and_then(Path::parent) {
        globs.push(format!("{}/arm-none-eabi-*", dir.display()));
        // The SDK may record the canonical path in compile_commands.json.
        if let Ok(real) = std::fs::canonicalize(dir)
            && real != dir
        {
            globs.push(format!("{}/arm-none-eabi-*", real.display()));
        }
    }
    globs.extend(
        [
            "/usr/bin/arm-none-eabi-*",
            "/usr/local/bin/arm-none-eabi-*",
            "/opt/homebrew/bin/arm-none-eabi-*",
            "/Applications/ArmGNUToolchain/*/arm-none-eabi/bin/arm-none-eabi-*",
            "/usr/bin/cc",
            "/usr/bin/c++",
            "/usr/bin/gcc*",
            "/usr/bin/g++*",
        ]
        .map(String::from),
    );
    globs.dedup();
    globs.join(",")
}

#[cfg(target_os = "macos")]
fn xcrun_find(tool: &str) -> Option<PathBuf> {
    let out = Command::new("xcrun").args(["--find", tool]).output().ok()?;
    out.status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

#[cfg(not(target_os = "macos"))]
fn xcrun_find(_tool: &str) -> Option<PathBuf> {
    None
}

/// macOS apps started from Finder/Dock get a minimal environment without the
/// user's shell PATH or `PICO_SDK_PATH`. Import them from a login shell.
/// Must be called before any threads are spawned.
#[cfg(target_os = "macos")]
pub fn import_login_shell_env() {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let Ok(out) = Command::new(&shell)
        .args(["-l", "-c", "env -0"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    for entry in out.stdout.split(|b| *b == 0) {
        let entry = String::from_utf8_lossy(entry);
        let Some((key, value)) = entry.split_once('=') else {
            continue;
        };
        let wanted = key == "PATH" || key.starts_with("PICO_") || key == "ARM_TOOLCHAIN_PATH";
        if wanted && !key.is_empty() {
            // SAFETY: called at startup before any other thread exists.
            unsafe { std::env::set_var(key, value) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn import_login_shell_env() {}
