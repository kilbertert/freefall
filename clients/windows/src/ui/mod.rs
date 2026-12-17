//! Native Windows UI engine, Canopy design tokens, and every desktop view:
//! Popover Command Box, Disclosure modal, Onboarding, Settings, and History.
//!
//! All layout, drawing, hit-testing, and PNG export logic is OS-neutral so
//! every screen is verified and screenshot-tested on Linux CI and blitted at
//! native Per-Monitor-V2 DPI onto Win32 windows on Windows.

pub mod canvas;
pub mod disclosure;
pub mod history;
pub mod onboarding;
pub mod popover;
pub mod settings;
pub mod theme;
pub mod widgets;
