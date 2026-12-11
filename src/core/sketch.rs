//! Sketch model and the `.ino` → `.cpp` preprocessor.
//!
//! The official toolchain runs `ctags` to discover function definitions and
//! generate prototypes. Here the same job is done by a small, fast C++
//! scanner written in Rust.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

pub const SOURCE_EXTS: &[&str] = &["ino", "pde", "c", "cpp", "cc", "cxx", "h", "hpp", "hh", "S", "s"];

#[derive(Clone, Debug)]
pub struct Sketch {
    /// Sketch folder.
    pub dir: PathBuf,
    /// Main `.ino` file (same name as the folder).
    pub main: PathBuf,
    /// Other `.ino`/`.pde` files, sorted.
    pub other_inos: Vec<PathBuf>,
    /// `.c`, `.cpp`, `.h`, `.S` files in the sketch root and `src/`.
    pub sources: Vec<PathBuf>,
}

impl Sketch {
    pub fn name(&self) -> String {
        self.dir
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Load a sketch from either its folder or any file inside it.
    pub fn load(path: &Path) -> Result<Sketch> {
        let abs = std::fs::canonicalize(path).with_context(|| format!("{} not found", path.display()))?;
        let path = abs.as_path();
        let dir = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().context("sketch file has no parent folder")?.to_path_buf()
        };
        let name = dir
            .file_name()
            .context("invalid sketch folder")?
            .to_string_lossy()
            .into_owned();
        let mut main = None;
        for ext in ["ino", "pde"] {
            let p = dir.join(format!("{name}.{ext}"));
            if p.is_file() {
                main = Some(p);
                break;
            }
        }
        let main = match main {
            Some(m) => m,
            None => {
                // Accept a single .ino even if the folder name differs.
                let inos: Vec<PathBuf> = list_files(&dir)
                    .into_iter()
                    .filter(|p| has_ext(p, &["ino", "pde"]))
                    .collect();
                if inos.len() == 1 {
                    inos[0].clone()
                } else {
                    bail!("no main sketch file {name}.ino found in {}", dir.display());
                }
            }
        };
        let mut other_inos = Vec::new();
        let mut sources = Vec::new();
        for p in list_files(&dir) {
            if p == main {
                continue;
            }
            if has_ext(&p, &["ino", "pde"]) {
                other_inos.push(p);
            } else if has_ext(&p, &["c", "cpp", "cc", "cxx", "h", "hpp", "hh", "S", "s"]) {
                sources.push(p);
            }
        }
        let src = dir.join("src");
        if src.is_dir() {
            for p in walk(&src) {
                if has_ext(&p, &["c", "cpp", "cc", "cxx", "h", "hpp", "hh", "S", "s"]) {
                    sources.push(p);
                }
            }
        }
        other_inos.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        sources.sort();
        Ok(Sketch {
            dir,
            main,
            other_inos,
            sources,
        })
    }

    /// All files shown as editor tabs: main first.
    pub fn all_files(&self) -> Vec<PathBuf> {
        let mut v = vec![self.main.clone()];
        v.extend(self.other_inos.iter().cloned());
        v.extend(self.sources.iter().filter(|p| p.parent() == Some(&self.dir)).cloned());
        v
    }

    /// Create a new empty sketch with the classic template.
    pub fn create(dir: &Path) -> Result<Sketch> {
        std::fs::create_dir_all(dir)?;
        let name = dir
            .file_name()
            .context("invalid sketch folder")?
            .to_string_lossy()
            .into_owned();
        let main = dir.join(format!("{name}.ino"));
        if !main.exists() {
            std::fs::write(&main, DEFAULT_SKETCH)?;
        }
        Sketch::load(dir)
    }
}

pub const DEFAULT_SKETCH: &str = "void setup() {\n  // put your setup code here, to run once:\n\n}\n\nvoid loop() {\n  // put your main code here, to run repeatedly:\n\n}\n";

pub fn has_ext(p: &Path, exts: &[&str]) -> bool {
    p.extension()
        .map(|e| exts.iter().any(|x| e.to_string_lossy() == *x))
        .unwrap_or(false)
}

fn list_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            !p.file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(true)
        })
        .collect();
    v.sort();
    v
}

