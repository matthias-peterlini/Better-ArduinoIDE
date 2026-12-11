//! Upload, upload-using-programmer and burn-bootloader actions, driven by
//! the platform's `tools.*` recipes.

use super::builder::{LogKind, Logger, run_streaming};
use super::platform::Hardware;
use super::ports::list_ports;
use super::props::Props;
use anyhow::{Context, Result, anyhow, bail};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadAction {
    Upload,
    UploadUsingProgrammer,
    BurnBootloader,
}

pub struct UploadRequest {
    pub action: UploadAction,
    pub port: Option<String>,
    pub programmer: Option<String>,
    pub verify: bool,
    pub verbose: bool,
    pub cancel: Arc<AtomicBool>,
}

/// Merge `tools.<tool>.*` into `props`, resolving `vendor:tool` references.
fn apply_tool(props: &mut Props, hw: &Hardware, tool_ref: &str, arch: &str) -> Result<()> {
    let (vendor, tool) = match tool_ref.split_once(':') {
        Some((v, t)) => (Some(v), t),
        None => (None, tool_ref),
    };
    let tool_props = match vendor {
        Some(v) => hw
            .platform(v, arch)
            .ok_or_else(|| anyhow!("platform {v}:{arch} for tool {tool} not installed"))?
            .props
            .subtree(&format!("tools.{tool}")),
        None => props.subtree(&format!("tools.{tool}")),
    };
    if tool_props.is_empty() {
        bail!("upload tool '{tool}' is not defined by the platform");
    }
    props.merge(&tool_props);
    Ok(())
}

fn set_params(props: &mut Props, action: &str, verbose: bool, verify: bool) {
    let v = if verbose {
        props.get(&format!("{action}.params.verbose"))
    } else {
        props.get(&format!("{action}.params.quiet"))
    }
    .unwrap_or("")
    .to_string();
    props.set(format!("{action}.verbose"), v);
    let ver = if verify {
        props.get(&format!("{action}.params.verify")).unwrap_or("").to_string()
    } else {
        props
            .get(&format!("{action}.params.noverify"))
            .unwrap_or("")
            .to_string()
    };
    props.set(format!("{action}.verify"), ver);
}

fn set_port(props: &mut Props, port: &str) {
    props.set("serial.port", port);
    props.set("serial.port.file", port.rsplit('/').next().unwrap_or(port));
    props.set("upload.port.address", port);
    props.set("upload.port.protocol", "serial");
    props.set("upload.port.label", port);
}

/// The 1200bps-touch reset used by native-USB boards (Leonardo, Zero, …).
fn touch_1200bps(port: &str, logger: &Logger) {
    logger(LogKind::Info, &format!("Performing 1200-bps touch reset on {port}"));
    if let Ok(mut p) = serialport::new(port, 1200).timeout(Duration::from_millis(100)).open() {
        let _ = p.write_data_terminal_ready(false);
        drop(p);
    }
    std::thread::sleep(Duration::from_millis(400));
}

