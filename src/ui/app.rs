//! Main IDE window.

use super::editor::{self, EditorStyle, Tab};
use super::highlight::{Highlighter, SyntaxTheme};
use super::managers::{BoardMsg, ManagerKind, ManagerState};
use super::serial::{BAUD_RATES, MonitorBuffer, PlotData, SerialConn, SerialEvent};
use super::widgets::{self, Icon};
use crate::core::builder::{self, BuildRequest, BuildResult, Diagnostic, LogKind, Logger};
use crate::core::cli_backend::PackageEntry;
use crate::core::examples::{self, EXAMPLES};
use crate::core::library::{LibLocation, LibraryIndex, collect_examples};
use crate::core::platform::{Dirs, Fqbn, Hardware};
use crate::core::ports::{Port, list_ports};
use crate::core::prefs::Prefs;
use crate::core::sketch::{self, Sketch};
use crate::core::uploader::{self, UploadAction, UploadRequest};
use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{Color32, FontId, Key, KeyboardShortcut, Modifiers, RichText, Ui};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const TEAL: Color32 = Color32::from_rgb(0x00, 0x81, 0x84);
pub const TEAL_DARK: Color32 = Color32::from_rgb(0x00, 0x5c, 0x5f);

#[allow(clippy::large_enum_variant)]
pub enum Msg {
    Log(LogKind, String),
    BuildFinished {
        result: Result<BuildResult, String>,
        then: AfterBuild,
        fqbn: Fqbn,
    },
    UploadFinished(Result<(), String>),
    Ports(Vec<Port>),
    Rescanned(Box<Hardware>, Box<LibraryIndex>),
    Packages(ManagerKind, Result<Vec<PackageEntry>, String>),
    CliOpDone(ManagerKind, Result<String, String>),
    Board(BoardMsg),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterBuild {
    Nothing,
    Upload(UploadAction),
    Export,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    Quit,
    Open(PathBuf),
    New,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SideView {
    Sketchbook,
    Boards,
    Libraries,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BottomView {
    Output,
    Monitor,
}

struct Busy {
    label: String,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

#[derive(Default)]
struct FindState {
    open: bool,
    query: String,
    replace: String,
    case_sensitive: bool,
    focus: bool,
    current: usize,
}

pub struct IdeApp {
    prefs: Prefs,
    dirs: Dirs,
    hw: Arc<Hardware>,
    libs: Arc<LibraryIndex>,
    highlighter: Highlighter,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,

    sketch: Option<Sketch>,
    sketch_is_temp: bool,
    tabs: Vec<Tab>,
    active: usize,

    fqbn: Option<Fqbn>,
    ports: Vec<Port>,
    port: Option<String>,
    programmer: Option<String>,

    console: Vec<(LogKind, String)>,
    diagnostics: Vec<Diagnostic>,
    busy: Option<Busy>,
    last_build: Option<(Fqbn, BuildResult)>,
    status: String,

    side: Option<SideView>,
    bottom: BottomView,
    bottom_open: bool,

    // serial
    conn: Option<SerialConn>,
    monitor: MonitorBuffer,
    plot: PlotData,
    plot_open: bool,
    plot_paused: bool,
    monitor_input: String,
    monitor_autoscroll: bool,
    reopen_monitor_after_upload: bool,

    // dialogs
    find: FindState,
    goto_open: bool,
    goto_text: String,
    prefs_open: bool,
    about_open: bool,
    board_dialog: bool,
    board_filter: String,
    new_tab_dialog: Option<String>,
    rename_dialog: Option<(usize, String)>,
    pending: Option<Pending>,
    error_popup: Option<String>,

    managers: ManagerState,
    first_run_checked: bool,
    sketchbook_cache: Option<(Instant, Vec<(String, PathBuf)>)>,
}

impl IdeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        let prefs = Prefs::load();
        let mut dirs = Dirs::detect();
        if let Some(sb) = &prefs.sketchbook {
            dirs.sketchbook = sb.clone();
        }
        let (tx, rx) = unbounded();
        let ctx = cc.egui_ctx.clone();
        let mut app = IdeApp {
            fqbn: prefs.fqbn.as_deref().and_then(Fqbn::parse),
            port: prefs.port.clone(),
            programmer: prefs.programmer.clone(),
            monitor_autoscroll: true,
            plot: PlotData {
                max_points: prefs.plot_points_or_default(),
                ..Default::default()
            },
            prefs,
            dirs,
            hw: Arc::new(Hardware::default()),
            libs: Arc::new(LibraryIndex::default()),
            highlighter: Highlighter::default(),
            tx,
            rx,
            ctx: ctx.clone(),
            sketch: None,
            sketch_is_temp: false,
            tabs: Vec::new(),
            active: 0,
            ports: Vec::new(),
            console: Vec::new(),
            diagnostics: Vec::new(),
            busy: None,
            last_build: None,
            status: String::new(),
            side: None,
            bottom: BottomView::Output,
            bottom_open: true,
            conn: None,
            monitor: MonitorBuffer::default(),
            plot_open: false,
            plot_paused: false,
            monitor_input: String::new(),
            reopen_monitor_after_upload: false,
            find: FindState::default(),
            goto_open: false,
            goto_text: String::new(),
            prefs_open: false,
            about_open: false,
            board_dialog: false,
            board_filter: String::new(),
            new_tab_dialog: None,
            rename_dialog: None,
            pending: None,
            error_popup: None,
            managers: ManagerState::default(),
            first_run_checked: false,
            sketchbook_cache: None,
        };
        app.apply_style();
        app.rescan();
        app.start_port_watcher();
        let to_open = open.or_else(|| app.prefs.last_sketch.clone().filter(|p| p.exists()));
        match to_open.map(|p| Sketch::load(&p)) {
            Some(Ok(s)) => app.load_sketch(s, false),
            Some(Err(e)) => {
                app.log(LogKind::Error, &format!("{e:#}"));
                app.new_sketch();
            }
            None => app.new_sketch(),
        }
        app
    }

    // ------------------------------------------------------------------ setup

    fn apply_style(&self) {
        let mut visuals = if self.prefs.dark_mode {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.selection.bg_fill = if self.prefs.dark_mode {
            Color32::from_rgb(0x1d, 0x4e, 0x50)
        } else {
            Color32::from_rgb(0xb2, 0xe0, 0xe0)
        };
        visuals.hyperlink_color = TEAL;
        visuals.widgets.active.bg_fill = TEAL;
        self.ctx.set_visuals(visuals);
        self.ctx.global_style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 5.0);
            s.spacing.button_padding = egui::vec2(8.0, 3.0);
        });
    }

    fn logger(&self) -> Logger {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        Arc::new(move |k, s| {
            let _ = tx.send(Msg::Log(k, s.to_string()));
            ctx.request_repaint();
        })
    }

    fn log(&mut self, kind: LogKind, text: &str) {
        for line in text.split('\n') {
            self.console.push((kind, line.to_string()));
        }
        if self.console.len() > 20_000 {
            self.console.drain(..self.console.len() - 20_000);
        }
    }

