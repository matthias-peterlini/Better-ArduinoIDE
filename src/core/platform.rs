//! Discovery of installed hardware platforms, boards and tools.

use super::props::Props;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// Fully Qualified Board Name: `vendor:arch:board[:menu=option,...]`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub struct Fqbn {
    pub vendor: String,
    pub arch: String,
    pub board: String,
    pub options: Vec<(String, String)>,
}

impl Fqbn {
    pub fn parse(s: &str) -> Option<Fqbn> {
        let mut parts = s.trim().splitn(4, ':');
        let vendor = parts.next()?.to_string();
        let arch = parts.next()?.to_string();
        let board = parts.next()?.to_string();
        if vendor.is_empty() || arch.is_empty() || board.is_empty() {
            return None;
        }
        let mut options = Vec::new();
        if let Some(opts) = parts.next() {
            for kv in opts.split(',').filter(|s| !s.is_empty()) {
                let (k, v) = kv.split_once('=')?;
                options.push((k.to_string(), v.to_string()));
            }
        }
        Some(Fqbn {
            vendor,
            arch,
            board,
            options,
        })
    }

    /// `vendor:arch:board` without options.
    pub fn base(&self) -> String {
        format!("{}:{}:{}", self.vendor, self.arch, self.board)
    }

    pub fn option(&self, menu: &str) -> Option<&str> {
        self.options.iter().find(|(k, _)| k == menu).map(|(_, v)| v.as_str())
    }

    pub fn set_option(&mut self, menu: &str, value: &str) {
        if let Some(o) = self.options.iter_mut().find(|(k, _)| k == menu) {
            o.1 = value.to_string();
        } else {
            self.options.push((menu.to_string(), value.to_string()));
        }
    }
}

