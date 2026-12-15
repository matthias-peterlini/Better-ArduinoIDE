//! Headless command line interface (handy for CI and benchmarks).

use better_arduino_ide::core::builder::{self, BuildRequest, LogKind, Logger};
use better_arduino_ide::core::platform::{Dirs, Fqbn, Hardware};
use better_arduino_ide::core::ports::list_ports;
use better_arduino_ide::core::sketch::Sketch;
use better_arduino_ide::core::uploader::{self, UploadAction, UploadRequest};
use std::path::PathBuf;
use std::sync::Arc;

const HELP: &str = "Better Arduino IDE

USAGE:
    better-arduino-ide [SKETCH]                 open the graphical IDE
    better-arduino-ide compile -b FQBN SKETCH   [-v] [--warnings LEVEL] [-j N] [--build-path DIR] [--export]
    better-arduino-ide upload  -b FQBN -p PORT SKETCH [-v] [--programmer ID]
    better-arduino-ide boards                   list installed boards
    better-arduino-ide core update-index        download the board package index
    better-arduino-ide core list                installed and available platforms
    better-arduino-ide core search [TEXT]       search platforms in the index
    better-arduino-ide core install ID[@VER]... install platforms (e.g. arduino:avr)
    better-arduino-ide core install --all-arduino   install every official Arduino platform
    better-arduino-ide core uninstall ID        remove a platform
    better-arduino-ide ports                    list serial ports
    better-arduino-ide examples                 list built-in examples
    better-arduino-ide example NAME             print a built-in example
    better-arduino-ide --help | --version
";

fn logger() -> Logger {
    Arc::new(|kind, text| match kind {
        LogKind::Stderr | LogKind::Error => eprintln!("{text}"),
        _ => println!("{text}"),
    })
}

/// Returns `None` when the GUI should be launched.
pub fn run(args: &[String]) -> Option<i32> {
    let cmd = args.first()?.as_str();
    match cmd {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Some(0)
        }
        "-V" | "--version" => {
            println!("better-arduino-ide {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        "boards" => {
            let hw = Hardware::scan(&Dirs::detect());
            for (p, b) in hw.all_boards() {
                println!("{:<40} {:<35} {}", b.name, b.fqbn, p.name);
            }
            Some(0)
        }
        "examples" => {
            for ex in better_arduino_ide::core::examples::EXAMPLES {
                println!("{}/{}", ex.category, ex.name);
            }
            Some(0)
        }
        "example" => {
            let name = args.get(1).map(String::as_str).unwrap_or("");
            match better_arduino_ide::core::examples::EXAMPLES
                .iter()
                .find(|e| e.name == name)
            {
                Some(ex) => {
                    print!("{}", ex.code);
                    Some(0)
                }
                None => {
                    eprintln!("unknown example '{name}' (see `examples`)");
                    Some(1)
                }
            }
        }
        "ports" => {
            let hw = Hardware::scan(&Dirs::detect());
            for p in list_ports() {
                let board = p.board_name(&hw).map(|(n, f)| format!("{n} ({f})")).unwrap_or_default();
                println!("{:<20} {}", p.label(), board);
            }
            Some(0)
        }
        "core" => Some(match core_cmd(&args[1..]) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("Error: {e:#}");
                1
            }
        }),
        "compile" | "upload" => Some(match compile_upload(cmd == "upload", &args[1..]) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("Error: {e:#}");
                1
            }
        }),
        _ => None,
    }
}