    fn rescan(&mut self) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let dirs = self.dirs.clone();
        let fqbn = self.fqbn.clone();
        std::thread::spawn(move || {
            let hw = Hardware::scan(&dirs);
            let roots = match fqbn.as_ref().and_then(|f| hw.platform(&f.vendor, &f.arch)) {
                Some(p) => builder::library_roots(&dirs, p, &hw, None),
                None => {
                    let mut r = vec![(dirs.sketchbook.join("libraries"), LibLocation::User)];
                    r.push((dirs.data.join("libraries"), LibLocation::BuiltIn));
                    r.extend(dirs.extra_libraries.iter().map(|l| (l.clone(), LibLocation::BuiltIn)));
                    r
                }
            };
            let libs = LibraryIndex::scan(&roots);
            let _ = tx.send(Msg::Rescanned(Box::new(hw), Box::new(libs)));
            ctx.request_repaint();
        });
    }

    fn start_port_watcher(&self) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::Builder::new()
            .name("port-watcher".into())
            .spawn(move || {
                let mut last: Option<Vec<Port>> = None;
                loop {
                    let ports = list_ports();
                    if last.as_ref() != Some(&ports) {
                        if tx.send(Msg::Ports(ports.clone())).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                        last = Some(ports);
                    }
                    std::thread::sleep(Duration::from_millis(800));
                }
            })
            .ok();
    }

    // ---------------------------------------------------------------- sketch

    fn load_sketch(&mut self, s: Sketch, temp: bool) {
        self.tabs = s
            .all_files()
            .into_iter()
            .filter_map(|p| std::fs::read_to_string(&p).ok().map(|t| Tab::new(p, t)))
            .collect();
        self.active = 0;
        self.diagnostics.clear();
        self.last_build = None;
        if !temp {
            self.prefs.push_recent(s.dir.clone());
            self.prefs.last_sketch = Some(s.dir.clone());
            self.save_prefs();
        }
        self.sketch_is_temp = temp;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
            "{} | Better Arduino IDE",
            s.name()
        )));
        self.sketch = Some(s);
    }

    fn new_sketch(&mut self) {
        let base = std::env::temp_dir().join("better-arduino-ide").join("sketches");
        let now = time_stamp_name();
        let mut name = String::new();
        for c in 'a'..='z' {
            let n = format!("sketch_{now}{c}");
            if !base.join(&n).exists() && !self.dirs.sketchbook.join(&n).exists() {
                name = n;
                break;
            }
        }
        if name.is_empty() {
            name = format!("sketch_{}", std::process::id());
        }
        match Sketch::create(&base.join(&name)) {
            Ok(s) => self.load_sketch(s, true),
            Err(e) => self.error_popup = Some(format!("Cannot create sketch: {e}")),
        }
    }

    fn any_dirty(&self) -> bool {
        self.tabs.iter().any(Tab::dirty)
    }

    fn request(&mut self, p: Pending) {
        if self.any_dirty() {
            self.pending = Some(p);
        } else {
            self.do_pending(p);
        }
    }

    fn do_pending(&mut self, p: Pending) {
        match p {
            Pending::Quit => {
                self.save_prefs();
                self.tabs.iter_mut().for_each(|t| t.saved = t.text.clone());
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Pending::New => self.new_sketch(),
            Pending::Open(path) => match Sketch::load(&path) {
                Ok(s) => self.load_sketch(s, false),
                Err(e) => self.error_popup = Some(format!("{e:#}")),
            },
        }
    }

    fn open_dialog(&mut self) {
        let start = self.dirs.sketchbook.clone();
        if let Some(f) = rfd::FileDialog::new()
            .set_title("Open sketch")
            .add_filter("Arduino sketch", &["ino", "pde"])
            .set_directory(start)
            .pick_file()
        {
            self.request(Pending::Open(f));
        }
    }

    fn open_example(&mut self, dir: PathBuf) {
        // Copy to a temp folder so the original stays untouched.
        let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let dst = std::env::temp_dir()
            .join("better-arduino-ide")
            .join("examples")
            .join(&name);
        let _ = std::fs::remove_dir_all(&dst);
        if let Err(e) = copy_dir(&dir, &dst) {
            self.error_popup = Some(format!("Cannot open example: {e}"));
            return;
        }
        match Sketch::load(&dst) {
            Ok(s) => self.load_sketch(s, true),
            Err(e) => self.error_popup = Some(format!("{e:#}")),
        }
    }

    /// Save all tabs. Returns false if the user cancelled a Save As.
    fn save_all(&mut self) -> bool {
        if self.sketch_is_temp {
            return self.save_as();
        }
        let mut errors = Vec::new();
        for t in &mut self.tabs {
            if t.dirty()
                && let Err(e) = t.save()
            {
                errors.push(format!("{}: {e}", t.path.display()));
            }
        }
        if !errors.is_empty() {
            self.error_popup = Some(errors.join("\n"));
            return false;
        }
        self.status = "Saved.".into();
        true
    }

    fn save_as(&mut self) -> bool {
        let Some(sk) = self.sketch.clone() else { return false };
        let Some(target) = rfd::FileDialog::new()
            .set_title("Save sketch folder as…")
            .set_directory(&self.dirs.sketchbook)
            .set_file_name(sk.name())
            .save_file()
        else {
            return false;
        };
        let name: String = target
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| sk.name())
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let parent = target
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.dirs.sketchbook.clone());
        // If the user picked a file inside a folder with the same name, don't nest.
        let dir = if parent.file_name().map(|n| n.to_string_lossy() == name).unwrap_or(false) {
            parent
        } else {
            parent.join(&name)
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.error_popup = Some(format!("{e}"));
            return false;
        }
        for t in &self.tabs {
            let fname = if t.path == sk.main {
                format!("{name}.ino")
            } else {
                t.path
                    .strip_prefix(&sk.dir)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| t.name())
            };
            let dst = dir.join(fname);
            if let Some(p) = dst.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            if let Err(e) = std::fs::write(&dst, &t.text) {
                self.error_popup = Some(format!("{}: {e}", dst.display()));
                return false;
            }
        }
        // Also copy non-open files (e.g. src/ folder, data files).
        for p in sketch::walk(&sk.dir) {
            let rel = p.strip_prefix(&sk.dir).unwrap_or(&p);
            if rel.starts_with("build") || sketch::has_ext(&p, &["ino", "pde"]) && p.parent() == Some(&sk.dir) {
                continue;
            }
            let dst = dir.join(rel);
            if !dst.exists() {
                if let Some(d) = dst.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let _ = std::fs::copy(&p, &dst);
            }
        }
        match Sketch::load(&dir) {
            Ok(s) => {
                let active = self.active;
                self.load_sketch(s, false);
                self.active = active.min(self.tabs.len().saturating_sub(1));
                self.status = format!("Saved to {}", dir.display());
                true
            }
            Err(e) => {
                self.error_popup = Some(format!("{e:#}"));
                false
            }
        }
    }

    fn add_tab(&mut self, name: &str) {
        let Some(sk) = &self.sketch else { return };
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
            self.error_popup = Some("Invalid file name.".into());
            return;
        }
        let name = if name.contains('.') {
            name.to_string()
        } else {
            format!("{name}.ino")
        };
        let path = sk.dir.join(&name);
        if path.exists() {
            self.error_popup = Some(format!("A file named {name} already exists."));
            return;
        }
        if let Err(e) = std::fs::write(&path, "") {
            self.error_popup = Some(format!("{e}"));
            return;
        }
        if let Ok(s) = Sketch::load(&sk.dir) {
            self.sketch = Some(s);
        }
        self.tabs.push(Tab::new(path, String::new()));
        self.active = self.tabs.len() - 1;
    }

    fn rename_tab(&mut self, idx: usize, new_name: &str) {
        let Some(sk) = self.sketch.clone() else { return };
        let Some(tab) = self.tabs.get(idx) else { return };
        if tab.path == sk.main {
            self.error_popup = Some("The main file is renamed by saving the sketch with Save As.".into());
            return;
        }
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.contains(['/', '\\']) {
            return;
        }
        let new_path = sk.dir.join(new_name);
        if let Err(e) = std::fs::rename(&tab.path, &new_path) {
            self.error_popup = Some(format!("{e}"));
            return;
        }
        let tab = &mut self.tabs[idx];
        tab.path = new_path;
        tab.id = egui::Id::unique(("editor", tab.path.clone()));
        if let Ok(s) = Sketch::load(&sk.dir) {
            self.sketch = Some(s);
        }
    }

    fn delete_tab(&mut self, idx: usize) {
        let Some(sk) = self.sketch.clone() else { return };
        if self.tabs.get(idx).is_none_or(|t| t.path == sk.main) {
            return;
        }
        let ok = rfd::MessageDialog::new()
            .set_title("Delete file")
            .set_description(format!("Delete \"{}\" from the sketch?", self.tabs[idx].name()))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if ok != rfd::MessageDialogResult::Yes {
            return;
        }
        let _ = std::fs::remove_file(&self.tabs[idx].path);
        self.tabs.remove(idx);
        self.active = self.active.min(self.tabs.len() - 1);
        if let Ok(s) = Sketch::load(&sk.dir) {
            self.sketch = Some(s);
        }
    }

    fn save_prefs(&mut self) {
        self.prefs.fqbn = self.fqbn.as_ref().map(|f| f.to_string());
        self.prefs.port = self.port.clone();
        self.prefs.programmer = self.programmer.clone();
        let _ = self.prefs.save();
    }

    // ---------------------------------------------------------------- build

    fn start_build(&mut self, then: AfterBuild) {
        if self.busy.is_some() {
            return;
        }
        let Some(sk) = self.sketch.clone() else { return };
        let Some(fqbn) = self.fqbn.clone() else {
            self.board_dialog = true;
            self.status = "Select a board first.".into();
            return;
        };
        if self.prefs.save_before_build && !self.sketch_is_temp {
            self.save_all();
        }
        let sk = Sketch::load(&sk.dir).unwrap_or(sk);
        let mut req = BuildRequest::new(sk, fqbn.clone());
        req.verbose = self.prefs.verbose_compile;
        req.warnings = self.prefs.warnings.clone();
        req.jobs = self.prefs.effective_jobs();
        req.overrides = self
            .tabs
            .iter()
            .map(|t| (t.path.clone(), t.text.clone()))
            .collect::<HashMap<_, _>>();
        let cancel = req.cancel.clone();
        self.console.clear();
        self.diagnostics.clear();
        self.bottom_open = true;
        self.bottom = BottomView::Output;
        self.busy = Some(Busy {
            label: "Compiling sketch…".into(),
            cancel,
            started: Instant::now(),
        });
        let hw = self.hw.clone();
        let dirs = self.dirs.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let logger = self.logger();
        std::thread::spawn(move || {
            let result = builder::build(&req, &hw, &dirs, logger).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::BuildFinished { result, then, fqbn });
            ctx.request_repaint();
        });
    }

    fn start_upload(&mut self, action: UploadAction, result: BuildResult, fqbn: Fqbn) {
        let port = self.port.clone();
        if action == UploadAction::Upload && port.is_none() {
            self.log(
                LogKind::Error,
                "No port selected. Connect your board and select its port.",
            );
            return;
        }
        if let Some(c) = &self.conn
            && Some(&c.port) == port.as_ref()
        {
            self.conn = None;
            self.reopen_monitor_after_upload = true;
        }
        let req = UploadRequest {
            action,
            port,
            programmer: self.programmer.clone(),
            verify: self.prefs.verify_upload,
            verbose: self.prefs.verbose_upload,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        self.busy = Some(Busy {
            label: match action {
                UploadAction::BurnBootloader => "Burning bootloader…".into(),
                _ => "Uploading…".into(),
            },
            cancel: req.cancel.clone(),
            started: Instant::now(),
        });
        let hw = self.hw.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let logger = self.logger();
        std::thread::spawn(move || {
            let r = uploader::upload(&result.props, &hw, &fqbn.arch, &req, logger).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::UploadFinished(r));
            ctx.request_repaint();
        });
    }

    fn burn_bootloader(&mut self) {
        let (Some(sk), Some(fqbn)) = (self.sketch.clone(), self.fqbn.clone()) else {
            return;
        };
        if self.programmer.is_none() {
            self.error_popup = Some("Select a programmer in Tools > Programmer first.".into());
            return;
        }
        let build_dir = builder::default_build_dir(&sk);
        match builder::build_properties(&self.hw, &self.dirs, &fqbn, &sk, &build_dir, &self.prefs.warnings) {
            Ok((props, ..)) => {
                self.console.clear();
                self.bottom_open = true;
                self.bottom = BottomView::Output;
                let result = BuildResult {
                    build_dir,
                    props,
                    size: None,
                    elapsed: Duration::ZERO,
                    compiled: 0,
                    reused: 0,
                    core_cached: false,
                    libraries: Vec::new(),
                };
                self.start_upload(UploadAction::BurnBootloader, result, fqbn);
            }
            Err(e) => self.error_popup = Some(format!("{e:#}")),
        }
    }

    // ---------------------------------------------------------------- serial

    fn open_monitor(&mut self) {
        self.bottom_open = true;
        self.bottom = BottomView::Monitor;
        self.connect_serial();
    }

    fn connect_serial(&mut self) {
        let Some(port) = self.port.clone() else {
            self.monitor.push(b"[No port selected]\n", None);
            return;
        };
        if self
            .conn
            .as_ref()
            .is_some_and(|c| c.port == port && c.baud == self.prefs.baud)
        {
            return;
        }
        self.conn = None;
        match SerialConn::open(&port, self.prefs.baud, self.ctx.clone()) {
            Ok(c) => {
                self.conn = Some(c);
                self.status = format!("Connected to {port} at {} baud", self.prefs.baud);
            }
            Err(e) => {
                self.monitor.push(format!("[{e}]\n").as_bytes(), None);
            }
        }
    }

    fn poll_serial(&mut self) {
        let Some(conn) = &self.conn else { return };
        let mut closed = None;
        let mut data = Vec::new();
        while let Ok(ev) = conn.rx.try_recv() {
            match ev {
                SerialEvent::Data(d) => data.extend(d),
                SerialEvent::Error(e) => closed = Some(e),
                SerialEvent::Closed => {
                    closed.get_or_insert_with(|| "port closed".into());
                }
            }
        }
        if !data.is_empty() {
            let ts = self.prefs.monitor_timestamps.then(clock_time);
            let lines = self.monitor.push(&data, ts.as_deref());
            if !self.plot_paused {
                for l in lines {
                    self.plot.push_line(&l);
                }
            }
        }
        if let Some(e) = closed {
            self.monitor.push(format!("\n[Disconnected: {e}]\n").as_bytes(), None);
            self.conn = None;
        }
    }

    // ---------------------------------------------------------------- messages

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Log(k, s) => self.log(k, &s),
                Msg::BuildFinished { result, then, fqbn } => {
                    self.busy = None;
                    match result {
                        Ok(r) => {
                            self.status = format!("Done compiling in {:.2}s.", r.elapsed.as_secs_f64());
                            self.last_build = Some((fqbn.clone(), r.clone()));
                            match then {
                                AfterBuild::Upload(a) => self.start_upload(a, r, fqbn),
                                AfterBuild::Export => {
                                    if let Some(sk) = &self.sketch {
                                        match builder::export_binaries(&r, sk, &fqbn) {
                                            Ok(d) => self.log(
                                                LogKind::Success,
                                                &format!("Binaries exported to {}", d.display()),
                                            ),
                                            Err(e) => self.log(LogKind::Error, &format!("{e:#}")),
                                        }
                                    }
                                }
                                AfterBuild::Nothing => {}
                            }
                        }
                        Err(e) => {
                            self.log(LogKind::Error, &e);
                            let all: String = self.console.iter().map(|(_, l)| format!("{l}\n")).collect();
                            self.diagnostics = builder::parse_diagnostics(&all);
                            self.status = "Compilation error.".into();
                            if let Some(d) = self.diagnostics.iter().find(|d| d.severity.contains("error")).cloned() {
                                self.goto_diagnostic(&d);
                            }
                        }
                    }
                }
                Msg::UploadFinished(r) => {
                    self.busy = None;
                    match r {
                        Ok(()) => self.status = "Done uploading.".into(),
                        Err(e) => {
                            self.log(LogKind::Error, &e);
                            self.status = "Upload failed.".into();
                        }
                    }
                    if self.reopen_monitor_after_upload {
                        self.reopen_monitor_after_upload = false;
                        // Give the board time to re-enumerate.
                        std::thread::sleep(Duration::from_millis(300));
                        self.connect_serial();
                    }
                }
                Msg::Ports(p) => {
                    // Auto-select a newly connected board.
                    let new: Vec<Port> = p
                        .iter()
                        .filter(|x| !self.ports.iter().any(|o| o.address == x.address))
                        .cloned()
                        .collect();
                    self.ports = p;
                    if self
                        .port
                        .as_ref()
                        .is_none_or(|cur| !self.ports.iter().any(|x| &x.address == cur))
                        && let Some(np) = new.first().or(self.ports.first())
                        && (self.port.is_none() || !new.is_empty())
                    {
                        self.port = Some(np.address.clone());
                        if self.fqbn.is_none()
                            && let Some((_, f)) = np.board_name(&self.hw)
                        {
                            self.fqbn = Fqbn::parse(&f);
                        }
                    }
                }
                Msg::Rescanned(hw, libs) => {
                    self.hw = Arc::new(*hw);
                    self.libs = Arc::new(*libs);
                    if !self.first_run_checked {
                        self.first_run_checked = true;
                        if self.prefs.auto_install_boards && !self.prefs.boards_auto_installed {
                            self.log(
                                LogKind::Info,
                                "First start: installing all official Arduino boards in the background \
                                 (Arduino AVR Boards first). You can keep working or cancel it in the Boards Manager.",
                            );
                            let data = self.dirs.data.clone();
                            self.managers.start_first_run_install(
                                &self.prefs,
                                &data,
                                self.tx.clone(),
                                self.ctx.clone(),
                            );
                        }
                    }
                    if self.fqbn.is_none()
                        && let Some(f) = self
                            .ports
                            .iter()
                            .find_map(|p| p.board_name(&self.hw))
                            .and_then(|(_, f)| Fqbn::parse(&f))
                    {
                        self.fqbn = Some(f);
                    }
                }
                Msg::Packages(kind, r) => self.managers.set_results(kind, r),
                Msg::CliOpDone(kind, r) => {
                    match &r {
                        Ok(out) => self.log(LogKind::Success, out.trim()),
                        Err(e) => self.log(LogKind::Error, e),
                    }
                    self.managers.op_done(kind, r);
                    self.rescan();
                }
                Msg::Board(m) => match m {
                    BoardMsg::Changed => self.rescan(),
                    BoardMsg::Done { auto, result } => {
                        match &result {
                            Ok(s) => {
                                self.log(LogKind::Success, s);
                                self.status = s.clone();
                                if auto {
                                    self.prefs.boards_auto_installed = true;
                                    self.save_prefs();
                                }
                            }
                            Err(e) => {
                                self.log(LogKind::Error, e);
                                self.status = e.lines().next().unwrap_or_default().to_string();
                            }
                        }
                        self.managers.handle_board_msg(BoardMsg::Done { auto, result });
                        self.rescan();
                    }
                    other => {
                        if let Some(line) = self.managers.handle_board_msg(other) {
                            self.log(LogKind::Info, &line);
                        }
                    }
                },
            }
        }
    }

    fn goto_diagnostic(&mut self, d: &Diagnostic) {
        let idx = self.tabs.iter().position(|t| same_file(&t.path, &d.file));
        let idx = match idx {
            Some(i) => i,
            None => {
                // Open library files etc. in a read/write tab.
                match std::fs::read_to_string(&d.file) {
                    Ok(t) => {
                        self.tabs.push(Tab::new(d.file.clone(), t));
                        self.tabs.len() - 1
                    }
                    Err(_) => return,
                }
            }
        };
        self.active = idx;
        let tab = &mut self.tabs[idx];
        let start = editor::line_start_char(&tab.text, d.line) + d.column.unwrap_or(1).saturating_sub(1);
        tab.pending_selection = Some((start, start));
    }

    // ---------------------------------------------------------------- shortcuts

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let hit = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, k)));
        if hit(cmd_shift, Key::U) {
            self.start_build(AfterBuild::Upload(UploadAction::UploadUsingProgrammer));
        }
        if hit(cmd, Key::R) {
            self.start_build(AfterBuild::Nothing);
        }
        if hit(cmd, Key::U) {
            self.start_build(AfterBuild::Upload(UploadAction::Upload));
        }
        if hit(cmd_shift, Key::S) {
            self.save_as();
        }
        if hit(cmd, Key::S) {
            self.save_all();
        }
        if hit(cmd, Key::N) {
            self.request(Pending::New);
        }
        if hit(cmd, Key::O) {
            self.open_dialog();
        }
        if hit(cmd, Key::F) {
            self.find.open = true;
            self.find.focus = true;
            if let Some(t) = self.tabs.get(self.active) {
                let (a, b) = t.selection;
                if a != b {
                    let (ba, bb) = (editor::char_to_byte(&t.text, a), editor::char_to_byte(&t.text, b));
                    let sel = &t.text[ba..bb];
                    if !sel.contains('\n') {
                        self.find.query = sel.to_string();
                    }
                }
            }
        }
        if hit(cmd_shift, Key::L) {
            self.plot_open = true;
            self.connect_serial();
        }
        if hit(cmd, Key::L) {
            self.goto_open = true;
            self.goto_text.clear();
        }
        if hit(cmd, Key::T) {
            self.auto_format();
        }
        if hit(cmd, Key::Slash) {
            self.edit_lines(|s, a, b, _| editor::toggle_comment(s, a, b));
        }
        if hit(cmd, Key::CloseBracket) {
            self.edit_lines(editor::indent_lines);
        }
        if hit(cmd, Key::OpenBracket) {
            self.edit_lines(editor::outdent_lines);
        }
        if hit(cmd_shift, Key::M) {
            self.open_monitor();
        }
        if hit(cmd_shift, Key::I) {
            self.side = Some(SideView::Libraries);
        }
        if hit(cmd_shift, Key::B) {
            self.side = Some(SideView::Boards);
        }
        if hit(cmd, Key::Plus) || hit(cmd, Key::Equals) {
            self.prefs.font_size = (self.prefs.font_size + 1.0).min(40.0);
        }
        if hit(cmd, Key::Minus) {
            self.prefs.font_size = (self.prefs.font_size - 1.0).max(8.0);
        }
        if hit(Modifiers::SHIFT, Key::F3) {
            self.find_next(false);
        }
        if hit(Modifiers::NONE, Key::F3) {
            self.find_next(true);
        }
        if self.find.open && hit(Modifiers::NONE, Key::Escape) {
            self.find.open = false;
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.any_dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }
    }

    fn edit_lines(&mut self, f: impl Fn(&str, usize, usize, &str) -> (String, (usize, usize))) {
        let unit = " ".repeat(self.prefs.tab_size.max(1));
        if let Some(t) = self.tabs.get_mut(self.active) {
            let (a, b) = t.selection;
            let (text, sel) = f(&t.text, a, b, &unit);
            t.text = text;
            t.pending_selection = Some(sel);
        }
    }

    fn auto_format(&mut self) {
        let tab_size = self.prefs.tab_size;
        if let Some(t) = self.tabs.get_mut(self.active) {
            let formatted = crate::core::format::format_source(&t.text, tab_size);
            if formatted != t.text {
                let (line, _) = t.cursor;
                t.text = formatted;
                let c = editor::line_start_char(&t.text, line);
                t.pending_selection = Some((c, c));
            }
            self.status = "Auto Format finished.".into();
        }
    }

    fn find_next(&mut self, forward: bool) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let matches = editor::find_all(&t.text, &self.find.query, self.find.case_sensitive);
        if matches.is_empty() {
            self.status = "No matches.".into();
            return;
        }
        let cur = editor::char_to_byte(&t.text, if forward { t.selection.1 } else { t.selection.0 });
        let idx = if forward {
            matches.iter().position(|(s, _)| *s >= cur).unwrap_or(0)
        } else {
            matches.iter().rposition(|(s, _)| *s < cur).unwrap_or(matches.len() - 1)
        };
        let (s, e) = matches[idx];
        self.find.current = idx;
        t.pending_selection = Some((editor::byte_to_char(&t.text, s), editor::byte_to_char(&t.text, e)));
        self.status = format!("Match {} of {}", idx + 1, matches.len());
    }

    fn replace_one(&mut self) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let (a, b) = t.selection;
        let (ba, bb) = (editor::char_to_byte(&t.text, a), editor::char_to_byte(&t.text, b));
        let selected = &t.text[ba..bb];
        let is_match = if self.find.case_sensitive {
            selected == self.find.query
        } else {
            selected.to_lowercase() == self.find.query.to_lowercase()
        };
        if is_match && !selected.is_empty() {
            t.text.replace_range(ba..bb, &self.find.replace);
            let end = a + self.find.replace.chars().count();
            t.selection = (end, end);
        }
        self.find_next(true);
    }

    fn replace_all(&mut self) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let matches = editor::find_all(&t.text, &self.find.query, self.find.case_sensitive);
        for (s, e) in matches.iter().rev() {
            t.text.replace_range(*s..*e, &self.find.replace);
        }
        self.status = format!("Replaced {} occurrences.", matches.len());
    }

    fn include_library(&mut self, header: &str) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            let line = format!("#include <{header}>\n");
            if !t.text.contains(&line) {
                t.text.insert_str(0, &line);
            }
        }
    }

    fn board_name(&self) -> String {
        match &self.fqbn {
            Some(f) => self
                .hw
                .find_board(f)
                .map(|(_, b)| b.name.clone())
                .unwrap_or_else(|| f.base()),
            None => "Select Board".into(),
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .ok()
            .zip(std::fs::canonicalize(b).ok())
            .is_some_and(|(x, y)| x == y)
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let p = e.path();
        let d = dst.join(e.file_name());
        if p.is_dir() {
            copy_dir(&p, &d)?;
        } else {
            std::fs::copy(&p, &d)?;
        }
    }
    Ok(())
}

