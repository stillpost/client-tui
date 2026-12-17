//! The Stillpost terminal client, as a library so the keymap, the
//! poller and the view are testable headless: the binary is a thin
//! shell, and the tests drive the same code the terminal runs.

pub mod app;
pub mod codes;
pub mod homes;
pub mod keys;
pub mod onboard;
pub mod poll;
pub mod preview;
pub mod settings;
pub mod show;
pub mod ui;
pub mod update;
