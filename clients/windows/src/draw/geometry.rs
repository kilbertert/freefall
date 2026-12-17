//! Draw grammar, 0–1000 grid scaling, placement geometry, metrics, hit-testing,
//! Markdown answer blocks, and capture own-window filtering.
//!
//! 1:1 OS-neutral Rust port of macOS `Draw.swift`, `DrawGeometry.swift`, and
//! the geometry/hit-test portions of `DrawLayer.swift` & `DrawOverlay.swift`,
//! plus `to_frame` from `freefall/draw.py`.

use std::collections::HashMap;
use std::f64::consts::PI;

use freefall_client_core::plan::Mapping as CoreMapping;
use freefall_client_core::protocol::DisplayInfo;

// ------------------------------------------------------------------ 2D types

/// A 2D point in global points (origin at primary display top-left, Y down).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Point = Point { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn offset_by(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
        }
    }
}

/// A 2D size in points.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const ZERO: Size = Size {
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

/// An axis-aligned rectangle in global points (top-left origin, Y down).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }

    pub const fn from_origin_size(origin: Point, size: Size) -> Self {
        Self {
            x: origin.x,
            y: origin.y,
            width: size.width,
            height: size.height,
        }
    }

    pub fn min_x(self) -> f64 {
        self.x.min(self.x + self.width)
    }

    pub fn min_y(self) -> f64 {
        self.y.min(self.y + self.height)
    }

    pub fn max_x(self) -> f64 {
        self.x.max(self.x + self.width)
    }

    pub fn max_y(self) -> f64 {
        self.y.max(self.y + self.height)
    }

    pub fn mid_x(self) -> f64 {
        self.min_x() + self.width.abs() * 0.5
    }

    pub fn mid_y(self) -> f64 {
        self.min_y() + self.height.abs() * 0.5
    }

    pub fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    pub fn size(self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn center(self) -> Point {
        Point::new(self.mid_x(), self.mid_y())
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// CoreGraphics `CGRect.insetBy(dx:dy:)` semantics (negative expands).
    pub fn inset_by(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width - 2.0 * dx,
            height: self.height - 2.0 * dy,
        }
    }

    pub fn offset_by(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width,
            height: self.height,
        }
    }

    /// CoreGraphics `CGRectContainsPoint` semantics: half-open `[min, max)`.
    pub fn contains_point(self, p: Point) -> bool {
        !self.is_empty() && p.x >= self.min_x() && p.x < self.max_x() && p.y >= self.min_y() && p.y < self.max_y()
    }

    /// CoreGraphics `CGRectContainsRect` semantics.
    pub fn contains_rect(self, other: Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && other.min_x() >= self.min_x()
            && other.min_y() >= self.min_y()
            && other.max_x() <= self.max_x()
            && other.max_y() <= self.max_y()
    }

    /// CoreGraphics `CGRectIntersectsRect` semantics (non-empty overlap).
    pub fn intersects(self, other: Rect) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        self.min_x() < other.max_x()
            && other.min_x() < self.max_x()
            && self.min_y() < other.max_y()
            && other.min_y() < self.max_y()
    }

    /// Bounding union of two rectangles (`CGRect.union`).
    pub fn union(self, other: Rect) -> Rect {
        let min_x = self.min_x().min(other.min_x());
        let min_y = self.min_y().min(other.min_y());
        let max_x = self.max_x().max(other.max_x());
        let max_y = self.max_y().max(other.max_y());
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

/// A display in global points (top-left origin, Y down; secondary displays may
/// have negative origins). Mirror of `DisplayGeometry` in `Mapping.swift`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayGeometry {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub width_pt: f64,
    pub height_pt: f64,
    pub scale: f64,
}

impl DisplayGeometry {
    pub const fn new(id: u32, x: f64, y: f64, width_pt: f64, height_pt: f64, scale: f64) -> Self {
        Self {
            id,
            x,
            y,
            width_pt,
            height_pt,
            scale,
        }
    }

    pub fn from_display_info(info: &DisplayInfo) -> Self {
        Self {
            id: info.id,
            x: info.origin[0],
            y: info.origin[1],
            width_pt: info.width_pt,
            height_pt: info.height_pt,
            scale: info.scale,
        }
    }

    pub fn contains(self, gx: f64, gy: f64) -> bool {
        gx >= self.x && gx < self.x + self.width_pt && gy >= self.y && gy < self.y + self.height_pt
    }

    pub fn frame(self) -> Rect {
        Rect::new(self.x, self.y, self.width_pt, self.height_pt)
    }
}

/// Screenshot pixels <-> global points mapping. Mirror of `Mapping.swift`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawMapping {
    pub shot_w: u32,
    pub shot_h: u32,
    pub display: DisplayGeometry,
}

impl DrawMapping {
    pub fn new(shot_w: u32, shot_h: u32, display: DisplayGeometry) -> Self {
        Self {
            shot_w: shot_w.max(1),
            shot_h: shot_h.max(1),
            display,
        }
    }

    /// Build from `freefall_client_core::plan::Mapping`.
    pub fn from_core(m: CoreMapping, display_id: u32, scale: f64) -> Self {
        Self::new(
            m.frame[0],
            m.frame[1],
            DisplayGeometry::new(display_id, m.region[0], m.region[1], m.region[2], m.region[3], scale),
        )
    }

    /// Frame size whose long edge is capped at `max_edge` pixels (default 1280).
    pub fn frame_size(width_pt: f64, height_pt: f64, scale: f64, max_edge: u32) -> (u32, u32) {
        let pw = width_pt * scale;
        let ph = height_pt * scale;
        let long = pw.max(ph);
        let k = if long > max_edge as f64 {
            max_edge as f64 / long
        } else {
            1.0
        };
        ((pw * k).round().max(1.0) as u32, (ph * k).round().max(1.0) as u32)
    }

    pub fn to_global(self, x: f64, y: f64) -> Point {
        let cx = x.clamp(0.0, (self.shot_w - 1) as f64);
        let cy = y.clamp(0.0, (self.shot_h - 1) as f64);
        let gx = self.display.x + (cx + 0.5) * self.display.width_pt / self.shot_w as f64;
        let gy = self.display.y + (cy + 0.5) * self.display.height_pt / self.shot_h as f64;
        Point::new((gx * 10.0).round() / 10.0, (gy * 10.0).round() / 10.0)
    }

    pub fn to_shot(self, gx: f64, gy: f64) -> Option<(u32, u32)> {
        let lx = gx - self.display.x;
        let ly = gy - self.display.y;
        if lx < 0.0 || lx >= self.display.width_pt || ly < 0.0 || ly >= self.display.height_pt {
            return None;
        }
        Some((
            (lx * self.shot_w as f64 / self.display.width_pt) as u32,
            (ly * self.shot_h as f64 / self.display.height_pt) as u32,
        ))
    }

    pub fn scale_delta(self, dx: f64, dy: f64) -> Size {
        Size::new(
            dx * self.display.width_pt / self.shot_w as f64,
            dy * self.display.height_pt / self.shot_h as f64,
        )
    }
}

// ------------------------------------------------------------------ colors

/// Normalized sRGB color with alpha (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const fn new(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: u32, a: f64) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as f64 / 255.0,
            g: ((hex >> 8) & 0xFF) as f64 / 255.0,
            b: (hex & 0xFF) as f64 / 255.0,
            a,
        }
    }

    pub fn with_alpha(self, a: f64) -> Self {
        Self { a, ..self }
    }

    pub fn mul_alpha(self, factor: f64) -> Self {
        Self {
            a: (self.a * factor).clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn to_u8(self) -> [u8; 4] {
        [
            (self.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.b.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.a.clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    }
}

/// Theme palette tokens from `Theme.swift` used by the drawing layer & cards.
pub mod palette {
    use super::Rgba;

    pub fn canopy(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0xFF7246 } else { 0xFF6233 }, 1.0)
    }

    pub fn canopy_hi(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0xFF9C73 } else { 0xFF8F61 }, 1.0)
    }

    pub fn canopy_deep(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0xF0582B } else { 0xE34A1C }, 1.0)
    }

    pub fn ink(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0xF3F4F7 } else { 0x15171C }, 1.0)
    }

    pub fn ink2(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0xA4A9B5 } else { 0x5A606C }, 1.0)
    }

    pub fn hairline(dark: bool) -> Rgba {
        if dark {
            Rgba::from_hex(0xFFFFFF, 0.09)
        } else {
            Rgba::from_hex(0x15171C, 0.10)
        }
    }

    pub fn surface(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0x1D1F26 } else { 0xFFFFFF }, 1.0)
    }

    pub fn surface_sunken(dark: bool) -> Rgba {
        Rgba::from_hex(if dark { 0x15171C } else { 0xF2F3F5 }, 1.0)
    }

    pub fn material_tint(dark: bool) -> Rgba {
        if dark {
            Rgba::from_hex(0x1E2028, 0.78)
        } else {
            Rgba::from_hex(0xFFFFFF, 0.72)
        }
    }

    pub fn stratos() -> Rgba {
        Rgba::from_hex(0x0E1222, 1.0)
    }
}

/// 15 named drawing colors + `#RRGGBB[AA]` resolver. Mirror of `DrawColor` in `DrawGeometry.swift`.
pub struct DrawColor;

