//! Native, parallel, incremental sketch builder.
//!
//! It interprets the platform's `platform.txt` recipes the same way the
//! official toolchain does, but:
//! * all translation units are compiled in parallel on every CPU core;
//! * object files are reused when sources and their dependencies (`.d`
//!   files) did not change;
//! * the compiled core (`core.a`) is cached globally and shared between
//!   all sketches using the same board configuration;
//! * library discovery is a fast static `#include` scan instead of running
//!   the preprocessor repeatedly.

use super::library::{LibLocation, Library, LibraryIndex};
use super::platform::{Dirs, Fqbn, Hardware, Platform};
use super::props::{Props, split_command_line};
use super::sketch::{self, Sketch, has_ext, walk};
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Info,
    Command,
    Stdout,
    Stderr,
    Error,
    Success,
}

pub type Logger = Arc<dyn Fn(LogKind, &str) + Send + Sync>;

pub fn null_logger() -> Logger {
    Arc::new(|_, _| {})
}

#[derive(Clone)]
pub struct BuildRequest {
    pub sketch: Sketch,
    pub fqbn: Fqbn,
    /// Defaults to a per-sketch folder inside the system temp dir.
    pub build_dir: Option<PathBuf>,
    /// Global cache for compiled cores.
    pub cache_dir: Option<PathBuf>,
    pub verbose: bool,
    /// `none`, `default`, `more` or `all`.
    pub warnings: String,
    pub jobs: usize,
    /// Unsaved editor buffers.
    pub overrides: HashMap<PathBuf, String>,
    /// Extra build properties (`--build-property key=value`).
    pub extra_props: Vec<(String, String)>,
    pub cancel: Arc<AtomicBool>,
}

impl BuildRequest {
    pub fn new(sketch: Sketch, fqbn: Fqbn) -> Self {
        BuildRequest {
            sketch,
            fqbn,
            build_dir: None,
            cache_dir: None,
            verbose: false,
            warnings: "default".into(),
            jobs: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
            overrides: HashMap::new(),
            extra_props: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SizeInfo {
    pub flash: u64,
    pub flash_max: Option<u64>,
    pub ram: Option<u64>,
    pub ram_max: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct BuildResult {
    pub build_dir: PathBuf,
    pub props: Props,
    pub size: Option<SizeInfo>,
    pub elapsed: Duration,
    pub compiled: usize,
    pub reused: usize,
    pub core_cached: bool,
    pub libraries: Vec<(String, String, PathBuf)>,
}

/// A compiler diagnostic parsed from GCC output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: PathBuf,
    pub line: usize,
    pub column: Option<usize>,
    pub severity: String,
    pub message: String,
}

pub fn parse_diagnostics(output: &str) -> Vec<Diagnostic> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"^(.+?):(\d+):(?:(\d+):)? (fatal error|error|warning|note): (.*)$").unwrap()
    });
    output
        .lines()
        .filter_map(|l| {
            let c = re.captures(l.trim_end())?;
            Some(Diagnostic {
                file: PathBuf::from(&c[1]),
                line: c[2].parse().ok()?,
                column: c.get(3).and_then(|m| m.as_str().parse().ok()),
                severity: c[4].to_string(),
                message: c[5].to_string(),
            })
        })
        .collect()
}

fn hash_hex(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    let out = h.finalize();
    out.iter().take(10).map(|b| format!("{b:02x}")).collect()
}

pub fn default_cache_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "better-arduino-ide")
        .map(|p| p.cache_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("better-arduino-ide-cache"))
}

pub fn default_build_dir(sketch: &Sketch) -> PathBuf {
    let key = hash_hex(&[&sketch.dir.to_string_lossy()]);
    std::env::temp_dir()
        .join("better-arduino-ide")
        .join(format!("{}-{key}", sketch.name()))
}

/// Write a file only when its content changed (keeps mtimes stable so the
/// incremental build can skip work).
fn write_if_changed(path: &Path, content: &[u8]) -> Result<()> {
    if let Ok(old) = std::fs::read(path)
        && old == content
    {
        return Ok(());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, content).with_context(|| format!("writing {}", path.display()))
}

fn quote(p: &Path) -> String {
    format!("\"{}\"", p.to_string_lossy())
}