/// `dec11` style suffix for new sketch names.
fn time_stamp_name() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (_, m, d) = civil_from_days((secs / 86400) as i64);
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    format!("{}{}", MONTHS[(m - 1) as usize], d)
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn clock_time() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let s = now.as_secs();
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        (s / 3600) % 24,
        (s / 60) % 60,
        s % 60,
        now.subsec_millis()
    )
}

impl Prefs {
    fn plot_points_or_default(&self) -> usize {
        if self.plotter_points == 0 {
            500
        } else {
            self.plotter_points
        }
    }
}

// ====================================================================== UI

impl eframe::App for IdeApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_messages();
        self.poll_serial();
        self.shortcuts(&ctx);
        if self.busy.is_some() || self.conn.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(if self.prefs.dark_mode {
                        Color32::from_rgb(0x17, 0x1e, 0x21)
                    } else {
                        Color32::from_rgb(0xec, 0xf1, 0xf1)
                    })
                    .inner_margin(egui::Margin::symmetric(10, 6)),
            )
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(TEAL_DARK)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("activity")
            .resizable(false)
            .exact_size(44.0)
            .show(ui, |ui| self.activity_bar(ui));
        if let Some(side) = self.side {
            egui::Panel::left("side")
                .resizable(true)
                .default_size(320.0)
                .min_size(220.0)
                .show(ui, |ui| match side {
                    SideView::Sketchbook => self.sketchbook_panel(ui),
                    SideView::Boards => self.manager_panel(ui, ManagerKind::Boards),
                    SideView::Libraries => self.manager_panel(ui, ManagerKind::Libraries),
                });
        }
        if self.bottom_open {
            egui::Panel::bottom("bottom")
                .resizable(true)
                .default_size(220.0)
                .min_size(80.0)
                .show(ui, |ui| self.bottom_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ui.visuals().extreme_bg_color))
            .show(ui, |ui| {
                self.tab_bar(ui);
                if self.find.open {
                    self.find_bar(ui);
                }
                self.editor_area(ui);
            });
        self.windows(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_prefs();
    }
}

