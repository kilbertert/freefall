//! OS-neutral desktop state, 6-clock `TaskBook`, model selection, shortcuts,
//! credentials abstraction, per-app notes, diagnostics, readiness, memory, and updater.

pub mod app_state;
pub mod creds;
pub mod diagnostics;
pub mod json;
pub mod memory;
pub mod models;
pub mod notes;
pub mod readiness;
pub mod shortcuts;
pub mod task_book;
pub mod update;
