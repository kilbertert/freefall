//! Drawing store, wire `draw.event` emission, pointer/context-menu handling,
//! and 8 Hz window & UIA `#N` element tracking with 0.5s `settle_moves` debounce.
//!
//! 1:1 OS-neutral Rust port of `DrawingStore` and `DrawOverlayController` in
//! `DrawOverlay.swift` and `runDraw` in `ClientSession.swift`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub use freefall_client_core::protocol::brain::{DrawBy, DrawEvent, DrawKind};

use super::board::{DrawBoard, DrawError, DrawItem, SecureFields, WindowId, next_item_id};
use super::geometry::{
    DisplayGeometry, DrawCommand, DrawGeometry, DrawHit, DrawHitTest, DrawLimits, DrawMapping, DrawMetrics,
    DrawPlacement, DrawShape, OverlayGeometry, OwnWindowFilter, Point, Rect, Size,
};

/// Build a protocol-valid `DrawEvent` (caps `ids` at 32 entries, omits empty `ids`).
pub fn make_draw_event(kind: DrawKind, ids: Vec<String>, by_user: bool) -> DrawEvent {
    let ids = if ids.is_empty() {
        None
    } else {
        Some(ids.into_iter().take(32).collect())
    };
    DrawEvent {
        kind,
        ids,
        by: Some(if by_user { DrawBy::User } else { DrawBy::Client }),
    }
}

/// Reference to a UIA `#N` element followed by a drawing (`box #N`, `arrow #N`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackedElementRef {
    pub table: Option<String>,
    pub n: u32,
    pub runtime_id: Option<String>,
}

impl TrackedElementRef {
    pub fn new(n: u32) -> Self {
        Self {
            table: None,
            n,
            runtime_id: None,
        }
    }

    pub fn with_table(table: impl Into<String>, n: u32) -> Self {
        Self {
            table: Some(table.into()),
            n,
            runtime_id: None,
        }
    }
}

/// Companion trace timing for `pen` and `marker` strokes (`model.trace`).
#[derive(Debug, Clone, PartialEq)]
pub struct InkTrace {
    pub points: Vec<Point>,
    pub duration: f64,
    /// Brief pause at stroke end (`50ms`).
    pub pause_after_s: f64,
    /// Hold after completion (`1.5s`).
    pub hold_after_s: f64,
}

impl InkTrace {
    pub const PAUSE_AFTER_S: f64 = 0.05;
    pub const HOLD_AFTER_S: f64 = 1.5;

    pub fn new(points: Vec<Point>, duration: f64) -> Self {
        Self {
            points,
            duration,
            pause_after_s: Self::PAUSE_AFTER_S,
            hold_after_s: Self::HOLD_AFTER_S,
        }
    }
}

/// Live store owning the `DrawBoard`, hover/paused state, card layout frames,
/// tracked element handles, and debounced `draw.event` output.
pub struct DrawingStore {
    board: DrawBoard,
    now: f64,
    pub hover: Option<String>,
    paused: bool,
    /// Laid-out card and answer frames in global points, used for hit-testing.
    pub card_frames: HashMap<String, Rect>,
    /// UIA element references anchored by runtime item id.
    elements: HashMap<String, TrackedElementRef>,
    /// Runtime item id -> timestamp of most recent window/element move.
    last_moved: HashMap<String, f64>,
    pending_events: Vec<DrawEvent>,
    on_event: Option<Box<dyn FnMut(DrawEvent) + Send>>,
}

impl Default for DrawingStore {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawingStore {
    /// Debounce window (`0.5s`) after the last movement before emitting `moved`.
    pub const SETTLE_SECS: f64 = 0.5;

    pub fn new() -> Self {
        Self {
            board: DrawBoard::new(),
            now: 0.0,
            hover: None,
            paused: false,
            card_frames: HashMap::new(),
            elements: HashMap::new(),
            last_moved: HashMap::new(),
            pending_events: Vec::new(),
            on_event: None,
        }
    }

    pub fn set_on_event(&mut self, cb: impl FnMut(DrawEvent) + Send + 'static) {
        self.on_event = Some(Box::new(cb));
    }

    pub fn board(&self) -> &DrawBoard {
        &self.board
    }

    pub fn board_mut(&mut self) -> &mut DrawBoard {
        &mut self.board
    }

