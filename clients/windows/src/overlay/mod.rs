//! 60 Hz Companion Buddy physics, Confirmation Pill, Speech Bubble, legacy Ink,
//! Canopy theme tokens, pure-Rust anti-aliased renderer, and PNG encoder.
//!
//! All logic in this module is OS-neutral and tested on any platform; the Win32
//! layered window host lives in `crate::win::overlay` (`#[cfg(windows)]`).

pub mod flight;
pub mod model;
pub mod render;
pub mod theme;

pub use flight::{
    DisplayLayout, DisplayMonitor, Flight, FlightPose, PhysicalMonitor, Point, Rect, Size, TrailSample,
    polyline_duration, polyline_length, polyline_point,
};
pub use model::{
    APPROVE_SETTLE_SECS, Announcement, Bubble, BubbleLayout, BubbleStyle, BuddyModel, BurstParams, Confirm,
    ConfirmKeyOutcome, ConfirmOutcome, ConfirmReply, ConfirmSource, DEFAULT_INK_FADE_SECS, EVENT_TAG,
    GUIDE_INK_SECONDS, InjectedInput, Ink, InkShape, MAX_INK_ITEMS, MicRingParams, OverlayInputKind, OverlayLayerKind,
    OwnWindows, OwnWindowsSnapshot, PillHit, PillLayout, Pose, Ripple, TERMINAL_STATE_RESET_SECS, TrailDot, VK_ESCAPE,
    VK_RETURN, drops_injected, exclude_from_capture_for_layer, fit_notice, live_injected_reason, monotonic_now,
    should_exclude_companion, should_exclude_from_capture,
};
pub use render::{
    BuddyDrawParams, Canvas, encode_png, measure_text, render_buddy, render_buddy_sheet, render_confirm_pill,
    render_demo_stage_backdrop, render_ink_layer, render_label_pill, render_overlay_frame, render_overlay_showcase,
    render_speech_bubble, sdf_drop_canonical, truncate_text_to_width, wrap_text, write_png,
};
pub use theme::{
    AccessibilitySettings, BuddyState, ColorScheme, DynamicColor, FloatingSurfaceStyle, Rgba, buddy, duration,
    gradient, motion, ob, palette, radius, space, typography,
};
