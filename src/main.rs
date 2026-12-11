#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod cli;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::run(&args) {
        std::process::exit(code);
    }
    let open = args.first().map(std::path::PathBuf::from);
    if let Err(e) = better_arduino_ide::ui::run(open) {
        eprintln!("Failed to start the IDE: {e}");
        std::process::exit(1);
    }
}