    pub fn items(&self) -> &[DrawItem] {
        self.board.items()
    }

    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn elements(&self) -> &HashMap<String, TrackedElementRef> {
        &self.elements
    }

    /// Drain all queued `DrawEvent`s since the last drain.
    pub fn drain_events(&mut self) -> Vec<DrawEvent> {
        std::mem::take(&mut self.pending_events)
    }

    fn emit(&mut self, event: DrawEvent) {
        if let Some(cb) = self.on_event.as_mut() {
            cb(event.clone());
        }
        self.pending_events.push(event);
    }

    fn forget(&mut self, id: &str) {
        self.elements.remove(id);
        self.card_frames.remove(id);
        self.last_moved.remove(id);
        if self.hover.as_deref() == Some(id) {
            self.hover = None;
        }
    }

    /// Add a drawing after checking pause state, secure fields, and board limits.
    pub fn add(
        &mut self,
        item: DrawItem,
        element: Option<TrackedElementRef>,
        secure_fields: &[Rect],
        now: f64,
    ) -> Result<Vec<String>, DrawError> {
        if self.paused {
            return Err(DrawError::paused());
        }
        if SecureFields::covers(&item.place, item.spec.shape, secure_fields) {
            return Err(DrawError::secure_field());
        }
        let replaced_id = item.name().and_then(|name| {
            self.board
                .items()
                .iter()
                .find(|existing| existing.name() == Some(name) && existing.id != item.id)
                .map(|existing| existing.id.clone())
        });
        let item_id = item.id.clone();
        let evicted = self.board.add(item)?;
        if let Some(old_id) = replaced_id {
            self.forget(&old_id);
        }
        for id in &evicted {
            self.forget(id);
        }
        if let Some(el) = element {
            self.elements.insert(item_id, el);
        } else {
            self.elements.remove(&item_id);
        }
        self.now = now;
        Ok(evicted)
    }

    /// `erase @id`: returns true when a matching drawing was removed.
    pub fn erase_name(&mut self, name: &str) -> bool {
        let Some(it) = self.board.erase_name(name) else {
            return false;
        };
        self.forget(&it.id);
        true
    }

    /// `erase X Y W H` (global points): returns number of drawings removed.
    pub fn erase_touching(&mut self, rect: Rect) -> usize {
        let gone = self.board.erase_touching(rect);
        let count = gone.len();
        for it in gone {
            self.forget(&it.id);
        }
        count
    }

    /// `clear` (model, `by_user = false`) or Esc / context menu (`by_user = true`).
    pub fn clear(&mut self, by_user: bool) -> usize {
        let names: Vec<String> = self
            .board
            .items()
            .iter()
            .filter_map(|it| it.name().map(str::to_string))
            .collect();
        let count = self.board.clear();
        if count == 0 {
            return 0;
        }
        self.elements.clear();
        self.card_frames.clear();
        self.last_moved.clear();
        self.hover = None;
        if by_user {
            self.emit(make_draw_event(DrawKind::Cleared, names, true));
        }
        count
    }

    /// Single Esc press clears all drawings and notifies the brain (`by: "user"`).
    /// Returns true if any drawing was cleared; silent when already empty.
    pub fn escape_pressed(&mut self) -> bool {
        self.clear(true) > 0
    }

    /// Dismiss a single drawing by runtime id (click, close button, or element gone).
    pub fn dismiss(&mut self, id: &str, by_user: bool) -> bool {
        let Some(it) = self.board.dismiss(id) else {
            return false;
        };
        self.forget(id);
        let ids = it.name().map(|n| vec![n.to_string()]).unwrap_or_default();
        self.emit(make_draw_event(DrawKind::Dismissed, ids, by_user));
        true
    }

    /// Dismiss all drawings anchored to `window` (context menu or window closed).
    pub fn dismiss_window(&mut self, window: WindowId, by_user: bool) -> usize {
        let gone = self.board.dismiss_window(window);
        if gone.is_empty() {
            return 0;
        }
        let mut names = Vec::new();
        let count = gone.len();
        for it in gone {
            if let Some(n) = it.name() {
                names.push(n.to_string());
            }
            self.forget(&it.id);
        }
        self.emit(make_draw_event(DrawKind::Dismissed, names, by_user));
        count
    }

