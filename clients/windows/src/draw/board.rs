//! On-screen drawing board state, lifetimes, eviction limits, secure-field
//! overlap refusal, and brain-side drawing budget.
//!
//! 1:1 OS-neutral Rust port of `DrawItem`, `DrawBoard`, `DrawError`,
//! `SecureFields` (`DrawGeometry.swift` / `DrawOverlay.swift`), and
//! `DrawBudget` (`src/freefall/draw.py`).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use super::geometry::{
    DrawColor, DrawCommand, DrawLimits, DrawPlacement, DrawShape, DrawSpec, HitTestableItem, Polyline, Rect, Rgba,
    palette,
};

/// OS-neutral window identifier (CGWindowID on macOS, HWND cast via
/// `window_id_from_hwnd` on Windows).
pub type WindowId = u64;

/// Convert a Win32 `HWND` (`isize` in `winlist`) to `WindowId`.
pub fn window_id_from_hwnd(hwnd: isize) -> WindowId {
    hwnd as usize as u64
}

static NEXT_ITEM_ID: AtomicU64 = AtomicU64::new(1);

/// Generate a unique runtime id for a `DrawItem`.
pub fn next_item_id() -> String {
    let n = NEXT_ITEM_ID.fetch_add(1, Ordering::Relaxed);
    format!("draw_{n}")
}

// ------------------------------------------------------------------ DrawItem

/// One live drawing on the board (`DrawItem` in `DrawGeometry.swift`).
#[derive(Debug, Clone, PartialEq)]
pub struct DrawItem {
    pub id: String,
    pub spec: DrawSpec,
    pub place: DrawPlacement,
    pub start: f64,
    /// When the drawing begins fading out; `+inf` for kept items and `answer` cards.
    pub until: f64,
    /// Draw-on duration (`0.45s` for shapes; `Polyline::duration` for stroke/pen/marker).
    pub draw_time: f64,
    /// The target window this drawing follows, if any.
    pub window: Option<WindowId>,
    /// True when anchored to a UIA `#N` element rather than a window offset.
    pub on_element: bool,
}

impl DrawItem {
    pub const FADE_IN: f64 = DrawLimits::FADE_IN;
    pub const FADE_OUT: f64 = DrawLimits::FADE_OUT;

    /// Compute the default draw-on duration for `spec` and `place`.
    /// Default speeds: `marker = 900`, `stroke = 1400`, `pen = 700` pt/s.
    pub fn default_draw_time(spec: &DrawSpec, place: &DrawPlacement) -> f64 {
        if spec.shape.is_ink() || spec.shape == DrawShape::Stroke {
            let speed = spec.speed.map(f64::from).unwrap_or(match spec.shape {
                DrawShape::Marker => 900.0,
                DrawShape::Stroke => 1400.0,
                _ => 700.0,
            });
            Polyline::duration(&place.points, speed)
        } else {
            DrawLimits::DEFAULT_DRAW_TIME
        }
    }

