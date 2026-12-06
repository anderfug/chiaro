//! C or C++: which grammar highlights a file, and what clangd is told.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    C,
    Cpp,
}

impl Lang {
    /// The language of `path` by its extension; `None` for non-C files.
    /// `.h` (and `.inc`) are C++ in a project that compiles C++ sources.
    pub fn of(path: &Path, cpp_project: bool) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "c" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" => Some(Self::Cpp),
            "h" | "inc" if cpp_project => Some(Self::Cpp),
            "h" | "inc" => Some(Self::C),
            _ => None,
        }
    }

    /// Is `path` a C++ source file (not a header)?
    pub fn is_cpp_source(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .is_some_and(|e| matches!(e.as_str(), "cpp" | "cc" | "cxx" | "c++"))
    }

    /// The LSP `languageId`.
    pub fn lsp_id(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cpp => "cpp",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_by_extension_and_project() {
        let of = |p: &str, cpp| Lang::of(Path::new(p), cpp);
        assert_eq!(of("src/main.c", true), Some(Lang::C));
        assert_eq!(of("src/led.cpp", false), Some(Lang::Cpp));
        assert_eq!(of("src/led.HPP", false), Some(Lang::Cpp));
        assert_eq!(of("src/led.h", false), Some(Lang::C));
        assert_eq!(of("src/led.h", true), Some(Lang::Cpp));
        assert_eq!(of("CMakeLists.txt", true), None);
        assert_eq!(of("Makefile", true), None);
        assert!(Lang::is_cpp_source(Path::new("a.cc")));
        assert!(!Lang::is_cpp_source(Path::new("a.hpp")));
    }
}
