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
