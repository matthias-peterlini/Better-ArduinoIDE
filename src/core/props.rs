//! Arduino "properties" files (`platform.txt`, `boards.txt`, `programmers.txt`, ...).
//!
//! The format is a flat `key=value` list. Values may reference other keys
//! with `{key}` placeholders that are expanded lazily.

use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Props {
    /// key -> (declaration order, value)
    map: BTreeMap<String, (u32, String)>,
    next: u32,
}

/// Identifier of the operating system as used by platform.txt overrides
/// (e.g. `compiler.path.windows=...`).
pub fn os_suffix() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macosx"
    } else {
        "linux"
    }
}

impl Props {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse properties from text. OS specific keys (`foo.linux=...`) override
    /// the generic ones for the running OS.
    pub fn parse(text: &str) -> Self {
        let mut p = Props::new();
        let os = os_suffix();
        let mut os_overrides = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            if let Some(base) = k.strip_suffix(&format!(".{os}")) {
                os_overrides.push((base.to_string(), v.to_string()));
            }
            p.set(k, v);
        }
        for (k, v) in os_overrides {
            p.set(k, v);
        }
        p
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Ok(Self::parse(&text))
    }

    /// Load a file if it exists, returning empty properties otherwise.
    pub fn load_or_empty(path: &Path) -> Self {
        Self::load(path).unwrap_or_default()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(|(_, v)| v.as_str())
    }

    pub fn get_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).unwrap_or(default)
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        match self.map.get_mut(&key) {
            Some(e) => e.1 = value,
            None => {
                self.map.insert(key, (self.next, value));
                self.next += 1;
            }
        }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.map.remove(key).map(|(_, v)| v)
    }

    /// Merge `other` into `self`, overriding existing keys.
    pub fn merge(&mut self, other: &Props) {
        for (k, v) in other.iter_ordered() {
            self.set(k, v);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.map.iter().map(|(k, (_, v))| (k.as_str(), v.as_str()))
    }

    /// Iterate in declaration order.
    pub fn iter_ordered(&self) -> Vec<(&str, &str)> {
        let mut v: Vec<(u32, &str, &str)> = self
            .map
            .iter()
            .map(|(k, (o, v))| (*o, k.as_str(), v.as_str()))
            .collect();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|(_, k, v)| (k, v)).collect()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// All keys starting with `prefix.` with the prefix stripped.
    pub fn subtree(&self, prefix: &str) -> Props {
        let full = format!("{prefix}.");
        let mut out = Props::new();
        for (k, v) in self.map.range(full.clone()..) {
            if let Some(rest) = k.strip_prefix(&full) {
                out.map.insert(rest.to_string(), v.clone());
                out.next = out.next.max(v.0 + 1);
            } else {
                break;
            }
        }
        out
    }

    /// Distinct first path segments (e.g. board ids in boards.txt).
    pub fn first_level_keys(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<String> = Vec::new();
        for (k, _) in self.iter_ordered() {
            let first = k.split('.').next().unwrap_or(k);
            if seen.insert(first) {
                out.push(first.to_string());
            }
        }
        out
    }

    /// Expand `{placeholders}` recursively. Unknown placeholders are kept.
    pub fn expand(&self, input: &str) -> String {
        let mut s = input.to_string();
        for _ in 0..16 {
            let next = self.expand_once(&s);
            if next == s {
                break;
            }
            s = next;
        }
        s
    }

    /// Like [`Props::expand`] but unknown placeholders are removed.
    pub fn expand_clean(&self, input: &str) -> String {
        // Removing an inner unknown placeholder can leave an outer one
        // (`{a.{x}}` -> `{a.}`), so repeat until nothing changes.
        let mut s = input.to_string();
        for _ in 0..4 {
            let next = self.strip_unknown(&self.expand(&s));
            if next == s {
                break;
            }
            s = next;
        }
        s
    }

    fn strip_unknown(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            match after.find('}') {
                Some(end) if is_placeholder_name(&after[..end]) => {
                    rest = &after[end + 1..];
                }
                _ => {
                    out.push('{');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    fn expand_once(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            match after.find('}') {
                // Nested placeholder such as `{a.{b}}`: keep this brace and
                // expand the inner one first; the outer one resolves on the
                // next pass.
                Some(end) if after[..end].contains('{') => {
                    out.push('{');
                    rest = after;
                }
                Some(end) => {
                    let key = &after[..end];
                    match self.get(key) {
                        Some(v) if is_placeholder_name(key) => out.push_str(v),
                        _ => {
                            out.push('{');
                            out.push_str(key);
                            out.push('}');
                        }
                    }
                    rest = &after[end + 1..];
                }
                None => {
                    out.push_str(&rest[start..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        out
    }
}

fn is_placeholder_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Split a command line into arguments, honouring single and double quotes
/// the same way arduino-cli does.
pub fn split_command_line(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    in_arg = true;
                }
                c if c.is_whitespace() => {
                    if in_arg {
                        args.push(std::mem::take(&mut cur));
                        in_arg = false;
                    }
                }
                c => {
                    cur.push(c);
                    in_arg = true;
                }
            },
        }
    }
    if in_arg {
        args.push(cur);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_expand() {
        let p = Props::parse("# comment\na=1\nb={a}{a}\nc=x {b} {missing} y\nname.linux=L\nname=G\n");
        assert_eq!(p.expand("{b}"), "11");
        assert_eq!(p.expand("{c}"), "x 11 {missing} y");
        assert_eq!(p.expand_clean("{c}"), "x 11  y");
        if cfg!(target_os = "linux") {
            assert_eq!(p.get("name"), Some("L"));
        }
    }

    #[test]
    fn nested_placeholders() {
        let p = Props::parse("mode=dyn\nargs.dyn=-e main\nargs.build-dyn=-r\n");
        assert_eq!(p.expand("x {args.{mode}} y"), "x -e main y");
        assert_eq!(p.expand("{args.build-{mode}}"), "-r");
        assert_eq!(p.expand_clean("{args.{nope}}"), "");
    }

    #[test]
    fn subtree_and_first_level() {
        let p = Props::parse("uno.name=Uno\nuno.build.mcu=m328\nmega.name=Mega\nmenu.cpu=CPU\n");
        let uno = p.subtree("uno");
        assert_eq!(uno.get("build.mcu"), Some("m328"));
        assert_eq!(uno.len(), 2);
        let keys = p.first_level_keys();
        assert!(keys.contains(&"uno".to_string()));
        assert!(keys.contains(&"mega".to_string()));
        assert!(keys.contains(&"menu".to_string()));
    }

    #[test]
    fn split_cmd() {
        assert_eq!(
            split_command_line(r#""/usr/bin/gcc" -c "-DFOO=a b" '-DUSB="x"' file.c"#),
            vec!["/usr/bin/gcc", "-c", "-DFOO=a b", "-DUSB=\"x\"", "file.c"]
        );
        assert_eq!(split_command_line("  "), Vec::<String>::new());
        assert_eq!(split_command_line(r#"a "" b"#), vec!["a", "", "b"]);
    }

    #[test]
    fn expand_keeps_braces_in_code() {
        let p = Props::parse("a=1");
        assert_eq!(p.expand_clean("{ int x; } {a}"), "{ int x; } 1");
    }
}