    /// Pause or resume drawing; pausing clears existing drawings silently and
    /// emits `paused` (`by: "user"`).
    pub fn set_paused(&mut self, on: bool) {
        if on == self.paused {
            return;
        }
        self.paused = on;
        if on {
            self.clear(false);
        }
        self.emit(make_draw_event(
            if on { DrawKind::Paused } else { DrawKind::Resumed },
            Vec::new(),
            true,
        ));
    }

    /// Translate drawings on `window` by `(dx, dy)` and record move timestamp.
    pub fn move_window(&mut self, window: WindowId, dx: f64, dy: f64, at: f64) {
        for id in self.board.move_window(window, dx, dy) {
            self.last_moved.insert(id, at);
        }
    }

    /// Update placement of an element-anchored drawing and record move timestamp.
    pub fn set_place(&mut self, id: &str, place: DrawPlacement, at: f64) {
        if self.board.set_place(id, place) {
            self.last_moved.insert(id.to_string(), at);
        }
    }

    /// Coalesce settled moves (`>= 0.5s` since last change) into at most one
    /// `moved` event for named drawings and one separate `moved` event for unnamed ones.
    pub fn settle_moves(&mut self, at: f64) {
        if self.last_moved.is_empty() {
            return;
        }
        let live: HashSet<String> = self.board.items().iter().map(|it| it.id.clone()).collect();
        let mut settled = HashSet::new();
        let mut to_remove = Vec::new();
        for (id, &when) in &self.last_moved {
            let is_live = live.contains(id);
            if !is_live || at - when >= Self::SETTLE_SECS {
                to_remove.push(id.clone());
                if is_live {
                    settled.insert(id.clone());
                }
            }
        }
        for id in to_remove {
            self.last_moved.remove(&id);
        }
        if settled.is_empty() {
            return;
        }

        let mut names = Vec::new();
        let mut any_unnamed = false;
        for it in self.board.items() {
            if !settled.contains(&it.id) {
                continue;
            }
            if let Some(name) = it.name() {
                names.push(name.to_string());
            } else {
                any_unnamed = true;
            }
        }
        if !names.is_empty() {
            self.emit(make_draw_event(DrawKind::Moved, names, false));
        }
        if any_unnamed {
            self.emit(make_draw_event(DrawKind::Moved, Vec::new(), false));
        }
    }

    /// Advance the board clock by one frame: settle debounced moves and drop faded items.
    pub fn tick(&mut self, now: f64) {
        self.settle_moves(now);
        if !self.board.is_empty() {
            let expired = self.board.expire(now);
            for it in expired {
                self.forget(&it.id);
            }
        }
        self.now = now;
    }

