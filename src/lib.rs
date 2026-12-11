//! Better Arduino IDE — a fast, native Arduino IDE written in Rust.
//!
//! * [`core`]: platform/board discovery, sketch preprocessing, the parallel
//!   builder, uploader, serial ports and preferences. No GUI dependencies.
//! * [`ui`]: the egui-based desktop interface.

pub mod core;
pub mod ui;
