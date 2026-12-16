//! Platform-independent IDE core: no GUI code lives here.

pub mod builder;
pub mod cli_backend;
pub mod examples;
pub mod format;
pub mod library;
pub mod packages;
pub mod platform;
pub mod ports;
pub mod prefs;
pub mod props;
pub mod sketch;
pub mod uploader;

/// A [`std::process::Command`] for the external tools (compilers, upload
/// tools, arduino-cli, clang-format). On Windows the GUI has no console, so
/// each console program would otherwise pop up its own terminal window:
/// `CREATE_NO_WINDOW` runs it hidden, and the programs it starts inherit
/// that hidden console. Output is still captured through pipes.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}