    /// Execute one parsed `DrawCommand` against this store (`ClientSession.runDraw`).
    pub fn execute(&mut self, cmd: &DrawCommand, ctx: &DrawExecContext<'_>) -> Result<DrawExecOutcome, DrawError> {
        let spec = match cmd {
            DrawCommand::Clear => {
                self.clear(false);
                return Ok(DrawExecOutcome {
                    via: "overlay",
                    item_id: None,
                    place: None,
                    window: None,
                    trace: None,
                });
            }
            DrawCommand::Draw(s) => s,
        };

        if spec.shape == DrawShape::Erase {
            if let Some(name) = &spec.id {
                self.erase_name(name);
            } else if let Some(place) = DrawGeometry::place(spec, ctx.mapping, None, None) {
                self.erase_touching(place.rect);
            }
            return Ok(DrawExecOutcome {
                via: "overlay",
                item_id: None,
                place: None,
                window: None,
                trace: None,
            });
        }

        let mut guess = ctx.pointer;
        if let Some(el_frame) = ctx.element_frame {
            guess = el_frame.center();
        } else if let Some(m) = ctx.mapping
            && spec.nums.len() >= 2
        {
            guess = m.to_global(spec.nums[0] as f64, spec.nums[1] as f64);
        }
        let bounds = OverlayGeometry::display_for(guess, ctx.displays).map(OverlayGeometry::frame);
        let placed = DrawGeometry::place(spec, ctx.mapping, ctx.element_frame, bounds).or_else(|| {
            (spec.shape == DrawShape::Answer).then(|| {
                DrawPlacement::with_points(
                    Rect::from_origin_size(ctx.pointer, Size::ZERO),
                    Vec::new(),
                    Some(ctx.pointer),
                )
            })
        });
        let Some(place) = placed else {
            return Err(DrawError::NoFrameMapping);
        };
        if self.paused {
            return Err(DrawError::paused());
        }

        let free_answer = spec.shape == DrawShape::Answer && spec.nums.is_empty() && ctx.element_frame.is_none();
        let fields = if free_answer { &[][..] } else { ctx.secure_fields };
        let window = if free_answer || ctx.element_frame.is_some() {
            None
        } else {
            ctx.window.map(|(id, _)| id)
        };

        let draw_time = DrawItem::default_draw_time(spec, &place);
        let trace = spec
            .shape
            .is_ink()
            .then(|| InkTrace::new(place.points.clone(), draw_time));
        let start = ctx.now + ctx.ink_start_delay;
        let item_id = next_item_id();
        let item = DrawItem::with_options(
            item_id.clone(),
            spec.clone(),
            place.clone(),
            start,
            DrawLimits::LIFE,
            draw_time,
            window,
            ctx.element_frame.is_some(),
        );
        self.add(item, ctx.element_ref.clone(), fields, ctx.now)?;

        Ok(DrawExecOutcome {
            via: "overlay",
            item_id: Some(item_id),
            place: Some(place),
            window: window.and(ctx.window),
            trace,
        })
    }
}

/// Inputs supplied by the session/OS lookup when executing a draw command.
#[derive(Debug, Clone)]
pub struct DrawExecContext<'a> {
    pub mapping: Option<DrawMapping>,
    pub displays: &'a [DisplayGeometry],
    pub pointer: Point,
    pub element_ref: Option<TrackedElementRef>,
    pub element_frame: Option<Rect>,
    pub window: Option<(WindowId, Point)>,
    pub secure_fields: &'a [Rect],
    pub now: f64,
    pub ink_start_delay: f64,
}

/// Outcome of executing a draw command on the overlay.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawExecOutcome {
    pub via: &'static str,
    pub item_id: Option<String>,
    pub place: Option<DrawPlacement>,
    pub window: Option<(WindowId, Point)>,
    pub trace: Option<InkTrace>,
}

// ------------------------------------------------------------------ Context menu & pointer

/// Right-click context menu action (`DrawOverlayController.menu`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuAction {
    EraseDrawing(String),
    EraseWindow(WindowId),
    EraseAll,
}

/// Context menu item with exact macOS display title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub title: &'static str,
    pub action: ContextMenuAction,
}

impl ContextMenuItem {
    pub const TITLE_ERASE_DRAWING: &'static str = "Erase this drawing";
    pub const TITLE_ERASE_WINDOW: &'static str = "Erase drawings in this window";
    pub const TITLE_ERASE_ALL: &'static str = "Erase all drawings";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Right,
}

/// Result of routing a pointer click through the drawing overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickOutcome {
    /// Click passed through to the app underneath.
    PassThrough,
    /// Card handled its own left-click (Copy / Close / scroll).
    CardHandled(String),
    /// Drawing or close button was dismissed.
    Dismissed(String),
    /// Right-click opened context menu with exact items.
    ContextMenu(Vec<ContextMenuItem>),
}

// ------------------------------------------------------------------ 8 Hz window & UIA tracker

/// OS probe queried at 8 Hz (off the UI/main thread) for window origins and
/// UIA `#N` element bounding rects.
pub trait TrackProbe {
    /// Current top-left origin of `window`, or `None` if closed/minimized.
    fn window_origin(&mut self, window: WindowId) -> Option<Point>;
    /// Current bounding rect of `element`, or `None` if the element is gone.
    fn element_frame(&mut self, element: &TrackedElementRef) -> Option<Rect>;
}

/// Snapshot produced by one 8 Hz tracking poll.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackSnapshot {
    pub origins: Vec<(WindowId, Option<Point>)>,
    pub frames: Vec<(String, Option<Rect>)>,
}

/// Per-frame output from `DrawOverlayController::step`.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayStep {
    pub hit: Option<DrawHit>,
    pub hover: Option<String>,
    /// True when the overlay panel under `pointer` should intercept mouse events.
    pub interactive: bool,
    /// Global rects currently intercepting clicks (`OwnWindows.takingClicks["drawings"]`).
    pub taking_clicks: Vec<Rect>,
    /// True if an 8 Hz tracking poll ran on this step.
    pub tracked: bool,
}