impl DrawColor {
    pub const NAMES: [(&'static str, u32); 15] = [
        ("red", 0xFF3B30),
        ("orange", 0xFF9500),
        ("yellow", 0xFFCC00),
        ("green", 0x34C759),
        ("mint", 0x00C7BE),
        ("teal", 0x30B0C7),
        ("cyan", 0x32ADE6),
        ("blue", 0x007AFF),
        ("indigo", 0x5856D6),
        ("purple", 0xAF52DE),
        ("pink", 0xFF2D55),
        ("brown", 0xA2845E),
        ("gray", 0x8E8E93),
        ("white", 0xFFFFFF),
        ("black", 0x000000),
    ];

    pub fn is_named(s: &str) -> bool {
        let low = s.to_ascii_lowercase();
        Self::NAMES.iter().any(|(name, _)| *name == low)
    }

    pub fn rgba(s: Option<&str>) -> Option<Rgba> {
        let low = s?.to_ascii_lowercase();
        if let Some((_, hex)) = Self::NAMES.iter().find(|(name, _)| *name == low) {
            return Some(Rgba::from_hex(*hex, 1.0));
        }
        let hex = low.strip_prefix('#')?;
        if hex.len() != 6 && hex.len() != 8 {
            return None;
        }
        let val = u64::from_str_radix(hex, 16).ok()?;
        if hex.len() == 6 {
            Some(Rgba::from_hex(val as u32, 1.0))
        } else {
            let alpha = ((val & 0xFF) as u8).max(DrawLimits::MIN_ALPHA);
            Some(Rgba::from_hex((val >> 8) as u32, alpha as f64 / 255.0))
        }
    }
}

// ------------------------------------------------------------------ limits & shapes

/// Limits and defaults mirrored 1:1 from `DrawLimits` & `DrawParser`.
pub struct DrawLimits;

impl DrawLimits {
    pub const MAX_LABEL: usize = 120;
    pub const MAX_TEXT: usize = 120;
    pub const MAX_CARD: usize = 600;
    pub const MAX_ANSWER: usize = 4000;
    pub const MAX_STROKE_POINTS: usize = 48;
    pub const MAX_INK_MOVES: usize = 64;
    pub const MAX_STEP: i64 = 99;
    pub const MAX_WIDTH: i64 = 24;
    pub const MIN_SPEED: i64 = 50;
    pub const MAX_SPEED: i64 = 4000;
    pub const SPEED_SLOW: i64 = 300;
    pub const SPEED_NORMAL: i64 = 700;
    pub const SPEED_FAST: i64 = 1600;
    pub const MAX_ON_SCREEN: usize = 24;
    pub const MAX_KEPT: usize = 8;
    pub const MAX_ELEMENT_ID: i64 = 100_000;
    pub const LIFE: f64 = 6.0;
    pub const FADE_IN: f64 = 0.15;
    pub const FADE_OUT: f64 = 0.8;
    pub const DEFAULT_DRAW_TIME: f64 = 0.45;
    pub const MIN_ALPHA: u8 = 0x40;
    pub const GRID: i64 = 1000;
    pub const REFUSED_ICONS: [&'static str; 2] = ["apple.logo", "applelogo"];

    pub fn speed_preset(name: &str) -> Option<i64> {
        match name.to_ascii_lowercase().as_str() {
            "slow" => Some(Self::SPEED_SLOW),
            "normal" => Some(Self::SPEED_NORMAL),
            "fast" => Some(Self::SPEED_FAST),
            _ => None,
        }
    }
}

/// All 15 drawing shapes (`DrawShape` in `Draw.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawShape {
    Box,
    Highlight,
    Circle,
    Ellipse,
    Line,
    Arrow,
    Stroke,
    Step,
    Label,
    Card,
    Text,
    Pen,
    Marker,
    Erase,
    Answer,
}

impl DrawShape {
    pub const ALL: [DrawShape; 15] = [
        Self::Box,
        Self::Highlight,
        Self::Circle,
        Self::Ellipse,
        Self::Line,
        Self::Arrow,
        Self::Stroke,
        Self::Step,
        Self::Label,
        Self::Card,
        Self::Text,
        Self::Pen,
        Self::Marker,
        Self::Erase,
        Self::Answer,
    ];

    pub const ELEMENT_SHAPES: [DrawShape; 9] = [
        Self::Box,
        Self::Highlight,
        Self::Circle,
        Self::Ellipse,
        Self::Arrow,
        Self::Step,
        Self::Label,
        Self::Card,
        Self::Answer,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Box => "box",
            Self::Highlight => "highlight",
            Self::Circle => "circle",
            Self::Ellipse => "ellipse",
            Self::Line => "line",
            Self::Arrow => "arrow",
            Self::Stroke => "stroke",
            Self::Step => "step",
            Self::Label => "label",
            Self::Card => "card",
            Self::Text => "text",
            Self::Pen => "pen",
            Self::Marker => "marker",
            Self::Erase => "erase",
            Self::Answer => "answer",
        }
    }

    pub fn from_verb(s: &str) -> Option<Self> {
        match s {
            "box" => Some(Self::Box),
            "highlight" => Some(Self::Highlight),
            "circle" => Some(Self::Circle),
            "ellipse" => Some(Self::Ellipse),
            "line" => Some(Self::Line),
            "arrow" => Some(Self::Arrow),
            "stroke" => Some(Self::Stroke),
            "step" => Some(Self::Step),
            "label" => Some(Self::Label),
            "card" => Some(Self::Card),
            "text" => Some(Self::Text),
            "pen" => Some(Self::Pen),
            "marker" => Some(Self::Marker),
            "erase" => Some(Self::Erase),
            "answer" => Some(Self::Answer),
            _ => None,
        }
    }

    /// 9 shapes that also accept `#N` (an element from the turn's table).
    pub const fn takes_element(self) -> bool {
        matches!(
            self,
            Self::Box
                | Self::Highlight
                | Self::Circle
                | Self::Ellipse
                | Self::Arrow
                | Self::Step
                | Self::Label
                | Self::Card
                | Self::Answer
        )
    }

    pub const fn takes_label(self) -> bool {
        matches!(
            self,
            Self::Box | Self::Highlight | Self::Circle | Self::Ellipse | Self::Arrow | Self::Step
        )
    }

    pub const fn needs_text(self) -> bool {
        matches!(self, Self::Label | Self::Card | Self::Text | Self::Answer)
    }

    pub const fn takes_width(self) -> bool {
        matches!(
            self,
            Self::Line
                | Self::Arrow
                | Self::Stroke
                | Self::Pen
                | Self::Marker
                | Self::Box
                | Self::Highlight
                | Self::Circle
                | Self::Ellipse
        )
    }

    pub const fn takes_icon(self) -> bool {
        matches!(self, Self::Label | Self::Card | Self::Step | Self::Answer)
    }

    pub const fn is_paced(self) -> bool {
        matches!(self, Self::Stroke | Self::Pen | Self::Marker)
    }

    /// Ink drawn at a pace, with the companion tracing the pen tip.
    pub const fn is_ink(self) -> bool {
        matches!(self, Self::Pen | Self::Marker)
    }

    pub const fn is_card(self) -> bool {
        matches!(self, Self::Card | Self::Answer)
    }
}

/// Verb aliases (`rect`/`rectangle` -> `box`, `oval` -> `ellipse`,
/// `polyline` -> `stroke`, `highlighter` -> `marker`, `badge` -> `step`,
/// `eraser` -> `erase`, `callout` -> `card`).
pub const DRAW_ALIASES: [(&str, &str); 8] = [
    ("rect", "box"),
    ("rectangle", "box"),
    ("oval", "ellipse"),
    ("polyline", "stroke"),
    ("highlighter", "marker"),
    ("badge", "step"),
    ("eraser", "erase"),
    ("callout", "card"),
];

pub fn resolve_draw_alias(verb: &str) -> &str {
    for (alias, target) in DRAW_ALIASES {
        if alias == verb {
            return target;
        }
    }
    verb
}

/// Parsed specification of one drawing line (`DrawSpec` in `Draw.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawSpec {
    pub shape: DrawShape,
    /// Frame pixels as written (empty when `element` is set or for free `answer "..."`).
    pub nums: Vec<i64>,
    pub element: Option<u32>,
    /// `K` of `step K ...`.
    pub step: Option<u32>,
    /// Label or body text.
    pub text: Option<String>,
    pub id: Option<String>,
    pub color: Option<String>,
    pub keep: bool,
    pub icon: Option<String>,
    pub width: Option<u32>,
    pub speed: Option<u32>,
    pub straight: bool,
}

impl DrawSpec {
    pub fn new(shape: DrawShape) -> Self {
        Self {
            shape,
            nums: Vec::new(),
            element: None,
            step: None,
            text: None,
            id: None,
            color: None,
            keep: false,
            icon: None,
            width: None,
            speed: None,
            straight: false,
        }
    }

    /// Guide mode always allows drawings; they never post OS input.
    pub const fn is_guide_safe(&self) -> bool {
        true
    }

    pub const fn is_mutating(&self) -> bool {
        false
    }
}

/// A parsed draw command: either a `DrawSpec` or `clear`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawCommand {
    Draw(DrawSpec),
    Clear,
}

impl DrawCommand {
    pub const fn is_guide_safe(&self) -> bool {
        true
    }

    pub const fn is_show(&self) -> bool {
        true
    }

    pub const fn is_mutating(&self) -> bool {
        false
    }

    pub fn element(&self) -> Option<u32> {
        match self {
            Self::Draw(spec) => spec.element,
            Self::Clear => None,
        }
    }
}

/// Result of parsing a line as a draw command (`None` means prose / not a draw line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawParseOutcome {
    Command(DrawCommand),
    Rejected(String),
}

// ------------------------------------------------------------------ safety helpers

/// `[text](url)` becomes `text` and `<scheme:...>` becomes `scheme:...`.
/// Mirror of `DrawParser.stripLinks` and `draw.strip_links`.
pub fn strip_links(s: &str) -> String {
    let step1 = strip_md_links(s);
    strip_autolinks(&step1)
}

