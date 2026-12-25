//! wasmffmpeg-gui: iced desktop app and execution backends.

pub mod app;
pub mod backend;
pub mod cli;
pub mod events;
pub mod icon;
pub mod instance;
pub mod settings;
pub mod shell;
pub mod tray;

pub use app::run;