/// Coordinates the `DrawingStore`, display bounds, click-through regions,
/// capture visibility, context menus, and 8 Hz window/element tracking.
/// Mirror of `DrawOverlayController` in `DrawOverlay.swift`.
pub struct DrawOverlayController {
    pub store: DrawingStore,
    pub displays: Vec<DisplayGeometry>,
    visible_to_model: bool,
    last_track: f64,
    window_origins: HashMap<WindowId, Point>,
    element_frames: HashMap<String, Rect>,
}

impl Default for DrawOverlayController {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawOverlayController {
    /// 8 Hz tracking interval (`0.125s`).
    pub const TRACK_INTERVAL_SECS: f64 = 0.125;
    pub const WINDOW_MOVE_THRESHOLD: f64 = 0.5;
    pub const ELEMENT_MOVE_THRESHOLD: f64 = 1.0;

    pub fn new() -> Self {
        Self {
            store: DrawingStore::new(),
            displays: Vec::new(),
            visible_to_model: true,
            last_track: f64::NEG_INFINITY,
            window_origins: HashMap::new(),
            element_frames: HashMap::new(),
        }
    }

    pub fn visible_to_model(&self) -> bool {
        self.visible_to_model
    }

    pub fn set_visible_to_model(&mut self, on: bool) {
        self.visible_to_model = on;
    }

    /// Capture filter for Freefall's own windows (`OwnWindowFilter::choose`).
    pub fn own_window_filter(&self, include_own: bool, draw_windows: &[u32]) -> OwnWindowFilter {
        OwnWindowFilter::choose(include_own, self.visible_to_model, draw_windows)
    }

    /// Record the initial origin of `window` when a drawing anchors to it.
    pub fn anchor_window(&mut self, window: WindowId, origin: Point) {
        self.window_origins.entry(window).or_insert(origin);
    }

    pub fn display_bounds_for(&self, p: Point) -> Option<Rect> {
        OverlayGeometry::display_for(p, &self.displays).map(OverlayGeometry::frame)
    }

    /// Context menu items for drawing `id` (exact 2 or 3 macOS entries).
    pub fn context_menu(&self, id: &str) -> Vec<ContextMenuItem> {
        let mut items = vec![ContextMenuItem {
            title: ContextMenuItem::TITLE_ERASE_DRAWING,
            action: ContextMenuAction::EraseDrawing(id.to_string()),
        }];
        if let Some(w) = self
            .store
            .items()
            .iter()
            .find(|it| it.id == id)
            .and_then(|it| it.window)
        {
            items.push(ContextMenuItem {
                title: ContextMenuItem::TITLE_ERASE_WINDOW,
                action: ContextMenuAction::EraseWindow(w),
            });
        }
        items.push(ContextMenuItem {
            title: ContextMenuItem::TITLE_ERASE_ALL,
            action: ContextMenuAction::EraseAll,
        });
        items
    }

    /// Apply a chosen context menu item.
    pub fn apply_context_menu(&mut self, action: ContextMenuAction) {
        match action {
            ContextMenuAction::EraseDrawing(id) => {
                self.store.dismiss(&id, true);
            }
            ContextMenuAction::EraseWindow(w) => {
                self.store.dismiss_window(w, true);
                self.window_origins.remove(&w);
            }
            ContextMenuAction::EraseAll => {
                self.store.clear(true);
                self.window_origins.clear();
                self.element_frames.clear();
            }
        }
    }

    /// Handle a pointer click at `pointer` (`DrawOverlayController.handle`).
    pub fn handle_click(&mut self, pointer: Point, button: PointerButton) -> ClickOutcome {
        let hit = DrawHitTest::hit(
            pointer,
            self.store.items(),
            &self.store.card_frames,
            self.store.hover.as_deref(),
            self.store.now(),
            |p| self.display_bounds_for(p),
        );
        let Some(hit) = hit else {
            return ClickOutcome::PassThrough;
        };
        match hit {
            DrawHit::Card(id) => match button {
                PointerButton::Right => ClickOutcome::ContextMenu(self.context_menu(&id)),
                PointerButton::Left => ClickOutcome::CardHandled(id),
            },
            DrawHit::Close(id) => {
                self.store.dismiss(&id, true);
                ClickOutcome::Dismissed(id)
            }
            DrawHit::Shape(id) => match button {
                PointerButton::Right => ClickOutcome::ContextMenu(self.context_menu(&id)),
                PointerButton::Left => {
                    self.store.dismiss(&id, true);
                    ClickOutcome::Dismissed(id)
                }
            },
        }
    }