/// Resolve a `vendor:name` reference (used by `build.core`, `build.variant`, `upload.tool`).
fn split_ref(s: &str) -> (Option<&str>, &str) {
    match s.split_once(':') {
        Some((v, n)) => (Some(v), n),
        None => (None, s),
    }
}

/// Compute the full set of build properties for a board.
pub fn build_properties(
    hw: &Hardware,
    dirs: &Dirs,
    fqbn: &Fqbn,
    sketch: &Sketch,
    build_dir: &Path,
    warnings: &str,
) -> Result<(Props, PathBuf, PathBuf, Platform)> {
    let (platform, _) = hw.find_board(fqbn).ok_or_else(|| {
        anyhow!(
            "board {} not found: install its platform with the Boards Manager",
            fqbn.base()
        )
    })?;
    let board_props = platform.board_props(fqbn).context("board properties")?;

    let core_ref = board_props.get_or("build.core", "arduino").to_string();
    let (core_vendor, core_name) = split_ref(&core_ref);
    let core_platform = match core_vendor {
        Some(v) => hw
            .platform(v, &fqbn.arch)
            .ok_or_else(|| anyhow!("referenced platform {v}:{} not installed", fqbn.arch))?,
        None => platform,
    };

    let mut props = Props::new();
    // The referenced core platform provides recipes when it differs.
    props.merge(&core_platform.props);
    if core_platform.path != platform.path {
        props.merge(&platform.props);
    }
    props.merge(&hw.tool_props(platform));
    props.merge(&board_props);

    let core_path = core_platform.path.join("cores").join(core_name);
    let variant_path = match board_props.get("build.variant") {
        Some(v) => {
            let (vv, vn) = split_ref(v);
            let vp = match vv {
                Some(vendor) => hw
                    .platform(vendor, &fqbn.arch)
                    .map(|p| p.path.clone())
                    .unwrap_or(platform.path.clone()),
                None => platform.path.clone(),
            };
            vp.join("variants").join(vn)
        }
        None => PathBuf::new(),
    };

    let s = |p: &Path| p.to_string_lossy().into_owned();
    props.set("runtime.platform.path", s(&platform.path));
    props.set(
        "runtime.hardware.path",
        s(platform.path.parent().unwrap_or(&platform.path)),
    );
    props.set("runtime.ide.version", "10607");
    props.set("ide_version", "10607");
    props.set("software", "ARDUINO");
    props.set(
        "runtime.ide.path",
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(s))
            .unwrap_or_default(),
    );
    props.set("runtime.os", super::props::os_suffix());
    props.set("build.fqbn", fqbn.to_string());
    props.set("build.arch", fqbn.arch.to_uppercase());
    props.set("build.path", s(build_dir));
    props.set("build.project_name", format!("{}.ino", sketch.name()));
    props.set("build.core.path", s(&core_path));
    props.set("build.variant.path", s(&variant_path));
    props.set("build.system.path", s(&platform.path.join("system")));
    props.set("build.source.path", s(&sketch.dir));
    props.set("sketch_path", s(&sketch.dir));
    props.set("build.library_discovery_phase", "0");
    props.set("runtime.tools.ctags.path", "");
    props.set("data.dir", s(&dirs.data));
    let wf = props
        .get(&format!("compiler.warning_flags.{warnings}"))
        .or(props.get("compiler.warning_flags"))
        .unwrap_or("")
        .to_string();
    props.set("compiler.warning_flags", wf);
    if let Some(opt) = props.get("compiler.optimization_flags.release").map(str::to_string) {
        props.set("compiler.optimization_flags", opt);
    }
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    props.set("extra.time.utc", now.to_string());
    props.set("extra.time.local", now.to_string());
    props.set("extra.time.zone", "0");
    props.set("extra.time.dst", "0");
    Ok((props, core_path, variant_path, platform.clone()))
}

struct Job {
    source: PathBuf,
    object: PathBuf,
    recipe: String,
}

struct Runner {
    logger: Logger,
    verbose: bool,
    cancel: Arc<AtomicBool>,
}