    pub fn new(spec: DrawSpec, place: DrawPlacement, start: f64) -> Self {
        Self::with_options(
            next_item_id(),
            spec,
            place,
            start,
            DrawLimits::LIFE,
            DrawLimits::DEFAULT_DRAW_TIME,
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_options(
        id: impl Into<String>,
        spec: DrawSpec,
        place: DrawPlacement,
        start: f64,
        life: f64,
        draw_time: f64,
        window: Option<WindowId>,
        on_element: bool,
    ) -> Self {
        let until = if spec.keep || spec.shape == DrawShape::Answer {
            f64::INFINITY
        } else {
            start + draw_time + life
        };
        Self {
            id: id.into(),
            spec,
            place,
            start,
            until,
            draw_time,
            window,
            on_element,
        }
    }

    /// Model-assigned `@id`, if any.
    pub fn name(&self) -> Option<&str> {
        self.spec.id.as_deref()
    }

    /// True when the item stays until explicitly erased/dismissed/cleared.
    pub fn is_kept(&self) -> bool {
        self.until.is_infinite() && self.until.is_sign_positive()
    }

    pub fn is_card(&self) -> bool {
        self.spec.shape.is_card()
    }

    /// Resolved stroke width (`DrawItem.lineWidth` in `DrawLayer.swift`).
    pub fn line_width(&self) -> f64 {
        if let Some(w) = self.spec.width {
            return f64::from(w);
        }
        match self.spec.shape {
            DrawShape::Marker => 16.0,
            DrawShape::Arrow | DrawShape::Stroke | DrawShape::Pen => 3.5,
            _ => 3.0,
        }
    }

    /// Resolved sRGB color (falls back to theme Canopy accent).
    pub fn color(&self, dark: bool) -> Rgba {
        DrawColor::rgba(self.spec.color.as_deref()).unwrap_or_else(|| palette::canopy(dark))
    }

    /// `0.0..=1.0`: fades in over `0.15s`, holds for `life`, fades out over `0.8s`.
    pub fn opacity(&self, t: f64) -> f64 {
        let in_k = ((t - self.start) / Self::FADE_IN).clamp(0.0, 1.0);
        let out_k = if self.is_kept() {
            1.0
        } else {
            ((self.until + Self::FADE_OUT - t) / Self::FADE_OUT).clamp(0.0, 1.0)
        };
        in_k * out_k
    }

    /// `0.0..=1.0` stroke draw-on progress: linear for ink/stroke, cubic ease-out
    /// `1 - (1 - u)^3` for shapes, immediately `1.0` when `reduce_motion` is true.
    pub fn progress(&self, t: f64, reduce_motion: bool) -> f64 {
        if reduce_motion || self.draw_time <= 0.0 {
            return 1.0;
        }
        let u = ((t - self.start) / self.draw_time).clamp(0.0, 1.0);
        if self.spec.shape.is_ink() || self.spec.shape == DrawShape::Stroke {
            u
        } else {
            1.0 - (1.0 - u).powi(3)
        }
    }

    pub fn gone(&self, t: f64) -> bool {
        t > self.until + Self::FADE_OUT
    }
}

impl HitTestableItem for DrawItem {
    fn hit_id(&self) -> &str {
        &self.id
    }

    fn hit_spec(&self) -> &DrawSpec {
        &self.spec
    }

    fn hit_place(&self) -> &DrawPlacement {
        &self.place
    }

    fn hit_line_width(&self) -> f64 {
        self.line_width()
    }

    fn hit_opacity(&self, time: f64) -> f64 {
        self.opacity(time)
    }
}

// ------------------------------------------------------------------ DrawError

/// Client-side draw refusals carrying exact protocol `x-client-errors` codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawError {
    Limit(String),
    Paused(String),
    SecureField(String),
    NoFrameMapping,
}

impl DrawError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Limit(_) => "draw_limit",
            Self::Paused(_) => "draw_paused",
            Self::SecureField(_) => "draw_secure_field",
            Self::NoFrameMapping => "no_frame_mapping",
        }
    }

    pub fn paused() -> Self {
        Self::Paused("draw_paused: the user turned drawing off".into())
    }

    pub fn secure_field() -> Self {
        Self::SecureField("draw_secure_field: never drawn over a password field".into())
    }
}

impl fmt::Display for DrawError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(msg) | Self::Paused(msg) | Self::SecureField(msg) => f.write_str(msg),
            Self::NoFrameMapping => f.write_str("no_frame_mapping"),
        }
    }
}

impl std::error::Error for DrawError {}

// ------------------------------------------------------------------ DrawBoard

/// Every drawing currently on screen, with capacity and kept-item caps.
/// Mirror of `DrawBoard` in `DrawGeometry.swift`.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawBoard {
    items: Vec<DrawItem>,
    pub max_on_screen: usize,
    pub max_kept: usize,
}