    /// Execute a draw command and register any anchored window origin.
    pub fn execute(&mut self, cmd: &DrawCommand, ctx: &DrawExecContext<'_>) -> Result<DrawExecOutcome, DrawError> {
        let out = self.store.execute(cmd, ctx)?;
        if let Some((w, origin)) = out.window {
            self.anchor_window(w, origin);
        }
        Ok(out)
    }

    /// Collect the current set of tracked non-element windows and tracked elements.
    pub fn track_targets(&self) -> (Vec<WindowId>, Vec<(String, TrackedElementRef)>) {
        let mut windows = BTreeSet::new();
        for it in self.store.items() {
            if let Some(w) = it.window
                && !it.on_element
            {
                windows.insert(w);
            }
        }
        let mut elements: Vec<(String, TrackedElementRef)> = self
            .store
            .elements()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        elements.sort_by(|a, b| a.0.cmp(&b.0));
        (windows.into_iter().collect(), elements)
    }

    /// Poll `probe` synchronously for the given targets.
    pub fn poll_targets(
        windows: &[WindowId],
        elements: &[(String, TrackedElementRef)],
        probe: &mut impl TrackProbe,
    ) -> TrackSnapshot {
        let origins = windows.iter().map(|&w| (w, probe.window_origin(w))).collect();
        let frames = elements
            .iter()
            .map(|(id, el)| (id.clone(), probe.element_frame(el)))
            .collect();
        TrackSnapshot { origins, frames }
    }

    /// Apply a completed tracking poll snapshot (`DrawOverlayController.apply`).
    pub fn apply_track(&mut self, snapshot: TrackSnapshot, now: f64) {
        for (w, origin) in snapshot.origins {
            let Some(o) = origin else {
                self.store.dismiss_window(w, false);
                self.window_origins.remove(&w);
                continue;
            };
            let Some(&old) = self.window_origins.get(&w) else {
                self.window_origins.insert(w, o);
                continue;
            };
            let dx = o.x - old.x;
            let dy = o.y - old.y;
            if dx.abs() > Self::WINDOW_MOVE_THRESHOLD || dy.abs() > Self::WINDOW_MOVE_THRESHOLD {
                self.window_origins.insert(w, o);
                self.store.move_window(w, dx, dy, now);
            }
        }

        for (id, frame) in snapshot.frames {
            let Some(spec) = self
                .store
                .items()
                .iter()
                .find(|it| it.id == id)
                .map(|it| it.spec.clone())
            else {
                continue;
            };
            let Some(f) = frame.filter(|r| r.width > 0.0) else {
                self.store.dismiss(&id, false);
                self.element_frames.remove(&id);
                continue;
            };
            if let Some(&old) = self.element_frames.get(&id)
                && (old.min_x() - f.min_x()).abs() <= Self::ELEMENT_MOVE_THRESHOLD
                && (old.min_y() - f.min_y()).abs() <= Self::ELEMENT_MOVE_THRESHOLD
                && (old.width - f.width).abs() <= Self::ELEMENT_MOVE_THRESHOLD
                && (old.height - f.height).abs() <= Self::ELEMENT_MOVE_THRESHOLD
            {
                continue;
            }
            let first = !self.element_frames.contains_key(&id);
            self.element_frames.insert(id.clone(), f);
            if first {
                continue;
            }
            let bounds = self.display_bounds_for(f.center());
            if let Some(place) = DrawGeometry::place(&spec, None, Some(f), bounds) {
                self.store.set_place(&id, place, now);
            }
        }

        let live: HashSet<String> = self.store.items().iter().map(|it| it.id.clone()).collect();
        self.element_frames.retain(|k, _| live.contains(k));
    }