impl Runner {
    /// Run a command; output is captured and logged at once.
    fn run(&self, cmdline: &str) -> Result<(String, String)> {
        let args = split_command_line(cmdline);
        // An empty recipe (e.g. `recipe.objcopy.eep.pattern=`) is a no-op,
        // as in arduino-cli.
        let Some((prog, rest)) = args.split_first() else {
            return Ok((String::new(), String::new()));
        };
        if self.verbose {
            (self.logger)(LogKind::Command, cmdline);
        }
        let out = Command::new(prog)
            .args(rest)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {prog}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !stdout.trim().is_empty() && self.verbose {
            (self.logger)(LogKind::Stdout, stdout.trim_end());
        }
        if !stderr.trim().is_empty() {
            (self.logger)(LogKind::Stderr, stderr.trim_end());
        }
        if !out.status.success() {
            bail!("{} exited with {}", prog, out.status);
        }
        Ok((stdout, stderr))
    }
}

/// Spawn a command and forward stdout/stderr to the logger as they arrive.
pub fn run_streaming(cmdline: &str, logger: &Logger, cancel: &Arc<AtomicBool>, echo: bool) -> Result<()> {
    let args = split_command_line(cmdline);
    let Some((prog, rest)) = args.split_first() else {
        bail!("empty command")
    };
    if echo {
        logger(LogKind::Command, cmdline);
    }
    let mut child = Command::new(prog)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {prog}"))?;
    let forward = |r: Box<dyn Read + Send>, kind: LogKind, logger: Logger| {
        std::thread::spawn(move || {
            // avrdude & co. draw progress bars with '\r' or no newline; split on both.
            let mut reader = BufReader::new(r);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let s = String::from_utf8_lossy(&buf);
                        let s = s.trim_end_matches(['\n', '\r']);
                        logger(kind, s);
                    }
                }
            }
        })
    };
    let t1 = forward(Box::new(child.stdout.take().unwrap()), LogKind::Stdout, logger.clone());
    let t2 = forward(Box::new(child.stderr.take().unwrap()), LogKind::Stderr, logger.clone());
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if cancel.load(Ordering::Relaxed) {
            child.kill().ok();
            let _ = child.wait();
            bail!("cancelled");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    t1.join().ok();
    t2.join().ok();
    if !status.success() {
        bail!("{prog} exited with {status}");
    }
    Ok(())
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Parse a make-style `.d` dependency file.
pub fn parse_dep_file(text: &str) -> Vec<PathBuf> {
    let joined = text.replace("\\\r\n", " ").replace("\\\n", " ").replace("\\ ", "\u{1}");
    let mut out = Vec::new();
    for line in joined.lines() {
        let Some((_, deps)) = line.split_once(": ") else {
            continue;
        };
        for d in deps.split_whitespace() {
            out.push(PathBuf::from(d.replace('\u{1}', " ")));
        }
    }
    out
}

fn object_up_to_date(src: &Path, obj: &Path) -> bool {
    let Some(ot) = mtime(obj) else { return false };
    match mtime(src) {
        Some(st) if st <= ot => {}
        _ => return false,
    }
    let dep = obj.with_extension("d");
    let Ok(text) = std::fs::read_to_string(&dep) else {
        return false;
    };
    let deps = parse_dep_file(&text);
    if deps.is_empty() {
        return false;
    }
    deps.iter().all(|d| matches!(mtime(d), Some(t) if t <= ot))
}

fn recipe_for(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy();
    match ext.as_ref() {
        "c" => Some("recipe.c.o.pattern"),
        "cpp" | "cc" | "cxx" => Some("recipe.cpp.o.pattern"),
        // Only upper-case `.S`, as arduino-cli: lower-case `.s` files are
        // often for other toolchains (e.g. Keil startup files).
        "S" => Some("recipe.S.o.pattern"),
        _ => None,
    }
}

/// Compile jobs in parallel. Returns (compiled, reused).
fn compile_all(jobs: Vec<Job>, props: &Props, runner: &Runner, threads: usize) -> Result<(usize, usize)> {
    let next = AtomicUsize::new(0);
    let compiled = AtomicUsize::new(0);
    let reused = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let first_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);
    // Expand recipe templates once, then substitute file names per job.
    let mut templates: HashMap<&str, String> = HashMap::new();
    for j in &jobs {
        if !templates.contains_key(j.recipe.as_str()) {
            let t = props
                .get(&j.recipe)
                .ok_or_else(|| anyhow!("platform has no {}", j.recipe))?;
            templates.insert(j.recipe.as_str(), props.expand(t));
        }
    }
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| {
                loop {
                    if failed.load(Ordering::Relaxed) || runner.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(i) else { break };
                    if object_up_to_date(&job.source, &job.object) {
                        reused.fetch_add(1, Ordering::Relaxed);
                        if runner.verbose {
                            (runner.logger)(
                                LogKind::Info,
                                &format!("Using previously compiled file: {}", job.object.display()),
                            );
                        }
                        continue;
                    }
                    if let Some(p) = job.object.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    let tpl = &templates[job.recipe.as_str()];
                    let cmd = tpl
                        .replace("{source_file}", &job.source.to_string_lossy())
                        .replace("{object_file}", &job.object.to_string_lossy());
                    let cmd = props.expand_clean(&cmd);
                    match runner.run(&cmd) {
                        Ok(_) => {
                            compiled.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&job.object);
                            failed.store(true, Ordering::Relaxed);
                            let mut fe = first_err.lock().unwrap();
                            if fe.is_none() {
                                *fe = Some(e.context(format!("compiling {}", job.source.display())));
                            }
                        }
                    }
                }
            });
        }
    });
    if runner.cancel.load(Ordering::Relaxed) {
        bail!("build cancelled");
    }
    if let Some(e) = first_err.into_inner().unwrap() {
        return Err(e);
    }
    Ok((compiled.into_inner(), reused.into_inner()))
}