/// Recursive listing (skips hidden folders).
pub fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let hidden = p
                .file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(false);
            if hidden {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn line_directive(line: usize, file: &Path) -> String {
    let f = file.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!("#line {line} \"{f}\"\n")
}

/// Merge all `.ino` files and generate prototypes, producing the content of
/// `<sketch>.ino.cpp`. `overrides` lets the caller pass unsaved editor content.
pub fn preprocess(sketch: &Sketch, overrides: &dyn Fn(&Path) -> Option<String>) -> Result<String> {
    let mut merged = String::new();
    let mut inos = vec![sketch.main.clone()];
    inos.extend(sketch.other_inos.iter().cloned());
    for ino in &inos {
        let text = match overrides(ino) {
            Some(t) => t,
            None => std::fs::read_to_string(ino).with_context(|| format!("reading {}", ino.display()))?,
        };
        merged.push_str(&line_directive(1, ino));
        merged.push_str(&text);
        if !text.ends_with('\n') {
            merged.push('\n');
        }
    }
    Ok(add_prototypes(&merged, &sketch.main))
}

/// A function definition found at file scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionDef {
    /// Byte offset where the declaration starts (start of the return type).
    pub start: usize,
    /// Prototype text, e.g. `void foo(int a);`
    pub prototype: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok<'a> {
    Ident(&'a str),
    Punct(char),
    Other,
}

/// Minimal C++ tokenizer for file-scope analysis: skips comments, strings,
/// character literals and preprocessor lines.
fn tokenize(src: &str) -> Vec<(usize, usize, Tok<'_>)> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    let mut line_start = true;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if line_start && c == b'#' {
            // Preprocessor directive, honour line continuations.
            while i < b.len() && b[i] != b'\n' {
                if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] == b'\n' {
                    i += 2;
                    continue;
                }
                if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
                    i += 2;
                    while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                        i += 1;
                    }
                    i += 2;
                    continue;
                }
                i += 1;
            }
            out.push((i, i, Tok::Punct('#')));
            continue;
        }
        line_start = false;
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        if c == b'"' || c == b'\'' {
            let start = i;
            // Raw string literal R"delim( ... )delim"
            if c == b'"' && i > 0 && b[i - 1] == b'R' {
                let open = src[i + 1..].find('(').map(|p| i + 1 + p);
                if let Some(open) = open {
                    let delim = &src[i + 1..open];
                    let close = format!("){delim}\"");
                    if let Some(end) = src[open..].find(&close) {
                        i = open + end + close.len();
                        out.push((start, i, Tok::Other));
                        continue;
                    }
                }
            }
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.push((start, i, Tok::Other));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            if i < b.len() && b[i] == b'"' && &src[start..i] == "R" {
                // let the string branch handle raw strings
                continue;
            }
            out.push((start, i, Tok::Ident(&src[start..i])));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'\'') {
                i += 1;
            }
            out.push((start, i, Tok::Other));
            continue;
        }
        // Multi-byte UTF-8 or punctuation.
        let ch = src[i..].chars().next().unwrap_or(' ');
        out.push((i, i + ch.len_utf8(), Tok::Punct(ch)));
        i += ch.len_utf8();
    }
    out
}

const NOT_FUNCTIONS: &[&str] = &[
    "if",
    "while",
    "for",
    "switch",
    "return",
    "sizeof",
    "catch",
    "do",
    "else",
    "case",
    "new",
    "delete",
    "decltype",
    "alignof",
    "static_assert",
    "defined",
];

