//! Thin wrapper around `arduino-cli`, used only for package management
//! (Boards Manager / Library Manager downloads). Building, uploading,
//! port discovery and the serial monitor are native.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Default)]
pub struct PackageEntry {
    /// Library name or platform id (`vendor:arch`).
    pub id: String,
    pub name: String,
    pub author: String,
    pub sentence: String,
    pub latest: String,
    pub installed: Option<String>,
    pub versions: Vec<String>,
    pub boards: Vec<String>,
}

/// Locate `arduino-cli`: preference, next to our executable, then PATH.
pub fn find_cli(pref: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = pref
        && p.is_file()
    {
        return Some(p.to_path_buf());
    }
    let exe = if cfg!(windows) {
        "arduino-cli.exe"
    } else {
        "arduino-cli"
    };
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        let p = dir.join(exe);
        if p.is_file() {
            return Some(p);
        }
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(exe)).find(|p| p.is_file()))
}

pub struct Cli {
    pub path: PathBuf,
    pub additional_urls: Vec<String>,
}

impl Cli {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = super::command(&self.path);
        c.args(args);
        if !self.additional_urls.is_empty() {
            c.arg("--additional-urls").arg(self.additional_urls.join(","));
        }
        c
    }

    /// Run and return stdout; error contains stderr.
    pub fn run(&self, args: &[&str]) -> Result<String> {
        let out = self
            .command(args)
            .output()
            .with_context(|| format!("running {}", self.path.display()))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = String::from_utf8_lossy(&out.stdout);
            bail!(
                "{}{}",
                err.trim(),
                if err.trim().is_empty() {
                    msg.trim().to_string()
                } else {
                    String::new()
                }
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn json(&self, args: &[&str]) -> Result<Value> {
        let mut a = args.to_vec();
        a.extend(["--format", "json"]);
        let out = self.run(&a)?;
        serde_json::from_str(&out).context("parsing arduino-cli JSON output")
    }

    pub fn search_libraries(&self, query: &str) -> Result<Vec<PackageEntry>> {
        let installed = self.installed_libraries().unwrap_or_default();
        let mut args = vec!["lib", "search"];
        if !query.is_empty() {
            args.push(query);
        }
        let v = self.json(&args)?;
        Ok(parse_lib_search(&v, &installed))
    }

    pub fn installed_libraries(&self) -> Result<Vec<(String, String)>> {
        let v = self.json(&["lib", "list"])?;
        Ok(parse_lib_list(&v))
    }

    pub fn search_platforms(&self, query: &str) -> Result<Vec<PackageEntry>> {
        let mut args = vec!["core", "search", "--all"];
        if !query.is_empty() {
            args.push(query);
        }
        let v = self.json(&args)?;
        let installed = self.json(&["core", "list"]).ok();
        Ok(parse_core_search(&v, installed.as_ref()))
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn parse_lib_list(v: &Value) -> Vec<(String, String)> {
    let arr = v
        .get("installed_libraries")
        .and_then(Value::as_array)
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    arr.iter()
        .filter_map(|e| {
            let lib = e.get("library")?;
            Some((s(lib, "name"), s(lib, "version")))
        })
        .collect()
}

pub fn parse_lib_search(v: &Value, installed: &[(String, String)]) -> Vec<PackageEntry> {
    let libs = v
        .get("libraries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    libs.iter()
        .map(|l| {
            let latest = l.get("latest").cloned().unwrap_or(Value::Null);
            let name = s(l, "name");
            let mut versions: Vec<String> = l
                .get("available_versions")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .or_else(|| {
                    l.get("releases")
                        .and_then(Value::as_object)
                        .map(|o| o.keys().cloned().collect())
                })
                .unwrap_or_default();
            versions.sort_by(|a, b| super::platform::cmp_versions(b, a));
            PackageEntry {
                id: name.clone(),
                installed: installed.iter().find(|(n, _)| n == &name).map(|(_, v)| v.clone()),
                name,
                author: s(&latest, "author"),
                sentence: s(&latest, "sentence"),
                latest: s(&latest, "version"),
                versions,
                boards: Vec::new(),
            }
        })
        .collect()
}

pub fn parse_core_search(v: &Value, installed: Option<&Value>) -> Vec<PackageEntry> {
    let arr = v
        .get("platforms")
        .and_then(Value::as_array)
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    let inst: Vec<(String, String)> = installed
        .and_then(|i| {
            i.get("platforms")
                .and_then(Value::as_array)
                .or_else(|| i.as_array())
                .cloned()
        })
        .unwrap_or_default()
        .iter()
        .map(|p| (s(p, "id"), s(p, "installed_version")))
        .collect();
    arr.iter()
        .map(|p| {
            let id = s(p, "id");
            let latest = {
                let l = s(p, "latest_version");
                if l.is_empty() { s(p, "latest") } else { l }
            };
            let release = p
                .get("releases")
                .and_then(|r| r.get(&latest))
                .cloned()
                .unwrap_or(Value::Null);
            let mut versions: Vec<String> = p
                .get("releases")
                .and_then(Value::as_object)
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            versions.sort_by(|a, b| super::platform::cmp_versions(b, a));
            let boards = release
                .get("boards")
                .and_then(Value::as_array)
                .map(|b| b.iter().map(|x| s(x, "name")).collect())
                .unwrap_or_default();
            let name = {
                let n = s(&release, "name");
                if n.is_empty() { s(p, "name") } else { n }
            };
            let installed = inst.iter().find(|(i, _)| i == &id).map(|(_, v)| v.clone()).or_else(|| {
                let v = s(p, "installed_version");
                (!v.is_empty()).then_some(v)
            });
            PackageEntry {
                author: s(p, "maintainer"),
                sentence: String::new(),
                id,
                name,
                latest,
                installed,
                versions,
                boards,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lib_json() {
        let v: Value = serde_json::from_str(
            r#"{"libraries":[{"name":"Servo","latest":{"author":"Arduino","version":"1.2.2","sentence":"Control servos"},"available_versions":["1.0.0","1.2.2","1.10.0"]}]}"#,
        )
        .unwrap();
        let r = parse_lib_search(&v, &[("Servo".into(), "1.0.0".into())]);
        assert_eq!(r[0].latest, "1.2.2");
        assert_eq!(r[0].installed.as_deref(), Some("1.0.0"));
        assert_eq!(r[0].versions[0], "1.10.0");
    }

    #[test]
    fn parse_core_json() {
        let v: Value = serde_json::from_str(
            r#"{"platforms":[{"id":"arduino:avr","maintainer":"Arduino","installed_version":"1.8.5","latest_version":"1.8.6","releases":{"1.8.6":{"name":"Arduino AVR Boards","boards":[{"name":"Arduino Uno"}]},"1.8.5":{}}}]}"#,
        )
        .unwrap();
        let r = parse_core_search(&v, None);
        assert_eq!(r[0].name, "Arduino AVR Boards");
        assert_eq!(r[0].installed.as_deref(), Some("1.8.5"));
        assert_eq!(r[0].boards, vec!["Arduino Uno"]);
    }
}