/// Run `recipe.hooks.<name>.N.pattern` hooks in order.
fn run_hooks(name: &str, props: &Props, runner: &Runner) -> Result<()> {
    let sub = props.subtree(&format!("recipe.hooks.{name}"));
    let mut keys: Vec<(u32, String)> = sub
        .iter()
        .filter_map(|(k, _)| {
            let (n, rest) = k.split_once('.')?;
            (rest == "pattern").then(|| (n.parse().unwrap_or(u32::MAX), k.to_string()))
        })
        .collect();
    keys.sort();
    for (_, k) in keys {
        let cmd = props.expand_clean(sub.get(&k).unwrap_or(""));
        if !cmd.trim().is_empty() {
            runner.run(&cmd)?;
        }
    }
    Ok(())
}

fn rel_object(base: &Path, src: &Path, out_dir: &Path) -> PathBuf {
    let rel = src
        .strip_prefix(base)
        .unwrap_or(src.file_name().map(Path::new).unwrap_or(src));
    let mut o = out_dir.join(rel).into_os_string();
    o.push(".o");
    PathBuf::from(o)
}

/// Library roots in priority order for the given platform.
pub fn library_roots(
    dirs: &Dirs,
    platform: &Platform,
    hw: &Hardware,
    core_vendor: Option<&str>,
) -> Vec<(PathBuf, LibLocation)> {
    let mut roots = vec![(dirs.sketchbook.join("libraries"), LibLocation::User)];
    roots.push((platform.path.join("libraries"), LibLocation::Platform));
    if let Some(v) = core_vendor
        && let Some(p) = hw.platform(v, &platform.arch)
    {
        roots.push((p.path.join("libraries"), LibLocation::Platform));
    }
    roots.push((dirs.data.join("libraries"), LibLocation::BuiltIn));
    for l in &dirs.extra_libraries {
        roots.push((l.clone(), LibLocation::BuiltIn));
    }
    roots
}

/// Discover the libraries needed by the sketch by following `#include`s.
fn discover_libraries<'a>(
    idx: &'a LibraryIndex,
    arch: &str,
    sketch_files: &[PathBuf],
    local_dirs: &[PathBuf],
) -> Vec<&'a Library> {
    let mut found: Vec<&Library> = Vec::new();
    let mut seen_headers: HashSet<String> = HashSet::new();
    let mut queue: Vec<(PathBuf, bool)> = sketch_files.iter().map(|p| (p.clone(), true)).collect();
    let mut scanned: HashSet<PathBuf> = HashSet::new();
    while let Some((file, from_sketch)) = queue.pop() {
        if !scanned.insert(file.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let file_dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        for inc in sketch::find_includes(&text) {
            if file_dir.join(&inc).exists() || local_dirs.iter().any(|d| d.join(&inc).exists()) {
                continue;
            }
            if found
                .iter()
                .any(|l| l.include_dirs().iter().any(|d| d.join(&inc).exists()))
            {
                continue;
            }
            if !seen_headers.insert(inc.clone()) {
                continue;
            }
            let Some(lib) = idx.resolve(&inc, arch) else { continue };
            if !from_sketch && !lib.supports_arch(arch) {
                continue;
            }
            if found.iter().any(|l| l.dir == lib.dir) {
                continue;
            }
            found.push(lib);
            for f in walk(&lib.src_dir) {
                if has_ext(&f, &["h", "hpp", "hh", "c", "cpp", "cc", "cxx"]) {
                    queue.push((f, false));
                }
            }
        }
    }
    found
}