impl Default for DrawBoard {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawBoard {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            max_on_screen: DrawLimits::MAX_ON_SCREEN,
            max_kept: DrawLimits::MAX_KEPT,
        }
    }

    pub fn items(&self) -> &[DrawItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn kept_count(&self) -> usize {
        self.items.iter().filter(|it| it.is_kept()).count()
    }

    /// Add (or replace an item with the same `@id`). Returns the runtime ids of
    /// non-kept drawings evicted to stay within `max_on_screen`.
    pub fn add(&mut self, item: DrawItem) -> Result<Vec<String>, DrawError> {
        if let Some(name) = item.name()
            && let Some(idx) = self.items.iter().position(|it| it.name() == Some(name))
        {
            let was_kept = self.items[idx].is_kept();
            if item.is_kept() && !was_kept && self.kept_count() >= self.max_kept {
                return Err(DrawError::Limit(format!(
                    "draw_limit: at most {} kept drawings",
                    self.max_kept
                )));
            }
            self.items[idx] = item;
            return Ok(Vec::new());
        }

        if item.is_kept() && self.kept_count() >= self.max_kept {
            return Err(DrawError::Limit(format!(
                "draw_limit: at most {} kept drawings; erase some first",
                self.max_kept
            )));
        }

        let mut evicted = Vec::new();
        while self.items.len() >= self.max_on_screen {
            let Some(idx) = self.items.iter().position(|it| !it.is_kept()) else {
                return Err(DrawError::Limit(format!(
                    "draw_limit: {} drawings on screen; clear first",
                    self.max_on_screen
                )));
            };
            evicted.push(self.items.remove(idx).id);
        }
        self.items.push(item);
        Ok(evicted)
    }

    pub fn erase_name(&mut self, name: &str) -> Option<DrawItem> {
        let idx = self.items.iter().position(|it| it.name() == Some(name))?;
        Some(self.items.remove(idx))
    }

    /// Remove every drawing whose bounds (expanded by 2pt) intersect `rect` or
    /// whose anchor lies inside `rect`.
    pub fn erase_touching(&mut self, rect: Rect) -> Vec<DrawItem> {
        let mut hit = Vec::new();
        let mut kept = Vec::with_capacity(self.items.len());
        for it in self.items.drain(..) {
            if it.place.rect.inset_by(-2.0, -2.0).intersects(rect) || rect.contains_point(it.place.anchor) {
                hit.push(it);
            } else {
                kept.push(it);
            }
        }
        self.items = kept;
        hit
    }

    pub fn dismiss(&mut self, id: &str) -> Option<DrawItem> {
        let idx = self.items.iter().position(|it| it.id == id)?;
        Some(self.items.remove(idx))
    }

    pub fn dismiss_window(&mut self, window: WindowId) -> Vec<DrawItem> {
        let mut hit = Vec::new();
        let mut kept = Vec::with_capacity(self.items.len());
        for it in self.items.drain(..) {
            if it.window == Some(window) {
                hit.push(it);
            } else {
                kept.push(it);
            }
        }
        self.items = kept;
        hit
    }

    pub fn clear(&mut self) -> usize {
        let n = self.items.len();
        self.items.clear();
        n
    }

    pub fn expire(&mut self, t: f64) -> Vec<DrawItem> {
        if !self.items.iter().any(|it| it.gone(t)) {
            return Vec::new();
        }
        let mut expired = Vec::new();
        let mut live = Vec::with_capacity(self.items.len());
        for it in self.items.drain(..) {
            if it.gone(t) {
                expired.push(it);
            } else {
                live.push(it);
            }
        }
        self.items = live;
        expired
    }

    /// Translate every non-element drawing anchored to `window` by `(dx, dy)`.
    pub fn move_window(&mut self, window: WindowId, dx: f64, dy: f64) -> Vec<String> {
        let mut moved = Vec::new();
        for it in &mut self.items {
            if it.window == Some(window) && !it.on_element {
                it.place = it.place.offset_by(dx, dy);
                moved.push(it.id.clone());
            }
        }
        moved
    }

    pub fn set_place(&mut self, id: &str, place: DrawPlacement) -> bool {
        if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
            it.place = place;
            true
        } else {
            false
        }
    }

    pub fn drop_window(&mut self, window: WindowId) -> Vec<DrawItem> {
        self.dismiss_window(window)
    }
}

// ------------------------------------------------------------------ SecureFields

/// Overlap check refusing drawings over password / secure fields (`SecureFields` in `DrawOverlay.swift`).
pub struct SecureFields;

