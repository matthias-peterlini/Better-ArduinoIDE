//! Boards Manager and Library Manager panels.
//!
//! The Boards Manager is native (see `core::packages`): it downloads the
//! official package index, platforms and toolchains by itself. Library
//! downloads are still delegated to `arduino-cli` when it is available;
//! installed libraries are always detected natively.

use super::app::Msg;
use crate::core::cli_backend::{Cli, PackageEntry, find_cli};
use crate::core::library::LibraryIndex;
use crate::core::packages::{self, Index, PackageManager, PlatformInfo, Progress, ProgressFn, human_size};
use crate::core::platform::Hardware;
use crate::core::prefs::Prefs;
use crossbeam_channel::Sender;
use egui::{RichText, Ui};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ManagerKind {
    Boards,
    Libraries,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Filter {
    #[default]
    All,
    Installed,
    Updatable,
}

#[derive(Default)]
struct PanelState {
    query: String,
    results: Option<Vec<PackageEntry>>,
    error: Option<String>,
    busy: Option<String>,
    filter: Filter,
    chosen_version: HashMap<String, String>,
    searched_once: bool,
}

/// The board package index plus what it takes to install every official
/// Arduino platform that is still missing.
pub struct BoardIndex {
    pub index: Arc<Index>,
    pub infos: Vec<PlatformInfo>,
    pub missing_official: Vec<String>,
    pub missing_size: u64,
}

/// A running Boards Manager download/install.
pub struct BoardJob {
    pub label: String,
    pub detail: String,
    pub step: usize,
    pub steps: usize,
    pub file_fraction: f32,
    /// Started automatically on first launch.
    pub auto: bool,
    cancel: Arc<AtomicBool>,
}

impl BoardJob {
    pub fn fraction(&self) -> f32 {
        if self.steps == 0 {
            return 0.0;
        }
        ((self.step as f32 + self.file_fraction) / self.steps as f32).clamp(0.0, 1.0)
    }

    pub fn summary(&self) -> String {
        format!("{} {:.0}%", self.label, self.fraction() * 100.0)
    }
}

/// Messages from Boards Manager background threads.
pub enum BoardMsg {
    Index(Result<BoardIndex, String>),
    Step {
        step: usize,
        steps: usize,
        name: String,
    },
    Progress(Progress),
    /// A platform was installed or removed: rescan the hardware.
    Changed,
    Done {
        auto: bool,
        result: Result<String, String>,
    },
}

#[derive(Default)]
struct BoardsState {
    query: String,
    filter: Filter,
    data: Option<BoardIndex>,
    loading: bool,
    requested: bool,
    error: Option<String>,
    job: Option<BoardJob>,
    chosen_version: HashMap<String, String>,
}

#[derive(Default)]
pub struct ManagerState {
    panels: HashMap<ManagerKind, PanelState>,
    boards: BoardsState,
}

pub enum Action {
    Search(ManagerKind, String),
    Install(ManagerKind, String, Option<String>),
    Uninstall(ManagerKind, String),
    UpdateIndex(ManagerKind),
    /// Load the board index (downloading it when missing, stale or `force`).
    BoardsLoad {
        force: bool,
    },
    /// Install platforms: (id, version), with a label for the progress bar.
    BoardsInstall(Vec<(String, Option<String>)>, String),
    BoardsUninstall(String),
    BoardsCancel,
}

impl ManagerState {
    fn panel(&mut self, k: ManagerKind) -> &mut PanelState {
        self.panels.entry(k).or_default()
    }

    pub fn set_results(&mut self, k: ManagerKind, r: Result<Vec<PackageEntry>, String>) {
        let p = self.panel(k);
        p.busy = None;
        match r {
            Ok(v) => {
                p.results = Some(v);
                p.error = None;
            }
            Err(e) => p.error = Some(e),
        }
    }

    pub fn op_done(&mut self, k: ManagerKind, r: Result<String, String>) {
        let p = self.panel(k);
        p.busy = None;
        if let Err(e) = r {
            p.error = Some(e);
        }
        // Refresh the list to show new installed versions.
        p.searched_once = false;
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        kind: ManagerKind,
        hw: &Hardware,
        libs: &LibraryIndex,
        prefs: &Prefs,
        data: &Path,
    ) -> Vec<Action> {
        if kind == ManagerKind::Boards {
            return self.boards_ui(ui, hw, libs, data);
        }
        let mut actions = Vec::new();
        let cli = find_cli(prefs.arduino_cli.as_deref());
        let p = self.panel(kind);
        ui.heading("Library Manager");
        if cli.is_none() {
            ui.label(
                RichText::new(
                    "arduino-cli was not found, so new packages cannot be downloaded. \
                     Install it and put it in your PATH (or set its path in Preferences). \
                     Installed packages are detected natively and listed below.",
                )
                .weak(),
            );
            ui.hyperlink_to(
                "Get arduino-cli",
                "https://arduino.github.io/arduino-cli/latest/installation/",
            );
            ui.separator();
            local_list(ui, kind, hw, libs);
            return actions;
        }
        if !p.searched_once && p.busy.is_none() {
            p.searched_once = true;
            actions.push(Action::Search(kind, p.query.clone()));
        }
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut p.query)
                    .hint_text("Filter your search…")
                    .desired_width(ui.available_width() - 80.0),
            );
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button("Search").clicked() {
                actions.push(Action::Search(kind, p.query.clone()));
            }
        });
        ui.horizontal(|ui| {
            ui.label("Type:");
            ui.selectable_value(&mut p.filter, Filter::All, "All");
            ui.selectable_value(&mut p.filter, Filter::Installed, "Installed");
            ui.selectable_value(&mut p.filter, Filter::Updatable, "Updatable");
            if ui.small_button("⟳ Update index").clicked() {
                actions.push(Action::UpdateIndex(kind));
            }
        });
        if let Some(b) = &p.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(b);
            });
        }
        if let Some(e) = &p.error {
            ui.colored_label(egui::Color32::from_rgb(0xda, 0x5b, 0x4a), e);
        }
        ui.separator();
        let busy = p.busy.is_some();
        let filter = p.filter;
        let Some(results) = &p.results else {
            return actions;
        };
        let items: Vec<&PackageEntry> = results
            .iter()
            .filter(|e| match filter {
                Filter::All => true,
                Filter::Installed => e.installed.is_some(),
                Filter::Updatable => e
                    .installed
                    .as_ref()
                    .is_some_and(|v| v != &e.latest && !e.latest.is_empty()),
            })
            .collect();
        ui.label(RichText::new(format!("{} results", items.len())).weak());
        let chosen = &mut p.chosen_version;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for e in items.into_iter().take(300) {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&e.name);
                        if !e.author.is_empty() {
                            ui.label(RichText::new(format!("by {}", e.author)).weak());
                        }
                    });
                    if let Some(v) = &e.installed {
                        ui.label(RichText::new(format!("{v} installed")).color(super::app::TEAL));
                    }
                    if !e.sentence.is_empty() {
                        ui.label(&e.sentence);
                    }
                    if !e.boards.is_empty() {
                        let list: Vec<&str> = e.boards.iter().take(8).map(String::as_str).collect();
                        ui.label(
                            RichText::new(format!(
                                "Boards included: {}{}",
                                list.join(", "),
                                if e.boards.len() > 8 { ", …" } else { "" }
                            ))
                            .small(),
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            let sel = chosen.entry(e.id.clone()).or_insert_with(|| e.latest.clone());
                            if !e.versions.is_empty() {
                                egui::ComboBox::from_id_salt(("ver", &e.id))
                                    .selected_text(sel.clone())
                                    .width(90.0)
                                    .show_ui(ui, |ui| {
                                        for v in &e.versions {
                                            ui.selectable_value(sel, v.clone(), v);
                                        }
                                    });
                            }
                            let label = match &e.installed {
                                Some(v) if v == sel => None,
                                Some(_) => Some("Update"),
                                None => Some("Install"),
                            };
                            if let Some(l) = label
                                && ui.button(l).clicked()
                            {
                                let ver = (!sel.is_empty()).then(|| sel.clone());
                                actions.push(Action::Install(kind, e.id.clone(), ver));
                            }
                            if e.installed.is_some() && ui.button("Remove").clicked() {
                                actions.push(Action::Uninstall(kind, e.id.clone()));
                            }
                        });
                    });
                });
            }
        });
        actions
    }

    pub fn run(&mut self, action: Action, prefs: &Prefs, data: &Path, tx: Sender<Msg>, ctx: egui::Context) {
        match action {
            Action::BoardsLoad { force } => return self.boards_load(force, prefs, data, tx, ctx),
            Action::BoardsInstall(ids, label) => return self.boards_install(ids, label, false, prefs, data, tx, ctx),
            Action::BoardsUninstall(id) => return self.boards_uninstall(id, prefs, data, tx, ctx),
            Action::BoardsCancel => {
                if let Some(j) = &self.boards.job {
                    j.cancel.store(true, Ordering::Relaxed);
                    self.boards.job.as_mut().unwrap().detail = "Cancelling…".into();
                }
                return;
            }
            _ => {}
        }
        let Some(path) = find_cli(prefs.arduino_cli.as_deref()) else {
            return;
        };
        let cli = Cli {
            path,
            additional_urls: prefs.additional_urls.clone(),
        };
        let kind = match &action {
            Action::Search(k, _) | Action::Install(k, ..) | Action::Uninstall(k, _) | Action::UpdateIndex(k) => *k,
            _ => return,
        };
        let p = self.panel(kind);
        p.busy = Some(match &action {
            Action::Search(..) => "Searching…".to_string(),
            Action::Install(_, id, _) => format!("Installing {id}…"),
            Action::Uninstall(_, id) => format!("Removing {id}…"),
            Action::UpdateIndex(_) => "Updating index…".to_string(),
            _ => String::new(),
        });
        p.error = None;
        std::thread::spawn(move || {
            let msg = match action {
                Action::Search(k, q) => {
                    let r = match k {
                        ManagerKind::Boards => cli.search_platforms(&q),
                        ManagerKind::Libraries => cli.search_libraries(&q),
                    };
                    Msg::Packages(k, r.map_err(|e| format!("{e:#}")))
                }
                Action::Install(k, id, ver) => {
                    let spec = match ver {
                        Some(v) => format!("{id}@{v}"),
                        None => id,
                    };
                    let group = if k == ManagerKind::Boards { "core" } else { "lib" };
                    if k == ManagerKind::Boards {
                        let _ = cli.run(&["core", "update-index"]);
                    }
                    Msg::CliOpDone(k, cli.run(&[group, "install", &spec]).map_err(|e| format!("{e:#}")))
                }
                Action::Uninstall(k, id) => {
                    let group = if k == ManagerKind::Boards { "core" } else { "lib" };
                    Msg::CliOpDone(k, cli.run(&[group, "uninstall", &id]).map_err(|e| format!("{e:#}")))
                }
                Action::UpdateIndex(k) => {
                    let group = if k == ManagerKind::Boards { "core" } else { "lib" };
                    Msg::CliOpDone(k, cli.run(&[group, "update-index"]).map_err(|e| format!("{e:#}")))
                }
                _ => return,
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }
}

// ---------------------------------------------------------------- boards

impl ManagerState {
    pub fn board_job(&self) -> Option<&BoardJob> {
        self.boards.job.as_ref()
    }

    pub fn handle_board_msg(&mut self, m: BoardMsg) -> Option<String> {
        let b = &mut self.boards;
        match m {
            BoardMsg::Index(r) => {
                b.loading = false;
                match r {
                    Ok(d) => {
                        b.data = Some(d);
                        b.error = None;
                    }
                    Err(e) => b.error = Some(e),
                }
            }
            BoardMsg::Step { step, steps, name } => {
                if let Some(j) = &mut b.job {
                    j.step = step;
                    j.steps = steps;
                    j.file_fraction = 0.0;
                    j.detail = name;
                }
            }
            BoardMsg::Progress(Progress::Message(m)) => {
                if let Some(j) = &mut b.job {
                    j.detail = m.clone();
                }
                return Some(m);
            }
            BoardMsg::Progress(Progress::Download { file, done, total }) => {
                if let Some(j) = &mut b.job {
                    j.file_fraction = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                    j.detail = format!(
                        "Downloading {file}: {} of {}",
                        human_size(done),
                        human_size(total.max(done))
                    );
                }
            }
            BoardMsg::Changed => {}
            BoardMsg::Done { .. } => {
                b.job = None;
                // Reload so sizes and installed state are fresh.
                b.requested = false;
            }
        }
        None
    }

    /// Install every official Arduino platform that is not installed yet
    /// (AVR first, so the classic boards are ready within a minute).
    pub fn start_first_run_install(&mut self, prefs: &Prefs, data: &Path, tx: Sender<Msg>, ctx: egui::Context) {
        if self.boards.job.is_some() {
            return;
        }
        self.boards_install(
            vec![("@all-arduino".to_string(), None)],
            "Installing Arduino boards".into(),
            true,
            prefs,
            data,
            tx,
            ctx,
        );
    }

    fn boards_load(&mut self, force: bool, prefs: &Prefs, data: &Path, tx: Sender<Msg>, ctx: egui::Context) {
        if self.boards.loading {
            return;
        }
        self.boards.loading = true;
        self.boards.requested = true;
        self.boards.error = None;
        let pm = PackageManager::new(data, &prefs.additional_urls);
        std::thread::spawn(move || {
            let progress = progress_fn(&tx, &ctx);
            let r = (|| -> anyhow::Result<BoardIndex> {
                if force {
                    pm.update_index(&progress)?;
                }
                let index = pm.index(&progress)?;
                Ok(board_index(&pm, index))
            })();
            let _ = tx.send(Msg::Board(BoardMsg::Index(r.map_err(|e| format!("{e:#}")))));
            ctx.request_repaint();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn boards_install(
        &mut self,
        ids: Vec<(String, Option<String>)>,
        label: String,
        auto: bool,
        prefs: &Prefs,
        data: &Path,
        tx: Sender<Msg>,
        ctx: egui::Context,
    ) {
        if self.boards.job.is_some() {
            return;
        }
        let pm = PackageManager::new(data, &prefs.additional_urls);
        self.boards.job = Some(BoardJob {
            label: label.clone(),
            detail: "Preparing…".into(),
            step: 0,
            steps: 1,
            file_fraction: 0.0,
            auto,
            cancel: pm.cancel.clone(),
        });
        std::thread::spawn(move || {
            let progress = progress_fn(&tx, &ctx);
            let send = |m: BoardMsg| {
                let _ = tx.send(Msg::Board(m));
                ctx.request_repaint();
            };
            let result = (|| -> Result<String, String> {
                let idx = pm.index(&progress).map_err(|e| format!("{e:#}"))?;
                let mut list: Vec<(String, Option<String>)> = Vec::new();
                for (id, ver) in ids {
                    if id == "@all-arduino" {
                        let mut all: Vec<String> = packages::official_arduino_platforms(&idx)
                            .into_iter()
                            .map(|p| p.id)
                            .filter(|id| {
                                let (v, a) = id.split_once(':').unwrap_or_default();
                                pm.installed_versions(v, a).is_empty()
                            })
                            .collect();
                        // The classic boards first.
                        all.sort_by_key(|id| id != packages::FIRST_RUN_PLATFORM);
                        list.extend(all.into_iter().map(|id| (id, None)));
                    } else {
                        list.push((id, ver));
                    }
                }
                let steps = list.len();
                let mut ok = 0;
                let mut failed = Vec::new();
                for (step, (id, ver)) in list.into_iter().enumerate() {
                    if pm.cancel.load(Ordering::Relaxed) {
                        return Err("Installation cancelled.".into());
                    }
                    let name = packages::find_release(
                        &idx,
                        id.split(':').next().unwrap_or(""),
                        id.split(':').nth(1).unwrap_or(""),
                        None,
                    )
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|_| id.clone());
                    send(BoardMsg::Step {
                        step,
                        steps,
                        name: format!("[{}/{steps}] {name}", step + 1),
                    });
                    match pm.install(&idx, &id, ver.as_deref(), &progress) {
                        Ok(_) => {
                            ok += 1;
                            send(BoardMsg::Changed);
                        }
                        Err(e) if pm.cancel.load(Ordering::Relaxed) => {
                            let _ = e;
                            return Err("Installation cancelled.".into());
                        }
                        Err(e) => failed.push(format!("{id}: {e:#}")),
                    }
                }
                if failed.is_empty() {
                    Ok(match ok {
                        0 => "Everything is already installed.".to_string(),
                        1 => "1 platform installed.".to_string(),
                        n => format!("{n} platforms installed."),
                    })
                } else {
                    Err(format!("Some platforms could not be installed:\n{}", failed.join("\n")))
                }
            })();
            send(BoardMsg::Done { auto, result });
        });
    }

    fn boards_uninstall(&mut self, id: String, prefs: &Prefs, data: &Path, tx: Sender<Msg>, ctx: egui::Context) {
        if self.boards.job.is_some() {
            return;
        }
        let pm = PackageManager::new(data, &prefs.additional_urls);
        let index = self.boards.data.as_ref().map(|d| d.index.clone());
        self.boards.job = Some(BoardJob {
            label: format!("Removing {id}"),
            detail: String::new(),
            step: 0,
            steps: 1,
            file_fraction: 0.0,
            auto: false,
            cancel: pm.cancel.clone(),
        });
        std::thread::spawn(move || {
            let progress = progress_fn(&tx, &ctx);
            let r = pm
                .uninstall(index.as_deref(), &id, &progress)
                .map(|_| format!("{id} removed."))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Board(BoardMsg::Changed));
            let _ = tx.send(Msg::Board(BoardMsg::Done { auto: false, result: r }));
            ctx.request_repaint();
        });
    }

    fn boards_ui(&mut self, ui: &mut Ui, hw: &Hardware, libs: &LibraryIndex, data: &Path) -> Vec<Action> {
        let mut actions = Vec::new();
        let b = &mut self.boards;
        ui.heading("Boards Manager");
        if !b.requested && !b.loading {
            actions.push(Action::BoardsLoad { force: false });
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut b.query)
                    .hint_text("Filter your search…")
                    .desired_width(ui.available_width()),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Type:");
            ui.selectable_value(&mut b.filter, Filter::All, "All");
            ui.selectable_value(&mut b.filter, Filter::Installed, "Installed");
            ui.selectable_value(&mut b.filter, Filter::Updatable, "Updatable");
            if ui
                .add_enabled(
                    !b.loading && b.job.is_none(),
                    egui::Button::new("⟳ Update index").small(),
                )
                .clicked()
            {
                actions.push(Action::BoardsLoad { force: true });
            }
        });
        if let Some(j) = &b.job {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.strong(&j.label);
                });
                ui.add(egui::ProgressBar::new(j.fraction()).show_percentage());
                ui.label(RichText::new(&j.detail).small().weak());
                if ui.button("Cancel").clicked() {
                    actions.push(Action::BoardsCancel);
                }
            });
        }
        if b.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading the board index…");
            });
        }
        if let Some(e) = &b.error {
            ui.colored_label(egui::Color32::from_rgb(0xda, 0x5b, 0x4a), e);
            if ui.button("Retry").clicked() {
                actions.push(Action::BoardsLoad { force: true });
            }
        }
        let busy = b.job.is_some();
        let Some(d) = &b.data else {
            if !b.loading {
                ui.separator();
                local_list(ui, ManagerKind::Boards, hw, libs);
            }
            return actions;
        };
        if !d.missing_official.is_empty() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong("All official Arduino boards");
                ui.label(format!(
                    "{} platforms are not installed yet (about {} to download).",
                    d.missing_official.len(),
                    human_size(d.missing_size)
                ));
                if ui
                    .add_enabled(!busy, egui::Button::new("Install all Arduino boards"))
                    .clicked()
                {
                    actions.push(Action::BoardsInstall(
                        vec![("@all-arduino".into(), None)],
                        "Installing all Arduino boards".into(),
                    ));
                }
            });
        }
        ui.separator();
        let q = b.query.to_lowercase();
        let managed_root = data.join("packages");
        let items: Vec<(&PlatformInfo, Option<&crate::core::platform::Platform>)> = d
            .infos
            .iter()
            .map(|p| (p, hw.platform(&p.vendor, &p.arch)))
            .filter(|(p, inst)| match b.filter {
                Filter::All => !p.deprecated || inst.is_some(),
                Filter::Installed => inst.is_some(),
                Filter::Updatable => inst.is_some_and(|i| {
                    crate::core::platform::cmp_versions(p.latest(), &i.version) == std::cmp::Ordering::Greater
                }),
            })
            .filter(|(p, _)| {
                q.is_empty()
                    || p.name.to_lowercase().contains(&q)
                    || p.id.contains(&q)
                    || p.boards.iter().any(|x| x.to_lowercase().contains(&q))
            })
            .collect();
        ui.label(RichText::new(format!("{} platforms", items.len())).weak());
        let chosen = &mut b.chosen_version;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (p, inst) in items.into_iter().take(400) {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&p.name);
                        ui.label(RichText::new(format!("by {}", p.maintainer)).weak());
                    });
                    ui.label(RichText::new(&p.id).small().weak());
                    if let Some(i) = inst {
                        ui.label(RichText::new(format!("{} installed", i.version)).color(super::app::TEAL));
                    }
                    if !p.boards.is_empty() {
                        let list: Vec<&str> = p.boards.iter().take(8).map(String::as_str).collect();
                        ui.label(
                            RichText::new(format!(
                                "Boards included: {}{}",
                                list.join(", "),
                                if p.boards.len() > 8 { ", …" } else { "" }
                            ))
                            .small(),
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            let sel = chosen.entry(p.id.clone()).or_insert_with(|| p.latest().to_string());
                            egui::ComboBox::from_id_salt(("bver", &p.id))
                                .selected_text(sel.clone())
                                .width(110.0)
                                .show_ui(ui, |ui| {
                                    for v in &p.versions {
                                        ui.selectable_value(sel, v.clone(), v);
                                    }
                                });
                            let label = match inst {
                                Some(i) if &i.version == sel => None,
                                Some(_) => Some("Update"),
                                None => Some("Install"),
                            };
                            if let Some(l) = label
                                && ui.button(l).clicked()
                            {
                                actions.push(Action::BoardsInstall(
                                    vec![(p.id.clone(), Some(sel.clone()))],
                                    format!("Installing {}", p.name),
                                ));
                            }
                            if inst.is_some_and(|i| i.path.starts_with(&managed_root)) && ui.button("Remove").clicked()
                            {
                                actions.push(Action::BoardsUninstall(p.id.clone()));
                            }
                        });
                    });
                });
            }
        });
        actions
    }
}