fn parse_size(props: &Props, output: &str) -> Option<SizeInfo> {
    let sum = |key: &str| -> Option<u64> {
        let re = regex::Regex::new(&format!("(?m){}", props.get(key)?)).ok()?;
        Some(
            re.captures_iter(output)
                .filter_map(|c| c.get(1)?.as_str().parse::<u64>().ok())
                .sum(),
        )
    };
    let flash = sum("recipe.size.regex")?;
    Some(SizeInfo {
        flash,
        flash_max: props.get("upload.maximum_size").and_then(|v| v.parse().ok()),
        ram: sum("recipe.size.regex.data"),
        ram_max: props.get("upload.maximum_data_size").and_then(|v| v.parse().ok()),
    })
}

/// Build a sketch. This is the heart of the IDE's "Verify" button.
pub fn build(req: &BuildRequest, hw: &Hardware, dirs: &Dirs, logger: Logger) -> Result<BuildResult> {
    let started = Instant::now();
    let sketch = &req.sketch;
    let build_dir = req.build_dir.clone().unwrap_or_else(|| default_build_dir(sketch));
    let cache_dir = req.cache_dir.clone().unwrap_or_else(default_cache_dir);
    let runner = Runner {
        logger: logger.clone(),
        verbose: req.verbose,
        cancel: req.cancel.clone(),
    };

    let (mut props, core_path, variant_path, platform) =
        build_properties(hw, dirs, &req.fqbn, sketch, &build_dir, &req.warnings)?;
    for (k, v) in &req.extra_props {
        props.set(k.clone(), v.clone());
    }
    if !core_path.is_dir() {
        bail!("core folder {} does not exist", core_path.display());
    }

    // Wipe the build folder when the build options changed.
    let options_key = hash_hex(&[
        &req.fqbn.to_string(),
        &platform.path.to_string_lossy(),
        &platform.version,
        &req.warnings,
        &format!("{:?}", req.extra_props),
        &props.expand(props.get("recipe.cpp.o.pattern").unwrap_or("")),
        env!("CARGO_PKG_VERSION"),
    ]);
    let options_file = build_dir.join("build.options.key");
    if std::fs::read_to_string(&options_file).ok().as_deref() != Some(options_key.as_str()) {
        let _ = std::fs::remove_dir_all(&build_dir);
    }
    std::fs::create_dir_all(&build_dir)?;
    std::fs::write(&options_file, &options_key)?;

    (logger)(LogKind::Info, &format!("Building {} for {} …", sketch.name(), req.fqbn));
    run_hooks("prebuild", &props, &runner)?;

    // 1. Sketch preprocessing.
    let sketch_out = build_dir.join("sketch");
    std::fs::create_dir_all(&sketch_out)?;
    run_hooks("sketch.prebuild", &props, &runner)?;
    let overrides = &req.overrides;
    let cpp = sketch::preprocess(sketch, &|p| overrides.get(p).cloned())?;
    let main_cpp = sketch_out.join(format!("{}.ino.cpp", sketch.name()));
    write_if_changed(&main_cpp, cpp.as_bytes())?;
    let mut sketch_sources = vec![main_cpp.clone()];
    for src in &sketch.sources {
        let rel = src.strip_prefix(&sketch.dir).unwrap_or(src);
        let dst = sketch_out.join(rel);
        let content = match overrides.get(src) {
            Some(t) => t.clone().into_bytes(),
            None => std::fs::read(src)?,
        };
        write_if_changed(&dst, &content)?;
        if recipe_for(&dst).is_some() {
            sketch_sources.push(dst);
        }
    }

    // 2. Library discovery.
    let core_vendor = split_ref(props.get_or("build.core", "")).0.map(str::to_string);
    let roots = library_roots(dirs, &platform, hw, core_vendor.as_deref());
    let lib_index = LibraryIndex::scan(&roots);
    let scan_files: Vec<PathBuf> = std::iter::once(main_cpp.clone())
        .chain(
            sketch
                .sources
                .iter()
                .map(|s| sketch_out.join(s.strip_prefix(&sketch.dir).unwrap_or(s))),
        )
        .collect();
    let local_dirs = vec![sketch_out.clone(), core_path.clone(), variant_path.clone()];
    let libs = discover_libraries(&lib_index, &req.fqbn.arch, &scan_files, &local_dirs);
    for l in &libs {
        (logger)(
            LogKind::Info,
            &format!("Using library {} {} in {}", l.name, l.version, l.dir.display()),
        );
    }

    // 3. Include paths.
    let mut includes = vec![quote_include(&core_path)];
    if !variant_path.as_os_str().is_empty() {
        includes.push(quote_include(&variant_path));
    }
    for l in &libs {
        for d in l.include_dirs() {
            includes.push(quote_include(&d));
        }
    }
    props.set("includes", includes.join(" "));

    // 4. Compile sketch + libraries (+ variant) in parallel; core separately (cached).
    let mut jobs = Vec::new();
    for src in &sketch_sources {
        if let Some(r) = recipe_for(src) {
            jobs.push(Job {
                source: src.clone(),
                object: rel_object(&sketch_out, src, &sketch_out),
                recipe: r.into(),
            });
        }
    }
    let lib_out = build_dir.join("libraries");
    for l in &libs {
        let base = if l.legacy { l.dir.clone() } else { l.src_dir.clone() };
        let out = lib_out.join(sanitize(&l.name));
        for src in l.source_files() {
            if let Some(r) = recipe_for(&src) {
                jobs.push(Job {
                    object: rel_object(&base, &src, &out),
                    source: src,
                    recipe: r.into(),
                });
            }
        }
    }
    let core_out = build_dir.join("core");
    std::fs::create_dir_all(&core_out)?;
    let mut variant_objs = Vec::new();
    if variant_path.is_dir() {
        for src in walk(&variant_path) {
            if let Some(r) = recipe_for(&src) {
                let obj = rel_object(&variant_path, &src, &core_out.join("variant"));
                variant_objs.push(obj.clone());
                jobs.push(Job {
                    source: src,
                    object: obj,
                    recipe: r.into(),
                });
            }
        }
    }

    // Core cache lookup.
    let core_key = hash_hex(&[
        &options_key,
        &core_path.to_string_lossy(),
        &variant_path.to_string_lossy(),
        &props
            .get("includes")
            .unwrap_or("")
            .split(' ')
            .take(2)
            .collect::<Vec<_>>()
            .join(" "),
    ]);
    let cached_core = cache_dir.join("cores").join(&core_key).join("core.a");
    let core_archive = core_out.join("core.a");
    let mut core_jobs = Vec::new();
    let core_cached = cached_core.is_file();
    if core_cached {
        let key_file = core_out.join("core.key");
        if !core_archive.exists() || std::fs::read_to_string(&key_file).ok().as_deref() != Some(core_key.as_str()) {
            std::fs::copy(&cached_core, &core_archive)?;
            std::fs::write(&key_file, &core_key)?;
        }
        (logger)(LogKind::Info, "Using cached core.");
    } else {
        for src in walk(&core_path) {
            if let Some(r) = recipe_for(&src) {
                core_jobs.push(Job {
                    object: rel_object(&core_path, &src, &core_out),
                    source: src,
                    recipe: r.into(),
                });
            }
        }
    }
    let core_objs: Vec<PathBuf> = core_jobs.iter().map(|j| j.object.clone()).collect();
    jobs.extend(core_jobs);
    (logger)(
        LogKind::Info,
        &format!("Checking {} files on {} threads …", jobs.len(), req.jobs.max(1)),
    );
    run_hooks("libraries.prebuild", &props, &runner)?;
    run_hooks("core.prebuild", &props, &runner)?;
    let (compiled, reused) = compile_all(jobs, &props, &runner, req.jobs)?;
    run_hooks("sketch.postbuild", &props, &runner)?;
    run_hooks("libraries.postbuild", &props, &runner)?;

    if !core_cached {
        let _ = std::fs::remove_file(&core_archive);
        let mut ap = props.clone();
        ap.set("archive_file", "core.a");
        ap.set("archive_file_path", core_archive.to_string_lossy().into_owned());
        let tpl = ap.expand(
            ap.get("recipe.ar.pattern")
                .context("platform has no recipe.ar.pattern")?,
        );
        for obj in &core_objs {
            let cmd = ap.expand_clean(&tpl.replace("{object_file}", &obj.to_string_lossy()));
            runner.run(&cmd)?;
        }
        if let Some(p) = cached_core.parent() {
            std::fs::create_dir_all(p)?;
            // Write atomically so concurrent builds never see half a file.
            let tmp = p.join(format!("core.a.{}", std::process::id()));
            std::fs::copy(&core_archive, &tmp)?;
            std::fs::rename(&tmp, &cached_core)?;
        }
    }
    run_hooks("core.postbuild", &props, &runner)?;

    // 5. Link.
    let mut objects: Vec<PathBuf> = Vec::new();
    for src in &sketch_sources {
        if recipe_for(src).is_some() {
            objects.push(rel_object(&sketch_out, src, &sketch_out));
        }
    }
    for l in &libs {
        let base = if l.legacy { l.dir.clone() } else { l.src_dir.clone() };
        let out = lib_out.join(sanitize(&l.name));
        for src in l.source_files() {
            if recipe_for(&src).is_some() {
                objects.push(rel_object(&base, &src, &out));
            }
        }
    }
    objects.extend(variant_objs);
    let object_files: Vec<String> = objects.iter().map(|p| quote(p)).collect();
    props.set("object_files", object_files.join(" "));
    props.set("archive_file", "core/core.a");
    props.set("archive_file_path", core_archive.to_string_lossy().into_owned());
    let link = props.expand_clean(
        props
            .get("recipe.c.combine.pattern")
            .context("platform has no link recipe")?,
    );
    let mut objcopy: Vec<(String, String)> = props
        .subtree("recipe.objcopy")
        .iter()
        .filter(|(k, _)| k.ends_with(".pattern"))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    objcopy.sort();
    // Skip linking entirely when nothing changed since the last link.
    let stamp = build_dir.join("link.stamp");
    let stamp_key = hash_hex(&[&link, &format!("{objcopy:?}")]);
    let newest_input = objects
        .iter()
        .chain(std::iter::once(&core_archive))
        .filter_map(|p| mtime(p))
        .max();
    let link_up_to_date = compiled == 0
        && core_cached
        && std::fs::read_to_string(&stamp).ok().as_deref() == Some(stamp_key.as_str())
        && matches!((mtime(&stamp), newest_input), (Some(s), Some(n)) if s >= n);
    if link_up_to_date {
        (logger)(LogKind::Info, "Nothing changed, reusing previous binary.");
    } else {
        let _ = std::fs::remove_file(&stamp);
        run_hooks("linking.prelink", &props, &runner)?;
        (logger)(LogKind::Info, "Linking everything together …");
        runner.run(&link)?;
        run_hooks("linking.postlink", &props, &runner)?;

        // 6. objcopy (hex, eep, bin …).
        run_hooks("objcopy.preobjcopy", &props, &runner)?;
        for (_, pattern) in objcopy {
            runner.run(&props.expand_clean(&pattern))?;
        }
        run_hooks("objcopy.postobjcopy", &props, &runner)?;
        std::fs::write(&stamp, &stamp_key)?;
    }

    // 7. Size.
    let mut size = None;
    if let Some(p) = props.get("recipe.size.pattern") {
        let r2 = Runner {
            logger: null_logger(),
            verbose: false,
            cancel: req.cancel.clone(),
        };
        if req.verbose {
            (logger)(LogKind::Command, &props.expand_clean(p));
        }
        if let Ok((out, _)) = r2.run(&props.expand_clean(p)) {
            size = parse_size(&props, &out);
        }
    }
    run_hooks("postbuild", &props, &runner)?;
    let elapsed = started.elapsed();
    if let Some(s) = &size {
        report_size(s, &logger)?;
    }
    (logger)(
        LogKind::Success,
        &format!(
            "Done in {:.2}s ({} compiled, {} up to date{}).",
            elapsed.as_secs_f64(),
            compiled,
            reused,
            if core_cached { ", core from cache" } else { "" }
        ),
    );
    Ok(BuildResult {
        build_dir,
        props,
        size,
        elapsed,
        compiled,
        reused,
        core_cached,
        libraries: libs
            .iter()
            .map(|l| (l.name.clone(), l.version.clone(), l.dir.clone()))
            .collect(),
    })
}