/// Find function definitions at file scope (outside classes, namespaces,
/// structs and functions).
pub fn find_function_defs(src: &str) -> Vec<FunctionDef> {
    let toks = tokenize(src);
    let mut defs = Vec::new();
    let mut depth = 0i32;
    // index of first token of the current top-level statement
    let mut stmt_start = 0usize;
    let mut i = 0usize;
    while i < toks.len() {
        let (_, _, ref t) = toks[i];
        match t {
            Tok::Punct('#') => {
                if depth == 0 {
                    stmt_start = i + 1;
                }
            }
            Tok::Punct(';') if depth == 0 => stmt_start = i + 1,
            Tok::Punct('{') => {
                if depth == 0
                    && let Some(def) = analyze_definition(src, &toks[stmt_start..i])
                {
                    defs.push(def);
                }
                depth += 1;
            }
            Tok::Punct('}') => {
                depth -= 1;
                if depth <= 0 {
                    depth = 0;
                    stmt_start = i + 1;
                    // `struct X {...} x;` -> statement continues until ';'
                    if let Some((_, _, Tok::Punct(';'))) = toks.get(i + 1) {
                        stmt_start = i + 2;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    defs
}

fn analyze_definition(src: &str, toks: &[(usize, usize, Tok<'_>)]) -> Option<FunctionDef> {
    if toks.is_empty() {
        return None;
    }
    // Skip blocks like `extern "C" {`, `namespace x {`, `class X {`, `enum {`.
    for (_, _, t) in toks {
        if let Tok::Ident(id) = t
            && matches!(
                *id,
                "class" | "struct" | "union" | "enum" | "namespace" | "typedef" | "template"
            )
        {
            // `struct S foo() {` is technically a function returning a struct, but rare.
            return None;
        }
        if *t == Tok::Punct('=') {
            // could be default argument inside parens; checked below
        }
    }
    if let (_, _, Tok::Ident("extern")) = toks[0]
        && toks.len() >= 2
        && matches!(toks[1].2, Tok::Other)
    {
        return None;
    }
    // Find the parameter list: last top-level '(' ... ')' (after which only
    // qualifiers like `const`, `noexcept`, `override` or `-> type` may follow).
    let mut paren_depth = 0;
    let mut open = None;
    let mut close = None;
    for (idx, (_, _, t)) in toks.iter().enumerate() {
        match t {
            Tok::Punct('(') => {
                if paren_depth == 0 && close.is_none() {
                    open = Some(idx);
                }
                paren_depth += 1;
            }
            Tok::Punct(')') => {
                paren_depth -= 1;
                if paren_depth == 0 && close.is_none() {
                    close = Some(idx);
                }
            }
            Tok::Punct('=') if paren_depth == 0 => return None, // initializer like `int a[] = {`
            _ => {}
        }
    }
    let (open, close) = (open?, close?);
    if open == 0 {
        return None;
    }
    // Name is the identifier right before '('.
    let Tok::Ident(name) = toks[open - 1].2 else {
        return None;
    };
    if NOT_FUNCTIONS.contains(&name) {
        return None;
    }
    // Member function definitions (Foo::bar) and operators don't need prototypes.
    if open >= 2 {
        if let Tok::Punct(':') = toks[open - 2].2 {
            return None;
        }
        if let Tok::Ident("operator") = toks[open - 2].2 {
            return None;
        }
    }
    // Need a return type before the name (constructors/macros have none).
    if open < 2 {
        return None;
    }
    // Everything before must be identifiers or type punctuation.
    for (_, _, t) in &toks[..open - 1] {
        match t {
            Tok::Ident(_)
            | Tok::Punct('*')
            | Tok::Punct('&')
            | Tok::Punct(':')
            | Tok::Punct('<')
            | Tok::Punct('>')
            | Tok::Punct(',') => {}
            Tok::Other | Tok::Punct('[') | Tok::Punct(']') => {}
            _ => return None,
        }
    }
    // Tokens after the closing paren: allow qualifiers only.
    for (_, _, t) in &toks[close + 1..] {
        match t {
            Tok::Ident(_)
            | Tok::Punct('-')
            | Tok::Punct('>')
            | Tok::Punct('*')
            | Tok::Punct('&')
            | Tok::Punct(':')
            | Tok::Punct('(')
            | Tok::Punct(')') => {}
            _ => return None,
        }
    }
    let start = toks[0].0;
    let end = toks[toks.len() - 1].1;
    let raw = &src[start..end];
    let proto = collapse_ws(&strip_comments(raw));
    Some(FunctionDef {
        start,
        prototype: format!("{proto};"),
        name: name.to_string(),
    })
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            out.push(' ');
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Line number (1-based) of byte offset in `src`, and the `#line` file in effect.
fn source_position(src: &str, offset: usize, default_file: &Path) -> (usize, String) {
    let mut file = default_file.to_string_lossy().into_owned();
    let mut line = 1usize;
    for l in src[..offset].split_inclusive('\n') {
        let trimmed = l.trim_start();
        if let Some(rest) = trimmed.strip_prefix("#line ") {
            let mut parts = rest.trim().splitn(2, ' ');
            if let Some(n) = parts.next().and_then(|n| n.parse::<usize>().ok()) {
                line = n;
                if let Some(f) = parts.next() {
                    file = f.trim().trim_matches('"').replace("\\\\", "\\");
                }
                continue;
            }
        }
        if l.ends_with('\n') {
            line += 1;
        }
    }
    (line, file)
}

/// Insert `#include <Arduino.h>` and prototypes into merged sketch source.
pub fn add_prototypes(merged: &str, main: &Path) -> String {
    let defs = find_function_defs(merged);
    // Prototypes that are already declared in the source are skipped.
    let declared = find_declarations(merged);
    let protos: Vec<&FunctionDef> = defs
        .iter()
        .filter(|d| !declared.iter().any(|p| p == &d.prototype))
        .collect();
    let mut out = String::with_capacity(merged.len() + 256);
    out.push_str("#include <Arduino.h>\n");
    if protos.is_empty() {
        out.push_str(merged);
        return out;
    }
    let insert_at = protos[0].start;
    // Move insertion to the beginning of its line.
    let insert_at = merged[..insert_at].rfind('\n').map(|p| p + 1).unwrap_or(0);
    out.push_str(&merged[..insert_at]);
    let (line, file) = source_position(merged, insert_at, main);
    for d in &protos {
        let (l, f) = source_position(merged, d.start, main);
        out.push_str(&line_directive(l, Path::new(&f)));
        out.push_str(&d.prototype);
        out.push('\n');
    }
    out.push_str(&line_directive(line, Path::new(&file)));
    out.push_str(&merged[insert_at..]);
    out
}

/// Normalised top-level function declarations (`void foo(int);`).
fn find_declarations(src: &str) -> Vec<String> {
    let toks = tokenize(src);
    let mut out = Vec::new();
    let mut depth = 0;
    let mut stmt_start = 0;
    for (i, (_, _, t)) in toks.iter().enumerate() {
        match t {
            Tok::Punct('#') if depth == 0 => stmt_start = i + 1,
            Tok::Punct('{') => depth += 1,
            Tok::Punct('}') => {
                depth -= 1;
                if depth == 0 {
                    stmt_start = i + 1;
                }
            }
            Tok::Punct(';') if depth == 0 => {
                if i > stmt_start {
                    let (s, _, _) = toks[stmt_start];
                    let (_, e, _) = toks[i - 1];
                    out.push(format!("{};", collapse_ws(&strip_comments(&src[s..e]))));
                }
                stmt_start = i + 1;
            }
            _ => {}
        }
    }
    out
}

/// Extract the header names included by a source file.
pub fn find_includes(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let l = line.trim_start();
        let Some(rest) = l.strip_prefix('#') else { continue };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix("include") else {
            continue;
        };
        let rest = rest.trim_start();
        let (open, close) = match rest.chars().next() {
            Some('<') => ('<', '>'),
            Some('"') => ('"', '"'),
            _ => continue,
        };
        let inner = &rest[open.len_utf8()..];
        if let Some(end) = inner.find(close) {
            let name = inner[..end].trim().to_string();
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protos(src: &str) -> Vec<String> {
        find_function_defs(src).into_iter().map(|d| d.prototype).collect()
    }

    #[test]
    fn simple_functions() {
        let src = "int led = 13;\nvoid setup() {\n  pinMode(led, OUTPUT);\n}\nvoid loop() { blink(100); }\nstatic inline unsigned long blink(int ms /* delay */) {\n return ms; }\n";
        assert_eq!(
            protos(src),
            vec![
                "void setup();",
                "void loop();",
                "static inline unsigned long blink(int ms );"
            ]
        );
    }

    #[test]
    fn skips_classes_namespaces_and_members() {
        let src = r#"
#include "foo.h"
struct Point { int x; int f() { return 1; } };
class A { public: void m(); };
void A::m() { }
namespace ns { void hidden() {} }
enum Color { RED, GREEN };
int arr[] = { 1, 2 };
const char* s = "void fake() {";
// void commented() {}
/* void block() {} */
template<typename T> T maxi(T a, T b) { return a > b ? a : b; }
Point make(int x = 3) { Point p; return p; }
"#;
        assert_eq!(protos(src), vec!["Point make(int x = 3);"]);
    }

    #[test]
    fn multiline_signature_and_pointer() {
        let src = "char *\nname(const char *a,\n     int b)\n{\n}\n";
        assert_eq!(protos(src), vec!["char * name(const char *a, int b);"]);
    }

    #[test]
    fn existing_prototype_not_duplicated() {
        let out = add_prototypes(
            "void foo();\nvoid setup(){foo();}\nvoid foo(){}\n",
            Path::new("/s/s.ino"),
        );
        assert_eq!(out.matches("void foo();").count(), 1);
        assert!(out.contains("void setup();"));
    }

    #[test]
    fn prototypes_inserted_before_first_function() {
        let merged = "#line 1 \"/s/s.ino\"\n#include <Servo.h>\nServo s;\n\nvoid setup() {\n}\nvoid loop() { go(); }\nvoid go() {}\n";
        let out = add_prototypes(merged, Path::new("/s/s.ino"));
        let proto_pos = out.find("void go();").unwrap();
        assert!(out.find("Servo s;").unwrap() < proto_pos);
        assert!(proto_pos < out.find("void setup() {").unwrap());
        assert!(out.starts_with("#include <Arduino.h>\n"));
        // Line directive restoring line 4 (setup) of the original file.
        assert!(out.contains("#line 4 \"/s/s.ino\"\nvoid setup() {"));
    }

    #[test]
    fn includes() {
        let src = "#include <Wire.h>\n  # include \"my lib.h\"\n#include <Wire.h>\n#define X\n";
        assert_eq!(find_includes(src), vec!["Wire.h", "my lib.h"]);
    }

    #[test]
    fn preprocessor_and_strings_ignored() {
        let src = "#define F(x) { x }\nconst char *r = R\"(void x() {)\";\nchar c = '{';\nvoid real() {}\n";
        assert_eq!(protos(src), vec!["void real();"]);
    }
}
