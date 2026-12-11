//! Auto Format (Ctrl+T). Uses `clang-format` when installed, otherwise a
//! fast built-in re-indenter.

use std::io::Write;
use std::process::{Command, Stdio};

const CLANG_STYLE: &str = "{BasedOnStyle: LLVM, IndentWidth: 2, ColumnLimit: 0, AllowShortFunctionsOnASingleLine: Empty, AllowShortIfStatementsOnASingleLine: false, SortIncludes: false, IndentCaseLabels: true}";

/// Format with clang-format if available, falling back to [`reindent`].
pub fn format_source(src: &str, tab_size: usize) -> String {
    if let Some(out) = clang_format(src, tab_size) {
        return out;
    }
    reindent(src, tab_size)
}

fn clang_format(src: &str, tab_size: usize) -> Option<String> {
    let style = CLANG_STYLE.replace("IndentWidth: 2", &format!("IndentWidth: {tab_size}"));
    let mut child = Command::new("clang-format")
        .arg(format!("--style={style}"))
        .arg("--assume-filename=sketch.cpp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let data = src.to_string();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(data.as_bytes());
    });
    let out = child.wait_with_output().ok()?;
    writer.join().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Re-indent code based on brace/paren nesting, ignoring strings and comments.
pub fn reindent(src: &str, tab_size: usize) -> String {
    let unit = " ".repeat(tab_size.max(1));
    let mut out = String::with_capacity(src.len());
    let mut depth: i32 = 0;
    let mut paren: i32 = 0;
    let mut in_block_comment = false;
    let lines: Vec<&str> = src.lines().collect();
    for (n, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            if n + 1 < lines.len() || src.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        if in_block_comment {
            let body = if line.starts_with('*') {
                format!(" {line}")
            } else {
                format!("  {line}")
            };
            out.push_str(&unit.repeat(depth.max(0) as usize));
            out.push_str(&body);
            out.push('\n');
            if line.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if line.starts_with('#') {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        // Scan the line.
        let mut opens = 0i32;
        let mut leading_closes = 0i32;
        let mut seen_code = false;
        let b = line.as_bytes();
        let mut i = 0;
        let mut line_paren = paren;
        while i < b.len() {
            let c = b[i];
            if c == b'/' && b.get(i + 1) == Some(&b'/') {
                break;
            }
            if c == b'/' && b.get(i + 1) == Some(&b'*') {
                match line[i + 2..].find("*/") {
                    Some(e) => {
                        i += e + 4;
                        continue;
                    }
                    None => {
                        in_block_comment = true;
                        break;
                    }
                }
            }
            if c == b'"' || c == b'\'' {
                i += 1;
                while i < b.len() && b[i] != c {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
                seen_code = true;
                continue;
            }
            match c {
                b'{' => opens += 1,
                b'}' => {
                    if !seen_code && opens == 0 {
                        leading_closes += 1;
                    } else {
                        opens -= 1;
                    }
                }
                b'(' | b'[' => line_paren += 1,
                b')' | b']' => line_paren -= 1,
                _ => {}
            }
            if c != b'}' && !c.is_ascii_whitespace() {
                seen_code = true;
            }
            i += 1;
        }
        let indent = (depth - leading_closes).max(0) as usize + if paren > 0 { 1 } else { 0 };
        out.push_str(&unit.repeat(indent));
        out.push_str(line);
        out.push('\n');
        depth = (depth - leading_closes + opens).max(0);
        paren = line_paren.max(0);
    }
    if !src.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reindent_basic() {
        let src = "void setup() {\nint x = 0;\nif (x) {\n  x++; // }\n      }\n}\n#define A 1\n/* c\n* d\n*/\n";
        let want = "void setup() {\n  int x = 0;\n  if (x) {\n    x++; // }\n  }\n}\n#define A 1\n/* c\n * d\n */\n";
        assert_eq!(reindent(src, 2), want);
    }

    #[test]
    fn reindent_strings_and_continuations() {
        let src = "void f() {\nprint(\"{\",\n1);\n} else {\n}\n";
        let want = "void f() {\n  print(\"{\",\n    1);\n} else {\n}\n";
        assert_eq!(reindent(src, 2), want);
    }
}