impl std::fmt::Display for Fqbn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.base())?;
        if !self.options.is_empty() {
            let opts: Vec<String> = self.options.iter().map(|(k, v)| format!("{k}={v}")).collect();
            write!(f, ":{}", opts.join(","))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct BoardMenu {
    pub id: String,
    pub label: String,
    /// (option id, option label)
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub fqbn: String,
    pub menus: Vec<BoardMenu>,
    pub vid_pid: Vec<(u16, u16)>,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct Platform {
    pub vendor: String,
    pub arch: String,
    pub name: String,
    pub version: String,
    pub path: PathBuf,
    /// `platform.txt` + `platform.local.txt`.
    pub props: Props,
    /// Raw `boards.txt` + `boards.local.txt`.
    pub boards_props: Props,
    pub programmers: Props,
    pub boards: Vec<Board>,
}

#[derive(Clone, Debug)]
pub struct Tool {
    pub vendor: String,
    pub name: String,
    pub version: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct Hardware {
    pub platforms: Vec<Platform>,
    pub tools: Vec<Tool>,
}

/// Compare dotted versions numerically (`1.8.10` > `1.8.9`).
pub fn cmp_versions(a: &str, b: &str) -> Ordering {
    let pa: Vec<&str> = a.split(['.', '-', '+']).collect();
    let pb: Vec<&str> = b.split(['.', '-', '+']).collect();
    for i in 0..pa.len().max(pb.len()) {
        let x = pa.get(i).copied().unwrap_or("0");
        let y = pb.get(i).copied().unwrap_or("0");
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

fn subdirs(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn latest_version_dir(p: &Path) -> Option<PathBuf> {
    subdirs(p)
        .into_iter()
        .max_by(|a, b| cmp_versions(&file_name(a), &file_name(b)))
}

impl Platform {
    pub fn load(vendor: &str, arch: &str, path: &Path) -> Option<Platform> {
        if !path.join("boards.txt").is_file() && !path.join("platform.txt").is_file() {
            return None;
        }
        let mut props = Props::load_or_empty(&path.join("platform.txt"));
        props.merge(&Props::load_or_empty(&path.join("platform.local.txt")));
        let mut boards_props = Props::load_or_empty(&path.join("boards.txt"));
        boards_props.merge(&Props::load_or_empty(&path.join("boards.local.txt")));
        let programmers = Props::load_or_empty(&path.join("programmers.txt"));
        let version = props
            .get("version")
            .map(str::to_string)
            .unwrap_or_else(|| file_name(path));
        let name = props
            .get("name")
            .map(str::to_string)
            .unwrap_or_else(|| format!("{vendor}:{arch}"));
        let boards = parse_boards(vendor, arch, &boards_props);
        Some(Platform {
            vendor: vendor.into(),
            arch: arch.into(),
            name,
            version,
            path: path.to_path_buf(),
            props,
            boards_props,
            programmers,
            boards,
        })
    }

    pub fn id(&self) -> String {
        format!("{}:{}", self.vendor, self.arch)
    }

    pub fn board(&self, id: &str) -> Option<&Board> {
        self.boards.iter().find(|b| b.id == id)
    }

    /// Board properties with menu selections from the FQBN applied.
    /// Menus without explicit selection use their first option.
    pub fn board_props(&self, fqbn: &Fqbn) -> Option<Props> {
        let board = self.board(&fqbn.board)?;
        let raw = self.boards_props.subtree(&board.id);
        let mut out = Props::new();
        for (k, v) in raw.iter() {
            if !k.starts_with("menu.") {
                out.set(k, v);
            }
        }
        for menu in &board.menus {
            let selected = fqbn
                .option(&menu.id)
                .filter(|o| menu.options.iter().any(|(id, _)| id == o))
                .map(str::to_string)
                .or_else(|| menu.options.first().map(|(id, _)| id.clone()));
            if let Some(sel) = selected {
                let sub = raw.subtree(&format!("menu.{}.{}", menu.id, sel));
                out.merge(&sub);
            }
        }
        Some(out)
    }

    /// Programmer list as (id, name).
    pub fn programmer_list(&self) -> Vec<(String, String)> {
        self.programmers
            .first_level_keys()
            .into_iter()
            .filter_map(|id| {
                let name = self.programmers.get(&format!("{id}.name"))?.to_string();
                Some((id, name))
            })
            .collect()
    }
}

fn parse_hex(s: &str) -> Option<u16> {
    u16::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

fn parse_boards(vendor: &str, arch: &str, p: &Props) -> Vec<Board> {
    let menu_labels = p.subtree("menu");
    let mut boards = Vec::new();
    for id in p.first_level_keys() {
        if id == "menu" {
            continue;
        }
        let bp = p.subtree(&id);
        let Some(name) = bp.get("name") else { continue };
        let mut menus: Vec<BoardMenu> = Vec::new();
        // Keep the order in which menus are declared in `menu.*`.
        let mut menu_ids: Vec<String> = menu_labels.first_level_keys();
        for (k, _) in bp.iter_ordered() {
            if let Some(rest) = k.strip_prefix("menu.") {
                let mid = rest.split('.').next().unwrap_or("");
                if !menu_ids.iter().any(|m| m == mid) {
                    menu_ids.push(mid.to_string());
                }
            }
        }
        for mid in menu_ids {
            let sub = bp.subtree(&format!("menu.{mid}"));
            let mut options = Vec::new();
            for (k, v) in sub.iter_ordered() {
                if !k.contains('.') {
                    options.push((k.to_string(), v.to_string()));
                }
            }
            if options.is_empty() {
                continue;
            }
            if let Some(def) = bp
                .get(&format!("menu.{mid}.default"))
                .or(bp.get(&format!("default.{mid}")))
                && let Some(pos) = options.iter().position(|(o, _)| o == def)
            {
                let o = options.remove(pos);
                options.insert(0, o);
            }
            menus.push(BoardMenu {
                label: menu_labels.get(&mid).unwrap_or(&mid).to_string(),
                id: mid,
                options,
            });
        }
        let mut vid_pid = Vec::new();
        for i in 0..32 {
            let (Some(v), Some(pid)) = (bp.get(&format!("vid.{i}")), bp.get(&format!("pid.{i}"))) else {
                continue;
            };
            if let (Some(v), Some(pid)) = (parse_hex(v), parse_hex(pid)) {
                vid_pid.push((v, pid));
            }
        }
        boards.push(Board {
            fqbn: format!("{vendor}:{arch}:{id}"),
            name: name.to_string(),
            hidden: bp.get("hide").is_some(),
            id,
            menus,
            vid_pid,
        });
    }
    boards.sort_by_key(|b| b.name.to_lowercase());
    boards
}

/// Standard folders used by the IDE.
#[derive(Clone, Debug)]
pub struct Dirs {
    /// `~/.arduino15` equivalent (packages installed by Boards Manager).
    pub data: PathBuf,
    /// `~/Arduino` (sketches, libraries/, hardware/).
    pub sketchbook: PathBuf,
    /// Extra hardware roots (e.g. `/usr/share/arduino/hardware`).
    pub extra_hardware: Vec<PathBuf>,
    /// Extra library roots (e.g. `/usr/share/arduino/libraries`).
    pub extra_libraries: Vec<PathBuf>,
}

impl Dirs {
    pub fn detect() -> Dirs {
        let home = directories::BaseDirs::new()
            .map(|b| b.home_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let data = if cfg!(target_os = "windows") {
            directories::BaseDirs::new()
                .map(|b| b.data_local_dir().join("Arduino15"))
                .unwrap_or_else(|| home.join("AppData/Local/Arduino15"))
        } else if cfg!(target_os = "macos") {
            home.join("Library/Arduino15")
        } else {
            home.join(".arduino15")
        };
        let sketchbook = if cfg!(target_os = "linux") {
            home.join("Arduino")
        } else {
            directories::UserDirs::new()
                .and_then(|u| u.document_dir().map(|d| d.join("Arduino")))
                .unwrap_or_else(|| home.join("Arduino"))
        };
        let mut extra_hardware = Vec::new();
        let mut extra_libraries = Vec::new();
        for root in ["/usr/share/arduino", "/usr/local/share/arduino"] {
            let root = Path::new(root);
            if root.join("hardware").is_dir() {
                extra_hardware.push(root.join("hardware"));
            }
            if root.join("libraries").is_dir() {
                extra_libraries.push(root.join("libraries"));
            }
        }
        Dirs {
            data,
            sketchbook,
            extra_hardware,
            extra_libraries,
        }
    }
}

impl Hardware {
    /// Scan all known hardware folders. Earlier sources win on conflicts:
    /// sketchbook/hardware, then Boards Manager packages, then system folders.
    pub fn scan(dirs: &Dirs) -> Hardware {
        let mut hw = Hardware::default();
        let add = |hw: &mut Hardware, p: Platform| {
            if !hw.platforms.iter().any(|x| x.vendor == p.vendor && x.arch == p.arch) {
                hw.platforms.push(p);
            }
        };
        // 1. sketchbook/hardware/<vendor>/<arch>
        let mut roots = vec![dirs.sketchbook.join("hardware")];
        // 2. packages/<vendor>/hardware/<arch>/<version>
        for vendor_dir in subdirs(&dirs.data.join("packages")) {
            let vendor = file_name(&vendor_dir);
            for arch_dir in subdirs(&vendor_dir.join("hardware")) {
                if let Some(ver) = latest_version_dir(&arch_dir)
                    && let Some(p) = Platform::load(&vendor, &file_name(&arch_dir), &ver)
                {
                    add(&mut hw, p);
                }
            }
            for tool_dir in subdirs(&vendor_dir.join("tools")) {
                for ver in subdirs(&tool_dir) {
                    hw.tools.push(Tool {
                        vendor: vendor.clone(),
                        name: file_name(&tool_dir),
                        version: file_name(&ver),
                        path: ver,
                    });
                }
            }
        }
        roots.extend(dirs.extra_hardware.iter().cloned());
        for (i, root) in roots.iter().enumerate() {
            for vendor_dir in subdirs(root) {
                let vendor = file_name(&vendor_dir);
                if vendor == "tools" {
                    continue;
                }
                for arch_dir in subdirs(&vendor_dir) {
                    if let Some(p) = Platform::load(&vendor, &file_name(&arch_dir), &arch_dir) {
                        if i == 0 {
                            // sketchbook platforms override everything
                            hw.platforms.retain(|x| !(x.vendor == p.vendor && x.arch == p.arch));
                        }
                        add(&mut hw, p);
                    }
                }
            }
        }
        hw.platforms.sort_by_key(|p| p.name.to_lowercase());
        hw
    }

    pub fn platform(&self, vendor: &str, arch: &str) -> Option<&Platform> {
        self.platforms.iter().find(|p| p.vendor == vendor && p.arch == arch)
    }

    pub fn find_board(&self, fqbn: &Fqbn) -> Option<(&Platform, &Board)> {
        let p = self.platform(&fqbn.vendor, &fqbn.arch)?;
        Some((p, p.board(&fqbn.board)?))
    }

    pub fn all_boards(&self) -> impl Iterator<Item = (&Platform, &Board)> {
        self.platforms
            .iter()
            .flat_map(|p| p.boards.iter().filter(|b| !b.hidden).map(move |b| (p, b)))
    }

    /// Find boards matching a USB VID/PID.
    pub fn boards_for_usb(&self, vid: u16, pid: u16) -> Vec<(&Platform, &Board)> {
        self.all_boards()
            .filter(|(_, b)| b.vid_pid.contains(&(vid, pid)))
            .collect()
    }

    /// `runtime.tools.*` properties for all installed tools.
    pub fn tool_props(&self, preferred_vendor: &str) -> Props {
        let mut p = Props::new();
        let mut tools: Vec<&Tool> = self.tools.iter().collect();
        // Lowest priority first, so that later inserts override.
        tools.sort_by(|a, b| {
            (a.vendor == preferred_vendor)
                .cmp(&(b.vendor == preferred_vendor))
                .then_with(|| cmp_versions(&a.version, &b.version))
        });
        for t in tools {
            let path = t.path.to_string_lossy().into_owned();
            p.set(format!("runtime.tools.{}.path", t.name), path.clone());
            p.set(format!("runtime.tools.{}-{}.path", t.name, t.version), path);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fqbn_roundtrip() {
        let f = Fqbn::parse("arduino:avr:mega:cpu=atmega2560").unwrap();
        assert_eq!(f.board, "mega");
        assert_eq!(f.option("cpu"), Some("atmega2560"));
        assert_eq!(f.to_string(), "arduino:avr:mega:cpu=atmega2560");
        assert!(Fqbn::parse("arduino:avr").is_none());
    }

    #[test]
    fn versions() {
        assert_eq!(cmp_versions("1.8.10", "1.8.9"), Ordering::Greater);
        assert_eq!(cmp_versions("1.8", "1.8.0"), Ordering::Equal);
    }

    #[test]
    fn boards_and_menus() {
        let p = Props::parse(
            "menu.cpu=Processor\n\
             mega.name=Mega\nmega.build.mcu=x\nmega.vid.0=0x2341\nmega.pid.0=0x0042\n\
             mega.menu.cpu.atmega2560=ATmega2560\nmega.menu.cpu.atmega2560.build.mcu=atmega2560\n\
             mega.menu.cpu.atmega1280=ATmega1280\nmega.menu.cpu.atmega1280.build.mcu=atmega1280\n\
             uno.name=Uno\n",
        );
        let boards = parse_boards("arduino", "avr", &p);
        assert_eq!(boards.len(), 2);
        let mega = boards.iter().find(|b| b.id == "mega").unwrap();
        assert_eq!(mega.menus.len(), 1);
        assert_eq!(mega.menus[0].label, "Processor");
        assert_eq!(mega.vid_pid, vec![(0x2341, 0x0042)]);
        let plat = Platform {
            vendor: "arduino".into(),
            arch: "avr".into(),
            name: "AVR".into(),
            version: "1".into(),
            path: PathBuf::new(),
            props: Props::new(),
            boards_props: p,
            programmers: Props::new(),
            boards,
        };
        let bp = plat
            .board_props(&Fqbn::parse("arduino:avr:mega:cpu=atmega2560").unwrap())
            .unwrap();
        assert_eq!(bp.get("build.mcu"), Some("atmega2560"));
    }
}