fn core_cmd(args: &[String]) -> anyhow::Result<()> {
    use better_arduino_ide::core::packages::{self, PackageManager, Progress, human_size};
    use better_arduino_ide::core::prefs::Prefs;
    let dirs = Dirs::detect();
    let prefs = Prefs::load();
    let pm = PackageManager::new(&dirs.data, &prefs.additional_urls);
    let last_pct = std::sync::Mutex::new((String::new(), u64::MAX));
    let progress: packages::ProgressFn = Arc::new(move |p| match p {
        Progress::Message(m) => println!("{m}"),
        Progress::Download { file, done, total } if total > 0 => {
            let pct = done * 100 / total;
            let mut l = last_pct.lock().unwrap();
            if l.0 != file || pct / 10 != l.1 / 10 {
                println!("  {file}: {pct}% of {}", human_size(total));
                *l = (file, pct);
            }
        }
        Progress::Download { .. } => {}
    });
    let sub = args.first().map(String::as_str).unwrap_or("");
    match sub {
        "update-index" => pm.update_index(&progress),
        "list" | "search" => {
            let idx = pm.index(&progress)?;
            let hw = Hardware::scan(&dirs);
            let q = args.get(1).map(|s| s.to_lowercase()).unwrap_or_default();
            for p in packages::platforms(&idx) {
                let installed = packages::installed_version(&hw, &p.id);
                if sub == "list" && installed.is_none() {
                    continue;
                }
                let hay = format!("{} {} {}", p.id, p.name, p.boards.join(" ")).to_lowercase();
                if !q.is_empty() && !hay.contains(&q) {
                    continue;
                }
                println!(
                    "{:<28} {:<10} {:<12} {}{}",
                    p.id,
                    p.latest(),
                    installed.as_deref().unwrap_or("-"),
                    p.name,
                    if p.deprecated { " (deprecated)" } else { "" }
                );
            }
            Ok(())
        }
        "install" => {
            let idx = pm.index(&progress)?;
            let mut ids: Vec<(String, Option<String>)> = Vec::new();
            for a in &args[1..] {
                if a == "--all-arduino" {
                    ids.extend(
                        packages::official_arduino_platforms(&idx)
                            .into_iter()
                            .map(|p| (p.id, None)),
                    );
                } else {
                    let (id, ver) = match a.split_once('@') {
                        Some((i, v)) => (i.to_string(), Some(v.to_string())),
                        None => (a.clone(), None),
                    };
                    ids.push((id, ver));
                }
            }
            if ids.is_empty() {
                anyhow::bail!("nothing to install (e.g. `core install arduino:avr`)");
            }
            let mut failed = Vec::new();
            for (id, ver) in &ids {
                if let Err(e) = pm.install(&idx, id, ver.as_deref(), &progress) {
                    eprintln!("Error installing {id}: {e:#}");
                    failed.push(id.clone());
                }
            }
            if failed.is_empty() {
                Ok(())
            } else {
                anyhow::bail!("failed: {}", failed.join(", "))
            }
        }
        "uninstall" | "remove" => {
            let id = args.get(1).ok_or_else(|| anyhow::anyhow!("missing platform id"))?;
            let idx = pm.load_index().ok();
            pm.uninstall(idx.as_ref(), id, &progress)
        }
        _ => anyhow::bail!("unknown core command '{sub}' (update-index, list, search, install, uninstall)"),
    }
}

fn compile_upload(upload: bool, args: &[String]) -> anyhow::Result<()> {
    let mut fqbn = None;
    let mut port = None;
    let mut sketch = None;
    let mut verbose = false;
    let mut export = false;
    let mut warnings = "default".to_string();
    let mut jobs = None;
    let mut build_path = None;
    let mut programmer = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-b" | "--fqbn" => fqbn = it.next().cloned(),
            "-p" | "--port" => port = it.next().cloned(),
            "-v" | "--verbose" => verbose = true,
            "-e" | "--export" => export = true,
            "--warnings" => warnings = it.next().cloned().unwrap_or_default(),
            "-j" | "--jobs" => jobs = it.next().and_then(|j| j.parse().ok()),
            "--build-path" => build_path = it.next().map(PathBuf::from),
            "--programmer" | "-P" => programmer = it.next().cloned(),
            s if !s.starts_with('-') => sketch = Some(PathBuf::from(s)),
            s => anyhow::bail!("unknown option {s}"),
        }
    }
    let fqbn = Fqbn::parse(&fqbn.ok_or_else(|| anyhow::anyhow!("missing -b FQBN"))?)
        .ok_or_else(|| anyhow::anyhow!("invalid FQBN"))?;
    let sketch = Sketch::load(&sketch.unwrap_or_else(|| PathBuf::from(".")))?;
    let dirs = Dirs::detect();
    let hw = Hardware::scan(&dirs);
    let mut req = BuildRequest::new(sketch.clone(), fqbn.clone());
    req.verbose = verbose;
    req.warnings = warnings;
    req.build_dir = build_path;
    if let Some(j) = jobs {
        req.jobs = j;
    }
    let result = builder::build(&req, &hw, &dirs, logger())?;
    if export {
        let dest = builder::export_binaries(&result, &sketch, &fqbn)?;
        println!("Binaries exported to {}", dest.display());
    }
    if upload {
        let req = UploadRequest {
            action: if programmer.is_some() {
                UploadAction::UploadUsingProgrammer
            } else {
                UploadAction::Upload
            },
            port,
            programmer,
            verify: true,
            verbose,
            cancel: Default::default(),
        };
        uploader::upload(&result.props, &hw, &fqbn.arch, &req, logger())?;
    }
    Ok(())
}
