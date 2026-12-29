//! Windfall core: everything that does not touch Windows, so it is testable anywhere.

pub mod command;
pub mod config;
pub mod elements;
pub mod geometry;
pub mod instant;
pub mod intent;
pub mod mode;
pub mod prompt;
pub mod safety;

pub use command::{parse_line, Button, Command, Key, LineSplitter, ScrollDir, Target};
pub use config::Config;
pub use elements::Element;
pub use geometry::{Mapping, Rect};
pub use mode::Mode;
pub use safety::{Gate, GateContext, Verdict};