fn report_size(s: &SizeInfo, logger: &Logger) -> Result<()> {
    match s.flash_max {
        Some(max) if max > 0 => logger(
            LogKind::Info,
            &format!(
                "Sketch uses {} bytes ({}%) of program storage space. Maximum is {} bytes.",
                s.flash,
                s.flash * 100 / max,
                max
            ),
        ),
        _ => logger(
            LogKind::Info,
            &format!("Sketch uses {} bytes of program storage space.", s.flash),
        ),
    }
    if let Some(ram) = s.ram {
        match s.ram_max {
            Some(max) if max > 0 => logger(
                LogKind::Info,
                &format!(
                    "Global variables use {} bytes ({}%) of dynamic memory, leaving {} bytes for local variables. Maximum is {} bytes.",
                    ram,
                    ram * 100 / max,
                    max.saturating_sub(ram),
                    max
                ),
            ),
            _ => logger(
                LogKind::Info,
                &format!("Global variables use {ram} bytes of dynamic memory."),
            ),
        }
    }
    if let Some(max) = s.flash_max
        && max > 0
        && s.flash > max
    {
        bail!("Sketch too big: {} bytes, maximum is {} bytes", s.flash, max);
    }
    if let (Some(ram), Some(max)) = (s.ram, s.ram_max) {
        if max > 0 && ram > max {
            bail!("Not enough memory: {} bytes of RAM used, maximum is {}", ram, max);
        }
        if max > 0 && ram * 100 / max >= 75 {
            logger(LogKind::Stderr, "Low memory available, stability problems may occur.");
        }
    }
    Ok(())
}

