//! Serial port enumeration (native, no arduino-cli needed).

use super::platform::Hardware;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Port {
    pub address: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub serial_number: Option<String>,
    pub product: Option<String>,
    pub manufacturer: Option<String>,
}

impl Port {
    pub fn label(&self) -> String {
        match (&self.product, self.vid, self.pid) {
            (Some(p), _, _) => format!("{} ({p})", self.address),
            (None, Some(v), Some(pid)) => format!("{} ({v:04X}:{pid:04X})", self.address),
            _ => self.address.clone(),
        }
    }

    /// Name of the board connected to this port, if recognised.
    pub fn board_name(&self, hw: &Hardware) -> Option<(String, String)> {
        let (vid, pid) = (self.vid?, self.pid?);
        hw.boards_for_usb(vid, pid)
            .first()
            .map(|(_, b)| (b.name.clone(), b.fqbn.clone()))
    }
}

#[cfg(target_os = "linux")]
fn sysfs_info(port: &mut Port) {
    use std::path::Path;
    let name = Path::new(&port.address)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let Some(name) = name else { return };
    let dev = Path::new("/sys/class/tty").join(&name).join("device");
    let Ok(mut dir) = std::fs::canonicalize(&dev) else {
        return;
    };
    // Walk up until we find the USB device folder (contains idVendor).
    for _ in 0..6 {
        if dir.join("idVendor").is_file() {
            let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string());
            port.vid = read("idVendor").and_then(|v| u16::from_str_radix(&v, 16).ok());
            port.pid = read("idProduct").and_then(|v| u16::from_str_radix(&v, 16).ok());
            port.serial_number = read("serial");
            port.product = read("product");
            port.manufacturer = read("manufacturer");
            return;
        }
        if !dir.pop() {
            return;
        }
    }
}

/// List serial ports. On Linux only "real" devices are kept (USB/ACM, or
/// ttyS ports backed by hardware), like the official serial-discovery.
pub fn list_ports() -> Vec<Port> {
    let mut out = Vec::new();
    let Ok(ports) = serialport::available_ports() else {
        return out;
    };
    for p in ports {
        let mut port = Port {
            address: p.port_name.clone(),
            ..Default::default()
        };
        if let serialport::SerialPortType::UsbPort(u) = &p.port_type {
            port.vid = Some(u.vid);
            port.pid = Some(u.pid);
            port.serial_number = u.serial_number.clone();
            port.product = u.product.clone();
            port.manufacturer = u.manufacturer.clone();
        }
        #[cfg(target_os = "linux")]
        {
            if port.vid.is_none() {
                sysfs_info(&mut port);
            }
            let base = port.address.rsplit('/').next().unwrap_or("").to_string();
            let is_usb = base.starts_with("ttyUSB") || base.starts_with("ttyACM") || port.vid.is_some();
            if !is_usb && !std::path::Path::new(&format!("/sys/class/tty/{base}/device/driver")).exists() {
                continue;
            }
            if base.starts_with("ttyS") && !is_usb {
                // Legacy UARTs are almost always phantom ports on PCs.
                continue;
            }
        }
        out.push(port);
    }
    out.sort_by(|a, b| a.address.cmp(&b.address));
    out.dedup_by(|a, b| a.address == b.address);
    out
}
