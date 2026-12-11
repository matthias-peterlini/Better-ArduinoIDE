//! Library discovery and `#include` resolution.

use super::props::Props;
use super::sketch::{has_ext, walk};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LibLocation {
    /// `<sketchbook>/libraries`
    User,
    /// `<platform>/libraries` of the selected board's platform
    Platform,
    /// IDE built-in / system libraries
    BuiltIn,
}

#[derive(Clone, Debug)]
pub struct Library {
    pub name: String,
    pub dir: PathBuf,
    /// Folder containing the sources and headers.
    pub src_dir: PathBuf,
    /// Pre-1.5 layout: sources in root + `utility/`.
    pub legacy: bool,
    pub version: String,
    pub author: String,
    pub sentence: String,
    pub architectures: Vec<String>,
    pub location: LibLocation,
    /// Header files directly in `src_dir`.
    pub headers: Vec<String>,
    pub depends: Vec<String>,
}

impl Library {
    pub fn load(dir: &Path, location: LibLocation) -> Option<Library> {
        let folder = dir.file_name()?.to_string_lossy().into_owned();
        if folder.starts_with('.') {
            return None;
        }
        let props_path = dir.join("library.properties");
        let props = Props::load_or_empty(&props_path);
        let legacy = !(props_path.is_file() && dir.join("src").is_dir());
        let src_dir = if legacy { dir.to_path_buf() } else { dir.join("src") };
        let headers: Vec<String> = std::fs::read_dir(&src_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && has_ext(p, &["h", "hpp", "hh"]))
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        if headers.is_empty() && !props_path.is_file() {
            return None;
        }
        let architectures = props
            .get("architectures")
            .unwrap_or("*")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let depends = props
            .get("depends")
            .unwrap_or("")
            .split(',')
            .map(|s| s.trim().split(" (").next().unwrap_or("").to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Some(Library {
            name: props.get("name").map(str::to_string).unwrap_or(folder),
            dir: dir.to_path_buf(),
            src_dir,
            legacy,
            version: props.get_or("version", "").to_string(),
            author: props.get_or("author", "").to_string(),
            sentence: props.get_or("sentence", "").to_string(),
            architectures,
            location,
            headers,
            depends,
        })
    }

    pub fn supports_arch(&self, arch: &str) -> bool {
        self.architectures.iter().any(|a| a == "*" || a == arch)
    }

    /// Include directories for this library.
    pub fn include_dirs(&self) -> Vec<PathBuf> {
        let mut v = vec![self.src_dir.clone()];
        if self.legacy && self.dir.join("utility").is_dir() {
            v.push(self.dir.join("utility"));
        }
        v
    }

    /// Sources to compile.
    pub fn source_files(&self) -> Vec<PathBuf> {
        let exts = ["c", "cpp", "cc", "cxx", "S"];
        let files: Vec<PathBuf> = if self.legacy {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&self.dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            let util = self.dir.join("utility");
            if util.is_dir() {
                v.extend(walk(&util));
            }
            v
        } else {
            walk(&self.src_dir)
        };
        let mut files: Vec<PathBuf> = files.into_iter().filter(|p| has_ext(p, &exts)).collect();
        files.sort();
        files
    }

    /// Examples shipped with the library: (name, sketch dir).
    pub fn examples(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        let ex = self.dir.join("examples");
        collect_examples(&ex, "", &mut out);
        out
    }
}

/// Recursively find sketch folders (folders containing `<name>.ino`).
pub fn collect_examples(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let label = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if p.join(format!("{name}.ino")).is_file() {
            out.push((label, p));
        } else {
            collect_examples(&p, &label, out);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LibraryIndex {
    pub libs: Vec<Library>,
    by_header: HashMap<String, Vec<usize>>,
}

impl LibraryIndex {
    /// Scan library roots. `roots` are given with their location kind.
    pub fn scan(roots: &[(PathBuf, LibLocation)]) -> LibraryIndex {
        let mut idx = LibraryIndex::default();
        for (root, loc) in roots {
            let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for d in dirs {
                if let Some(lib) = Library::load(&d, *loc) {
                    let i = idx.libs.len();
                    for h in &lib.headers {
                        idx.by_header.entry(h.clone()).or_default().push(i);
                    }
                    idx.libs.push(lib);
                }
            }
        }
        idx
    }

    /// Choose the best library providing `header` for `arch`.
    /// Rules (simplified from arduino-cli): compatible architecture first,
    /// then library whose name matches the header, then location priority.
    pub fn resolve(&self, header: &str, arch: &str) -> Option<&Library> {
        let cands = self.by_header.get(header)?;
        let stem = header.rsplit_once('.').map(|(s, _)| s).unwrap_or(header);
        let score = |l: &Library| {
            let arch_score = if l.architectures.iter().any(|a| a == arch) {
                0
            } else if l.supports_arch(arch) {
                1
            } else {
                3
            };
            let folder = l.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let name_score = if folder == stem || l.name == stem {
                0
            } else if folder.starts_with(stem) || l.name.starts_with(stem) {
                1
            } else {
                2
            };
            (arch_score, name_score, l.location)
        };
        cands.iter().map(|&i| &self.libs[i]).min_by_key(|l| score(l))
    }

    pub fn by_name(&self, name: &str) -> Option<&Library> {
        self.libs.iter().find(|l| l.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_and_resolve() {
        let tmp = std::env::temp_dir().join(format!("bai-libtest-{}", std::process::id()));
        let user = tmp.join("user");
        let builtin = tmp.join("builtin");
        // modern layout
        std::fs::create_dir_all(user.join("Servo/src")).unwrap();
        std::fs::write(
            user.join("Servo/library.properties"),
            "name=Servo\nversion=1.2\narchitectures=avr,sam\n",
        )
        .unwrap();
        std::fs::write(user.join("Servo/src/Servo.h"), "").unwrap();
        std::fs::write(user.join("Servo/src/Servo.cpp"), "").unwrap();
        // legacy layout with same header, lower priority
        std::fs::create_dir_all(builtin.join("Servo/utility")).unwrap();
        std::fs::write(builtin.join("Servo/Servo.h"), "").unwrap();
        std::fs::write(builtin.join("Servo/utility/x.c"), "").unwrap();
        let idx = LibraryIndex::scan(&[
            (user.clone(), LibLocation::User),
            (builtin.clone(), LibLocation::BuiltIn),
        ]);
        assert_eq!(idx.libs.len(), 2);
        let l = idx.resolve("Servo.h", "avr").unwrap();
        assert_eq!(l.location, LibLocation::User);
        assert_eq!(l.source_files().len(), 1);
        // For an arch the user lib doesn't support, the builtin (any arch) wins.
        let l = idx.resolve("Servo.h", "esp32").unwrap();
        assert_eq!(l.location, LibLocation::BuiltIn);
        assert!(l.legacy);
        assert_eq!(l.include_dirs().len(), 2);
        assert!(idx.resolve("Nope.h", "avr").is_none());
        std::fs::remove_dir_all(&tmp).ok();
    }
}
