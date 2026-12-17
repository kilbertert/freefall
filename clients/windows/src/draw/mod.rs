//! Guide Mode on-screen drawing board, geometry, 8 Hz tracker, and offscreen
//! `draw-shots` PNG renderer for Windows.
//!
//! 1:1 OS-neutral Rust port of macOS `Draw.swift`, `DrawGeometry.swift`,
//! `DrawOverlay.swift`, `DrawLayer.swift`, and `DrawShots.swift`.

pub mod board;
pub mod geometry;
pub mod shots;
pub mod store;

pub use board::{
    DrawBoard, DrawBudget, DrawError, DrawItem, SecureFields, WindowId, next_item_id, window_id_from_hwnd,
};
pub use geometry::{
    AnswerBlock, CubicSegment, DRAW_ALIASES, DisplayGeometry, DrawColor, DrawCommand, DrawGeometry, DrawHit,
    DrawHitTest, DrawLimits, DrawMapping, DrawMetrics, DrawParseOutcome, DrawPlacement, DrawShape, DrawSpec, DrawWords,
    HitTestableItem, OverlayGeometry, OwnWindowFilter, Point, Polyline, Rect, Rgba, Size, Smooth, asks_for_secret,
    format_draw_line, grid_len_to_px, grid_to_px, palette, parse_draw_line, point_to_segment_distance,
    resolve_draw_alias, sample_shape_path, scale_to_frame, strip_links, tokenize_draw,
};
pub use shots::{
    Canvas, CompanionFlight, FIXTURE_WINDOW_ORIGIN, LayerRenderOptions, SCENE_SIZE, ShotScene, ShotTheme,
    default_draw_shots, encode_png, render_draw_shots, render_draw_shots_both_themes, render_layer, render_scene,
    verify_png_bytes,
};
pub use store::{
    BackgroundTrackWorker, ClickOutcome, ContextMenuAction, ContextMenuItem, DrawBy, DrawEvent, DrawExecContext,
    DrawExecOutcome, DrawKind, DrawOverlayController, DrawingStore, InkTrace, OverlayStep, PointerButton, TrackProbe,
    TrackSnapshot, TrackedElementRef, make_draw_event,
};
