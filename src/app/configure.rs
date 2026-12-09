//! The configure step: CMake or a `make -n` dry run produces the compile
//! database clangd needs.

use super::*;

/// How the open project is built; decides what "Configure" does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuildSystem {
    CMake,
    Make,
    None,
}

impl BuildSystem {
    pub(super) fn configure_label(self) -> &'static str {
        match self {
            BuildSystem::CMake => "Configure (CMake)",
            BuildSystem::Make => "Generate from Makefile",
            BuildSystem::None => "Configure",
        }
    }
}

impl App {
    pub(super) fn has_compile_db(&self) -> bool {
        self.compile_db_dir()
            .is_some_and(|d| d.join("compile_commands.json").is_file())
    }

    /// Directory holding the compile database clangd should use: the
    /// project root if it has one (Makefile projects, symlinks), else the
    /// CMake build dir.
    pub(super) fn compile_db_dir(&self) -> Option<PathBuf> {
        let root = self.root()?;
        if root.join("compile_commands.json").is_file() {
            Some(root.to_path_buf())
        } else {
            self.build_dir()
        }
    }

    pub(super) fn build_system(&self) -> BuildSystem {
        match self.root() {
            Some(r) if r.join("CMakeLists.txt").is_file() => BuildSystem::CMake,
            Some(r) if crate::makedb::find_makefile(r).is_some() => BuildSystem::Make,
            _ => BuildSystem::None,
        }
    }

    /// Produce a compile database for the project's build system.
    pub(super) fn run_configure(&mut self) {
        if self.job.is_some() {
            return;
        }
        match self.build_system() {
            BuildSystem::CMake => self.run_cmake_configure(),
            BuildSystem::Make => self.run_make_generate(),
            BuildSystem::None => {
                self.log_line(
                    "no CMakeLists.txt or Makefile in the project root; nothing to configure",
                );
            }
        }
    }

    /// Run a configure step on a background thread: it returns the lines
    /// for the log and whether it succeeded (then clangd restarts).
    pub(super) fn spawn_job(&mut self, job: impl FnOnce() -> (Vec<String>, bool) + Send + 'static) {
        self.show_panel(LogTab::Output);
        let (tx, rx) = channel();
        let wake = self.wake();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            wake();
        });
        self.job = Some(rx);
    }

    /// Makefile projects: parse a `make -n` dry run into
    /// `<root>/compile_commands.json`.
    pub(super) fn run_make_generate(&mut self) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        let Some(make) = self.tc.make.clone() else {
            self.log_line("make not found: install it (apt install make / xcode-select --install)");
            self.show_panel(LogTab::Output);
            return;
        };
        let args = self.cfg.make_args.clone();
        self.log_line(format!(
            "$ {} -n -B -k -w {}   (dry run, nothing is built)",
            make.display(),
            args.join(" ")
        ));
        self.spawn_job(move || match crate::makedb::generate(&make, &root, &args) {
            Ok(summary) => {
                let mut lines = summary.messages;
                lines.push(format!(
                    "wrote {} entries (set `make_args` in the config if that's too few)",
                    summary.entries
                ));
                (lines, summary.entries > 0)
            }
            Err(e) => (vec![format!("failed to run make: {e}")], false),
        });
    }

    pub(super) fn run_cmake_configure(&mut self) {
        let (Some(root), Some(build)) = (self.root().map(Path::to_path_buf), self.build_dir())
        else {
            return;
        };
        let Some(cmake) = self.tc.cmake.clone() else {
            self.log_line("cmake not found: install it (apt install cmake / brew install cmake)");
            self.show_panel(LogTab::Output);
            return;
        };
        let mut cmd = Command::new(&cmake);
        cmd.arg("-S")
            .arg(&root)
            .arg("-B")
            .arg(&build)
            .arg("-DCMAKE_EXPORT_COMPILE_COMMANDS=ON")
            .args(&self.cfg.cmake_args)
            .current_dir(&root)
            .stdin(Stdio::null());
        self.log_line(format!(
            "$ {} -S {} -B {} -DCMAKE_EXPORT_COMPILE_COMMANDS=ON",
            cmake.display(),
            root.display(),
            build.display()
        ));
        self.spawn_job(move || match cmd.output() {
            Ok(out) => {
                let text =
                    String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
                (
                    text.lines().map(String::from).collect(),
                    out.status.success(),
                )
            }
            Err(e) => (vec![format!("failed to run cmake: {e}")], false),
        });
    }

    pub(super) fn poll_job(&mut self) {
        let Some((lines, ok)) = self.job.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.job = None;
        for line in lines {
            self.log_line(line);
        }
        if ok {
            self.log_line("configure finished; restarting clangd");
            self.update_cpp_project();
            self.restart_lsp();
        } else {
            self.log_line("configure FAILED (see output above)");
        }
    }
}
