//! Serial Monitor and Serial Plotter.

use crossbeam_channel::{Receiver, Sender, unbounded};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const BAUD_RATES: &[u32] = &[
    300, 1200, 2400, 4800, 9600, 19200, 31250, 38400, 57600, 74880, 115200, 230400, 250000, 460800, 500000, 921600,
    1000000, 2000000,
];

pub enum SerialEvent {
    Data(Vec<u8>),
    Error(String),
    Closed,
}

/// A background connection to a serial port.
pub struct SerialConn {
    pub port: String,
    pub baud: u32,
    stop: Arc<AtomicBool>,
    tx_data: Sender<Vec<u8>>,
    pub rx: Receiver<SerialEvent>,
}

impl SerialConn {
    pub fn open(port: &str, baud: u32, ctx: egui::Context) -> Result<SerialConn, String> {
        let mut sp = serialport::new(port, baud)
            .timeout(Duration::from_millis(20))
            .open()
            .map_err(|e| format!("cannot open {port}: {e}"))?;
        let _ = sp.write_data_terminal_ready(true);
        let stop = Arc::new(AtomicBool::new(false));
        let (ev_tx, ev_rx) = unbounded();
        let (data_tx, data_rx) = unbounded::<Vec<u8>>();
        let stop2 = stop.clone();
        std::thread::Builder::new()
            .name("serial".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    if stop2.load(Ordering::Relaxed) {
                        break;
                    }
                    while let Ok(out) = data_rx.try_recv() {
                        if let Err(e) = sp.write_all(&out) {
                            let _ = ev_tx.send(SerialEvent::Error(e.to_string()));
                        }
                    }
                    match sp.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            let _ = ev_tx.send(SerialEvent::Data(buf[..n].to_vec()));
                            ctx.request_repaint();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => {
                            let _ = ev_tx.send(SerialEvent::Error(e.to_string()));
                            break;
                        }
                    }
                }
                let _ = ev_tx.send(SerialEvent::Closed);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        Ok(SerialConn {
            port: port.to_string(),
            baud,
            stop,
            tx_data: data_tx,
            rx: ev_rx,
        })
    }

    pub fn send(&self, data: Vec<u8>) {
        let _ = self.tx_data.send(data);
    }
}

impl Drop for SerialConn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Text buffer of the monitor with a bounded number of lines.
pub struct MonitorBuffer {
    pub lines: VecDeque<String>,
    partial: String,
    pub max_lines: usize,
    pub version: u64,
}

impl Default for MonitorBuffer {
    fn default() -> Self {
        MonitorBuffer {
            lines: VecDeque::new(),
            partial: String::new(),
            max_lines: 5000,
            version: 0,
        }
    }
}

impl MonitorBuffer {
    /// Append raw bytes, returning completed lines.
    pub fn push(&mut self, data: &[u8], timestamp: Option<&str>) -> Vec<String> {
        let text = String::from_utf8_lossy(data);
        let mut done = Vec::new();
        for ch in text.chars() {
            match ch {
                '\n' => {
                    let mut line = std::mem::take(&mut self.partial);
                    if line.ends_with('\r') {
                        line.pop();
                    }
                    done.push(line.clone());
                    if let Some(ts) = timestamp {
                        line = format!("{ts} -> {line}");
                    }
                    self.lines.push_back(line);
                }
                c => self.partial.push(c),
            }
        }
        while self.lines.len() > self.max_lines {
            self.lines.pop_front();
        }
        self.version += 1;
        done
    }

    pub fn partial(&self) -> &str {
        &self.partial
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.partial.clear();
        self.version += 1;
    }

    pub fn text(&self) -> String {
        let mut s: String = self.lines.iter().map(|l| format!("{l}\n")).collect();
        s.push_str(&self.partial);
        s
    }
}

/// Plotter data: named series of the last N values.
#[derive(Default)]
pub struct PlotData {
    pub series: Vec<(String, VecDeque<f64>)>,
    pub sample: u64,
    pub max_points: usize,
}

impl PlotData {
    /// Parse a line like `1 2 3`, `1,2,3` or `temp:21.5,hum:40`.
    pub fn parse_line(line: &str) -> Vec<(Option<String>, f64)> {
        let mut out = Vec::new();
        for field in line.split([',', ' ', '\t', ';']).filter(|s| !s.is_empty()) {
            let (label, value) = match field.split_once(':') {
                Some((l, v)) => (Some(l.trim().to_string()), v.trim()),
                None => (None, field.trim()),
            };
            if let Ok(v) = value.parse::<f64>() {
                out.push((label, v));
            }
        }
        out
    }

    pub fn push_line(&mut self, line: &str) {
        let values = Self::parse_line(line);
        if values.is_empty() {
            return;
        }
        let max = self.max_points.max(10);
        for (i, (label, v)) in values.into_iter().enumerate() {
            let name = label.unwrap_or_else(|| format!("value {}", i + 1));
            let idx = match self.series.iter().position(|(n, _)| *n == name) {
                Some(p) => p,
                None => {
                    // Pre-fill so all series stay aligned on the x axis.
                    let len = self.series.first().map(|s| s.1.len()).unwrap_or(0);
                    self.series.push((name, VecDeque::from(vec![f64::NAN; len])));
                    self.series.len() - 1
                }
            };
            self.series[idx].1.push_back(v);
        }
        self.sample += 1;
        let target = self.series.iter().map(|s| s.1.len()).max().unwrap_or(0);
        for (_, s) in &mut self.series {
            while s.len() < target {
                s.push_back(f64::NAN);
            }
            while s.len() > max {
                s.pop_front();
            }
        }
    }

    pub fn clear(&mut self) {
        self.series.clear();
        self.sample = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plot_parsing() {
        assert_eq!(
            PlotData::parse_line("1 2.5,-3"),
            vec![(None, 1.0), (None, 2.5), (None, -3.0)]
        );
        assert_eq!(
            PlotData::parse_line("temp:21.5,hum:40 junk"),
            vec![(Some("temp".into()), 21.5), (Some("hum".into()), 40.0)]
        );
        let mut p = PlotData {
            max_points: 10,
            ..Default::default()
        };
        for i in 0..20 {
            p.push_line(&format!("a:{i},b:{}", i * 2));
        }
        assert_eq!(p.series.len(), 2);
        assert_eq!(p.series[0].1.len(), 10);
        assert_eq!(*p.series[1].1.back().unwrap(), 38.0);
    }

    #[test]
    fn monitor_lines() {
        let mut m = MonitorBuffer::default();
        let l = m.push(b"hello\r\nwor", None);
        assert_eq!(l, vec!["hello"]);
        assert_eq!(m.partial(), "wor");
        m.push(b"ld\n", Some("12:00:00.000"));
        assert_eq!(m.lines.back().unwrap(), "12:00:00.000 -> world");
    }
}