impl SecureFields {
    /// True when the drawing would overlap any known password field rectangle
    /// (4pt margin around shapes; 28x28 box around anchor union `place.rect` for
    /// point-anchored shapes & cards).
    pub fn covers(place: &DrawPlacement, shape: DrawShape, fields: &[Rect]) -> bool {
        if fields.is_empty() {
            return false;
        }
        let r = match shape {
            DrawShape::Step | DrawShape::Label | DrawShape::Text | DrawShape::Card | DrawShape::Answer => {
                Rect::new(place.anchor.x - 14.0, place.anchor.y - 14.0, 28.0, 28.0).union(place.rect)
            }
            _ => place.rect.inset_by(-4.0, -4.0),
        };
        fields.iter().any(|f| f.intersects(r))
    }
}

// ------------------------------------------------------------------ DrawBudget

/// Rate & slot budget matching `DrawBudget` in `src/freefall/draw.py`.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawBudget {
    pub per_turn: usize,
    pub per_window: usize,
    pub window_s: f64,
    pub max_kept: usize,
    pub answers_per_turn: usize,
    pub times: Vec<f64>,
    pub turn_count: usize,
    pub turn_answers: usize,
    pub kept: BTreeSet<String>,
    pub kept_anonymous: usize,
}

impl Default for DrawBudget {
    fn default() -> Self {
        Self {
            per_turn: 12,
            per_window: 24,
            window_s: 10.0,
            max_kept: DrawLimits::MAX_KEPT,
            answers_per_turn: 2,
            times: Vec::new(),
            turn_count: 0,
            turn_answers: 0,
            kept: BTreeSet::new(),
            kept_anonymous: 0,
        }
    }
}

impl DrawBudget {
    pub fn new_turn(&mut self) {
        self.turn_count = 0;
        self.turn_answers = 0;
    }

    pub fn check(&mut self, cmd: &DrawCommand, now: f64) -> Option<String> {
        let spec = match cmd {
            DrawCommand::Clear => {
                self.cleared();
                return None;
            }
            DrawCommand::Draw(s) => s,
        };
        if spec.shape == DrawShape::Erase {
            if let Some(id) = &spec.id {
                self.kept.remove(id);
            }
            return None;
        }
        let win = self.window_s;
        self.times.retain(|&t| now - t < win);
        if self.turn_count >= self.per_turn {
            return Some(format!(
                "too many drawings this turn (at most {}); clear or erase first",
                self.per_turn
            ));
        }
        if self.times.len() >= self.per_window {
            return Some(format!(
                "drawing too fast (at most {} in {:.0} s)",
                self.per_window, self.window_s
            ));
        }
        if spec.shape == DrawShape::Answer && self.turn_answers >= self.answers_per_turn {
            return Some(format!("at most {} answer cards per turn", self.answers_per_turn));
        }
        if spec.keep {
            let known = spec.id.as_deref().is_some_and(|n| self.kept.contains(n));
            if !known && self.kept.len() + self.kept_anonymous >= self.max_kept {
                return Some(format!("at most {} kept drawings; erase or clear first", self.max_kept));
            }
            match &spec.id {
                Some(name) if !name.is_empty() => {
                    self.kept.insert(name.clone());
                }
                _ => self.kept_anonymous += 1,
            }
        } else if let Some(name) = &spec.id {
            self.kept.remove(name);
        }
        self.turn_count += 1;
        if spec.shape == DrawShape::Answer {
            self.turn_answers += 1;
        }
        self.times.push(now);
        None
    }

    pub fn cleared(&mut self) {
        self.kept.clear();
        self.kept_anonymous = 0;
    }

    pub fn release(&mut self, cmd: &DrawCommand) {
        let DrawCommand::Draw(spec) = cmd else {
            return;
        };
        if !spec.keep || spec.shape == DrawShape::Erase {
            return;
        }
        if let Some(id) = &spec.id
            && !id.is_empty()
        {
            self.kept.remove(id);
        } else if self.kept_anonymous > 0 {
            self.kept_anonymous -= 1;
        }
    }

    pub fn dismissed(&mut self, ids: &[String]) {
        if !ids.is_empty() {
            for id in ids {
                self.kept.remove(id);
            }
        } else if self.kept_anonymous > 0 {
            self.kept_anonymous -= 1;
        }
    }
}