impl IdeApp {
    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui
                    .add(
                        egui::Button::new("New Sketch").shortcut_text(
                            ui.ctx()
                                .format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::N)),
                        ),
                    )
                    .clicked()
                {
                    self.request(Pending::New);
                }
                if ui
                    .add(
                        egui::Button::new("Open…").shortcut_text(
                            ui.ctx()
                                .format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::O)),
                        ),
                    )
                    .clicked()
                {
                    self.open_dialog();
                }
                ui.menu_button("Open Recent", |ui| {
                    let recent = self.prefs.recent.clone();
                    if recent.is_empty() {
                        ui.label("(empty)");
                    }
                    for r in recent {
                        if ui.button(r.display().to_string()).clicked() {
                            self.request(Pending::Open(r));
                        }
                    }
                });
                ui.menu_button("Sketchbook", |ui| {
                    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                        for (name, path) in self.sketchbook_list() {
                            if ui.button(name).clicked() {
                                self.request(Pending::Open(path));
                            }
                        }
                    });
                });
                ui.menu_button("Examples", |ui| self.examples_menu(ui));
                ui.separator();
                if ui
                    .add(
                        egui::Button::new("Save").shortcut_text(
                            ui.ctx()
                                .format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S)),
                        ),
                    )
                    .clicked()
                {
                    self.save_all();
                }
                if ui
                    .add(
                        egui::Button::new("Save As…").shortcut_text(
                            ui.ctx()
                                .format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::S)),
                        ),
                    )
                    .clicked()
                {
                    self.save_as();
                }
                ui.separator();
                if ui.button("Preferences…").clicked() {
                    self.prefs_open = true;
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    self.request(Pending::Quit);
                }
            });
            ui.menu_button("Edit", |ui| {
                let sc = |ui: &Ui, m, k| ui.ctx().format_shortcut(&KeyboardShortcut::new(m, k));
                ui.label(RichText::new("Undo/Redo: Ctrl+Z / Ctrl+Y").weak());
                ui.separator();
                if ui
                    .add(egui::Button::new("Comment/Uncomment").shortcut_text(sc(ui, Modifiers::COMMAND, Key::Slash)))
                    .clicked()
                {
                    self.edit_lines(|s, a, b, _| editor::toggle_comment(s, a, b));
                }
                if ui
                    .add(egui::Button::new("Increase Indent").shortcut_text(sc(
                        ui,
                        Modifiers::COMMAND,
                        Key::CloseBracket,
                    )))
                    .clicked()
                {
                    self.edit_lines(editor::indent_lines);
                }
                if ui
                    .add(egui::Button::new("Decrease Indent").shortcut_text(sc(
                        ui,
                        Modifiers::COMMAND,
                        Key::OpenBracket,
                    )))
                    .clicked()
                {
                    self.edit_lines(editor::outdent_lines);
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Auto Format").shortcut_text(sc(ui, Modifiers::COMMAND, Key::T)))
                    .clicked()
                {
                    self.auto_format();
                }
                if ui
                    .add(egui::Button::new("Find / Replace").shortcut_text(sc(ui, Modifiers::COMMAND, Key::F)))
                    .clicked()
                {
                    self.find.open = true;
                    self.find.focus = true;
                }
                if ui
                    .add(egui::Button::new("Go to Line…").shortcut_text(sc(ui, Modifiers::COMMAND, Key::L)))
                    .clicked()
                {
                    self.goto_open = true;
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Increase Font Size").shortcut_text(sc(ui, Modifiers::COMMAND, Key::Plus)))
                    .clicked()
                {
                    self.prefs.font_size = (self.prefs.font_size + 1.0).min(40.0);
                }
                if ui
                    .add(egui::Button::new("Decrease Font Size").shortcut_text(sc(ui, Modifiers::COMMAND, Key::Minus)))
                    .clicked()
                {
                    self.prefs.font_size = (self.prefs.font_size - 1.0).max(8.0);
                }
            });
            ui.menu_button("Sketch", |ui| {
                let sc = |ui: &Ui, m, k| ui.ctx().format_shortcut(&KeyboardShortcut::new(m, k));
                if ui
                    .add(egui::Button::new("Verify/Compile").shortcut_text(sc(ui, Modifiers::COMMAND, Key::R)))
                    .clicked()
                {
                    self.start_build(AfterBuild::Nothing);
                }
                if ui
                    .add(egui::Button::new("Upload").shortcut_text(sc(ui, Modifiers::COMMAND, Key::U)))
                    .clicked()
                {
                    self.start_build(AfterBuild::Upload(UploadAction::Upload));
                }
                if ui
                    .add(egui::Button::new("Upload Using Programmer").shortcut_text(sc(
                        ui,
                        Modifiers::COMMAND | Modifiers::SHIFT,
                        Key::U,
                    )))
                    .clicked()
                {
                    self.start_build(AfterBuild::Upload(UploadAction::UploadUsingProgrammer));
                }
                if ui.button("Export Compiled Binary").clicked() {
                    self.start_build(AfterBuild::Export);
                }
                ui.separator();
                if ui.button("Show Sketch Folder").clicked()
                    && let Some(s) = &self.sketch
                {
                    open_in_file_manager(&s.dir);
                }
                ui.menu_button("Include Library", |ui| {
                    if ui.button("Manage Libraries…").clicked() {
                        self.side = Some(SideView::Libraries);
                    }
                    ui.separator();
                    let libs = self.libs.clone();
                    egui::ScrollArea::vertical().max_height(500.0).show(ui, |ui| {
                        for l in &libs.libs {
                            if ui.button(&l.name).on_hover_text(&l.sentence).clicked() {
                                let header = l
                                    .headers
                                    .iter()
                                    .find(|h| h.trim_end_matches(".h") == l.name)
                                    .or(l.headers.first())
                                    .cloned();
                                if let Some(h) = header {
                                    self.include_library(&h);
                                }
                            }
                        }
                    });
                });
                if ui.button("Add File…").clicked() {
                    self.add_existing_file();
                }
                if ui.button("New Tab").clicked() {
                    self.new_tab_dialog = Some(String::new());
                }
            });
            ui.menu_button("Tools", |ui| self.tools_menu(ui));
            ui.menu_button("Help", |ui| {
                if ui.button("Keyboard Shortcuts").clicked() {
                    self.about_open = true;
                }
                if ui.button("Arduino Reference (web)").clicked() {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab("https://www.arduino.cc/reference/en/"));
                }
                if ui.button("About Better Arduino IDE").clicked() {
                    self.about_open = true;
                }
            });
        });
    }

    fn add_existing_file(&mut self) {
        let Some(sk) = self.sketch.clone() else { return };
        if let Some(f) = rfd::FileDialog::new().set_title("Add file to sketch").pick_file() {
            let name = f.file_name().unwrap_or_default();
            let dst = sk.dir.join(name);
            if let Err(e) = std::fs::copy(&f, &dst) {
                self.error_popup = Some(e.to_string());
                return;
            }
            if let Ok(s) = Sketch::load(&sk.dir) {
                self.sketch = Some(s);
            }
            if sketch::has_ext(&dst, sketch::SOURCE_EXTS)
                && let Ok(t) = std::fs::read_to_string(&dst)
            {
                self.tabs.push(Tab::new(dst, t));
                self.active = self.tabs.len() - 1;
            }
        }
    }

    fn sketchbook_list(&mut self) -> Vec<(String, PathBuf)> {
        if let Some((t, list)) = &self.sketchbook_cache
            && t.elapsed() < Duration::from_secs(5)
        {
            return list.clone();
        }
        let mut list = Vec::new();
        collect_examples(&self.dirs.sketchbook, "", &mut list);
        list.retain(|(n, _)| !n.starts_with("libraries/") && !n.starts_with("hardware/"));
        self.sketchbook_cache = Some((Instant::now(), list.clone()));
        list
    }

    fn examples_menu(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Built-in examples").weak());
        let mut cats: Vec<&str> = EXAMPLES.iter().map(|e| e.category).collect();
        cats.dedup();
        for cat in cats {
            ui.menu_button(cat, |ui| {
                for ex in EXAMPLES.iter().filter(|e| e.category == cat) {
                    if ui.button(ex.name).clicked() {
                        match examples::materialize(ex) {
                            Ok(dir) => {
                                if let Ok(s) = Sketch::load(&dir) {
                                    if !self.any_dirty() {
                                        self.load_sketch(s, true);
                                    } else {
                                        self.pending = Some(Pending::Open(dir));
                                    }
                                }
                            }
                            Err(e) => self.error_popup = Some(e.to_string()),
                        }
                    }
                }
            });
        }
        ui.separator();
        ui.label(RichText::new("Examples from libraries").weak());
        let libs = self.libs.clone();
        egui::ScrollArea::vertical().max_height(500.0).show(ui, |ui| {
            let mut any = false;
            for l in &libs.libs {
                let ex = l.examples();
                if ex.is_empty() {
                    continue;
                }
                any = true;
                ui.menu_button(&l.name, |ui| {
                    for (name, dir) in ex {
                        if ui.button(name).clicked() {
                            if self.any_dirty() {
                                let _ = self.save_all();
                            }
                            self.open_example(dir);
                        }
                    }
                });
            }
            if !any {
                ui.label("(none)");
            }
        });
    }

    fn tools_menu(&mut self, ui: &mut Ui) {
        if ui.button("Auto Format").clicked() {
            self.auto_format();
        }
        if ui.button("Manage Libraries…").clicked() {
            self.side = Some(SideView::Libraries);
        }
        if ui.button("Serial Monitor").clicked() {
            self.open_monitor();
        }
        if ui.button("Serial Plotter").clicked() {
            self.plot_open = true;
            self.connect_serial();
        }
        ui.separator();
        let hw = self.hw.clone();
        ui.menu_button(format!("Board: \"{}\"", self.board_name()), |ui| {
            if ui.button("Boards Manager…").clicked() {
                self.side = Some(SideView::Boards);
            }
            if ui.button("Select Other Board and Port…").clicked() {
                self.board_dialog = true;
            }
            ui.separator();
            for p in &hw.platforms {
                ui.menu_button(&p.name, |ui| {
                    egui::ScrollArea::vertical().max_height(500.0).show(ui, |ui| {
                        for b in p.boards.iter().filter(|b| !b.hidden) {
                            let selected = self.fqbn.as_ref().is_some_and(|f| f.base() == b.fqbn);
                            if ui.selectable_label(selected, &b.name).clicked() {
                                self.select_board(&b.fqbn);
                            }
                        }
                    });
                });
            }
            if hw.platforms.is_empty() {
                ui.label("No platforms installed. Open the Boards Manager.");
            }
        });
        // Board options (menus).
        if let Some(fqbn) = self.fqbn.clone()
            && let Some((_, board)) = hw.find_board(&fqbn)
        {
            for menu in &board.menus {
                let current = fqbn
                    .option(&menu.id)
                    .map(str::to_string)
                    .or_else(|| menu.options.first().map(|o| o.0.clone()));
                let cur_label = menu
                    .options
                    .iter()
                    .find(|o| Some(&o.0) == current.as_ref())
                    .map(|o| o.1.clone())
                    .unwrap_or_default();
                ui.menu_button(format!("{}: \"{}\"", menu.label, cur_label), |ui| {
                    for (id, label) in &menu.options {
                        if ui.selectable_label(Some(id) == current.as_ref(), label).clicked() {
                            if let Some(f) = &mut self.fqbn {
                                f.set_option(&menu.id, id);
                            }
                            self.save_prefs();
                        }
                    }
                });
            }
        }
        let port_label = self.port.clone().unwrap_or_else(|| "none".into());
        ui.menu_button(format!("Port: \"{port_label}\""), |ui| {
            if self.ports.is_empty() {
                ui.label("No serial ports found");
            }
            for p in self.ports.clone() {
                let mut label = p.label();
                if let Some((n, _)) = p.board_name(&hw) {
                    label = format!("{} ({n})", p.address);
                }
                if ui
                    .selectable_label(self.port.as_ref() == Some(&p.address), label)
                    .clicked()
                {
                    self.port = Some(p.address.clone());
                    self.save_prefs();
                }
            }
        });
        if ui.button("Get Board Info").clicked() {
            let info = self
                .port
                .as_ref()
                .and_then(|a| self.ports.iter().find(|p| &p.address == a))
                .map(|p| {
                    format!(
                        "Port: {}\nVID: {}\nPID: {}\nSN: {}\nProduct: {}\nBoard: {}",
                        p.address,
                        p.vid.map(|v| format!("0x{v:04X}")).unwrap_or("-".into()),
                        p.pid.map(|v| format!("0x{v:04X}")).unwrap_or("-".into()),
                        p.serial_number.clone().unwrap_or("-".into()),
                        p.product.clone().unwrap_or("-".into()),
                        p.board_name(&hw).map(|b| b.0).unwrap_or("unknown".into())
                    )
                })
                .unwrap_or_else(|| "No port selected.".into());
            self.error_popup = Some(info);
        }
        ui.separator();
        let programmers: Vec<(String, String)> = self
            .fqbn
            .as_ref()
            .and_then(|f| hw.platform(&f.vendor, &f.arch))
            .map(|p| p.programmer_list())
            .unwrap_or_default();
        let cur = self
            .programmer
            .clone()
            .and_then(|id| programmers.iter().find(|p| p.0 == id).map(|p| p.1.clone()));
        ui.menu_button(format!("Programmer: \"{}\"", cur.unwrap_or_default()), |ui| {
            if programmers.is_empty() {
                ui.label("No programmers for this board");
            }
            for (id, name) in &programmers {
                if ui
                    .selectable_label(self.programmer.as_ref() == Some(id), name)
                    .clicked()
                {
                    self.programmer = Some(id.clone());
                    self.save_prefs();
                }
            }
        });
        if ui.button("Burn Bootloader").clicked() {
            self.burn_bootloader();
        }
        ui.separator();
        if ui.button("Reload Boards and Libraries").clicked() {
            self.rescan();
        }
    }

    fn select_board(&mut self, fqbn: &str) {
        if self.fqbn.as_ref().map(|f| f.base()) != Some(fqbn.to_string()) {
            self.fqbn = Fqbn::parse(fqbn);
            self.last_build = None;
            self.save_prefs();
            self.rescan();
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let busy = self.busy.is_some();
            if widgets::round_button(ui, Icon::Verify, "Verify (Ctrl+R)", !busy).clicked() {
                self.start_build(AfterBuild::Nothing);
            }
            if widgets::round_button(ui, Icon::Upload, "Upload (Ctrl+U)", !busy).clicked() {
                self.start_build(AfterBuild::Upload(UploadAction::Upload));
            }
            if busy
                && widgets::round_button(ui, Icon::Stop, "Cancel", true).clicked()
                && let Some(b) = &self.busy
            {
                b.cancel.store(true, Ordering::Relaxed);
            }
            ui.add_space(8.0);
            // Board / port selector.
            let label = match (&self.fqbn, &self.port) {
                (Some(_), Some(p)) => format!("{}  ·  {}", self.board_name(), p),
                (Some(_), None) => format!("{}  ·  no port", self.board_name()),
                (None, _) => "Select Board".to_string(),
            };
            let connected = self
                .port
                .as_ref()
                .is_some_and(|p| self.ports.iter().any(|x| &x.address == p));
            let resp = ui.add(
                egui::Button::new(
                    RichText::new(format!("{}  {label}  ⏷", if connected { "●" } else { "○" })).size(13.0),
                )
                .min_size(egui::vec2(260.0, 30.0))
                .corner_radius(4.0),
            );
            if resp.clicked() {
                self.board_dialog = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::round_button(ui, Icon::Monitor, "Serial Monitor (Ctrl+Shift+M)", true).clicked() {
                    if self.bottom_open && self.bottom == BottomView::Monitor {
                        self.bottom_open = false;
                    } else {
                        self.open_monitor();
                    }
                }
                if widgets::round_button(ui, Icon::Plotter, "Serial Plotter (Ctrl+Shift+L)", true).clicked() {
                    self.plot_open = !self.plot_open;
                    if self.plot_open {
                        self.connect_serial();
                    }
                }
                if let Some(b) = &self.busy {
                    ui.add_space(10.0);
                    ui.label(format!("{}  {:.1}s", b.label, b.started.elapsed().as_secs_f32()));
                    ui.spinner();
                }
            });
        });
    }

    fn activity_bar(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(6.0);
            for (view, icon, tip) in [
                (SideView::Sketchbook, widgets::SideIcon::Folder, "Sketchbook"),
                (
                    SideView::Boards,
                    widgets::SideIcon::Board,
                    "Boards Manager (Ctrl+Shift+B)",
                ),
                (
                    SideView::Libraries,
                    widgets::SideIcon::Library,
                    "Library Manager (Ctrl+Shift+I)",
                ),
            ] {
                let selected = self.side == Some(view);
                if widgets::side_button(ui, icon, selected, tip).clicked() {
                    self.side = if selected { None } else { Some(view) };
                }
                ui.add_space(4.0);
            }
        });
    }

    fn sketchbook_panel(&mut self, ui: &mut Ui) {
        ui.heading("Sketchbook");
        ui.label(RichText::new(self.dirs.sketchbook.display().to_string()).weak().small());
        ui.separator();
        if let Some(sk) = self.sketch.clone() {
            ui.label(RichText::new(format!("Current sketch: {}", sk.name())).strong());
            for f in sk.all_files() {
                let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if ui.link(format!("  {name}")).clicked()
                    && let Some(i) = self.tabs.iter().position(|t| t.path == f)
                {
                    self.active = i;
                }
            }
            ui.separator();
        }
        let list = self.sketchbook_list();
        egui::ScrollArea::vertical().show(ui, |ui| {
            if list.is_empty() {
                ui.label("No sketches yet. Save one with File > Save As.");
            }
            for (name, path) in list {
                if ui.button(format!("📄 {name}")).clicked() {
                    self.request(Pending::Open(path));
                }
            }
        });
    }

    fn manager_panel(&mut self, ui: &mut Ui, kind: ManagerKind) {
        let data = self.dirs.data.clone();
        let actions = self.managers.ui(ui, kind, &self.hw, &self.libs, &self.prefs, &data);
        for a in actions {
            self.managers
                .run(a, &self.prefs, &data, self.tx.clone(), self.ctx.clone());
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.style_mut().visuals.override_text_color = Some(Color32::WHITE);
            if let Some(t) = self.tabs.get(self.active) {
                ui.label(format!("Ln {}, Col {}", t.cursor.0, t.cursor.1));
            }
            ui.separator();
            ui.label(&self.status);
            if let Some(j) = self.managers.board_job() {
                ui.separator();
                ui.spinner();
                if ui
                    .add(egui::Label::new(j.summary()).sense(egui::Sense::click()))
                    .on_hover_text("Open the Boards Manager")
                    .clicked()
                {
                    self.side = Some(SideView::Boards);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let port = self.port.clone().unwrap_or_else(|| "[not connected]".into());
                ui.label(format!("{} on {}", self.board_name(), port));
                if self.conn.is_some() {
                    ui.label("● serial");
                }
                if let Some((_, r)) = &self.last_build
                    && let Some(s) = &r.size
                {
                    ui.label(match s.flash_max {
                        Some(m) if m > 0 => format!("Flash {}%", s.flash * 100 / m),
                        _ => format!("Flash {} B", s.flash),
                    });
                }
            });
        });
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        let main = self.sketch.as_ref().map(|s| s.main.clone());
        let mut close = None;
        let mut rename = None;
        let mut delete = None;
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(egui::Margin::symmetric(4, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("tabs")
                        .max_width(ui.available_width() - 40.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (i, t) in self.tabs.iter().enumerate() {
                                    let label = format!("{}{}", t.name(), if t.dirty() { " ●" } else { "" });
                                    let text = if i == self.active {
                                        RichText::new(label).strong()
                                    } else {
                                        RichText::new(label)
                                    };
                                    let r = ui.add(egui::Button::selectable(i == self.active, text));
                                    if r.clicked() {
                                        self.active = i;
                                    }
                                    let is_main = Some(&t.path) == main.as_ref();
                                    let in_sketch = self.sketch.as_ref().is_some_and(|s| t.path.starts_with(&s.dir));
                                    r.context_menu(|ui| {
                                        if !is_main && in_sketch && ui.button("Rename").clicked() {
                                            rename = Some(i);
                                        }
                                        if !is_main && in_sketch && ui.button("Delete").clicked() {
                                            delete = Some(i);
                                        }
                                        if !in_sketch && ui.button("Close").clicked() {
                                            close = Some(i);
                                        }
                                    });
                                }
                            });
                        });
                    if ui.button("➕").on_hover_text("New tab").clicked() {
                        self.new_tab_dialog = Some(String::new());
                    }
                });
            });
        if let Some(i) = rename {
            self.rename_dialog = Some((i, self.tabs[i].name()));
        }
        if let Some(i) = delete {
            self.delete_tab(i);
        }
        if let Some(i) = close {
            self.tabs.remove(i);
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        }
    }

    fn find_bar(&mut self, ui: &mut Ui) {
        let mut do_next = false;
        let mut do_prev = false;
        let mut do_replace = false;
        let mut do_all = false;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(8, 4))
            .fill(ui.visuals().faint_bg_color)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Find");
                    let r = ui.add(egui::TextEdit::singleline(&mut self.find.query).desired_width(200.0));
                    if self.find.focus {
                        r.request_focus();
                        self.find.focus = false;
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        do_next = true;
                        r.request_focus();
                    }
                    ui.checkbox(&mut self.find.case_sensitive, "Aa")
                        .on_hover_text("Match case");
                    if ui.button("◀").on_hover_text("Previous (Shift+F3)").clicked() {
                        do_prev = true;
                    }
                    if ui.button("▶").on_hover_text("Next (F3)").clicked() {
                        do_next = true;
                    }
                    ui.separator();
                    ui.label("Replace");
                    ui.add(egui::TextEdit::singleline(&mut self.find.replace).desired_width(160.0));
                    if ui.button("Replace").clicked() {
                        do_replace = true;
                    }
                    if ui.button("All").clicked() {
                        do_all = true;
                    }
                    if let Some(t) = self.tabs.get(self.active) {
                        let n = editor::find_all(&t.text, &self.find.query, self.find.case_sensitive).len();
                        ui.label(RichText::new(format!("{n} matches")).weak());
                    }
                    if ui.button("✖").clicked() {
                        self.find.open = false;
                    }
                });
            });
        if do_next {
            self.find_next(true);
        }
        if do_prev {
            self.find_next(false);
        }
        if do_replace {
            self.replace_one();
        }
        if do_all {
            self.replace_all();
        }
    }

    fn editor_area(&mut self, ui: &mut Ui) {
        let theme = if self.prefs.dark_mode {
            SyntaxTheme::dark()
        } else {
            SyntaxTheme::light()
        };
        let font = FontId::monospace(self.prefs.font_size);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            ui.centered_and_justified(|ui| ui.label("No file open"));
            return;
        };
        let mut line_marks = Vec::new();
        for d in &self.diagnostics {
            if same_file(&d.file, &tab.path) && d.line > 0 {
                let color = if d.severity.contains("error") {
                    theme.error_bg
                } else {
                    theme.warning_bg
                };
                if !line_marks.iter().any(|(l, _)| *l == d.line - 1) {
                    line_marks.push((d.line - 1, color));
                }
            }
        }
        let matches = if self.find.open && !self.find.query.is_empty() {
            let m = editor::find_all(&tab.text, &self.find.query, self.find.case_sensitive);
            if m.len() > 5000 { Vec::new() } else { m }
        } else {
            Vec::new()
        };
        let style = EditorStyle {
            font,
            theme: &theme,
            dark: self.prefs.dark_mode,
            line_marks,
            matches,
        };
        if editor::show_editor(ui, tab, &self.highlighter, &style) {
            // Once edited, stale diagnostics for this file are hidden.
            let p = tab.path.clone();
            self.diagnostics.retain(|d| !same_file(&d.file, &p));
        }
    }

    fn bottom_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.bottom, BottomView::Output, "Output");
            if ui
                .selectable_value(&mut self.bottom, BottomView::Monitor, "Serial Monitor")
                .clicked()
            {
                self.connect_serial();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("✖").on_hover_text("Close panel").clicked() {
                    self.bottom_open = false;
                }
                match self.bottom {
                    BottomView::Output => {
                        if ui.button("Clear").clicked() {
                            self.console.clear();
                        }
                        if ui.button("Copy").clicked() {
                            let all: String = self.console.iter().map(|(_, l)| format!("{l}\n")).collect();
                            ui.ctx().copy_text(all);
                        }
                    }
                    BottomView::Monitor => {
                        if ui.button("Clear").clicked() {
                            self.monitor.clear();
                        }
                        ui.checkbox(&mut self.prefs.monitor_timestamps, "Timestamps");
                        ui.checkbox(&mut self.monitor_autoscroll, "Autoscroll");
                        let mut baud = self.prefs.baud;
                        egui::ComboBox::from_id_salt("baud")
                            .selected_text(format!("{baud} baud"))
                            .show_ui(ui, |ui| {
                                for b in BAUD_RATES {
                                    ui.selectable_value(&mut baud, *b, format!("{b} baud"));
                                }
                            });
                        if baud != self.prefs.baud {
                            self.prefs.baud = baud;
                            if self.conn.is_some() {
                                self.conn = None;
                                self.connect_serial();
                            }
                        }
                        let mut le = self.prefs.line_ending.clone();
                        let le_label = |s: &str| match s {
                            "" => "No line ending",
                            "\n" => "New line",
                            "\r" => "Carriage return",
                            _ => "Both NL & CR",
                        };
                        egui::ComboBox::from_id_salt("le")
                            .selected_text(le_label(&le))
                            .show_ui(ui, |ui| {
                                for opt in ["", "\n", "\r", "\r\n"] {
                                    ui.selectable_value(&mut le, opt.to_string(), le_label(opt));
                                }
                            });
                        self.prefs.line_ending = le;
                        if self.conn.is_some() {
                            if ui.button("Disconnect").clicked() {
                                self.conn = None;
                            }
                        } else if ui.button("Connect").clicked() {
                            self.connect_serial();
                        }
                    }
                }
            });
        });
        ui.separator();
        match self.bottom {
            BottomView::Output => self.console_view(ui),
            BottomView::Monitor => self.monitor_view(ui),
        }
    }

    fn console_view(&mut self, ui: &mut Ui) {
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        let dark = self.prefs.dark_mode;
        let mut goto = None;
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_rows(ui, row_h, self.console.len(), |ui, range| {
                for (kind, line) in &self.console[range] {
                    let color = match kind {
                        LogKind::Error => Color32::from_rgb(0xda, 0x5b, 0x4a),
                        LogKind::Stderr => {
                            if line.contains("error") {
                                Color32::from_rgb(0xda, 0x5b, 0x4a)
                            } else if line.contains("warning") {
                                Color32::from_rgb(0xc9, 0x8a, 0x00)
                            } else if dark {
                                Color32::from_gray(200)
                            } else {
                                Color32::from_gray(60)
                            }
                        }
                        LogKind::Command => Color32::from_gray(130),
                        LogKind::Success => TEAL,
                        _ => {
                            if dark {
                                Color32::from_gray(220)
                            } else {
                                Color32::from_gray(40)
                            }
                        }
                    };
                    let text = RichText::new(line).monospace().color(color);
                    let diag = builder::parse_diagnostics(line).into_iter().next();
                    if let Some(d) = diag {
                        if ui
                            .add(egui::Label::new(text).sense(egui::Sense::click()))
                            .on_hover_text("Click to go to this line")
                            .clicked()
                        {
                            goto = Some(d);
                        }
                    } else {
                        ui.label(text);
                    }
                }
            });
        if let Some(d) = goto {
            self.goto_diagnostic(&d);
        }
    }

    fn monitor_view(&mut self, ui: &mut Ui) {
        let mut send = false;
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.monitor_input)
                    .hint_text(format!(
                        "Message (Enter to send to '{}')",
                        self.port.clone().unwrap_or_default()
                    ))
                    .desired_width(ui.available_width() - 70.0),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                send = true;
                r.request_focus();
            }
            if ui.button("Send").clicked() {
                send = true;
            }
        });
        if send && let Some(c) = &self.conn {
            let mut data = std::mem::take(&mut self.monitor_input).into_bytes();
            data.extend(self.prefs.line_ending.as_bytes());
            c.send(data);
        }
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        let total = self.monitor.lines.len() + 1;
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .stick_to_bottom(self.monitor_autoscroll)
            .show_rows(ui, row_h, total, |ui, range| {
                for i in range {
                    let line = if i < self.monitor.lines.len() {
                        self.monitor.lines[i].as_str()
                    } else {
                        self.monitor.partial()
                    };
                    ui.label(RichText::new(line).monospace());
                }
            });
    }

    fn windows(&mut self, ctx: &egui::Context) {
        self.board_window(ctx);
        self.plotter_window(ctx);
        self.prefs_window(ctx);
        self.misc_windows(ctx);
    }

    fn board_window(&mut self, ctx: &egui::Context) {
        if !self.board_dialog {
            return;
        }
        let mut open = true;
        let hw = self.hw.clone();
        egui::Window::new("Select Other Board and Port")
            .open(&mut open)
            .collapsible(false)
            .default_size([640.0, 420.0])
            .show(ctx, |ui| {
                ui.label("Select both a Board and a Port to upload a sketch.");
                ui.columns(2, |cols| {
                    cols[0].strong("BOARDS");
                    cols[0].add(egui::TextEdit::singleline(&mut self.board_filter).hint_text("🔍 Search board"));
                    let filter = self.board_filter.to_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt("boards")
                        .max_height(320.0)
                        .show(&mut cols[0], |ui| {
                            for (p, b) in hw.all_boards() {
                                if !filter.is_empty()
                                    && !b.name.to_lowercase().contains(&filter)
                                    && !b.fqbn.contains(&filter)
                                {
                                    continue;
                                }
                                let selected = self.fqbn.as_ref().is_some_and(|f| f.base() == b.fqbn);
                                if ui
                                    .selectable_label(selected, &b.name)
                                    .on_hover_text(format!("{}\n{}", b.fqbn, p.name))
                                    .clicked()
                                {
                                    self.select_board(&b.fqbn.clone());
                                }
                            }
                            if hw.platforms.is_empty() {
                                ui.label("No boards installed. Use the Boards Manager.");
                            }
                        });
                    cols[1].strong("PORTS");
                    egui::ScrollArea::vertical()
                        .id_salt("ports")
                        .max_height(340.0)
                        .show(&mut cols[1], |ui| {
                            if self.ports.is_empty() {
                                ui.label("No ports discovered");
                            }
                            for p in self.ports.clone() {
                                let board = p.board_name(&hw).map(|b| format!("  — {}", b.0)).unwrap_or_default();
                                if ui
                                    .selectable_label(
                                        self.port.as_ref() == Some(&p.address),
                                        format!("{}{}", p.label(), board),
                                    )
                                    .clicked()
                                {
                                    self.port = Some(p.address.clone());
                                    if self.fqbn.is_none()
                                        && let Some((_, f)) = p.board_name(&hw)
                                    {
                                        self.select_board(&f);
                                    }
                                    self.save_prefs();
                                }
                            }
                        });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        self.board_dialog = false;
                    }
                });
            });
        if !open {
            self.board_dialog = false;
        }
    }

    fn plotter_window(&mut self, ctx: &egui::Context) {
        if !self.plot_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Serial Plotter")
            .open(&mut open)
            .default_size([700.0, 400.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(match &self.conn {
                        Some(c) => format!("{} @ {} baud", c.port, c.baud),
                        None => "Not connected".into(),
                    });
                    if ui
                        .button(if self.plot_paused { "▶ Resume" } else { "⏸ Pause" })
                        .clicked()
                    {
                        self.plot_paused = !self.plot_paused;
                    }
                    if ui.button("Clear").clicked() {
                        self.plot.clear();
                    }
                    ui.label("Points:");
                    let mut n = self.plot.max_points;
                    ui.add(egui::DragValue::new(&mut n).range(50..=10_000).speed(10));
                    self.plot.max_points = n;
                    self.prefs.plotter_points = n;
                    if self.conn.is_none() && ui.button("Connect").clicked() {
                        self.connect_serial();
                    }
                });
                let start = self
                    .plot
                    .sample
                    .saturating_sub(self.plot.series.first().map(|s| s.1.len()).unwrap_or(0) as u64);
                egui_plot::Plot::new("serial_plot")
                    .legend(egui_plot::Legend::default())
                    .show(ui, |pui| {
                        for (name, data) in &self.plot.series {
                            let pts: Vec<[f64; 2]> = data
                                .iter()
                                .enumerate()
                                .filter(|(_, v)| v.is_finite())
                                .map(|(i, v)| [(start + i as u64) as f64, *v])
                                .collect();
                            pui.line(egui_plot::Line::new(name.clone(), egui_plot::PlotPoints::from(pts)));
                        }
                    });
            });
        if !open {
            self.plot_open = false;
        }
    }

    fn prefs_window(&mut self, ctx: &egui::Context) {
        if !self.prefs_open {
            return;
        }
        let mut open = true;
        let before = self.prefs.clone();
        egui::Window::new("Preferences")
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                egui::Grid::new("prefs")
                    .num_columns(2)
                    .spacing([16.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Sketchbook location");
                        ui.horizontal(|ui| {
                            ui.label(self.dirs.sketchbook.display().to_string());
                            if ui.button("Browse…").clicked()
                                && let Some(d) = rfd::FileDialog::new()
                                    .set_directory(&self.dirs.sketchbook)
                                    .pick_folder()
                            {
                                self.dirs.sketchbook = d.clone();
                                self.prefs.sketchbook = Some(d);
                                self.sketchbook_cache = None;
                                self.rescan();
                            }
                        });
                        ui.end_row();
                        ui.label("Editor font size");
                        ui.add(egui::Slider::new(&mut self.prefs.font_size, 8.0..=40.0));
                        ui.end_row();
                        ui.label("Tab size");
                        ui.add(egui::Slider::new(&mut self.prefs.tab_size, 1..=8));
                        ui.end_row();
                        ui.label("Theme");
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.prefs.dark_mode, false, "☀ Light");
                            ui.selectable_value(&mut self.prefs.dark_mode, true, "🌙 Dark");
                        });
                        ui.end_row();
                        ui.label("Show verbose output during");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.prefs.verbose_compile, "compile");
                            ui.checkbox(&mut self.prefs.verbose_upload, "upload");
                        });
                        ui.end_row();
                        ui.label("Compiler warnings");
                        egui::ComboBox::from_id_salt("warn")
                            .selected_text(self.prefs.warnings.clone())
                            .show_ui(ui, |ui| {
                                for w in ["none", "default", "more", "all"] {
                                    ui.selectable_value(&mut self.prefs.warnings, w.to_string(), w);
                                }
                            });
                        ui.end_row();
                        ui.label("Upload");
                        ui.checkbox(&mut self.prefs.verify_upload, "Verify code after upload");
                        ui.end_row();
                        ui.label("Build");
                        ui.checkbox(&mut self.prefs.save_before_build, "Save files before verify/upload");
                        ui.end_row();
                        ui.label("Parallel compile jobs");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut self.prefs.jobs).range(0..=64));
                            ui.label(RichText::new(format!("0 = auto ({})", self.prefs.effective_jobs())).weak());
                        });
                        ui.end_row();
                        ui.label("Boards");
                        ui.checkbox(
                            &mut self.prefs.auto_install_boards,
                            "Install all official Arduino boards automatically on first start",
                        );
                        ui.end_row();
                        ui.label("arduino-cli (Library Manager)");
                        ui.horizontal(|ui| {
                            let cur = self
                                .prefs
                                .arduino_cli
                                .clone()
                                .or_else(|| crate::core::cli_backend::find_cli(None))
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "not found".into());
                            ui.label(cur);
                            if ui.button("Browse…").clicked()
                                && let Some(f) = rfd::FileDialog::new().pick_file()
                            {
                                self.prefs.arduino_cli = Some(f);
                            }
                        });
                        ui.end_row();
                        ui.label("Additional boards manager URLs");
                        let mut urls = self.prefs.additional_urls.join("\n");
                        if ui
                            .add(
                                egui::TextEdit::multiline(&mut urls)
                                    .desired_rows(3)
                                    .desired_width(320.0),
                            )
                            .changed()
                        {
                            self.prefs.additional_urls = urls
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect();
                        }
                        ui.end_row();
                        ui.label("Build cache");
                        if ui.button("Clear compiled core cache").clicked() {
                            let _ = std::fs::remove_dir_all(builder::default_cache_dir());
                            self.status = "Core cache cleared.".into();
                        }
                        ui.end_row();
                    });
                ui.separator();
                ui.label(
                    RichText::new(format!("Preferences file: {}", Prefs::path().display()))
                        .weak()
                        .small(),
                );
            });
        if self.prefs != before {
            if self.prefs.dark_mode != before.dark_mode {
                self.apply_style();
            }
            let _ = self.prefs.save();
        }
        if !open {
            self.prefs_open = false;
        }
    }

    fn misc_windows(&mut self, ctx: &egui::Context) {
        if self.goto_open {
            let mut open = true;
            let mut go = None;
            egui::Window::new("Go to Line")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.goto_text).hint_text("Line number"));
                    r.request_focus();
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) || ui.button("Go").clicked() {
                        go = self.goto_text.trim().parse::<usize>().ok();
                    }
                });
            if let Some(line) = go {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    let c = editor::line_start_char(&t.text, line);
                    t.pending_selection = Some((c, c));
                }
                open = false;
            }
            self.goto_open = open;
        }
        if let Some(name) = self.new_tab_dialog.as_mut() {
            let mut open = true;
            let mut create = false;
            egui::Window::new("New Tab")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("Name for new file (e.g. helpers.ino, utils.h, motor.cpp):");
                    let r = ui.text_edit_singleline(name);
                    r.request_focus();
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) || ui.button("OK").clicked() {
                        create = true;
                    }
                });
            if create {
                let n = name.clone();
                self.new_tab_dialog = None;
                self.add_tab(&n);
            } else if !open {
                self.new_tab_dialog = None;
            }
        }
        if let Some((idx, name)) = self.rename_dialog.as_mut() {
            let mut open = true;
            let mut ok = false;
            egui::Window::new("Rename File")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    let r = ui.text_edit_singleline(name);
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) || ui.button("OK").clicked() {
                        ok = true;
                    }
                });
            if ok {
                let (i, n) = (*idx, name.clone());
                self.rename_dialog = None;
                self.rename_tab(i, &n);
            } else if !open {
                self.rename_dialog = None;
            }
        }
        if self.about_open {
            let mut open = true;
            egui::Window::new("About Better Arduino IDE")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.heading(format!("Better Arduino IDE {}", env!("CARGO_PKG_VERSION")));
                    ui.label("A fast, native Arduino IDE written in Rust.");
                    ui.separator();
                    ui.strong("Keyboard shortcuts");
                    egui::Grid::new("keys").striped(true).show(ui, |ui| {
                        for (k, v) in [
                            ("Ctrl+R", "Verify / Compile"),
                            ("Ctrl+U", "Upload"),
                            ("Ctrl+Shift+U", "Upload using programmer"),
                            ("Ctrl+S / Ctrl+Shift+S", "Save / Save As"),
                            ("Ctrl+N / Ctrl+O", "New / Open sketch"),
                            ("Ctrl+F, F3, Shift+F3", "Find, next, previous"),
                            ("Ctrl+L", "Go to line"),
                            ("Ctrl+T", "Auto format"),
                            ("Ctrl+/", "Comment / uncomment"),
                            ("Ctrl+] / Ctrl+[", "Indent / outdent"),
                            ("Ctrl+Shift+M", "Serial Monitor"),
                            ("Ctrl+Shift+L", "Serial Plotter"),
                            ("Ctrl+Shift+I / B", "Library / Boards Manager"),
                            ("Ctrl + / Ctrl -", "Font size"),
                        ] {
                            ui.monospace(k);
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                });
            self.about_open = open;
        }
        if let Some(msg) = self.error_popup.clone() {
            let mut close = false;
            egui::Modal::new(egui::Id::unique("error_modal")).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(msg);
                ui.separator();
                if ui.button("OK").clicked() {
                    close = true;
                }
            });
            if close {
                self.error_popup = None;
            }
        }
        if let Some(p) = self.pending.clone() {
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("unsaved_modal")).show(ctx, |ui| {
                ui.heading("Unsaved changes");
                ui.label("Do you want to save changes to this sketch before continuing?");
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        choice = Some(0);
                    }
                    if ui.button("Don't Save").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(2);
                    }
                });
            });
            match choice {
                Some(0) => {
                    self.pending = None;
                    if self.save_all() {
                        self.do_pending(p);
                    }
                }
                Some(1) => {
                    self.pending = None;
                    self.do_pending(p);
                }
                Some(2) => self.pending = None,
                _ => {}
            }
        }
    }
}

fn open_in_file_manager(p: &Path) {
    let cmd = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(p).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20798), (2026, 12, 11));
    }
}
