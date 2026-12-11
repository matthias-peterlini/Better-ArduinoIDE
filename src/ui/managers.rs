//! Boards Manager and Library Manager panels.
//!
//! Downloads are delegated to `arduino-cli` (when available); everything
//! already installed is detected natively and shown even without it.

use super::app::Msg;
use crate::core::cli_backend::{Cli, PackageEntry, find_cli};
use crate::core::library::LibraryIndex;
use crate::core::platform::Hardware;
use crate::core::prefs::Prefs;
use crossbeam_channel::Sender;
use egui::{RichText, Ui};
use std::collections::HashMap;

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

#[derive(Default)]
pub struct ManagerState {
    panels: HashMap<ManagerKind, PanelState>,
}

pub enum Action {
    Search(ManagerKind, String),
    Install(ManagerKind, String, Option<String>),
    Uninstall(ManagerKind, String),
    UpdateIndex(ManagerKind),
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
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let cli = find_cli(prefs.arduino_cli.as_deref());
        let p = self.panel(kind);
        ui.heading(match kind {
            ManagerKind::Boards => "Boards Manager",
            ManagerKind::Libraries => "Library Manager",
        });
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

    pub fn run(&mut self, action: Action, prefs: &Prefs, tx: Sender<Msg>, ctx: egui::Context) {
        let Some(path) = find_cli(prefs.arduino_cli.as_deref()) else {
            return;
        };
        let cli = Cli {
            path,
            additional_urls: prefs.additional_urls.clone(),
        };
        let kind = match &action {
            Action::Search(k, _) | Action::Install(k, ..) | Action::Uninstall(k, _) | Action::UpdateIndex(k) => *k,
        };
        let p = self.panel(kind);
        p.busy = Some(match &action {
            Action::Search(..) => "Searching…".to_string(),
            Action::Install(_, id, _) => format!("Installing {id}…"),
            Action::Uninstall(_, id) => format!("Removing {id}…"),
            Action::UpdateIndex(_) => "Updating index…".to_string(),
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
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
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
