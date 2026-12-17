//! Quadratic Bezier flight trajectories, dynamic tilt/scale, 12-dot trail,
//! and length-walked polylines for the Companion Buddy.
//!
//! Coordinates are global DIPs/points with Y pointing downward (matching both
//! Quartz global coordinates and Win32 virtual-screen coordinates).
//! 1:1 port of macOS `Flight.swift` and `Polyline` from `DrawGeometry.swift`.

use std::f64::consts::PI;

use super::theme::buddy::{self, Speed};

/// A 2D point in screen-Y-down logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn offset(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
        }
    }

    pub fn distance(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

impl std::ops::Sub for Point {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }
}

/// A 2D size in logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

/// An axis-aligned rectangle in screen-Y-down logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }

    pub fn min_x(self) -> f64 {
        self.x
    }

    pub fn min_y(self) -> f64 {
        self.y
    }

    pub fn max_x(self) -> f64 {
        self.x + self.width
    }

    pub fn max_y(self) -> f64 {
        self.y + self.height
    }

    pub fn mid_x(self) -> f64 {
        self.x + self.width * 0.5
    }

    pub fn mid_y(self) -> f64 {
        self.y + self.height * 0.5
    }

    pub fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    pub fn offset_by(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// Shrinks (`dx > 0`) or expands (`dx < 0`) the rectangle on both sides,
    /// matching CoreGraphics `CGRect.insetBy(dx:dy:)`.
    pub fn inset_by(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: (self.width - 2.0 * dx).max(0.0),
            height: (self.height - 2.0 * dy).max(0.0),
        }
    }

    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.max_x() && p.y >= self.y && p.y <= self.max_y()
    }

    /// Half-open containment `[x, max_x) x [y, max_y)` so a point on a shared
    /// monitor boundary belongs to strictly one monitor.
    pub fn contains_half_open(self, p: Point) -> bool {
        p.x >= self.x && p.x < self.max_x() && p.y >= self.y && p.y < self.max_y()
    }

    /// True if `self` and `other` overlap with strictly positive area.
    pub fn intersects_strictly(self, other: Self) -> bool {
        self.x < other.max_x() && other.x < self.max_x() && self.y < other.max_y() && other.y < self.max_y()
    }
}

/// Raw physical monitor bounds and Per-Monitor-V2 DPI scale (`dpi / 96.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalMonitor {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

impl PhysicalMonitor {
    pub fn physical_rect(self) -> Rect {
        Rect::new(self.left as f64, self.top as f64, self.width as f64, self.height as f64)
    }

    pub fn logical_size(self) -> Size {
        let s = self.scale.max(0.5);
        Size::new(self.width as f64 / s, self.height as f64 / s)
    }

    pub fn contains_physical(self, px: f64, py: f64) -> bool {
        self.physical_rect().contains_half_open(Point::new(px, py))
    }
}

/// A monitor mapped into both physical virtual-screen pixels and a strictly
/// disjoint global logical DIP space (safe on mixed-DPI multi-monitor setups).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayMonitor {
    pub physical: PhysicalMonitor,
    pub logical: Rect,
}

impl DisplayMonitor {
    pub fn physical_to_logical(self, px: f64, py: f64) -> Point {
        let s = self.physical.scale.max(0.5);
        Point::new(
            self.logical.x + (px - self.physical.left as f64) / s,
            self.logical.y + (py - self.physical.top as f64) / s,
        )
    }

    pub fn logical_to_physical(self, lx: f64, ly: f64) -> Point {
        let s = self.physical.scale.max(0.5);
        Point::new(
            self.physical.left as f64 + (lx - self.logical.x) * s,
            self.physical.top as f64 + (ly - self.logical.y) * s,
        )
    }

    pub fn logical_rect_to_physical(self, rect: Rect) -> Rect {
        let s = self.physical.scale.max(0.5);
        let origin = self.logical_to_physical(rect.x, rect.y);
        Rect::new(origin.x, origin.y, rect.width * s, rect.height * s)
    }
}

