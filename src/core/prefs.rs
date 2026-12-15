//! User preferences, persisted as JSON in the platform config folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    pub font_size: f32,
    pub dark_mode: bool,
    pub verbose_compile: bool,
    pub verbose_upload: bool,
    /// none | default | more | all
    pub warnings: String,
    pub verify_upload: bool,
    pub save_before_build: bool,
    pub tab_size: usize,
    pub jobs: usize,
    pub sketchbook: Option<PathBuf>,
    pub arduino_cli: Option<PathBuf>,
    pub recent: Vec<PathBuf>,
    pub last_sketch: Option<PathBuf>,
    pub fqbn: Option<String>,
    pub port: Option<String>,
    pub programmer: Option<String>,
    pub baud: u32,
    /// "" | "\n" | "\r" | "\r\n"
    pub line_ending: String,
    pub monitor_timestamps: bool,
    pub plotter_points: usize,
    pub additional_urls: Vec<String>,
    /// Install every official Arduino platform on first start.
    pub auto_install_boards: bool,
    /// Set once the first-start installation has completed.
    pub boards_auto_installed: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            font_size: 14.0,
            dark_mode: false,
            verbose_compile: false,
            verbose_upload: false,
            warnings: "default".into(),
            verify_upload: true,
            save_before_build: false,
            tab_size: 2,
            jobs: 0,
            sketchbook: None,
            arduino_cli: None,
            recent: Vec::new(),
            last_sketch: None,
            fqbn: None,
            port: None,
            programmer: None,
            baud: 9600,
            line_ending: "\n".into(),
            monitor_timestamps: false,
            plotter_points: 500,
            additional_urls: Vec::new(),
            auto_install_boards: true,
            boards_auto_installed: false,
        }
    }
}

impl Prefs {
    pub fn path() -> PathBuf {
        directories::ProjectDirs::from("", "", "better-arduino-ide")
            .map(|p| p.config_dir().join("preferences.json"))
            .unwrap_or_else(|| PathBuf::from("better-arduino-ide-preferences.json"))
    }

    pub fn load() -> Prefs {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let p = Self::path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(p, serde_json::to_string_pretty(self).unwrap_or_default())
    }

    pub fn push_recent(&mut self, p: PathBuf) {
        self.recent.retain(|x| x != &p);
        self.recent.insert(0, p);
        self.recent.truncate(10);
    }

    pub fn effective_jobs(&self) -> usize {
        if self.jobs > 0 {
            self.jobs
        } else {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_defaults() {
        let p: Prefs = serde_json::from_str("{\"font_size\": 18.0}").unwrap();
        assert_eq!(p.font_size, 18.0);
        assert_eq!(p.baud, 9600);
        let mut p = Prefs::default();
        for i in 0..15 {
            p.push_recent(PathBuf::from(format!("/s{i}")));
        }
        p.push_recent(PathBuf::from("/s3"));
        assert_eq!(p.recent.len(), 10);
        assert_eq!(p.recent[0], PathBuf::from("/s3"));
    }
}