fn strip_md_links(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            // Find first ']' without crossing '\n'.
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b']' && bytes[j] != b'\n' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b']' && j + 1 < bytes.len() && bytes[j + 1] == b'(' {
                let mut k = j + 2;
                while k < bytes.len() && bytes[k] != b')' && bytes[k] != b'\n' {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b')' {
                    out.push_str(&s[i + 1..j]);
                    i = k + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_autolinks(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
            let mut j = i + 2;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'+' | b'.' | b'-')) {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                let mut k = j + 1;
                let mut ok = false;
                while k < bytes.len() {
                    let ch = s[k..].chars().next().unwrap();
                    if ch == '>' {
                        ok = true;
                        break;
                    }
                    if ch.is_whitespace() {
                        break;
                    }
                    k += ch.len_utf8();
                }
                if ok {
                    out.push_str(&s[i + 1..k]);
                    i = k + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn starts_with_word(chars: &[char], idx: usize, pat: &str) -> Option<usize> {
    let mut i = idx;
    for pc in pat.chars() {
        if chars.get(i) != Some(&pc) {
            return None;
        }
        i += 1;
    }
    if i == chars.len() || !is_word_char(chars[i]) {
        Some(i)
    } else {
        None
    }
}

/// Fail-closed check refusing drawings that ask the user for a password, PIN,
/// passcode, passphrase, or 2FA/verification/security/one-time/login/SMS/auth code.
/// Exact mirror of `DrawParser.asksForSecret` and `draw._ASKS_SECRET`.
pub fn asks_for_secret(s: &str) -> bool {
    const VERBS: &[&str] = &[
        "enter", "type", "give", "send", "share", "tell", "provide", "paste", "input", "write", "re-enter", "reenter",
        "confirm", "submit", "say", "read out", "what's", "what is",
    ];
    const NOUNS: &[&str] = &[
        "password",
        "passcode",
        "passphrase",
        "pin",
        "verification code",
        "security code",
        "one-time code",
        "one time code",
        "2fa code",
        "login code",
        "sms code",
        "authentication code",
    ];

    let chars: Vec<char> = s.chars().map(|c| c.to_ascii_lowercase()).collect();
    for i in 0..chars.len() {
        if i > 0 && is_word_char(chars[i - 1]) {
            continue;
        }
        for verb in VERBS {
            let Some(after_verb) = starts_with_word(&chars, i, verb) else {
                continue;
            };
            // Match `[^.\n]{0,30}?` followed by `\b<noun>s?\b`.
            let max_gap = 30.min(chars.len().saturating_sub(after_verb));
            for gap in 0..=max_gap {
                if gap > 0 {
                    let prev = chars[after_verb + gap - 1];
                    if prev == '.' || prev == '\n' {
                        break;
                    }
                }
                let p = after_verb + gap;
                if p >= chars.len() {
                    break;
                }
                if p > 0 && is_word_char(chars[p - 1]) {
                    continue;
                }
                for noun in NOUNS {
                    let mut k = p;
                    let mut matched = true;
                    for nc in noun.chars() {
                        if chars.get(k) != Some(&nc) {
                            matched = false;
                            break;
                        }
                        k += 1;
                    }
                    if !matched {
                        continue;
                    }
                    // Optional plural 's' followed by word boundary.
                    if chars.get(k) == Some(&'s') && (k + 1 == chars.len() || !is_word_char(chars[k + 1])) {
                        return true;
                    }
                    if k == chars.len() || !is_word_char(chars[k]) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

// ------------------------------------------------------------------ parser

fn clean_line(line: &str) -> String {
    let mut s = line
        .replace(['\u{201C}', '\u{201D}', '\u{201E}'], "\"")
        .replace(['\u{2018}', '\u{2019}'], "'");
    s = s.trim().to_string();

    // Strip one prefix: bullets `[-*•>]+\s*`, numbering `\d+[.)]\s+`, or backticks `` `+ ``.
    if let Some(rest) = strip_one_prefix(&s) {
        s = rest.to_string();
    }
    while s.ends_with('`') {
        s.pop();
    }
    s = s.trim().to_string();

    // `verb(args)` or `verb(args);` -> `verb args`
    let trimmed_semi = s.trim_end().trim_end_matches(';').trim_end();
    if let (Some(open), Some(close)) = (trimmed_semi.find('('), trimmed_semi.rfind(')'))
        && close == trimmed_semi.len() - 1
        && open > 0
        && trimmed_semi[..open]
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '_')
    {
        return format!("{} {}", &trimmed_semi[..open], &trimmed_semi[open + 1..close]);
    }
    s
}

fn strip_one_prefix(s: &str) -> Option<&str> {
    let mut chars = s.char_indices().peekable();
    let &(_, first) = chars.peek()?;
    if matches!(first, '-' | '*' | '\u{2022}' | '>') {
        while let Some(&(_, c)) = chars.peek() {
            if matches!(c, '-' | '*' | '\u{2022}' | '>') {
                chars.next();
            } else {
                break;
            }
        }
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        let idx = chars.peek().map_or(s.len(), |&(i, _)| i);
        return Some(&s[idx..]);
    }
    if first == '`' {
        while let Some(&(_, '`')) = chars.peek() {
            chars.next();
        }
        let idx = chars.peek().map_or(s.len(), |&(i, _)| i);
        return Some(&s[idx..]);
    }
    if first.is_ascii_digit() {
        while let Some(&(_, c)) = chars.peek() {
            if c.is_ascii_digit() {
                chars.next();
            } else {
                break;
            }
        }
        if let Some(&(_, '.' | ')')) = chars.peek() {
            chars.next();
            let mut ws = false;
            while let Some(&(_, c)) = chars.peek() {
                if c.is_whitespace() {
                    ws = true;
                    chars.next();
                } else {
                    break;
                }
            }
            if ws {
                let idx = chars.peek().map_or(s.len(), |&(i, _)| i);
                return Some(&s[idx..]);
            }
        }
    }
    None
}

/// Split on spaces and commas outside quotes (mirror of `DrawParser.tokens`).
pub fn tokenize_draw(rest: &str) -> Result<Vec<String>, &'static str> {
    let chars: Vec<char> = rest.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            return Ok(out);
        }
        let start = i;
        let q = chars[i];
        if q == '"' || q == '\'' {
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err("unterminated quoted string"),
                    Some(&c) if c == q => {
                        i += 1;
                        break;
                    }
                    Some('\\') => match chars.get(i + 1) {
                        Some(&n) if n != '\n' => i += 2,
                        _ => return Err("unterminated quoted string"),
                    },
                    Some(_) => i += 1,
                }
            }
        } else {
            while i < chars.len() && !(chars[i].is_whitespace() || matches!(chars[i], ',' | '"' | '\'')) {
                i += 1;
            }
        }
        out.push(chars[start..i].iter().collect());
    }
}

fn is_quoted(t: &str) -> bool {
    let mut chars = t.chars();
    match (chars.next(), chars.next_back()) {
        (Some(a), Some(b)) => (a == '"' || a == '\'') && a == b,
        _ => false,
    }
}

fn unquote(text: &str) -> String {
    let s = text.trim();
    if !is_quoted(s) {
        return s.to_string();
    }
    let inner: Vec<char> = s[1..s.len() - 1].chars().collect();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        if inner[i] == '\\' && i + 1 < inner.len() {
            match inner[i + 1] {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                c @ ('"' | '\'' | '\\') => out.push(c),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            i += 2;
        } else {
            out.push(inner[i]);
            i += 1;
        }
    }
    out
}

fn parse_number(t: &str) -> Option<i64> {
    let bytes = t.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = usize::from(bytes[0] == b'-');
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == int_start {
        return None;
    }
    if i < bytes.len() {
        if bytes[i] != b'.' {
            return None;
        }
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start || i != bytes.len() {
            return None;
        }
    }
    let v: f64 = t.parse().ok()?;
    if !v.is_finite() || v < i32::MIN as f64 || v > i32::MAX as f64 {
        return None;
    }
    Some(v.round_ties_even() as i64)
}

fn parse_element_ref(t: &str) -> Option<i64> {
    let digits = t.strip_prefix('#')?;
    if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn is_valid_id(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 24
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_valid_hex_color(c: &str) -> bool {
    let Some(hex) = c.strip_prefix('#') else {
        return false;
    };
    (hex.len() == 6 || hex.len() == 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_icon(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.')
}

fn parse_text(raw: &str, shape: DrawShape) -> Result<String, String> {
    let verb = shape.as_str();
    let t = unquote(raw);
    if matches!(shape, DrawShape::Card | DrawShape::Answer) {
        let limit = if shape == DrawShape::Card {
            DrawLimits::MAX_CARD
        } else {
            DrawLimits::MAX_ANSWER
        };
        let trimmed = t.trim();
        if trimmed.is_empty() {
            return Err(format!("{verb} needs text"));
        }
        if trimmed.chars().count() > limit {
            return Err(format!("{verb} text longer than {limit} chars"));
        }
        if trimmed.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return Err(format!("{verb} text has control characters"));
        }
        let plain = strip_links(trimmed);
        if asks_for_secret(&plain) {
            return Err(format!(
                "{verb} text asks for a password or code: Freefall never asks for one on screen"
            ));
        }
        return Ok(plain);
    }
    let squashed = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let limit = if shape == DrawShape::Text {
        DrawLimits::MAX_TEXT
    } else {
        DrawLimits::MAX_LABEL
    };
    if shape.needs_text() && squashed.is_empty() {
        return Err(format!("{verb} needs text"));
    }
    if squashed.chars().count() > limit || squashed.chars().any(char::is_control) {
        return Err(format!("{verb} text must be 1-{limit} printable chars on one line"));
    }
    if asks_for_secret(&squashed) {
        return Err(format!(
            "{verb} text asks for a password or code: Freefall never asks for one on screen"
        ));
    }
    Ok(squashed)
}

fn needs_message(shape: DrawShape) -> &'static str {
    match shape {
        DrawShape::Box => "box needs X Y W H or #N",
        DrawShape::Highlight => "highlight needs X Y W H",
        DrawShape::Ellipse => "ellipse needs X Y W H or #N",
        DrawShape::Circle => "circle needs X Y R",
        DrawShape::Line => "line needs X1 Y1 X2 Y2",
        DrawShape::Arrow => "arrow needs X1 Y1 X2 Y2",
        DrawShape::Label => "label needs X Y \"text\" or #N \"text\"",
        DrawShape::Card => "card needs X Y \"text\" or #N \"text\"",
        DrawShape::Text => "text needs X Y \"text\"",
        DrawShape::Stroke => "stroke needs 2-48 points: X1 Y1 X2 Y2 ...",
        DrawShape::Pen => "pen needs X Y then moves DX DY",
        DrawShape::Marker => "marker needs X Y then moves DX DY",
        DrawShape::Step => "step needs K X Y or K #N",
        DrawShape::Erase => "erase needs @id or X Y W H",
        DrawShape::Answer => "answer needs \"text\" (answer \"...\", answer #N \"...\", answer X Y \"...\")",
    }
}

fn fixed_num_count(shape: DrawShape) -> Option<usize> {
    match shape {
        DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse | DrawShape::Line | DrawShape::Arrow => Some(4),
        DrawShape::Circle => Some(3),
        DrawShape::Label | DrawShape::Card | DrawShape::Text => Some(2),
        _ => None,
    }
}

fn parse_options(spec: &mut DrawSpec, opts: &[String]) -> Result<(), String> {
    let verb = spec.shape.as_str();
    for o in opts {
        let (raw_key, eq, value) = match o.split_once('=') {
            Some((k, v)) => (k, true, v),
            None => (o.as_str(), false, ""),
        };
        let key = raw_key.to_ascii_lowercase();
        if o.starts_with('@') || (key == "id" && eq) {
            let name = o.strip_prefix('@').unwrap_or(value);
            if !is_valid_id(name) {
                return Err(format!("bad id '{o}': 1-24 letters, digits, - or _"));
            }
            spec.id = Some(name.to_string());
        } else if key == "keep" && !eq {
            spec.keep = true;
        } else if key == "straight" && !eq && spec.shape == DrawShape::Arrow {
            spec.straight = true;
        } else if ((key == "color" || key == "colour") && eq) || (!eq && DrawColor::is_named(&key)) {
            let c = if eq { value } else { key.as_str() };
            if DrawColor::is_named(c) {
                spec.color = Some(c.to_ascii_lowercase());
            } else if is_valid_hex_color(c) {
                if c.len() == 9 {
                    let a = u8::from_str_radix(&c[7..9], 16).unwrap_or(0);
                    if a < DrawLimits::MIN_ALPHA {
                        return Err(format!(
                            "color '{c}' is nearly invisible: alpha at least {:02x}",
                            DrawLimits::MIN_ALPHA
                        ));
                    }
                }
                spec.color = Some(c.to_ascii_lowercase());
            } else {
                return Err(format!(
                    "unknown color '{c}': use a name (red, orange, yellow, green, mint, teal...) or #RRGGBB"
                ));
            }
        } else if key == "icon" && eq && spec.shape.takes_icon() {
            if !is_valid_icon(value) {
                return Err(format!("bad icon '{value}': an SF Symbol name like star.fill"));
            }
            if DrawLimits::REFUSED_ICONS.contains(&value) {
                return Err(format!(
                    "icon '{value}' is not allowed: a drawing never wears the system's marks"
                ));
            }
            spec.icon = Some(value.to_string());
        } else if key == "width" && eq && spec.shape.takes_width() {
            match parse_number(value) {
                Some(w) if (1..=DrawLimits::MAX_WIDTH).contains(&w) => spec.width = Some(w as u32),
                _ => return Err(format!("width must be 1-{}", DrawLimits::MAX_WIDTH)),
            }
        } else if key == "speed" && eq && spec.shape.is_paced() {
            let s = DrawLimits::speed_preset(value).or_else(|| parse_number(value));
            match s {
                Some(v) if (DrawLimits::MIN_SPEED..=DrawLimits::MAX_SPEED).contains(&v) => {
                    spec.speed = Some(v as u32);
                }
                _ => {
                    return Err(format!(
                        "speed must be slow, normal, fast or {}-{}",
                        DrawLimits::MIN_SPEED,
                        DrawLimits::MAX_SPEED
                    ));
                }
            }
        } else {
            return Err(format!("unknown {verb} option '{o}'"));
        }
    }
    Ok(())
}

fn validate_geometry(
    spec: &mut DrawSpec,
    nums: Vec<i64>,
    width: Option<i64>,
    height: Option<i64>,
) -> Result<(), String> {
    let shape = spec.shape;
    let verb = shape.as_str();
    let n = nums.len();
    let in_bounds = |x: i64, y: i64| match (width, height) {
        (Some(w), Some(h)) => x >= 0 && x < w && y >= 0 && y < h,
        _ => x >= 0 && y >= 0,
    };

    if let Some(expected) = fixed_num_count(shape) {
        if n != expected {
            return Err(needs_message(shape).into());
        }
    } else {
        match shape {
            DrawShape::Step => {
                if n != 2 {
                    return Err(needs_message(shape).into());
                }
            }
            DrawShape::Stroke => {
                if n % 2 != 0 || !(4..=2 * DrawLimits::MAX_STROKE_POINTS).contains(&n) {
                    return Err(needs_message(shape).into());
                }
            }
            DrawShape::Pen | DrawShape::Marker => {
                if n % 2 != 0 || !(4..=2 + 2 * DrawLimits::MAX_INK_MOVES).contains(&n) {
                    return Err(format!(
                        "{verb} needs X Y then 1-{} moves DX DY",
                        DrawLimits::MAX_INK_MOVES
                    ));
                }
            }
            DrawShape::Erase => {
                let id_only = n == 0 && spec.id.is_some() && spec.color.is_none() && !spec.keep && spec.icon.is_none();
                let rect_only =
                    n == 4 && spec.id.is_none() && spec.color.is_none() && !spec.keep && spec.icon.is_none();
                if !id_only && !rect_only {
                    return Err(needs_message(shape).into());
                }
            }
            DrawShape::Answer if n != 0 && n != 2 => {
                return Err(needs_message(shape).into());
            }
            _ => {}
        }
    }

    match shape {
        DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse => {
            let (x, y, bw, bh) = (nums[0], nums[1], nums[2], nums[3]);
            if !in_bounds(x, y) {
                return Err(format!("{verb} corner {x},{y} outside screenshot"));
            }
            if bw <= 0 || bh <= 0 {
                return Err(format!("{verb} needs positive W H"));
            }
            if let (Some(w), Some(h)) = (width, height)
                && (x + bw > w || y + bh > h)
            {
                return Err(format!("{verb} {x},{y} {bw}x{bh} runs outside screenshot"));
            }
        }
        DrawShape::Erase if n == 4 => {
            let (x, y, bw, bh) = (nums[0], nums[1], nums[2], nums[3]);
            if !in_bounds(x, y) {
                return Err(format!("{verb} corner {x},{y} outside screenshot"));
            }
            if bw <= 0 || bh <= 0 {
                return Err(format!("{verb} needs positive W H"));
            }
            if let (Some(w), Some(h)) = (width, height)
                && (x + bw > w || y + bh > h)
            {
                return Err(format!("{verb} {x},{y} {bw}x{bh} runs outside screenshot"));
            }
        }
        DrawShape::Circle => {
            let (x, y, r) = (nums[0], nums[1], nums[2]);
            if !in_bounds(x, y) {
                return Err(format!("circle centre {x},{y} outside screenshot"));
            }
            if r <= 0 {
                return Err("circle needs a positive R".into());
            }
            if let (Some(w), Some(h)) = (width, height)
                && r > w.max(h)
            {
                return Err("circle R larger than the screenshot".into());
            }
        }
        DrawShape::Line | DrawShape::Arrow => {
            let (x1, y1, x2, y2) = (nums[0], nums[1], nums[2], nums[3]);
            if !(in_bounds(x1, y1) && in_bounds(x2, y2)) {
                return Err(format!("{verb} point outside screenshot"));
            }
            if x1 == x2 && y1 == y2 {
                return Err(format!("{verb} needs two different points"));
            }
        }
        DrawShape::Stroke => {
            for pair in nums.chunks_exact(2) {
                if !in_bounds(pair[0], pair[1]) {
                    return Err("stroke point outside screenshot".into());
                }
            }
        }
        DrawShape::Pen | DrawShape::Marker => {
            let (mut cx, mut cy) = (nums[0], nums[1]);
            if !in_bounds(cx, cy) {
                return Err(format!("{verb} start {cx},{cy} outside screenshot"));
            }
            for delta in nums[2..].chunks_exact(2) {
                cx += delta[0];
                cy += delta[1];
                if !in_bounds(cx, cy) {
                    return Err(format!("{verb} runs outside screenshot at {cx},{cy}"));
                }
            }
        }
        _ => {
            if n == 2 && !in_bounds(nums[0], nums[1]) {
                return Err(format!("{verb} {},{} outside screenshot", nums[0], nums[1]));
            }
        }
    }

    spec.nums = nums;
    Ok(())
}

/// Parse one line as a draw command (`box`, `clear`, `ink box`, aliases, etc.).
/// Returns `None` for blank lines, comments, non-draw verbs, and capitalized prose.
pub fn parse_draw_line(line: &str, width: Option<i64>, height: Option<i64>) -> Option<DrawParseOutcome> {
    let s = clean_line(line);
    if s.is_empty() || s.starts_with('#') || s.starts_with("//") {
        return None;
    }
    let verb_end = s
        .find(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
        .unwrap_or(s.len());
    if verb_end == 0 {
        return None;
    }
    let verb_word = &s[..verb_end];
    let after = &s[verb_end..];
    if after.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let verb_raw = verb_word.to_ascii_lowercase();
    let mut rest = after.trim();
    let mut verb = resolve_draw_alias(&verb_raw).to_string();
    let mut effective_word = verb_word;

    if verb == "ink" {
        let sub_end = rest
            .find(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
            .unwrap_or(rest.len());
        let sub_word = &rest[..sub_end];
        let sub_after = &rest[sub_end..];
        let sub_low = sub_word.to_ascii_lowercase();
        let sub_verb = resolve_draw_alias(&sub_low);
        let valid_boundary = sub_after.chars().next().is_none_or(|c| !c.is_alphanumeric());
        let valid_sub =
            sub_end > 0 && valid_boundary && (sub_verb == "clear" || DrawShape::from_verb(sub_verb).is_some());
        if !valid_sub {
            return if verb_word.chars().next().is_some_and(char::is_uppercase) {
                None
            } else {
                Some(DrawParseOutcome::Rejected(
                    "ink needs a shape: box, circle, arrow, line, pen, clear...".into(),
                ))
            };
        }
        verb = sub_verb.to_string();
        rest = sub_after.trim();
        effective_word = "ink";
    }

    let prose_ok = effective_word.chars().next().is_some_and(char::is_uppercase);
    let bad = |reason: String| {
        if prose_ok {
            None
        } else {
            Some(DrawParseOutcome::Rejected(reason))
        }
    };

    if verb == "clear" {
        return if rest.is_empty() {
            Some(DrawParseOutcome::Command(DrawCommand::Clear))
        } else {
            None
        };
    }

    let shape = DrawShape::from_verb(&verb)?;
    let mut toks = match tokenize_draw(rest) {
        Ok(t) => t,
        Err(e) => return bad(e.into()),
    };

    if shape == DrawShape::Answer
        && let Some(first_tok) = toks.first_mut()
        && let Some(stripped) = first_tok.strip_prefix(':')
    {
        *first_tok = stripped.to_string();
        if first_tok.is_empty() {
            toks.remove(0);
        }
    }

    let first = toks.first().map(String::as_str).unwrap_or("");
    let mut starts = !first.is_empty()
        && (parse_number(first).is_some()
            || parse_element_ref(first).is_some()
            || is_quoted(first)
            || (shape == DrawShape::Erase && first.starts_with('@')));

    if shape == DrawShape::Answer && !toks.is_empty() && !starts && !prose_ok {
        let mut body = rest.trim();
        if let Some(stripped) = body.strip_prefix(':') {
            body = stripped.trim();
        }
        toks = vec![format!("\"{}\"", body.replace('"', "\\\""))];
        starts = true;
    }

    if !starts {
        return None;
    }

    let mut spec = DrawSpec::new(shape);
    let mut i = 0;
    let mut nums = Vec::new();

    if shape == DrawShape::Step {
        let Some(k) = parse_number(toks[0].as_str()) else {
            return bad(needs_message(DrawShape::Step).into());
        };
        if !(1..=DrawLimits::MAX_STEP).contains(&k) {
            return bad(format!("step number must be 1-{}", DrawLimits::MAX_STEP));
        }
        spec.step = Some(k as u32);
        i = 1;
    }

    if i < toks.len()
        && let Some(n) = parse_element_ref(&toks[i])
    {
        if !shape.takes_element() {
            return bad(format!("{verb} takes coordinates, not #N"));
        }
        if !(1..=DrawLimits::MAX_ELEMENT_ID).contains(&n) {
            return bad(format!("no element #{n} in the table"));
        }
        spec.element = Some(n as u32);
        i += 1;
    } else {
        while i < toks.len() {
            if let Some(v) = parse_number(&toks[i]) {
                nums.push(v);
                i += 1;
            } else {
                break;
            }
        }
    }

    if i < toks.len() && is_quoted(&toks[i]) {
        let parsed = match parse_text(&toks[i], shape) {
            Ok(t) => t,
            Err(e) => return bad(e),
        };
        if !(shape.takes_label() || shape.needs_text()) {
            return bad(format!("{verb} takes no text"));
        }
        spec.text = Some(parsed);
        i += 1;
    }

    if let Err(e) = parse_options(&mut spec, &toks[i..]) {
        return bad(e);
    }

    if shape.needs_text() && spec.text.is_none() {
        return bad(needs_message(shape).into());
    }

    if spec.element.is_none()
        && let Err(e) = validate_geometry(&mut spec, nums, width, height)
    {
        return bad(e);
    }

    if spec.text.as_deref() == Some("") {
        spec.text = None;
    }

    Some(DrawParseOutcome::Command(DrawCommand::Draw(spec)))
}

fn quote_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Format a `DrawCommand` into its canonical wire line (mirror of `draw.format_line`).
pub fn format_draw_line(cmd: &DrawCommand) -> String {
    let spec = match cmd {
        DrawCommand::Clear => return "clear".into(),
        DrawCommand::Draw(s) => s,
    };
    let mut parts = vec![spec.shape.as_str().to_string()];
    if let Some(k) = spec.step {
        parts.push(k.to_string());
    }
    if let Some(el) = spec.element {
        parts.push(format!("#{el}"));
    } else {
        for v in &spec.nums {
            parts.push(v.to_string());
        }
    }
    if let Some(t) = &spec.text
        && !t.is_empty()
    {
        parts.push(quote_text(t));
    }
    if let Some(id) = &spec.id {
        parts.push(format!("@{id}"));
    }
    if let Some(c) = &spec.color {
        parts.push(format!("color={c}"));
    }
    if let Some(icon) = &spec.icon {
        parts.push(format!("icon={icon}"));
    }
    if let Some(w) = spec.width {
        parts.push(format!("width={w}"));
    }
    if let Some(s) = spec.speed {
        parts.push(format!("speed={s}"));
    }
    if spec.straight {
        parts.push("straight".into());
    }
    if spec.keep {
        parts.push("keep".into());
    }
    parts.join(" ")
}

// ------------------------------------------------------------------ 0-1000 scaling

/// Scale a 0–1000 normalized grid coordinate into frame pixels (`grid_to_px`).
pub fn grid_to_px(value: i64, size: i64) -> i64 {
    if size <= 0 {
        return 0;
    }
    let v = value.clamp(0, DrawLimits::GRID - 1);
    ((v as f64 / DrawLimits::GRID as f64 * size as f64) as i64).clamp(0, size - 1)
}

/// Scale a 0–1000 normalized grid length into frame pixels, at least 1 (`grid_len_to_px`).
pub fn grid_len_to_px(value: i64, size: i64) -> i64 {
    if size <= 0 {
        return 1;
    }
    let v = value.clamp(0, DrawLimits::GRID);
    ((v as f64 / DrawLimits::GRID as f64 * size as f64).round_ties_even() as i64).max(1)
}

/// Scale a draw command written on the 0–1000 grid into frame pixels (`width x height`),
/// clipping box/highlight/ellipse/erase extents to frame bounds and rejecting
/// degenerate single-pixel lines, arrows, pens, and markers.
/// 1:1 mirror of `draw.py:to_frame`.
pub fn scale_to_frame(cmd: &DrawCommand, width: i64, height: i64) -> Result<DrawCommand, String> {
    let spec = match cmd {
        DrawCommand::Clear => return Ok(DrawCommand::Clear),
        DrawCommand::Draw(s) => s,
    };
    if spec.element.is_some() || spec.nums.is_empty() {
        return Ok(DrawCommand::Draw(spec.clone()));
    }
    let mut out = spec.clone();
    let verb = spec.shape.as_str();
    match spec.shape {
        DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse | DrawShape::Erase if spec.nums.len() == 4 => {
            let x = grid_to_px(spec.nums[0], width);
            let y = grid_to_px(spec.nums[1], height);
            let bw = grid_len_to_px(spec.nums[2], width).min((width - x).max(1));
            let bh = grid_len_to_px(spec.nums[3], height).min((height - y).max(1));
            out.nums = vec![x, y, bw, bh];
        }
        DrawShape::Circle if spec.nums.len() == 3 => {
            let x = grid_to_px(spec.nums[0], width);
            let y = grid_to_px(spec.nums[1], height);
            let mean_side = ((width + height) as f64 * 0.5).round_ties_even() as i64;
            let r = grid_len_to_px(spec.nums[2], mean_side);
            out.nums = vec![x, y, r];
        }
        DrawShape::Line | DrawShape::Arrow if spec.nums.len() == 4 => {
            let x1 = grid_to_px(spec.nums[0], width);
            let y1 = grid_to_px(spec.nums[1], height);
            let x2 = grid_to_px(spec.nums[2], width);
            let y2 = grid_to_px(spec.nums[3], height);
            if x1 == x2 && y1 == y2 {
                return Err(format!("{verb} needs two different points in pixels"));
            }
            out.nums = vec![x1, y1, x2, y2];
        }
        DrawShape::Stroke => {
            let mut scaled = Vec::with_capacity(spec.nums.len());
            for pair in spec.nums.chunks_exact(2) {
                scaled.push(grid_to_px(pair[0], width));
                scaled.push(grid_to_px(pair[1], height));
            }
            out.nums = scaled;
        }
        DrawShape::Pen | DrawShape::Marker if spec.nums.len() >= 4 => {
            // Scale each cumulative endpoint before taking integer diffs so small
            // moves do not suffer cumulative rounding drift.
            let mut gx = spec.nums[0];
            let mut gy = spec.nums[1];
            let mut x = grid_to_px(gx, width);
            let mut y = grid_to_px(gy, height);
            let mut scaled = Vec::with_capacity(spec.nums.len());
            scaled.push(x);
            scaled.push(y);
            let mut moved = false;
            for delta in spec.nums[2..].chunks_exact(2) {
                gx += delta[0];
                gy += delta[1];
                let nx = grid_to_px(gx, width);
                let ny = grid_to_px(gy, height);
                let dx = nx - x;
                let dy = ny - y;
                if dx != 0 || dy != 0 {
                    moved = true;
                }
                scaled.push(dx);
                scaled.push(dy);
                x = nx;
                y = ny;
            }
            if !moved {
                return Err(format!("{verb} needs a path longer than one pixel"));
            }
            out.nums = scaled;
        }
        _ if spec.nums.len() == 2 => {
            out.nums = vec![grid_to_px(spec.nums[0], width), grid_to_px(spec.nums[1], height)];
        }
        _ => {}
    }
    Ok(DrawCommand::Draw(out))
}

// ------------------------------------------------------------------ placement & curves

/// Where a drawing lands in global points (`DrawPlacement` in `DrawGeometry.swift`).
#[derive(Debug, Clone, PartialEq)]
pub struct DrawPlacement {
    pub rect: Rect,
    pub points: Vec<Point>,
    pub anchor: Point,
}

impl DrawPlacement {
    pub fn new(rect: Rect) -> Self {
        Self {
            rect,
            points: Vec::new(),
            anchor: Point::new(rect.mid_x(), rect.max_y()),
        }
    }

    pub fn with_points(rect: Rect, points: Vec<Point>, anchor: Option<Point>) -> Self {
        Self {
            rect,
            points,
            anchor: anchor.unwrap_or_else(|| Point::new(rect.mid_x(), rect.max_y())),
        }
    }

    pub fn offset_by(&self, dx: f64, dy: f64) -> Self {
        Self {
            rect: self.rect.offset_by(dx, dy),
            points: self.points.iter().map(|p| p.offset_by(dx, dy)).collect(),
            anchor: self.anchor.offset_by(dx, dy),
        }
    }
}

/// Pure placement and arrow geometry (`DrawGeometry` in `DrawGeometry.swift`).
pub struct DrawGeometry;

impl DrawGeometry {
    pub fn place(
        spec: &DrawSpec,
        mapping: Option<DrawMapping>,
        element: Option<Rect>,
        bounds: Option<Rect>,
    ) -> Option<DrawPlacement> {
        if let Some(el) = element {
            return Self::place_on_element(spec, el, bounds);
        }
        let n = &spec.nums;
        if spec.shape == DrawShape::Answer && n.is_empty() {
            return None; // client places near pointer / top-right corner
        }
        let m = mapping?;
        let g = |x: i64, y: i64| m.to_global(x as f64, y as f64);
        let len = |dx: i64, dy: i64| m.scale_delta(dx as f64, dy as f64);

        match spec.shape {
            DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse | DrawShape::Erase => {
                if n.len() != 4 {
                    return None;
                }
                let a = g(n[0], n[1]);
                let s = len(n[2], n[3]);
                let half = len(1, 1);
                let r = Rect::new(a.x - half.width * 0.5, a.y - half.height * 0.5, s.width, s.height);
                Some(DrawPlacement::new(r))
            }
            DrawShape::Circle => {
                if n.len() != 3 {
                    return None;
                }
                let c = g(n[0], n[1]);
                let r = n[2] as f64 * m.display.width_pt / m.shot_w as f64;
                Some(DrawPlacement::new(Rect::new(c.x - r, c.y - r, 2.0 * r, 2.0 * r)))
            }
            DrawShape::Line | DrawShape::Arrow => {
                if n.len() != 4 {
                    return None;
                }
                let a = g(n[0], n[1]);
                let b = g(n[2], n[3]);
                Some(DrawPlacement::with_points(Self::bounding(&[a, b]), vec![a, b], Some(a)))
            }
            DrawShape::Stroke => {
                if n.len() < 4 || n.len() % 2 != 0 {
                    return None;
                }
                let pts: Vec<Point> = n.chunks_exact(2).map(|p| g(p[0], p[1])).collect();
                Some(DrawPlacement::with_points(Self::bounding(&pts), pts, None))
            }
            DrawShape::Pen | DrawShape::Marker => {
                if n.len() < 4 {
                    return None;
                }
                let (mut x, mut y) = (n[0], n[1]);
                let mut pts = vec![g(x, y)];
                for delta in n[2..].chunks_exact(2) {
                    x += delta[0];
                    y += delta[1];
                    pts.push(g(x, y));
                }
                Some(DrawPlacement::with_points(Self::bounding(&pts), pts, None))
            }
            DrawShape::Step | DrawShape::Label | DrawShape::Card | DrawShape::Text | DrawShape::Answer => {
                if n.len() != 2 {
                    return None;
                }
                let p = g(n[0], n[1]);
                Some(DrawPlacement::with_points(
                    Rect::new(p.x - 13.0, p.y - 13.0, 26.0, 26.0),
                    Vec::new(),
                    Some(p),
                ))
            }
        }
    }

    pub fn place_on_element(spec: &DrawSpec, el: Rect, bounds: Option<Rect>) -> Option<DrawPlacement> {
        let c = el.center();
        match spec.shape {
            DrawShape::Box | DrawShape::Highlight => Some(DrawPlacement::new(el.inset_by(-4.0, -4.0))),
            DrawShape::Ellipse => Some(DrawPlacement::new(el.inset_by(-10.0, -8.0))),
            DrawShape::Circle => {
                let r = el.width.hypot(el.height) * 0.5 + 4.0;
                Some(DrawPlacement::new(Rect::new(c.x - r, c.y - r, 2.0 * r, 2.0 * r)))
            }
            DrawShape::Arrow => {
                let (a, b) = Self::arrow_to_element(el, bounds, 90.0);
                Some(DrawPlacement::with_points(Self::bounding(&[a, b]), vec![a, b], Some(a)))
            }
            DrawShape::Step => {
                let p = Point::new(el.min_x() - 4.0, el.mid_y());
                Some(DrawPlacement::with_points(
                    Rect::new(p.x - 13.0, p.y - 13.0, 26.0, 26.0),
                    Vec::new(),
                    Some(p),
                ))
            }
            DrawShape::Label => Some(DrawPlacement::with_points(
                el,
                Vec::new(),
                Some(Point::new(el.mid_x(), el.max_y() + 6.0)),
            )),
            DrawShape::Card | DrawShape::Answer => Some(DrawPlacement::with_points(
                el,
                Vec::new(),
                Some(Point::new(el.max_x() + 12.0, el.min_y())),
            )),
            _ => None,
        }
    }

    /// Arrow arriving from outside the element (up-left first, then other corners)
    /// and stopping 6 pt outside its edge.
    pub fn arrow_to_element(el: Rect, bounds: Option<Rect>, reach: f64) -> (Point, Point) {
        let c = el.center();
        let dirs = [(-1.0_f64, -1.0_f64), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
        let mut start = Point::new(el.min_x() - reach, el.min_y() - reach * 0.6);
        for (dx, dy) in dirs {
            let s = Point::new(
                (if dx < 0.0 { el.min_x() } else { el.max_x() }) + dx * reach,
                (if dy < 0.0 { el.min_y() } else { el.max_y() }) + dy * reach * 0.6,
            );
            if bounds.is_none_or(|b| b.inset_by(12.0, 12.0).contains_point(s)) {
                start = s;
                break;
            }
        }
        let end = Self::edge_point(el.inset_by(-6.0, -6.0), start, c);
        (start, end)
    }

    /// Where the segment from `p` to `center` enters `r`.
    pub fn edge_point(r: Rect, p: Point, center: Point) -> Point {
        let dx = p.x - center.x;
        let dy = p.y - center.y;
        if dx == 0.0 && dy == 0.0 {
            return center;
        }
        let tx = if dx == 0.0 {
            f64::INFINITY
        } else {
            (r.width * 0.5) / dx.abs()
        };
        let ty = if dy == 0.0 {
            f64::INFINITY
        } else {
            (r.height * 0.5) / dy.abs()
        };
        let t = tx.min(ty).min(1.0);
        Point::new(center.x + dx * t, center.y + dy * t)
    }

    pub fn bounding(pts: &[Point]) -> Rect {
        let Some(&first) = pts.first() else {
            return Rect::ZERO;
        };
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.x, first.y, first.x, first.y);
        for &p in &pts[1..] {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    /// Quadratic Bezier control point for a curved arrow (bends upward on screen);
    /// returns `None` when `straight` or degenerate.
    pub fn arrow_control(a: Point, b: Point, straight: bool) -> Option<Point> {
        if straight {
            return None;
        }
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let d = dx.hypot(dy);
        if d <= 1.0 {
            return None;
        }
        let mut nx = -dy / d;
        let mut ny = dx / d;
        if ny > 0.0 || (ny == 0.0 && nx > 0.0) {
            nx = -nx;
            ny = -ny;
        }
        let bend = (d * 0.2).min(80.0);
        Some(Point::new((a.x + b.x) * 0.5 + nx * bend, (a.y + b.y) * 0.5 + ny * bend))
    }

    /// Direction (radians) the arrowhead points along the curve at its tip.
    pub fn head_angle(a: Point, b: Point, control: Option<Point>) -> f64 {
        let from = control.unwrap_or(a);
        (b.y - from.y).atan2(b.x - from.x)
    }

    /// Two back corners of an arrowhead at `tip`.
    pub fn head_corners(tip: Point, angle: f64, size: f64) -> (Point, Point) {
        let spread = PI / 7.0;
        (
            Point::new(
                tip.x - (angle - spread).cos() * size,
                tip.y - (angle - spread).sin() * size,
            ),
            Point::new(
                tip.x - (angle + spread).cos() * size,
                tip.y - (angle + spread).sin() * size,
            ),
        )
    }
}

/// Catmull-Rom smoothing into cubic Bezier segments (`Smooth` in `DrawGeometry.swift`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicSegment {
    pub c1: Point,
    pub c2: Point,
    pub end: Point,
}

pub struct Smooth;

impl Smooth {
    pub fn segments(pts: &[Point]) -> Vec<CubicSegment> {
        if pts.len() < 2 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(pts.len() - 1);
        for i in 0..(pts.len() - 1) {
            let p0 = pts[i.saturating_sub(1)];
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = pts[(i + 2).min(pts.len() - 1)];
            let c1 = Point::new(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
            let c2 = Point::new(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);
            out.push(CubicSegment { c1, c2, end: p2 });
        }
        out
    }
}

/// Polyline walking by arc length (`Polyline` in `DrawGeometry.swift`).
pub struct Polyline;

impl Polyline {
    pub fn length(pts: &[Point]) -> f64 {
        pts.windows(2).map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y)).sum()
    }

    /// Point at `fraction` (`0.0..=1.0`) along the polyline.
    pub fn point(pts: &[Point], fraction: f64) -> Option<Point> {
        let &first = pts.first()?;
        let total = Self::length(pts);
        if total <= 0.0 {
            return Some(first);
        }
        let mut left = fraction.clamp(0.0, 1.0) * total;
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let d = (b.x - a.x).hypot(b.y - a.y);
            if left <= d {
                let k = if d == 0.0 { 0.0 } else { left / d };
                return Some(Point::new(a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k));
            }
            left -= d;
        }
        pts.last().copied()
    }

    /// How long ink takes to draw at `speed` points/second, clamped to `0.2..=6.0` s.
    pub fn duration(pts: &[Point], speed: f64) -> f64 {
        (Self::length(pts) / speed.max(1.0)).clamp(0.2, 6.0)
    }

    /// Trim a sampled polyline to `[0.0, fraction]` of its total length.
    pub fn trimmed(pts: &[Point], fraction: f64) -> Vec<Point> {
        if pts.is_empty() || fraction <= 0.0 {
            return Vec::new();
        }
        if fraction >= 1.0 || pts.len() == 1 {
            return pts.to_vec();
        }
        let total = Self::length(pts);
        if total <= 0.0 {
            return pts.to_vec();
        }
        let mut left = fraction * total;
        let mut out = vec![pts[0]];
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let d = (b.x - a.x).hypot(b.y - a.y);
            if left <= d {
                if d > 0.0 {
                    let k = left / d;
                    out.push(Point::new(a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k));
                }
                break;
            }
            out.push(b);
            left -= d;
        }
        out
    }
}

/// History summary words (`DrawWords` in `DrawGeometry.swift`).
pub struct DrawWords;

impl DrawWords {
    pub fn done(d: &DrawSpec) -> String {
        let what = match d.shape {
            DrawShape::Box | DrawShape::Highlight => "Highlighted".to_string(),
            DrawShape::Circle | DrawShape::Ellipse => "Circled".to_string(),
            DrawShape::Line => "Drew a line".to_string(),
            DrawShape::Arrow => "Drew an arrow".to_string(),
            DrawShape::Stroke | DrawShape::Pen => "Drew".to_string(),
            DrawShape::Marker => "Marked".to_string(),
            DrawShape::Step => format!("Showed step {}", d.step.unwrap_or(1)),
            DrawShape::Label | DrawShape::Text => "Labelled".to_string(),
            DrawShape::Card => "Showed a note".to_string(),
            DrawShape::Erase => return "Erased a drawing".to_string(),
            DrawShape::Answer => return "Answered".to_string(),
        };
        if d.shape == DrawShape::Card {
            return what;
        }
        match &d.text {
            Some(t) if !t.is_empty() => {
                let prefix: String = t.chars().take(40).collect();
                format!("{what} \"{prefix}\"")
            }
            _ => what,
        }
    }
}

// ------------------------------------------------------------------ overlay & display geometry

/// Multi-display overlay geometry and card placement (`OverlayGeometry` in `DrawGeometry.swift`).
pub struct OverlayGeometry;

impl OverlayGeometry {
    pub fn app_kit_frame(d: DisplayGeometry, main_height: f64) -> Rect {
        Rect::new(d.x, main_height - (d.y + d.height_pt), d.width_pt, d.height_pt)
    }

    pub fn local(p: Point, d: DisplayGeometry) -> Point {
        Point::new(p.x - d.x, p.y - d.y)
    }

    pub fn frame(d: DisplayGeometry) -> Rect {
        d.frame()
    }

    pub fn displays_touching(r: Rect, ds: &[DisplayGeometry]) -> Vec<DisplayGeometry> {
        let expanded = r.inset_by(-1.0, -1.0);
        ds.iter().copied().filter(|d| d.frame().intersects(expanded)).collect()
    }

    pub fn display_for(p: Point, ds: &[DisplayGeometry]) -> Option<DisplayGeometry> {
        if let Some(&d) = ds.iter().find(|d| d.contains(p.x, p.y)) {
            return Some(d);
        }
        ds.iter().copied().min_by(|a, b| {
            let da = Self::distance(p, a.frame());
            let db = Self::distance(p, b.frame());
            da.total_cmp(&db)
        })
    }

    fn distance(p: Point, r: Rect) -> f64 {
        let dx = (r.min_x() - p.x).max(0.0).max(p.x - r.max_x());
        let dy = (r.min_y() - p.y).max(0.0).max(p.y - r.max_y());
        dx.hypot(dy)
    }

    pub fn pixel_aligned(v: f64, scale: f64) -> f64 {
        if scale <= 0.0 {
            return v;
        }
        (v * scale).round() / scale
    }

    /// Place a card of `size` near `anchor` inside `bounds` (right, else left,
    /// else below, then clamped to `area`). Without `anchor`, top-right corner.
    pub fn place_card(
        size: Size,
        anchor: Option<Rect>,
        _pointer: Point,
        bounds: Rect,
        margin: f64,
        top_inset: f64,
    ) -> Rect {
        let area = Rect::new(
            bounds.min_x() + margin,
            bounds.min_y() + top_inset,
            bounds.width - 2.0 * margin,
            bounds.height - top_inset - margin,
        );
        let mut r = if let Some(a) = anchor {
            let right = Rect::new(a.max_x() + 14.0, a.min_y(), size.width, size.height);
            let left = Rect::new(a.min_x() - 14.0 - size.width, a.min_y(), size.width, size.height);
            let below = Rect::new(a.min_x(), a.max_y() + 14.0, size.width, size.height);
            [right, left, below]
                .into_iter()
                .find(|cand| {
                    area.contains_point(Point::new(cand.min_x(), cand.min_y()))
                        && area.contains_point(Point::new(cand.max_x(), cand.min_y()))
                })
                .unwrap_or(right)
        } else {
            Rect::new(area.max_x() - size.width, area.min_y(), size.width, size.height)
        };
        r.x = r.min_x().max(area.min_x()).min(area.max_x() - size.width);
        r.y = r
            .min_y()
            .max(area.min_y())
            .min((area.max_y() - size.height).max(area.min_y()));
        r
    }
}

// ------------------------------------------------------------------ capture filter

/// Full-display capture filter for Freefall's own windows (`OwnWindowFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnWindowFilter {
    ExcludeApp { except: Vec<u32> },
    ExcludeWindows(Vec<u32>),
}

impl OwnWindowFilter {
    pub fn choose(include_own: bool, draw_visible: bool, draw_windows: &[u32]) -> Self {
        match (include_own, draw_visible) {
            (false, true) => Self::ExcludeApp {
                except: draw_windows.to_vec(),
            },
            (false, false) => Self::ExcludeApp { except: Vec::new() },
            (true, true) => Self::ExcludeWindows(Vec::new()),
            (true, false) => Self::ExcludeWindows(draw_windows.to_vec()),
        }
    }

    pub fn shows(&self, id: u32, is_ours: bool) -> bool {
        match self {
            Self::ExcludeApp { except } => !is_ours || except.contains(&id),
            Self::ExcludeWindows(ids) => !ids.contains(&id),
        }
    }
}

// ------------------------------------------------------------------ answer Markdown blocks

/// Small Markdown block subset for `AnswerCard` (`AnswerBlock` in `DrawGeometry.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    Bullet(String),
    Numbered { n: u32, text: String },
    Code(String),
    Rule,
}

impl AnswerBlock {
    pub fn parse(text: &str) -> Vec<Self> {
        let mut out = Vec::new();
        let mut para: Vec<String> = Vec::new();
        let mut code: Option<Vec<String>> = None;

        let flush = |para: &mut Vec<String>, out: &mut Vec<Self>| {
            if !para.is_empty() {
                out.push(Self::Paragraph(para.join(" ")));
                para.clear();
            }
        };

        let normalized = text.replace("\r\n", "\n");
        for raw in normalized.split('\n') {
            let line = raw.trim();
            if line.starts_with("```") {
                if let Some(c) = code.take() {
                    out.push(Self::Code(c.join("\n")));
                } else {
                    flush(&mut para, &mut out);
                    code = Some(Vec::new());
                }
                continue;
            }
            if let Some(c) = code.as_mut() {
                c.push(raw.to_string());
                continue;
            }
            if line.is_empty() {
                flush(&mut para, &mut out);
                continue;
            }
            if let Some((level, rest)) = parse_heading_line(line) {
                flush(&mut para, &mut out);
                out.push(Self::Heading {
                    level,
                    text: rest.to_string(),
                });
            } else if line == "---" || line == "***" {
                flush(&mut para, &mut out);
                out.push(Self::Rule);
            } else if let Some(rest) = parse_bullet_line(line) {
                flush(&mut para, &mut out);
                out.push(Self::Bullet(rest.to_string()));
            } else if let Some((n, rest)) = parse_numbered_line(line) {
                flush(&mut para, &mut out);
                out.push(Self::Numbered {
                    n,
                    text: rest.to_string(),
                });
            } else {
                para.push(line.to_string());
            }
        }
        if let Some(c) = code {
            out.push(Self::Code(c.join("\n")));
        }
        flush(&mut para, &mut out);
        out
    }

    pub fn plain(text: &str) -> String {
        text.trim().to_string()
    }
}

fn parse_heading_line(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let after = &line[hashes..];
    let first = after.chars().next()?;
    if !first.is_whitespace() {
        return None;
    }
    Some((hashes as u8, after.trim_start()))
}

fn parse_bullet_line(line: &str) -> Option<&str> {
    let mut chars = line.chars();
    let first = chars.next()?;
    if !matches!(first, '-' | '*' | '\u{2022}') {
        return None;
    }
    let rest = chars.as_str();
    if !rest.chars().next()?.is_whitespace() {
        return None;
    }
    Some(rest.trim_start())
}

fn parse_numbered_line(line: &str) -> Option<(u32, &str)> {
    let digits_len = line.bytes().take_while(|b| b.is_ascii_digit()).count();
    if !(1..=3).contains(&digits_len) {
        return None;
    }
    let after_digits = &line[digits_len..];
    let mut chars = after_digits.chars();
    if !matches!(chars.next()?, '.' | ')') {
        return None;
    }
    let rest = chars.as_str();
    if !rest.chars().next()?.is_whitespace() {
        return None;
    }
    let n: u32 = line[..digits_len].parse().ok()?;
    Some((n, rest.trim_start()))
}

// ------------------------------------------------------------------ metrics, path sampling & hit-testing

/// Layout metrics shared by the renderer and hit-tester (`DrawMetrics` in `DrawLayer.swift`).
pub struct DrawMetrics;

impl DrawMetrics {
    pub const LABEL_FONT_SIZE: f64 = 12.5;
    pub const TEXT_FONT_SIZE: f64 = 15.0;
    pub const CARD_FONT_SIZE: f64 = 12.5;
    pub const ANSWER_FONT_SIZE: f64 = 13.0;
    pub const BADGE: f64 = 26.0;
    pub const CLOSE: f64 = 18.0;
    pub const CARD_WIDTH: f64 = 260.0;
    pub const ANSWER_WIDTH: f64 = 380.0;
    pub const ANSWER_MAX_HEIGHT: f64 = 420.0;
    pub const MARK: f64 = 14.0;
    pub const MARK_SPAN: f64 = 18.0;
    pub const CARD_HEADER: f64 = 20.0;

    /// Deterministic char advance factor matching the embedded bitmap renderer.
    pub fn char_advance(font_size: f64) -> f64 {
        (font_size * 0.6).max(5.0)
    }

    pub fn line_height(font_size: f64) -> f64 {
        (font_size * 1.32).ceil()
    }

    /// Word-wrap `s` into lines within `max_width` points.
    pub fn wrap_lines(s: &str, font_size: f64, max_width: f64) -> Vec<String> {
        let adv = Self::char_advance(font_size);
        let max_chars = ((max_width / adv).floor() as usize).max(1);
        let mut lines = Vec::new();
        for para in s.replace("\r\n", "\n").split('\n') {
            if para.is_empty() {
                lines.push(String::new());
                continue;
            }
            let mut current = String::new();
            let mut current_len = 0usize;
            for word in para.split(' ') {
                let wlen = word.chars().count();
                if current.is_empty() {
                    if wlen <= max_chars {
                        current.push_str(word);
                        current_len = wlen;
                    } else {
                        for chunk in chunk_chars(word, max_chars) {
                            if !current.is_empty() {
                                lines.push(std::mem::take(&mut current));
                            }
                            current_len = chunk.chars().count();
                            current = chunk;
                        }
                    }
                } else if current_len + 1 + wlen <= max_chars {
                    current.push(' ');
                    current.push_str(word);
                    current_len += 1 + wlen;
                } else {
                    lines.push(std::mem::take(&mut current));
                    if wlen <= max_chars {
                        current.push_str(word);
                        current_len = wlen;
                    } else {
                        let chunks = chunk_chars(word, max_chars);
                        let last_idx = chunks.len().saturating_sub(1);
                        for (idx, chunk) in chunks.into_iter().enumerate() {
                            if idx < last_idx {
                                lines.push(chunk);
                            } else {
                                current_len = chunk.chars().count();
                                current = chunk;
                            }
                        }
                    }
                }
            }
            lines.push(current);
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }

    /// Deterministic bounding box for `s` wrapped to `max_width` points.
    pub fn text_size(s: &str, font_size: f64, max_width: f64) -> Size {
        if s.is_empty() {
            return Size::ZERO;
        }
        let adv = Self::char_advance(font_size);
        let lh = Self::line_height(font_size);
        let lines = Self::wrap_lines(s, font_size, max_width);
        let max_line = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        Size::new((max_line as f64 * adv).ceil(), (lines.len() as f64 * lh).ceil())
    }

    /// Label pill frame, top-centered under `anchor` (global points).
    pub fn label_rect(text: &str, icon: Option<&str>, anchor: Point) -> Rect {
        let t = Self::text_size(text, Self::LABEL_FONT_SIZE, 280.0);
        let icon_w = if icon.is_some() { 18.0 } else { 0.0 };
        let w = t.width + 20.0 + Self::MARK_SPAN + icon_w;
        let h = (t.height + 8.0).max(22.0);
        Rect::new(anchor.x - w * 0.5, anchor.y, w, h)
    }

    /// Where a shape's label pill sits (beside, else below, else above).
    pub fn label_anchor(spec: &DrawSpec, place: &DrawPlacement, bounds: Option<Rect>) -> Point {
        let size = Self::label_rect(spec.text.as_deref().unwrap_or(""), None, Point::ZERO).size();
        match spec.shape {
            DrawShape::Arrow | DrawShape::Line => {
                let a = place.points.first().copied().unwrap_or(place.anchor);
                let b = place.points.last().copied().unwrap_or(place.anchor);
                let up = a.y <= b.y;
                Point::new(a.x, if up { a.y - size.height - 8.0 } else { a.y + 8.0 })
            }
            DrawShape::Step => {
                let left = Point::new(
                    place.anchor.x - Self::BADGE * 0.5 - 6.0 - size.width * 0.5,
                    place.anchor.y - size.height * 0.5,
                );
                if bounds.is_none_or(|b| left.x - size.width * 0.5 >= b.min_x() + 8.0) {
                    left
                } else {
                    Point::new(
                        place.anchor.x + Self::BADGE * 0.5 + 6.0 + size.width * 0.5,
                        place.anchor.y - size.height * 0.5,
                    )
                }
            }
            _ => {
                let side = Point::new(
                    place.rect.max_x() + 10.0 + size.width * 0.5,
                    place.rect.mid_y() - size.height * 0.5,
                );
                if bounds.is_none_or(|b| side.x + size.width * 0.5 <= b.max_x() - 8.0) {
                    return side;
                }
                let below = Point::new(place.rect.mid_x(), place.rect.max_y() + 8.0);
                if let Some(b) = bounds
                    && below.y + size.height + 8.0 > b.max_y()
                {
                    return Point::new(place.rect.mid_x(), place.rect.min_y() - size.height - 8.0);
                }
                below
            }
        }
    }

    pub fn card_size(text: &str, _icon: Option<&str>) -> Size {
        let extra = 28.0 + 8.0;
        let t = Self::text_size(text, Self::CARD_FONT_SIZE, Self::CARD_WIDTH - extra);
        Size::new(
            (t.width + extra).clamp(120.0, Self::CARD_WIDTH + 20.0),
            t.height + 22.0 + Self::CARD_HEADER,
        )
    }

    pub fn answer_estimate(text: &str) -> Size {
        let t = Self::text_size(text, Self::ANSWER_FONT_SIZE, Self::ANSWER_WIDTH - 28.0);
        let newlines = text.chars().filter(|&c| c == '\n').count() as f64;
        Size::new(
            Self::ANSWER_WIDTH,
            (t.height + 60.0 + 8.0 * newlines).min(Self::ANSWER_MAX_HEIGHT),
        )
    }

    /// Global-point frame of a `NoteCard` (`card`) or `AnswerCard` (`answer`).
    pub fn card_rect(spec: &DrawSpec, place: &DrawPlacement, on_element: bool, bounds: Rect, pointer: Point) -> Rect {
        let text = spec.text.as_deref().unwrap_or("");
        if spec.shape == DrawShape::Answer {
            let size = Self::answer_estimate(text);
            let target = if spec.nums.is_empty() && spec.element.is_none() {
                None
            } else if on_element {
                Some(place.rect)
            } else {
                Some(Rect::from_origin_size(place.anchor, Size::ZERO))
            };
            return OverlayGeometry::place_card(size, target, pointer, bounds, 16.0, 40.0);
        }
        let size = Self::card_size(text, spec.icon.as_deref());
        let a = place.anchor;
        let anchor_rect = Rect::from_origin_size(a, Size::ZERO).inset_by(-1.0, -1.0);
        OverlayGeometry::place_card(size, Some(anchor_rect), pointer, bounds, 8.0, 8.0)
    }

    /// Hover close button rect at a drawing's top-right corner.
    pub fn close_rect(spec: &DrawSpec, place: &DrawPlacement) -> Rect {
        let corner = match spec.shape {
            DrawShape::Arrow | DrawShape::Line => place.points.first().copied().unwrap_or(place.anchor),
            DrawShape::Step | DrawShape::Label | DrawShape::Text => {
                Point::new(place.anchor.x + 14.0, place.anchor.y - 14.0)
            }
            _ => Point::new(place.rect.max_x(), place.rect.min_y()),
        };
        Rect::new(
            corner.x - Self::CLOSE * 0.5,
            corner.y - Self::CLOSE * 0.5,
            Self::CLOSE,
            Self::CLOSE,
        )
    }
}

fn chunk_chars(word: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut count = 0;
    for ch in word.chars() {
        buf.push(ch);
        count += 1;
        if count >= max_chars {
            out.push(std::mem::take(&mut buf));
            count = 0;
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

/// Sample the stroked path of a shape as a polyline for rendering & hit-testing.
/// Returns `None` for non-stroked shapes (`erase`, `step`, `label`, `card`, `text`, `answer`).
pub fn sample_shape_path(spec: &DrawSpec, place: &DrawPlacement) -> Option<Vec<Point>> {
    match spec.shape {
        DrawShape::Box | DrawShape::Highlight => Some(sample_rounded_rect(
            place.rect,
            (place.rect.width.min(place.rect.height) / 3.0).clamp(0.0, 8.0),
        )),
        DrawShape::Circle | DrawShape::Ellipse => {
            let c = place.rect.center();
            let rx = place.rect.width * 0.5;
            let ry = place.rect.height * 0.5;
            let n = 72usize;
            let mut pts = Vec::with_capacity(n + 1);
            for i in 0..=n {
                let a = -PI * 0.5 + 2.0 * PI * (i as f64) / (n as f64);
                pts.push(Point::new(c.x + rx * a.cos(), c.y + ry * a.sin()));
            }
            Some(pts)
        }
        DrawShape::Line => {
            let a = *place.points.first()?;
            let b = *place.points.last()?;
            Some(vec![a, b])
        }
        DrawShape::Arrow => {
            let a = *place.points.first()?;
            let b = *place.points.last()?;
            if let Some(c) = DrawGeometry::arrow_control(a, b, spec.straight) {
                let steps = 32usize;
                let mut pts = Vec::with_capacity(steps + 1);
                for i in 0..=steps {
                    let t = i as f64 / steps as f64;
                    let mt = 1.0 - t;
                    pts.push(Point::new(
                        mt * mt * a.x + 2.0 * mt * t * c.x + t * t * b.x,
                        mt * mt * a.y + 2.0 * mt * t * c.y + t * t * b.y,
                    ));
                }
                Some(pts)
            } else {
                Some(vec![a, b])
            }
        }
        DrawShape::Stroke | DrawShape::Pen | DrawShape::Marker => {
            let first = *place.points.first()?;
            let segs = Smooth::segments(&place.points);
            if segs.is_empty() {
                return Some(vec![first]);
            }
            let mut pts = vec![first];
            let mut cur = first;
            let steps = 12usize;
            for seg in segs {
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    let mt = 1.0 - t;
                    let x = mt * mt * mt * cur.x
                        + 3.0 * mt * mt * t * seg.c1.x
                        + 3.0 * mt * t * t * seg.c2.x
                        + t * t * t * seg.end.x;
                    let y = mt * mt * mt * cur.y
                        + 3.0 * mt * mt * t * seg.c1.y
                        + 3.0 * mt * t * t * seg.c2.y
                        + t * t * t * seg.end.y;
                    pts.push(Point::new(x, y));
                }
                cur = seg.end;
            }
            Some(pts)
        }
        DrawShape::Erase
        | DrawShape::Step
        | DrawShape::Label
        | DrawShape::Card
        | DrawShape::Text
        | DrawShape::Answer => None,
    }
}

fn sample_rounded_rect(r: Rect, radius: f64) -> Vec<Point> {
    let rad = radius.min(r.width * 0.5).min(r.height * 0.5).max(0.0);
    let x0 = r.min_x();
    let y0 = r.min_y();
    let x1 = r.max_x();
    let y1 = r.max_y();
    if rad <= 0.01 {
        return vec![
            Point::new(x0, y0),
            Point::new(x1, y0),
            Point::new(x1, y1),
            Point::new(x0, y1),
            Point::new(x0, y0),
        ];
    }
    let arc_steps = 6usize;
    let corners = [
        (Point::new(x1 - rad, y0 + rad), -PI * 0.5, 0.0),
        (Point::new(x1 - rad, y1 - rad), 0.0, PI * 0.5),
        (Point::new(x0 + rad, y1 - rad), PI * 0.5, PI),
        (Point::new(x0 + rad, y0 + rad), PI, PI * 1.5),
    ];
    let mut pts = Vec::with_capacity(corners.len() * (arc_steps + 1) + 1);
    for (center, start_a, end_a) in corners {
        for i in 0..=arc_steps {
            let a = start_a + (end_a - start_a) * (i as f64 / arc_steps as f64);
            pts.push(Point::new(center.x + rad * a.cos(), center.y + rad * a.sin()));
        }
    }
    if let Some(&first) = pts.first() {
        pts.push(first);
    }
    pts
}

/// Shortest Euclidean distance from `p` to segment `a..b`.
pub fn point_to_segment_distance(p: Point, a: Point, b: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-12 {
        return (p.x - a.x).hypot(p.y - a.y);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.x + t * dx;
    let proj_y = a.y + t * dy;
    (p.x - proj_x).hypot(p.y - proj_y)
}

/// What is under a pointer coordinate on the drawing layer (`DrawHit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawHit {
    Shape(String),
    Close(String),
    Card(String),
}

impl DrawHit {
    pub fn id(&self) -> &str {
        match self {
            Self::Shape(id) | Self::Close(id) | Self::Card(id) => id,
        }
    }
}

/// Minimal view of a drawable item needed by `DrawHitTest`.
pub trait HitTestableItem {
    fn hit_id(&self) -> &str;
    fn hit_spec(&self) -> &DrawSpec;
    fn hit_place(&self) -> &DrawPlacement;
    fn hit_line_width(&self) -> f64;
    fn hit_opacity(&self, time: f64) -> f64;
}

/// Hit-testing for hover close buttons, cards, badges/labels/text, and stroked
/// shape bands (`max(12.0, line_width + 8.0)` px, leaving interiors click-through).
pub struct DrawHitTest;

impl DrawHitTest {
    pub fn hit<T, F>(
        p: Point,
        items: &[T],
        cards: &HashMap<String, Rect>,
        hover: Option<&str>,
        time: f64,
        bounds: F,
    ) -> Option<DrawHit>
    where
        T: HitTestableItem,
        F: Fn(Point) -> Option<Rect>,
    {
        if let Some(h) = hover
            && let Some(it) = items.iter().find(|it| it.hit_id() == h)
            && !it.hit_spec().shape.is_card()
            && DrawMetrics::close_rect(it.hit_spec(), it.hit_place())
                .inset_by(-3.0, -3.0)
                .contains_point(p)
        {
            return Some(DrawHit::Close(h.to_string()));
        }

        for it in items.iter().rev() {
            if it.hit_opacity(time) <= 0.3 {
                continue;
            }
            let spec = it.hit_spec();
            let place = it.hit_place();
            if spec.shape.is_card() {
                if let Some(&r) = cards.get(it.hit_id())
                    && r.contains_point(p)
                {
                    return Some(DrawHit::Card(it.hit_id().to_string()));
                }
                continue;
            }
            let b = bounds(place.anchor);
            if Self::solids(spec, place, b).iter().any(|r| r.contains_point(p)) {
                return Some(DrawHit::Shape(it.hit_id().to_string()));
            }
            if let Some(pts) = sample_shape_path(spec, place) {
                let half_band = (it.hit_line_width() + 8.0).max(12.0) * 0.5;
                let hit_stroke = if pts.len() == 1 {
                    (p.x - pts[0].x).hypot(p.y - pts[0].y) <= half_band
                } else {
                    pts.windows(2)
                        .any(|w| point_to_segment_distance(p, w[0], w[1]) <= half_band)
                };
                if hit_stroke {
                    return Some(DrawHit::Shape(it.hit_id().to_string()));
                }
            }
        }
        None
    }

    pub fn solids(spec: &DrawSpec, place: &DrawPlacement, bounds: Option<Rect>) -> Vec<Rect> {
        let a = place.anchor;
        match spec.shape {
            DrawShape::Step => {
                let mut out = vec![Rect::new(a.x - 13.0, a.y - 13.0, 26.0, 26.0)];
                if let Some(label) = &spec.text
                    && !label.is_empty()
                {
                    let mut at = DrawMetrics::label_anchor(spec, place, bounds);
                    if spec.icon.is_some() {
                        at.x += 9.0;
                    }
                    out.push(DrawMetrics::label_rect(label, spec.icon.as_deref(), at));
                }
                out
            }
            DrawShape::Label => vec![DrawMetrics::label_rect(
                spec.text.as_deref().unwrap_or(""),
                spec.icon.as_deref(),
                a,
            )],
            DrawShape::Text => {
                let s = DrawMetrics::text_size(spec.text.as_deref().unwrap_or(""), DrawMetrics::TEXT_FONT_SIZE, 1000.0);
                vec![Rect::new(
                    a.x,
                    a.y - s.height * 0.5,
                    s.width + DrawMetrics::MARK_SPAN,
                    s.height,
                )]
            }
            _ => {
                if let Some(label) = &spec.text
                    && !label.is_empty()
                {
                    vec![DrawMetrics::label_rect(
                        label,
                        None,
                        DrawMetrics::label_anchor(spec, place, bounds),
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }
}