/// Strictly disjoint logical layout for arbitrary multi-monitor mixed-DPI setups.
///
/// Dividing each monitor's physical origin independently by its own DPI scale
/// causes overlaps on mixed-DPI displays (e.g. `1920x1080@1.0` at `x=0` next to
/// `3840x2160@2.0` at `x=1920` would otherwise give Monitor 2 `logical.x = 960`,
/// overlapping Monitor 1 `[0..1920]`). `DisplayLayout` preserves physical
/// adjacency while guaranteeing every monitor's logical rectangle is disjoint.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayLayout {
    pub monitors: Vec<DisplayMonitor>,
}

impl DisplayLayout {
    pub fn from_physical(raw: &[PhysicalMonitor]) -> Self {
        if raw.is_empty() {
            return Self { monitors: Vec::new() };
        }
        let n = raw.len();
        let primary_idx = raw.iter().position(|m| m.left == 0 && m.top == 0).unwrap_or(0);

        let mut placed: Vec<Option<Rect>> = vec![None; n];
        let p0 = raw[primary_idx].logical_size();
        placed[primary_idx] = Some(Rect::new(0.0, 0.0, p0.width, p0.height));

        // Iteratively place monitors adjacent to an already-placed monitor.
        loop {
            let mut progress = false;
            for i in 0..n {
                if placed[i].is_some() {
                    continue;
                }
                let bi = raw[i];
                let b_phys = bi.physical_rect();
                let b_sz = bi.logical_size();
                // Pick the closest placed anchor monitor in physical space.
                let mut best_anchor: Option<(usize, f64)> = None;
                for (j, anchor_log) in placed.iter().enumerate() {
                    if anchor_log.is_none() {
                        continue;
                    }
                    let a_phys = raw[j].physical_rect();
                    let gap_x = (b_phys.x - a_phys.max_x()).max(a_phys.x - b_phys.max_x()).max(0.0);
                    let gap_y = (b_phys.y - a_phys.max_y()).max(a_phys.y - b_phys.max_y()).max(0.0);
                    let dist = gap_x.hypot(gap_y);
                    if best_anchor.is_none_or(|(_, d)| dist < d) {
                        best_anchor = Some((j, dist));
                    }
                }
                if let Some((j, _)) = best_anchor {
                    let a = raw[j];
                    let a_phys = a.physical_rect();
                    let a_log = placed[j].unwrap();
                    let a_scale = a.scale.max(0.5);
                    let (lx, ly) = if b_phys.x >= a_phys.max_x() {
                        (a_log.max_x(), a_log.y + (b_phys.y - a_phys.y) / a_scale)
                    } else if b_phys.max_x() <= a_phys.x {
                        (a_log.x - b_sz.width, a_log.y + (b_phys.y - a_phys.y) / a_scale)
                    } else if b_phys.y >= a_phys.max_y() {
                        (a_log.x + (b_phys.x - a_phys.x) / a_scale, a_log.max_y())
                    } else {
                        (a_log.x + (b_phys.x - a_phys.x) / a_scale, a_log.y - b_sz.height)
                    };
                    placed[i] = Some(Rect::new(lx, ly, b_sz.width, b_sz.height));
                    progress = true;
                }
            }
            if !progress {
                break;
            }
        }

        // Deterministic de-overlap pass: if any two logical rects still overlap,
        // separate the non-primary one along the axis of primary physical offset.
        for _ in 0..(n * 2 + 2) {
            let mut moved = false;
            for i in 0..n {
                for j in (i + 1)..n {
                    let ri = placed[i].unwrap();
                    let rj = placed[j].unwrap();
                    if !ri.intersects_strictly(rj) {
                        continue;
                    }
                    let (fixed, moving) = if j == primary_idx { (j, i) } else { (i, j) };
                    let a_phys = raw[fixed].physical_rect();
                    let b_phys = raw[moving].physical_rect();
                    let a_log = placed[fixed].unwrap();
                    let mut b_log = placed[moving].unwrap();
                    let dx_c = b_phys.mid_x() - a_phys.mid_x();
                    let dy_c = b_phys.mid_y() - a_phys.mid_y();
                    if dx_c.abs() >= dy_c.abs() {
                        b_log.x = if dx_c >= 0.0 {
                            a_log.max_x()
                        } else {
                            a_log.x - b_log.width
                        };
                    } else {
                        b_log.y = if dy_c >= 0.0 {
                            a_log.max_y()
                        } else {
                            a_log.y - b_log.height
                        };
                    }
                    placed[moving] = Some(b_log);
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }

        let monitors = raw
            .iter()
            .zip(placed)
            .map(|(&physical, logical)| DisplayMonitor {
                physical,
                logical: logical.unwrap_or_else(|| {
                    let s = physical.logical_size();
                    Rect::new(0.0, 0.0, s.width, s.height)
                }),
            })
            .collect();
        Self { monitors }
    }

    /// Map a physical screen pixel to the owning monitor's disjoint global logical DIP coordinate.
    pub fn physical_to_logical(&self, px: f64, py: f64) -> Point {
        if let Some(m) = self.monitors.iter().find(|m| m.physical.contains_physical(px, py)) {
            return m.physical_to_logical(px, py);
        }
        // Fallback to nearest monitor in physical space.
        self.monitors
            .iter()
            .min_by(|a, b| {
                let da = dist_to_rect(Point::new(px, py), a.physical.physical_rect());
                let db = dist_to_rect(Point::new(px, py), b.physical.physical_rect());
                da.total_cmp(&db)
            })
            .map(|m| m.physical_to_logical(px, py))
            .unwrap_or(Point::new(px, py))
    }

    /// Map a global logical DIP point back to physical virtual-screen pixels.
    pub fn logical_to_physical(&self, lx: f64, ly: f64) -> Point {
        let p = Point::new(lx, ly);
        if let Some(m) = self.monitors.iter().find(|m| m.logical.contains_half_open(p)) {
            return m.logical_to_physical(lx, ly);
        }
        self.monitors
            .iter()
            .min_by(|a, b| dist_to_rect(p, a.logical).total_cmp(&dist_to_rect(p, b.logical)))
            .map(|m| m.logical_to_physical(lx, ly))
            .unwrap_or(p)
    }

    /// Map a logical pill rectangle on its owning monitor into Win32 physical pixels.
    pub fn logical_rect_to_physical(&self, rect: Rect) -> Rect {
        let center = Point::new(rect.mid_x(), rect.mid_y());
        let owner = self
            .monitors
            .iter()
            .find(|m| m.logical.contains_half_open(center))
            .or_else(|| {
                self.monitors
                    .iter()
                    .min_by(|a, b| dist_to_rect(center, a.logical).total_cmp(&dist_to_rect(center, b.logical)))
            });
        match owner {
            Some(m) => m.logical_rect_to_physical(rect),
            None => rect,
        }
    }
}

fn dist_to_rect(p: Point, r: Rect) -> f64 {
    let dx = (r.x - p.x).max(0.0).max(p.x - r.max_x());
    let dy = (r.y - p.y).max(0.0).max(p.y - r.max_y());
    dx.hypot(dy)
}

/// Instantaneous Drop pose along a flight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlightPose {
    pub point: Point,
    /// Rotation in degrees, clamped to `[-40, 40]`.
    pub tilt: f64,
    /// Scale factor `1.0 + 0.12 * sin(pi * u)`.
    pub scale: f64,
}

/// One dot in the flight trail behind the Drop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailSample {
    pub point: Point,
    pub diameter: f64,
    pub alpha: f64,
}