fn progress_fn(tx: &Sender<Msg>, ctx: &egui::Context) -> ProgressFn {
    let tx = tx.clone();
    let ctx = ctx.clone();
    Arc::new(move |p| {
        let _ = tx.send(Msg::Board(BoardMsg::Progress(p)));
        ctx.request_repaint();
    })
}

fn board_index(pm: &PackageManager, index: Index) -> BoardIndex {
    let infos = packages::platforms(&index);
    let missing: Vec<&PlatformInfo> = infos
        .iter()
        .filter(|p| p.vendor == "arduino" && !p.deprecated && pm.installed_versions(&p.vendor, &p.arch).is_empty())
        .collect();
    let rels: Vec<(&str, &packages::PlatformRelease)> = missing
        .iter()
        .filter_map(|p| {
            packages::find_release(&index, &p.vendor, &p.arch, None)
                .ok()
                .map(|r| (p.vendor.as_str(), r))
        })
        .collect();
    let missing_size = pm.download_size(&index, &rels);
    let missing_official = missing.iter().map(|p| p.id.clone()).collect();
    BoardIndex {
        index: Arc::new(index),
        infos,
        missing_official,
        missing_size,
    }
}

fn local_list(ui: &mut Ui, kind: ManagerKind, hw: &Hardware, libs: &LibraryIndex) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match kind {
            ManagerKind::Boards => {
                for p in &hw.platforms {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.strong(&p.name);
                        ui.label(RichText::new(format!("{}  {} installed", p.id(), p.version)).color(super::app::TEAL));
                        ui.label(RichText::new(p.path.display().to_string()).weak().small());
                        ui.label(format!("{} boards", p.boards.iter().filter(|b| !b.hidden).count()));
                    });
                }
                if hw.platforms.is_empty() {
                    ui.label("No platforms installed.");
                }
            }
            ManagerKind::Libraries => {
                for l in &libs.libs {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.strong(&l.name);
                            if !l.author.is_empty() {
                                ui.label(RichText::new(format!("by {}", l.author)).weak());
                            }
                        });
                        if !l.version.is_empty() {
                            ui.label(RichText::new(format!("{} installed", l.version)).color(super::app::TEAL));
                        }
                        if !l.sentence.is_empty() {
                            ui.label(&l.sentence);
                        }
                    });
                }
                if libs.libs.is_empty() {
                    ui.label("No libraries installed.");
                }
            }
        });
}