fn wait_for_new_port(before: &[String], original: &str, logger: &Logger) -> String {
    logger(LogKind::Info, "Waiting for upload port …");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let now: Vec<String> = list_ports().into_iter().map(|p| p.address).collect();
        if let Some(new) = now.iter().find(|p| !before.contains(p)) {
            logger(LogKind::Info, &format!("Upload port found on {new}"));
            return new.clone();
        }
        if start.elapsed() > Duration::from_millis(1500) && now.iter().any(|p| p == original) {
            return original.to_string();
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    original.to_string()
}

/// Run the requested action. `build_props` comes from a successful build
/// (it already contains `build.path`, board and tool properties).
pub fn upload(build_props: &Props, hw: &Hardware, arch: &str, req: &UploadRequest, logger: Logger) -> Result<()> {
    let mut props = build_props.clone();
    let (prefix, pattern_key) = match req.action {
        UploadAction::Upload => {
            let tool = props
                .get("upload.tool.serial")
                .or(props.get("upload.tool.default"))
                .or(props.get("upload.tool"))
                .context("board has no upload.tool")?
                .to_string();
            apply_tool(&mut props, hw, &tool, arch)?;
            ("upload", "upload.pattern")
        }
        UploadAction::UploadUsingProgrammer | UploadAction::BurnBootloader => {
            let prog = req.programmer.clone().context("select a programmer first")?;
            let platform_vendor = props
                .get("build.fqbn")
                .and_then(|f| f.split(':').next())
                .unwrap_or("")
                .to_string();
            let prog_props = hw
                .platforms
                .iter()
                .filter(|p| p.arch == arch)
                .map(|p| (p.vendor == platform_vendor, p.programmers.subtree(&prog)))
                .filter(|(_, pp)| !pp.is_empty())
                .max_by_key(|(own, _)| *own)
                .map(|(_, pp)| pp)
                .ok_or_else(|| anyhow!("programmer {prog} not found"))?;
            props.merge(&prog_props);
            if req.action == UploadAction::UploadUsingProgrammer {
                let tool = props
                    .get("program.tool.default")
                    .or(props.get("program.tool"))
                    .context("programmer has no program.tool")?
                    .to_string();
                apply_tool(&mut props, hw, &tool, arch)?;
                props.merge(&prog_props);
                ("program", "program.pattern")
            } else {
                let tool = props
                    .get("bootloader.tool.default")
                    .or(props.get("bootloader.tool"))
                    .context("board has no bootloader.tool")?
                    .to_string();
                apply_tool(&mut props, hw, &tool, arch)?;
                props.merge(&prog_props);
                ("bootloader", "bootloader.pattern")
            }
        }
    };

    let mut port = req.port.clone().unwrap_or_default();
    if req.action == UploadAction::Upload {
        if port.is_empty()
            && props
                .get("upload.protocol")
                .is_some_and(|p| p != "sam-ba" && p != "dfu")
        {
            // Most serial tools need a port.
            if props.get(pattern_key).is_some_and(|p| p.contains("{serial.port")) {
                bail!("no port selected: connect the board and pick a port");
            }
        }
        if !port.is_empty() && props.get("upload.use_1200bps_touch") == Some("true") {
            let before: Vec<String> = list_ports().into_iter().map(|p| p.address).collect();
            touch_1200bps(&port, &logger);
            if props.get("upload.wait_for_upload_port") == Some("true") {
                let before: Vec<String> = before.into_iter().filter(|p| p != &port).collect();
                port = wait_for_new_port(&before, &port, &logger);
            }
        }
    }
    set_port(&mut props, &port);
    set_params(&mut props, prefix, req.verbose, req.verify);
    if req.action == UploadAction::BurnBootloader {
        set_params(&mut props, "erase", req.verbose, req.verify);
        if let Some(erase) = props.get("erase.pattern") {
            let cmd = props.expand_clean(erase);
            logger(LogKind::Info, "Erasing chip …");
            run_streaming(&cmd, &logger, &req.cancel, true)?;
        }
    }
    let pattern = props
        .get(pattern_key)
        .with_context(|| format!("tool has no {pattern_key}"))?;
    let cmd = props.expand_clean(pattern);
    logger(
        LogKind::Info,
        match req.action {
            UploadAction::Upload => "Uploading …",
            UploadAction::UploadUsingProgrammer => "Uploading using programmer …",
            UploadAction::BurnBootloader => "Burning bootloader …",
        },
    );
    run_streaming(&cmd, &logger, &req.cancel, true)?;
    logger(
        LogKind::Success,
        match req.action {
            UploadAction::Upload | UploadAction::UploadUsingProgrammer => "Upload complete.",
            UploadAction::BurnBootloader => "Bootloader burned.",
        },
    );
    Ok(())
}