/// A quadratic Bezier flight from `start` to `end` that always arches upward
/// on screen (negative Y normal).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flight {
    pub start: Point,
    pub control: Point,
    pub end: Point,
    pub duration: f64,
    pub start_time: f64,
}

impl Flight {
    /// Plan a flight from `start` to `end` beginning at `time` with `speed`.
    pub fn plan(start: Point, end: Point, time: f64, speed: Speed) -> Self {
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let d = dx.hypot(dy).max(0.001);
        let mid = Point::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
        // Pick the unit normal of S->T pointing up the screen (negative Y).
        let mut nx = -dy / d;
        let mut ny = dx / d;
        if ny > 0.0 || (ny == 0.0 && nx > 0.0) {
            nx = -nx;
            ny = -ny;
        }
        let lift = buddy::arc_lift(d);
        let control = Point::new(mid.x + nx * lift, mid.y + ny * lift);
        Self {
            start,
            control,
            end,
            duration: buddy::flight_duration(d, speed),
            start_time: time,
        }
    }

    pub fn ease_in_out_cubic(u: f64) -> f64 {
        if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
        }
    }

    /// Linear progress `0.0..=1.0` at `time`.
    pub fn progress(&self, time: f64) -> f64 {
        if self.duration <= 0.0 {
            return 1.0;
        }
        ((time - self.start_time) / self.duration).clamp(0.0, 1.0)
    }

    pub fn finished(&self, time: f64) -> bool {
        time >= self.start_time + self.duration
    }

    /// Point on the quadratic Bezier at eased parameter `e`.
    pub fn point(&self, e: f64) -> Point {
        let inv = 1.0 - e;
        let a = inv * inv;
        let b = 2.0 * inv * e;
        let c = e * e;
        Point::new(
            a * self.start.x + b * self.control.x + c * self.end.x,
            a * self.start.y + b * self.control.y + c * self.end.y,
        )
    }

    /// First derivative (tangent vector) of the quadratic Bezier at parameter `e`.
    pub fn tangent(&self, e: f64) -> Point {
        let inv = 1.0 - e;
        Point::new(
            2.0 * inv * (self.control.x - self.start.x) + 2.0 * e * (self.end.x - self.control.x),
            2.0 * inv * (self.control.y - self.start.y) + 2.0 * e * (self.end.y - self.control.y),
        )
    }

    /// Position, tilt (degrees), and scale of the Drop at `time`.
    pub fn pose(&self, time: f64) -> FlightPose {
        let u = self.progress(time);
        let e = Self::ease_in_out_cubic(u);
        let tan = self.tangent(e);
        // Rotate toward travel; the Drop's tip points up-left (-135 deg) at rest.
        let mut angle = tan.y.atan2(tan.x).to_degrees() + 135.0;
        while angle > 180.0 {
            angle -= 360.0;
        }
        while angle < -180.0 {
            angle += 360.0;
        }
        let w = (PI * u).sin();
        let tilt = (angle * w).clamp(-buddy::MAX_TILT, buddy::MAX_TILT);
        FlightPose {
            point: self.point(e),
            tilt,
            scale: 1.0 + 0.12 * w,
        }
    }

    /// Up to 12 trail dots behind the Drop at `time`, newest first.
    pub fn trail(&self, time: f64) -> Vec<TrailSample> {
        if self.finished(time) {
            return Vec::new();
        }
        let n = buddy::TRAIL_SAMPLES;
        let mut out = Vec::with_capacity(n);
        for i in 1..=n {
            let t = time - (i as f64) * buddy::TRAIL_STEP;
            if t <= self.start_time {
                break;
            }
            let k = (i - 1) as f64 / (n - 1) as f64;
            let e = Self::ease_in_out_cubic(self.progress(t));
            out.push(TrailSample {
                point: self.point(e),
                diameter: 7.0 - 6.0 * k,
                alpha: 0.45 * (1.0 - k),
            });
        }
        out
    }
}

/// Polyline walked by arc length (used by `BuddyModel::trace`).
pub fn polyline_length(pts: &[Point]) -> f64 {
    pts.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Point at `fraction` (`0.0..=1.0`) of total length along `pts`.
pub fn polyline_point(pts: &[Point], fraction: f64) -> Option<Point> {
    let first = *pts.first()?;
    let total = polyline_length(pts);
    if total <= 0.0 {
        return Some(first);
    }
    let mut left = fraction.clamp(0.0, 1.0) * total;
    for w in pts.windows(2) {
        let d = w[0].distance(w[1]);
        if left <= d {
            let k = if d == 0.0 { 0.0 } else { left / d };
            return Some(Point::new(
                w[0].x + (w[1].x - w[0].x) * k,
                w[0].y + (w[1].y - w[0].y) * k,
            ));
        }
        left -= d;
    }
    pts.last().copied()
}

/// Duration in seconds for tracing `pts` at `speed` DIPs/s, clamped to `0.2..=6.0`.
pub fn polyline_duration(pts: &[Point], speed: f64) -> f64 {
    (polyline_length(pts) / speed.max(1.0)).clamp(0.2, 6.0)
}