fn quote_include(p: &Path) -> String {
    format!("\"-I{}\"", p.to_string_lossy())
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Copy the compiled binaries into `<sketch>/build/<fqbn>/` ("Export compiled binary").
pub fn export_binaries(result: &BuildResult, sketch: &Sketch, fqbn: &Fqbn) -> Result<PathBuf> {
    let dest = sketch.dir.join("build").join(fqbn.base().replace(':', "."));
    std::fs::create_dir_all(&dest)?;
    let project = format!("{}.ino", sketch.name());
    for e in std::fs::read_dir(&result.build_dir)?.flatten() {
        let p = e.path();
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if p.is_file() && name.starts_with(&project) && !name.ends_with(".cpp") {
            std::fs::copy(&p, dest.join(&name))?;
        }
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics() {
        let out = "/tmp/x/Blink.ino:5:3: error: 'foo' was not declared in this scope\n   foo();\n/tmp/x/Blink.ino:9: warning: bad\nother line";
        let d = parse_diagnostics(out);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].line, 5);
        assert_eq!(d[0].column, Some(3));
        assert_eq!(d[0].severity, "error");
        assert_eq!(d[1].column, None);
    }

    #[test]
    fn dep_files() {
        let d = parse_dep_file("/b/x.o: /s/x.cpp /c/Arduino.h \\\n /c/My\\ File.h\n\n/c/Arduino.h:\n");
        assert_eq!(
            d,
            vec![
                PathBuf::from("/s/x.cpp"),
                PathBuf::from("/c/Arduino.h"),
                PathBuf::from("/c/My File.h")
            ]
        );
    }

    #[test]
    fn size_parsing() {
        let props = Props::parse(
            "recipe.size.regex=^(?:\\.text|\\.data|\\.bootloader)\\s+([0-9]+).*\nrecipe.size.regex.data=^(?:\\.data|\\.bss|\\.noinit)\\s+([0-9]+).*\nupload.maximum_size=32256\nupload.maximum_data_size=2048",
        );
        let out = "Blink.ino.elf  :\nsection    size      addr\n.data         0   8388864\n.text       924         0\n.bss          9   8388864\n";
        let s = parse_size(&props, out).unwrap();
        assert_eq!(s.flash, 924);
        assert_eq!(s.ram, Some(9));
        assert_eq!(s.flash_max, Some(32256));
    }
}