    /// Advance one frame (60 Hz UI loop): tick store, hit-test pointer,
    /// compute click-through rects, and run 8 Hz tracking when due.
    pub fn step(&mut self, pointer: Point, now: f64, probe: Option<&mut dyn TrackProbe>) -> OverlayStep {
        self.store.tick(now);

        let hit = if self.store.items().is_empty() {
            None
        } else {
            DrawHitTest::hit(
                pointer,
                self.store.items(),
                &self.store.card_frames,
                self.store.hover.as_deref(),
                now,
                |p| self.display_bounds_for(p),
            )
        };
        let hover = match &hit {
            Some(DrawHit::Shape(id)) | Some(DrawHit::Close(id)) => Some(id.clone()),
            _ => None,
        };
        if hover != self.store.hover {
            self.store.hover = hover.clone();
        }
        let interactive = hit.is_some();

        let mut taking_clicks: Vec<Rect> = self.store.card_frames.values().copied().collect();
        if let Some(h) = self.store.hover.as_deref()
            && let Some(it) = self.store.items().iter().find(|it| it.id == h)
        {
            taking_clicks.push(DrawMetrics::close_rect(&it.spec, &it.place));
            taking_clicks.extend(DrawHitTest::solids(
                &it.spec,
                &it.place,
                self.display_bounds_for(it.place.anchor),
            ));
        }

        let mut tracked = false;
        let has_tracked = self.store.items().iter().any(|it| it.window.is_some() || it.on_element);
        if has_tracked
            && now - self.last_track >= Self::TRACK_INTERVAL_SECS
            && let Some(probe) = probe
        {
            self.last_track = now;
            let (windows, elements) = self.track_targets();
            let origins = windows.iter().map(|&w| (w, probe.window_origin(w))).collect();
            let frames = elements
                .iter()
                .map(|(id, el)| (id.clone(), probe.element_frame(el)))
                .collect();
            self.apply_track(TrackSnapshot { origins, frames }, now);
            tracked = true;
        }

        OverlayStep {
            hit,
            hover,
            interactive,
            taking_clicks,
            tracked,
        }
    }
}

// ------------------------------------------------------------------ Off-main-thread 8 Hz worker

/// Request sent to `BackgroundTrackWorker`.
struct TrackRequest {
    windows: Vec<WindowId>,
    elements: Vec<(String, TrackedElementRef)>,
}

/// Off-main-thread 8 Hz tracker worker so window & UIA polls never block the
/// overlay's 60 Hz UI loop (`trackQueue` in `DrawOverlay.swift`).
pub struct BackgroundTrackWorker {
    tx: Option<Sender<TrackRequest>>,
    rx: Receiver<TrackSnapshot>,
    in_flight: bool,
    handle: Option<JoinHandle<()>>,
}

impl BackgroundTrackWorker {
    pub fn spawn<P>(mut probe: P) -> Self
    where
        P: TrackProbe + Send + 'static,
    {
        let (req_tx, req_rx) = mpsc::channel::<TrackRequest>();
        let (res_tx, res_rx) = mpsc::channel::<TrackSnapshot>();
        let handle = thread::Builder::new()
            .name("freefall-draw-track".into())
            .spawn(move || {
                while let Ok(req) = req_rx.recv() {
                    let snap = DrawOverlayController::poll_targets(&req.windows, &req.elements, &mut probe);
                    if res_tx.send(snap).is_err() {
                        break;
                    }
                }
            })
            .ok();
        Self {
            tx: Some(req_tx),
            rx: res_rx,
            in_flight: false,
            handle,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight
    }

    /// Dispatch a poll if the worker is idle; returns true if submitted.
    pub fn request(&mut self, windows: Vec<WindowId>, elements: Vec<(String, TrackedElementRef)>) -> bool {
        if self.in_flight {
            return false;
        }
        let Some(tx) = &self.tx else {
            return false;
        };
        if tx.send(TrackRequest { windows, elements }).is_ok() {
            self.in_flight = true;
            true
        } else {
            false
        }
    }

    /// Non-blocking check for a finished snapshot.
    pub fn try_recv(&mut self) -> Option<TrackSnapshot> {
        match self.rx.try_recv() {
            Ok(snap) => {
                self.in_flight = false;
                Some(snap)
            }
            Err(_) => None,
        }
    }

    /// Blocking receive with timeout (useful for deterministic integration tests).
    pub fn recv_timeout(&mut self, timeout: Duration) -> Option<TrackSnapshot> {
        match self.rx.recv_timeout(timeout) {
            Ok(snap) => {
                self.in_flight = false;
                Some(snap)
            }
            Err(_) => None,
        }
    }
}

impl Drop for BackgroundTrackWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
