//! Native Boards Manager: reads the official `package_index.json` (plus any
//! additional URLs), downloads platforms and toolchains, verifies their
//! checksums and unpacks them into the same layout the official IDE and
//! `arduino-cli` use (`<data>/packages/<vendor>/{hardware,tools}/…`), so the
//! three can share one installation.

use crate::core::platform::{Hardware, cmp_versions};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

pub const DEFAULT_INDEX_URL: &str = "https://downloads.arduino.cc/packages/package_index.json";

/// The id of the platform installed automatically on first start.
pub const FIRST_RUN_PLATFORM: &str = "arduino:avr";

// ------------------------------------------------------------------ index

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Index {
    pub packages: Vec<Package>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Package {
    pub name: String,
    pub maintainer: String,
    #[serde(rename = "websiteURL")]
    pub website_url: String,
    pub platforms: Vec<PlatformRelease>,
    pub tools: Vec<ToolRelease>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PlatformRelease {
    pub name: String,
    pub architecture: String,
    pub version: String,
    pub category: String,
    pub url: String,
    #[serde(rename = "archiveFileName")]
    pub archive_file_name: String,
    pub checksum: String,
    #[serde(deserialize_with = "de_size")]
    pub size: u64,
    pub boards: Vec<BoardName>,
    #[serde(rename = "toolsDependencies")]
    pub tools_dependencies: Vec<ToolDep>,
    pub deprecated: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BoardName {
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct ToolDep {
    pub packager: String,
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ToolRelease {
    pub name: String,
    pub version: String,
    pub systems: Vec<ToolSystem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ToolSystem {
    pub host: String,
    pub url: String,
    #[serde(rename = "archiveFileName")]
    pub archive_file_name: String,
    pub checksum: String,
    #[serde(deserialize_with = "de_size")]
    pub size: u64,
}

/// Sizes appear both as strings and as numbers in the wild.
fn de_size<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

/// One downloadable archive (a platform or a tool for this host).
#[derive(Clone, Debug)]
pub struct Archive {
    pub url: String,
    pub file_name: String,
    pub checksum: String,
    pub size: u64,
}

/// A platform as shown in the Boards Manager: all releases of `vendor:arch`.
#[derive(Clone, Debug)]
pub struct PlatformInfo {
    pub id: String,
    pub vendor: String,
    pub arch: String,
    pub name: String,
    pub maintainer: String,
    pub deprecated: bool,
    /// Newest first.
    pub versions: Vec<String>,
    pub boards: Vec<String>,
}

impl PlatformInfo {
    pub fn latest(&self) -> &str {
        self.versions.first().map(String::as_str).unwrap_or("")
    }
}

// ------------------------------------------------------------------ host

/// Host patterns in order of preference (best match first).
fn host_patterns() -> Vec<&'static str> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match (os, arch) {
        ("linux", "x86_64") => vec![r"^x86_64-.*linux-gnu$", r"^i[3456]86-.*linux-gnu$"],
        ("linux", "x86") => vec![r"^i[3456]86-.*linux-gnu$"],
        ("linux", "aarch64") => vec![r"^(aarch64|arm64)-.*linux-gnu$", r"^arm.*-linux-gnueabihf$"],
        ("linux", "arm") => vec![r"^arm.*-linux-gnueabihf$"],
        ("windows", "aarch64") => vec![r"^arm64-mingw32$", r"^x86_64-mingw32$", r"^i[3456]86-(mingw32|cygwin)$"],
        ("windows", "x86_64") => vec![r"^x86_64-mingw32$", r"^i[3456]86-(mingw32|cygwin)$"],
        ("windows", _) => vec![r"^i[3456]86-(mingw32|cygwin)$"],
        ("macos", "aarch64") => vec![
            r"^(arm64|aarch64)-apple-darwin.*$",
            r"^x86_64-apple-darwin.*$",
            r"^i[3456]86-apple-darwin.*$",
        ],
        ("macos", _) => vec![r"^x86_64-apple-darwin.*$", r"^i[3456]86-apple-darwin.*$"],
        _ => vec![],
    }
}

/// Pick the system build of a tool that runs on this machine.
pub fn system_for_host(tool: &ToolRelease) -> Option<&ToolSystem> {
    for pat in host_patterns() {
        let re = regex::Regex::new(pat).ok()?;
        if let Some(s) = tool.systems.iter().find(|s| re.is_match(&s.host)) {
            return Some(s);
        }
    }
    tool.systems.iter().find(|s| s.host == "all")
}

// ------------------------------------------------------------------ progress

#[derive(Clone, Debug)]
pub enum Progress {
    /// A line for the log.
    Message(String),
    /// Download progress of the current file.
    Download { file: String, done: u64, total: u64 },
}

pub type ProgressFn = Arc<dyn Fn(Progress) + Send + Sync>;

pub fn silent() -> ProgressFn {
    Arc::new(|_| {})
}

// ------------------------------------------------------------------ manager

pub struct PackageManager {
    /// `~/.arduino15` equivalent.
    pub data: PathBuf,
    pub index_urls: Vec<String>,
    pub cancel: Arc<AtomicBool>,
}

impl PackageManager {
    pub fn new(data: &Path, additional_urls: &[String]) -> PackageManager {
        let mut index_urls = vec![DEFAULT_INDEX_URL.to_string()];
        for u in additional_urls {
            let u = u.trim();
            if !u.is_empty() && !index_urls.iter().any(|x| x == u) {
                index_urls.push(u.to_string());
            }
        }
        PackageManager {
            data: data.to_path_buf(),
            index_urls,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Where the index downloaded from `url` is stored (same names as arduino-cli).
    pub fn index_path(&self, url: &str) -> PathBuf {
        let name = url.rsplit('/').next().unwrap_or("package_index.json");
        let name = name.split('?').next().unwrap_or(name);
        let name = if name.ends_with(".json") {
            name.to_string()
        } else {
            format!("{name}.json")
        };
        self.data.join(name)
    }

    /// True when the main index is missing or older than `max_age`.
    pub fn index_is_stale(&self, max_age: Duration) -> bool {
        self.index_urls.iter().any(|u| {
            std::fs::metadata(self.index_path(u))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_none_or(|age| age > max_age)
        })
    }

    pub fn update_index(&self, progress: &ProgressFn) -> Result<()> {
        std::fs::create_dir_all(&self.data)?;
        let mut first_err = None;
        for (i, url) in self.index_urls.iter().enumerate() {
            progress(Progress::Message(format!("Downloading index: {url}")));
            let dest = self.index_path(url);
            let r = (|| -> Result<()> {
                let bytes = http_get_bytes(url)?;
                // Validate before replacing the previous copy.
                serde_json::from_slice::<Index>(&bytes).with_context(|| format!("invalid package index {url}"))?;
                write_atomic(&dest, &bytes)
            })();
            if let Err(e) = r {
                if i == 0 {
                    first_err = Some(e);
                } else {
                    progress(Progress::Message(format!("Warning: {e:#}")));
                }
            }
        }
        match first_err {
            Some(e) if !self.index_path(DEFAULT_INDEX_URL).exists() => Err(e),
            Some(e) => {
                progress(Progress::Message(format!("Warning: {e:#} (using the cached index)")));
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Load every downloaded index, merging packages with the same name.
    pub fn load_index(&self) -> Result<Index> {
        let mut merged: BTreeMap<String, Package> = BTreeMap::new();
        let mut any = false;
        for url in &self.index_urls {
            let Ok(bytes) = std::fs::read(self.index_path(url)) else {
                continue;
            };
            let idx: Index = serde_json::from_slice(&bytes).with_context(|| format!("invalid index for {url}"))?;
            any = true;
            for p in idx.packages {
                match merged.get_mut(&p.name) {
                    Some(m) => {
                        m.platforms.extend(p.platforms);
                        m.tools.extend(p.tools);
                    }
                    None => {
                        merged.insert(p.name.clone(), p);
                    }
                }
            }
        }
        if !any {
            bail!("the package index has not been downloaded yet");
        }
        Ok(Index {
            packages: merged.into_values().collect(),
        })
    }

    /// Ensure an index is present, downloading it when missing or stale.
    pub fn index(&self, progress: &ProgressFn) -> Result<Index> {
        if self.index_is_stale(Duration::from_secs(24 * 3600)) {
            self.update_index(progress)?;
        }
        self.load_index()
    }

    pub fn platform_root(&self, vendor: &str, arch: &str) -> PathBuf {
        self.data.join("packages").join(vendor).join("hardware").join(arch)
    }

    pub fn tool_dir(&self, dep: &ToolDep) -> PathBuf {
        self.data
            .join("packages")
            .join(&dep.packager)
            .join("tools")
            .join(&dep.name)
            .join(&dep.version)
    }

    /// Versions of `vendor:arch` installed by a Boards Manager.
    pub fn installed_versions(&self, vendor: &str, arch: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.platform_root(vendor, arch))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("platform.txt").is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort_by(|a, b| cmp_versions(b, a));
        v
    }

    fn staging(&self) -> PathBuf {
        self.data.join("staging").join("packages")
    }

    /// Download (or reuse a cached copy of) an archive and verify it.
    fn fetch(&self, a: &Archive, progress: &ProgressFn) -> Result<PathBuf> {
        let dir = self.staging();
        std::fs::create_dir_all(&dir)?;
        let dest = dir.join(&a.file_name);
        if dest.is_file() && verify(&dest, a).is_ok() {
            progress(Progress::Message(format!("{} already downloaded", a.file_name)));
            return Ok(dest);
        }
        progress(Progress::Message(format!(
            "Downloading {} ({})",
            a.file_name,
            human_size(a.size)
        )));
        download(&a.url, &dest, a.size, &self.cancel, &a.file_name, progress)?;
        verify(&dest, a).inspect_err(|_| {
            let _ = std::fs::remove_file(&dest);
        })?;
        Ok(dest)
    }

    /// Resolve the tools needed by a platform release for this host.
    pub fn tool_archives(&self, idx: &Index, rel: &PlatformRelease) -> Result<Vec<(ToolDep, Archive)>> {
        let mut out = Vec::new();
        for dep in &rel.tools_dependencies {
            let tool = idx
                .packages
                .iter()
                .filter(|p| p.name == dep.packager)
                .flat_map(|p| &p.tools)
                .find(|t| t.name == dep.name && t.version == dep.version)
                .ok_or_else(|| {
                    anyhow!(
                        "tool {}:{}@{} not found in the index",
                        dep.packager,
                        dep.name,
                        dep.version
                    )
                })?;
            let sys = system_for_host(tool).ok_or_else(|| {
                anyhow!(
                    "tool {}@{} is not available for this system ({} {})",
                    dep.name,
                    dep.version,
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
            })?;
            out.push((
                dep.clone(),
                Archive {
                    url: sys.url.clone(),
                    file_name: sys.archive_file_name.clone(),
                    checksum: sys.checksum.clone(),
                    size: sys.size,
                },
            ));
        }
        Ok(out)
    }

    /// Download size still needed to install these platform releases.
    pub fn download_size(&self, idx: &Index, rels: &[(&str, &PlatformRelease)]) -> u64 {
        let mut seen = HashSet::new();
        let mut total = 0;
        for (vendor, rel) in rels {
            if !self
                .platform_root(vendor, &rel.architecture)
                .join(&rel.version)
                .join("platform.txt")
                .is_file()
            {
                total += rel.size;
            }
            for (dep, a) in self.tool_archives(idx, rel).unwrap_or_default() {
                if seen.insert(dep.clone()) && !self.tool_dir(&dep).is_dir() {
                    total += a.size;
                }
            }
        }
        total
    }

    /// Install `vendor:arch` (latest version when `version` is `None`).
    /// Returns the installed version.
    pub fn install(&self, idx: &Index, id: &str, version: Option<&str>, progress: &ProgressFn) -> Result<String> {
        let (vendor, arch) = id
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid platform id '{id}' (expected vendor:arch)"))?;
        let rel = find_release(idx, vendor, arch, version)?;
        progress(Progress::Message(format!(
            "Installing {} {} ({id})",
            rel.name, rel.version
        )));
        for (dep, archive) in self.tool_archives(idx, rel)? {
            let dir = self.tool_dir(&dep);
            if dir.is_dir() && std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
                continue;
            }
            self.check_cancel()?;
            let file = self.fetch(&archive, progress)?;
            progress(Progress::Message(format!(
                "Installing tool {}@{}",
                dep.name, dep.version
            )));
            extract_into(&file, &dir, &self.data)?;
        }
        let dest = self.platform_root(vendor, arch).join(&rel.version);
        if !dest.join("platform.txt").is_file() {
            self.check_cancel()?;
            let archive = Archive {
                url: rel.url.clone(),
                file_name: rel.archive_file_name.clone(),
                checksum: rel.checksum.clone(),
                size: rel.size,
            };
            let file = self.fetch(&archive, progress)?;
            progress(Progress::Message(format!("Unpacking {}", rel.archive_file_name)));
            extract_into(&file, &dest, &self.data)?;
            if !dest.join("platform.txt").is_file() {
                let _ = std::fs::remove_dir_all(&dest);
                bail!("{} does not contain a platform.txt", rel.archive_file_name);
            }
        }
        // Record the release (and its pinned tool versions) like arduino-cli.
        write_installed_json(&dest, vendor, rel)?;
        // Only one version of a platform is kept, as in the official IDE.
        for old in self.installed_versions(vendor, arch) {
            if old != rel.version {
                let _ = std::fs::remove_dir_all(self.platform_root(vendor, arch).join(&old));
            }
        }
        progress(Progress::Message(format!("{} {} installed", rel.name, rel.version)));
        Ok(rel.version.clone())
    }

    /// Remove a platform and the tools no other installed platform needs.
    pub fn uninstall(&self, idx: Option<&Index>, id: &str, progress: &ProgressFn) -> Result<()> {
        let (vendor, arch) = id
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid platform id '{id}' (expected vendor:arch)"))?;
        let root = self.platform_root(vendor, arch);
        let versions = self.installed_versions(vendor, arch);
        if versions.is_empty() {
            bail!("{id} is not installed by the Boards Manager");
        }
        let mut freed: HashSet<ToolDep> = HashSet::new();
        if let Some(idx) = idx {
            for v in &versions {
                if let Ok(rel) = find_release(idx, vendor, arch, Some(v)) {
                    freed.extend(rel.tools_dependencies.iter().cloned());
                }
            }
        }
        std::fs::remove_dir_all(&root).with_context(|| format!("removing {}", root.display()))?;
        progress(Progress::Message(format!("{id} removed")));
        if let Some(idx) = idx {
            for still in self.installed_releases(idx) {
                for d in &still.1.tools_dependencies {
                    freed.remove(d);
                }
            }
            for dep in freed {
                let dir = self.tool_dir(&dep);
                if dir.is_dir() {
                    let _ = std::fs::remove_dir_all(&dir);
                    progress(Progress::Message(format!(
                        "Removed unused tool {}@{}",
                        dep.name, dep.version
                    )));
                }
            }
        }
        Ok(())
    }

    /// Installed platform releases that are known to the index.
    pub fn installed_releases<'a>(&self, idx: &'a Index) -> Vec<(String, &'a PlatformRelease)> {
        let mut out = Vec::new();
        for p in &idx.packages {
            for rel in &p.platforms {
                if self
                    .platform_root(&p.name, &rel.architecture)
                    .join(&rel.version)
                    .join("platform.txt")
                    .is_file()
                {
                    out.push((p.name.clone(), rel));
                }
            }
        }
        out
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        Ok(())
    }
}

/// All platforms in the index, grouped by `vendor:arch`.
pub fn platforms(idx: &Index) -> Vec<PlatformInfo> {
    let mut out: Vec<PlatformInfo> = Vec::new();
    for p in &idx.packages {
        let mut by_arch: BTreeMap<&str, Vec<&PlatformRelease>> = BTreeMap::new();
        for rel in &p.platforms {
            by_arch.entry(&rel.architecture).or_default().push(rel);
        }
        for (arch, mut rels) in by_arch {
            rels.sort_by(|a, b| cmp_versions(&b.version, &a.version));
            let newest = rels[0];
            let mut versions: Vec<String> = rels.iter().map(|r| r.version.clone()).collect();
            versions.dedup();
            out.push(PlatformInfo {
                id: format!("{}:{arch}", p.name),
                vendor: p.name.clone(),
                arch: arch.to_string(),
                name: newest.name.clone(),
                maintainer: p.maintainer.clone(),
                deprecated: newest.deprecated || newest.name.contains("DEPRECATED"),
                versions,
                boards: newest.boards.iter().map(|b| b.name.clone()).collect(),
            });
        }
    }
    out.sort_by(|a, b| {
        (a.vendor != "arduino", a.deprecated, a.name.to_lowercase()).cmp(&(
            b.vendor != "arduino",
            b.deprecated,
            b.name.to_lowercase(),
        ))
    });
    out
}

/// Every current (non-deprecated) official Arduino platform.
pub fn official_arduino_platforms(idx: &Index) -> Vec<PlatformInfo> {
    platforms(idx)
        .into_iter()
        .filter(|p| p.vendor == "arduino" && !p.deprecated)
        .collect()
}

pub fn find_release<'a>(
    idx: &'a Index,
    vendor: &str,
    arch: &str,
    version: Option<&str>,
) -> Result<&'a PlatformRelease> {
    let mut rels: Vec<&PlatformRelease> = idx
        .packages
        .iter()
        .filter(|p| p.name == vendor)
        .flat_map(|p| &p.platforms)
        .filter(|r| r.architecture == arch)
        .collect();
    if rels.is_empty() {
        bail!("platform {vendor}:{arch} not found in the package index");
    }
    rels.sort_by(|a, b| cmp_versions(&b.version, &a.version));
    match version {
        Some(v) => rels
            .into_iter()
            .find(|r| r.version == v)
            .ok_or_else(|| anyhow!("{vendor}:{arch} has no version {v}")),
        None => Ok(rels[0]),
    }
}

/// Installed version of `vendor:arch` as seen by the hardware scan.
pub fn installed_version(hw: &Hardware, id: &str) -> Option<String> {
    let (vendor, arch) = id.split_once(':')?;
    hw.platform(vendor, arch).map(|p| p.version.clone())
}

pub fn human_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= 1024.0 * MB {
        format!("{:.1} GB", b / (1024.0 * MB))
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.0} KB", (b / 1024.0).max(1.0))
    }
}

// ------------------------------------------------------------------ http

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(20)))
        .user_agent(concat!("better-arduino-ide/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn http_get_bytes(url: &str) -> Result<Vec<u8>> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read(path).with_context(|| format!("reading {path}"));
    }
    let mut resp = agent().get(url).call().with_context(|| format!("downloading {url}"))?;
    resp.body_mut()
        .with_config()
        .limit(512 * 1024 * 1024)
        .read_to_vec()
        .with_context(|| format!("downloading {url}"))
}

fn download(
    url: &str,
    dest: &Path,
    expected: u64,
    cancel: &AtomicBool,
    label: &str,
    progress: &ProgressFn,
) -> Result<()> {
    let part = dest.with_extension("part");
    let r = (|| -> Result<()> {
        let mut out = File::create(&part).with_context(|| format!("creating {}", part.display()))?;
        if let Some(path) = url.strip_prefix("file://") {
            std::io::copy(&mut File::open(path)?, &mut out)?;
            return Ok(());
        }
        let resp = agent().get(url).call().with_context(|| format!("downloading {url}"))?;
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(expected);
        let mut reader = resp.into_body().into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        let mut done = 0u64;
        let mut last = std::time::Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            let n = reader.read(&mut buf).with_context(|| format!("downloading {url}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            done += n as u64;
            if last.elapsed() > Duration::from_millis(150) {
                last = std::time::Instant::now();
                progress(Progress::Download {
                    file: label.to_string(),
                    done,
                    total,
                });
            }
        }
        progress(Progress::Download {
            file: label.to_string(),
            done,
            total: total.max(done),
        });
        out.flush()?;
        Ok(())
    })();
    match r {
        Ok(()) => {
            std::fs::rename(&part, dest)?;
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

fn verify(file: &Path, a: &Archive) -> Result<()> {
    let meta = std::fs::metadata(file)?;
    if a.size > 0 && meta.len() != a.size {
        bail!(
            "{}: size mismatch ({} bytes, expected {})",
            a.file_name,
            meta.len(),
            a.size
        );
    }
    let Some((algo, hex)) = a.checksum.split_once(':') else {
        return Ok(());
    };
    if !algo.eq_ignore_ascii_case("SHA-256") {
        // MD5/SHA-1 sums are rare and weak; the size check above still applies.
        return Ok(());
    }
    let mut h = Sha256::new();
    let mut r = BufReader::new(File::open(file)?);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(hex.trim()) {
        bail!("{}: checksum mismatch", a.file_name);
    }
    Ok(())
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = dest.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

// ------------------------------------------------------------------ archives

/// Unpack `archive` so that its single top-level folder becomes `dest`.
pub fn extract_into(archive: &Path, dest: &Path, data: &Path) -> Result<()> {
    let tmp_root = data.join("tmp");
    std::fs::create_dir_all(&tmp_root)?;
    let tmp = tmp_root.join(format!(
        "unpack-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&tmp)?;
    let r = (|| -> Result<()> {
        unpack(archive, &tmp).with_context(|| format!("unpacking {}", archive.display()))?;
        let entries: Vec<PathBuf> = std::fs::read_dir(&tmp)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                // Ignore macOS metadata (`__MACOSX`, AppleDouble `._*`) like
                // arduino-cli, so the single top-level folder is still stripped.
                !p.file_name().is_some_and(|n| {
                    n == "__MACOSX" || n == "pax_global_header" || n.to_string_lossy().starts_with("._")
                })
            })
            .collect();
        let src = if entries.len() == 1 && entries[0].is_dir() {
            entries[0].clone()
        } else {
            tmp.clone()
        };
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        move_dir(&src, dest)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

fn move_dir(src: &Path, dest: &Path) -> Result<()> {
    if std::fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    // Different filesystem: copy then delete.
    copy_dir(src, dest)?;
    let _ = std::fs::remove_dir_all(src);
    Ok(())
}

fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let ty = e.file_type()?;
        let to = dest.join(e.file_name());
        if ty.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else if ty.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(e.path())?, &to)?;
            #[cfg(not(unix))]
            std::fs::copy(e.path(), &to).map(|_| ())?;
        } else {
            std::fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

fn unpack(archive: &Path, dest: &Path) -> Result<()> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let open = || -> Result<BufReader<File>> { Ok(BufReader::new(File::open(archive)?)) };
    if name.ends_with(".zip") {
        return unzip(archive, dest);
    }
    let reader: Box<dyn Read> = if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Box::new(flate2::read::GzDecoder::new(open()?))
    } else if name.ends_with(".tar.bz2") || name.ends_with(".tar.bz") || name.ends_with(".tbz2") {
        Box::new(bzip2::read::MultiBzDecoder::new(open()?))
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        let mut out = Vec::new();
        lzma_rs::xz_decompress(&mut open()?, &mut out).map_err(|e| anyhow!("xz: {e:?}"))?;
        Box::new(std::io::Cursor::new(out))
    } else if name.ends_with(".tar.zst") || name.ends_with(".zst") {
        Box::new(ruzstd::decoding::StreamingDecoder::new(open()?).map_err(|e| anyhow!("zstd: {e}"))?)
    } else if name.ends_with(".tar") {
        Box::new(open()?)
    } else {
        bail!("unsupported archive format: {name}");
    };
    let mut ar = tar::Archive::new(reader);
    ar.set_preserve_mtime(true);
    ar.set_overwrite(true);
    for entry in ar.entries()? {
        let mut entry = entry?;
        // `unpack_in` refuses paths that escape `dest`.
        entry.unpack_in(dest)?;
    }
    Ok(())
}

fn unzip(archive: &Path, dest: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(archive)?))?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name() else {
            continue;
        };
        let out = dest.join(rel);
        let mode = f.unix_mode();
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        #[cfg(unix)]
        if mode.is_some_and(|m| m & 0o170000 == 0o120000) {
            let mut target = String::new();
            f.read_to_string(&mut target)?;
            let _ = std::fs::remove_file(&out);
            std::os::unix::fs::symlink(target, &out)?;
            continue;
        }
        let mut w = File::create(&out)?;
        std::io::copy(&mut f, &mut w)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(m & 0o777))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
    }
    Ok(())
}

/// Write `<platform>/installed.json` in the package index format, as
/// arduino-cli does, so the build can pin the platform's tool versions.
fn write_installed_json(dest: &Path, vendor: &str, rel: &PlatformRelease) -> Result<()> {
    let deps: Vec<serde_json::Value> = rel
        .tools_dependencies
        .iter()
        .map(|d| serde_json::json!({"packager": d.packager, "name": d.name, "version": d.version}))
        .collect();
    let doc = serde_json::json!({
        "packages": [{
            "name": vendor,
            "platforms": [{
                "name": rel.name,
                "architecture": rel.architecture,
                "version": rel.version,
                "archiveFileName": rel.archive_file_name,
                "checksum": rel.checksum,
                "url": rel.url,
                "toolsDependencies": deps,
            }],
            "tools": [],
        }]
    });
    write_atomic(
        &dest.join("installed.json"),
        serde_json::to_string_pretty(&doc)?.as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = r#"{"packages":[{"name":"arduino","maintainer":"Arduino","platforms":[
        {"name":"Arduino AVR Boards","architecture":"avr","version":"1.8.5","size":"10",
         "boards":[{"name":"Arduino Uno"}],"toolsDependencies":[{"packager":"arduino","name":"avr-gcc","version":"7"}]},
        {"name":"Arduino AVR Boards","architecture":"avr","version":"1.8.10","size":11,
         "boards":[{"name":"Arduino Uno"},{"name":"Arduino Mega"}],"toolsDependencies":[]},
        {"name":"[DEPRECATED] Old","architecture":"mbed","version":"1.0.0","deprecated":true}],
        "tools":[{"name":"avr-gcc","version":"7","systems":[
          {"host":"x86_64-pc-linux-gnu","url":"u1","archiveFileName":"a1","size":"5"},
          {"host":"i686-mingw32","url":"u2","archiveFileName":"a2","size":"6"},
          {"host":"x86_64-apple-darwin14","url":"u3","archiveFileName":"a3","size":"7"},
          {"host":"arm64-apple-darwin","url":"u4","archiveFileName":"a4","size":"8"}]}]}]}"#;

    #[test]
    fn parse_and_group() {
        let idx: Index = serde_json::from_str(INDEX).unwrap();
        let p = platforms(&idx);
        assert_eq!(p[0].id, "arduino:avr");
        assert_eq!(p[0].versions, vec!["1.8.10", "1.8.5"]);
        assert_eq!(p[0].boards.len(), 2);
        assert!(p[1].deprecated);
        assert_eq!(official_arduino_platforms(&idx).len(), 1);
        assert_eq!(find_release(&idx, "arduino", "avr", None).unwrap().version, "1.8.10");
        assert_eq!(find_release(&idx, "arduino", "avr", Some("1.8.5")).unwrap().size, 10);
    }

    #[test]
    fn host_selection() {
        let idx: Index = serde_json::from_str(INDEX).unwrap();
        let tool = &idx.packages[0].tools[0];
        let s = system_for_host(tool).unwrap();
        if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
            assert_eq!(s.url, "u1");
        }
        if cfg!(windows) {
            assert_eq!(s.url, "u2");
        }
        if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            assert_eq!(s.url, "u4");
        }
    }

    #[test]
    fn install_from_local_archives() {
        let tmp = std::env::temp_dir().join(format!("bai-pkg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        // Build a platform archive: avr-1.0.0/platform.txt
        let plat_dir = src.join("avr-1.0.0");
        std::fs::create_dir_all(&plat_dir).unwrap();
        std::fs::write(plat_dir.join("platform.txt"), "name=Test AVR\nversion=1.0.0\n").unwrap();
        std::fs::write(plat_dir.join("boards.txt"), "uno.name=Uno\n").unwrap();
        let plat_tgz = src.join("avr-1.0.0.tar.gz");
        {
            let f = File::create(&plat_tgz).unwrap();
            let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
            let mut t = tar::Builder::new(gz);
            t.append_dir_all("avr-1.0.0", &plat_dir).unwrap();
            t.into_inner().unwrap().finish().unwrap();
        }
        // Tool archive as zip with an executable.
        let tool_zip = src.join("gcc.zip");
        {
            let mut z = zip::ZipWriter::new(File::create(&tool_zip).unwrap());
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            z.start_file("gcc/bin/gcc", opts).unwrap();
            z.write_all(b"#!/bin/sh\n").unwrap();
            z.finish().unwrap();
        }
        let sum = |p: &Path| {
            let d = Sha256::digest(std::fs::read(p).unwrap());
            format!("SHA-256:{}", d.iter().map(|b| format!("{b:02x}")).collect::<String>())
        };
        let host = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", _) => "x86_64-mingw32",
            ("macos", "aarch64") => "arm64-apple-darwin",
            ("macos", _) => "x86_64-apple-darwin",
            ("linux", "aarch64") => "aarch64-linux-gnu",
            _ => "x86_64-pc-linux-gnu",
        };
        let index = serde_json::json!({"packages":[{"name":"test","maintainer":"T","platforms":[{
            "name":"Test AVR","architecture":"avr","version":"1.0.0",
            "url": format!("file://{}", plat_tgz.display()), "archiveFileName":"avr-1.0.0.tar.gz",
            "checksum": sum(&plat_tgz), "size": std::fs::metadata(&plat_tgz).unwrap().len().to_string(),
            "toolsDependencies":[{"packager":"test","name":"gcc","version":"1"}]}],
            "tools":[{"name":"gcc","version":"1","systems":[{"host":host,
            "url": format!("file://{}", tool_zip.display()),"archiveFileName":"gcc.zip",
            "checksum": sum(&tool_zip), "size": std::fs::metadata(&tool_zip).unwrap().len()}]}]}]});
        let data = tmp.join("data");
        let pm = PackageManager::new(&data, &[]);
        let idx: Index = serde_json::from_value(index).unwrap();
        let v = pm.install(&idx, "test:avr", None, &silent()).unwrap();
        assert_eq!(v, "1.0.0");
        assert!(data.join("packages/test/hardware/avr/1.0.0/platform.txt").is_file());
        let gcc = data.join("packages/test/tools/gcc/1/bin/gcc");
        assert!(gcc.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&gcc).unwrap().permissions().mode() & 0o111, 0o111);
        }
        assert_eq!(pm.installed_versions("test", "avr"), vec!["1.0.0"]);
        assert_eq!(pm.download_size(&idx, &[("test", &idx.packages[0].platforms[0])]), 0);
        pm.uninstall(Some(&idx), "test:avr", &silent()).unwrap();
        assert!(!data.join("packages/test/hardware/avr").exists());
        assert!(!data.join("packages/test/tools/gcc/1").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
