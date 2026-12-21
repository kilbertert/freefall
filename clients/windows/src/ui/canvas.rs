//! Anti-aliased 2D software canvas, proportional vector font with native
//! Windows Unicode fallback, Canopy iconography, and pure-Rust PNG encoder.
//!
//! Renders crisp RGBA8 buffers at arbitrary DPI scale (`1.0`, `1.25`, `1.5`,
//! `2.0`, …) for both offline PNG screenshot verification on Linux CI and
//! direct Per-Monitor-V2 DPI blitting onto native Windows surfaces.

use std::f32::consts::PI;

use super::theme::{BuddyGeometry, BuddyState, Color, FontFamily, FontWeight, Palette, TypeStyle};

/// 2D point in logical DIPs (or screen pixels, depending on context).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// 2D size in logical DIPs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

impl Size {
    pub const fn new(w: f32, h: f32) -> Self {
        Self { w, h }
    }
}

/// Axis-aligned rectangle with top-left origin (`x`, `y`) and extent (`w`, `h`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn max_x(self) -> f32 {
        self.x + self.w
    }

    pub const fn max_y(self) -> f32 {
        self.y + self.h
    }

    pub const fn mid_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub const fn mid_y(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub const fn origin(self) -> Point {
        Point { x: self.x, y: self.y }
    }

    pub const fn size(self) -> Size {
        Size { w: self.w, h: self.h }
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn contains_point(self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.max_x() && p.y >= self.y && p.y <= self.max_y()
    }

    pub fn contains_rect(self, inner: Rect) -> bool {
        inner.x >= self.x && inner.y >= self.y && inner.max_x() <= self.max_x() && inner.max_y() <= self.max_y()
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - 2.0 * dx).max(0.0),
            h: (self.h - 2.0 * dy).max(0.0),
        }
    }

    pub fn intersect(self, other: Rect) -> Self {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.max_x().min(other.max_x());
        let y1 = self.max_y().min(other.max_y());
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }
}

/// Software RGBA8 canvas with DPI scaling and clipping stack.
#[derive(Debug, Clone)]
pub struct Canvas {
    logical_width: f32,
    logical_height: f32,
    scale: f32,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    clips: Vec<Rect>,
}

impl Canvas {
    /// Allocate a transparent canvas of `(logical_width, logical_height)` DIPs
    /// rasterized at `scale` (e.g. `1.0` for 96 DPI, `2.0` for 192 DPI / Retina).
    pub fn new(logical_width: f32, logical_height: f32, scale: f32) -> Self {
        let scale = scale.clamp(0.5, 4.0);
        let width = (logical_width * scale).round().max(1.0) as u32;
        let height = (logical_height * scale).round().max(1.0) as u32;
        let pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        Self {
            logical_width,
            logical_height,
            scale,
            width,
            height,
            pixels,
            clips: Vec::new(),
        }
    }

    /// Wrap an already-rendered straight-RGBA8 frame (`width * height * 4`
    /// bytes, rasterized at `scale`) so a window host can present it. Returns
    /// `None` when the buffer length does not match the dimensions.
    pub fn from_rgba(width: u32, height: u32, scale: f32, pixels: Vec<u8>) -> Option<Self> {
        if width == 0 || height == 0 || pixels.len() != (width as usize) * (height as usize) * 4 {
            return None;
        }
        let scale = scale.clamp(0.5, 4.0);
        Some(Self {
            logical_width: width as f32 / scale,
            logical_height: height as f32 / scale,
            scale,
            width,
            height,
            pixels,
            clips: Vec::new(),
        })
    }

    pub const fn logical_width(&self) -> f32 {
        self.logical_width
    }

    pub const fn logical_height(&self) -> f32 {
        self.logical_height
    }

    pub const fn scale(&self) -> f32 {
        self.scale
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Sample a physical pixel `(px, py)` as straight RGBA8.
    pub fn pixel(&self, px: u32, py: u32) -> Color {
        if px >= self.width || py >= self.height {
            return Color::TRANSPARENT;
        }
        let idx = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
        Color::rgba(
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        )
    }

    /// Sample a logical DIP coordinate `(lx, ly)` as straight RGBA8.
    pub fn pixel_logical(&self, lx: f32, ly: f32) -> Color {
        let px = (lx * self.scale).floor().max(0.0) as u32;
        let py = (ly * self.scale).floor().max(0.0) as u32;
        self.pixel(px, py)
    }

    /// Fill the entire canvas with a uniform color (ignoring clip stack).
    pub fn clear(&mut self, color: Color) {
        for chunk in self.pixels.chunks_exact_mut(4) {
            chunk[0] = color.r;
            chunk[1] = color.g;
            chunk[2] = color.b;
            chunk[3] = color.a;
        }
    }

    /// Push a logical clip rectangle (intersected with the active clip).
    pub fn push_clip(&mut self, rect: Rect) {
        let next = match self.clips.last().copied() {
            Some(prev) => prev.intersect(rect),
            None => rect.intersect(Rect::new(0.0, 0.0, self.logical_width, self.logical_height)),
        };
        self.clips.push(next);
    }

    /// Pop the most recently pushed clip rectangle.
    pub fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn active_clip_px(&self) -> (i32, i32, i32, i32) {
        match self.clips.last().copied() {
            Some(c) => {
                let x0 = (c.x * self.scale).floor().max(0.0) as i32;
                let y0 = (c.y * self.scale).floor().max(0.0) as i32;
                let x1 = (c.max_x() * self.scale).ceil().min(self.width as f32) as i32;
                let y1 = (c.max_y() * self.scale).ceil().min(self.height as f32) as i32;
                (x0, y0, x1, y1)
            }
            None => (0, 0, self.width as i32, self.height as i32),
        }
    }

    #[inline]
    fn blend_pixel(&mut self, px: i32, py: i32, color: Color, coverage: f32) {
        if coverage <= 0.001 || color.a == 0 {
            return;
        }
        if px < 0 || py < 0 || px >= self.width as i32 || py >= self.height as i32 {
            return;
        }
        let eff_a = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if eff_a <= 0.001 {
            return;
        }
        let idx = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
        if eff_a >= 0.999 {
            self.pixels[idx] = color.r;
            self.pixels[idx + 1] = color.g;
            self.pixels[idx + 2] = color.b;
            self.pixels[idx + 3] = 255;
            return;
        }
        let dst_a = self.pixels[idx + 3] as f32 / 255.0;
        let out_a = eff_a + dst_a * (1.0 - eff_a);
        if out_a <= 1e-6 {
            return;
        }
        let inv = dst_a * (1.0 - eff_a);
        let r = (color.r as f32 * eff_a + self.pixels[idx] as f32 * inv) / out_a;
        let g = (color.g as f32 * eff_a + self.pixels[idx + 1] as f32 * inv) / out_a;
        let b = (color.b as f32 * eff_a + self.pixels[idx + 2] as f32 * inv) / out_a;
        self.pixels[idx] = r.round().clamp(0.0, 255.0) as u8;
        self.pixels[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
        self.pixels[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
        self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    /// Fill an axis-aligned rectangle with anti-aliased edges.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        if rect.is_empty() || color.a == 0 {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.active_clip_px();
        let rx0 = rect.x * self.scale;
        let ry0 = rect.y * self.scale;
        let rx1 = rect.max_x() * self.scale;
        let ry1 = rect.max_y() * self.scale;
        let x0 = (rx0.floor() as i32).max(cx0);
        let y0 = (ry0.floor() as i32).max(cy0);
        let x1 = (rx1.ceil() as i32).min(cx1);
        let y1 = (ry1.ceil() as i32).min(cy1);
        for py in y0..y1 {
            let cy_cov = ((py as f32 + 1.0).min(ry1) - (py as f32).max(ry0)).clamp(0.0, 1.0);
            for px in x0..x1 {
                let cx_cov = ((px as f32 + 1.0).min(rx1) - (px as f32).max(rx0)).clamp(0.0, 1.0);
                self.blend_pixel(px, py, color, cx_cov * cy_cov);
            }
        }
    }

    /// Fill a rounded rectangle using an exact signed distance field.
    pub fn fill_rounded_rect(&mut self, rect: Rect, radius: f32, color: Color) {
        self.fill_rounded_rect_vgradient(rect, radius, color, color);
    }

    /// Fill a rounded rectangle with a smooth vertical linear gradient.
    pub fn fill_rounded_rect_vgradient(&mut self, rect: Rect, radius: f32, top: Color, bottom: Color) {
        if rect.is_empty() || (top.a == 0 && bottom.a == 0) {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.active_clip_px();
        let rx0 = rect.x * self.scale;
        let ry0 = rect.y * self.scale;
        let rw = rect.w * self.scale;
        let rh = rect.h * self.scale;
        let r = (radius * self.scale).clamp(0.0, rw.min(rh) * 0.5);
        let half_w = rw * 0.5;
        let half_h = rh * 0.5;
        let center_x = rx0 + half_w;
        let center_y = ry0 + half_h;

        let x0 = ((rx0 - 1.0).floor() as i32).max(cx0);
        let y0 = ((ry0 - 1.0).floor() as i32).max(cy0);
        let x1 = ((rx0 + rw + 1.0).ceil() as i32).min(cx1);
        let y1 = ((ry0 + rh + 1.0).ceil() as i32).min(cy1);
        let uniform = top == bottom;

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let t = if rh > 0.0 {
                ((fy - ry0) / rh).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let col = if uniform { top } else { top.lerp(bottom, t) };
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = sdf_rounded_box(fx - center_x, fy - center_y, half_w, half_h, r);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_pixel(px, py, col, cov);
            }
        }
    }

    /// Stroke the perimeter of a rounded rectangle (inset slightly inside edge).
    pub fn stroke_rounded_rect(&mut self, rect: Rect, radius: f32, stroke_width: f32, color: Color) {
        if rect.is_empty() || stroke_width <= 0.0 || color.a == 0 {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.active_clip_px();
        let sw = (stroke_width * self.scale).max(0.75);
        let half_sw = sw * 0.5;
        let rx0 = rect.x * self.scale + half_sw;
        let ry0 = rect.y * self.scale + half_sw;
        let rw = (rect.w * self.scale - sw).max(0.0);
        let rh = (rect.h * self.scale - sw).max(0.0);
        let r = (radius * self.scale - half_sw).clamp(0.0, rw.min(rh) * 0.5);
        let half_w = rw * 0.5;
        let half_h = rh * 0.5;
        let center_x = rx0 + half_w;
        let center_y = ry0 + half_h;

        let pad = half_sw + 1.5;
        let x0 = ((rx0 - pad).floor() as i32).max(cx0);
        let y0 = ((ry0 - pad).floor() as i32).max(cy0);
        let x1 = ((rx0 + rw + pad).ceil() as i32).min(cx1);
        let y1 = ((ry0 + rh + pad).ceil() as i32).min(cy1);

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = sdf_rounded_box(fx - center_x, fy - center_y, half_w, half_h, r).abs() - half_sw;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_pixel(px, py, color, cov);
            }
        }
    }

    /// Smooth analytic rounded-rectangle drop shadow.
    pub fn draw_drop_shadow(&mut self, rect: Rect, radius: f32, dx: f32, dy: f32, blur: f32, color: Color) {
        if rect.is_empty() || color.a == 0 {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.active_clip_px();
        let rx0 = (rect.x + dx) * self.scale;
        let ry0 = (rect.y + dy) * self.scale;
        let rw = rect.w * self.scale;
        let rh = rect.h * self.scale;
        let r = (radius * self.scale).clamp(0.0, rw.min(rh) * 0.5);
        let half_w = rw * 0.5;
        let half_h = rh * 0.5;
        let center_x = rx0 + half_w;
        let center_y = ry0 + half_h;
        let blur_px = (blur * self.scale).max(1.0);
        let spread = blur_px * 2.2;

        let x0 = ((rx0 - spread).floor() as i32).max(cx0);
        let y0 = ((ry0 - spread).floor() as i32).max(cy0);
        let x1 = ((rx0 + rw + spread).ceil() as i32).min(cx1);
        let y1 = ((ry0 + rh + spread).ceil() as i32).min(cy1);

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = sdf_rounded_box(fx - center_x, fy - center_y, half_w, half_h, r);
                if d >= spread {
                    continue;
                }
                let u = ((d + blur_px * 0.5) / (blur_px * 2.0)).clamp(0.0, 1.0);
                // Smooth cubic Hermite falloff matching Gaussian blur visually.
                let cov = (1.0 - u) * (1.0 - u) * (1.0 + 2.0 * u);
                self.blend_pixel(px, py, color, cov);
            }
        }
    }

    /// Fill an anti-aliased circle.
    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        if radius <= 0.0 || color.a == 0 {
            return;
        }
        let (clx0, cly0, clx1, cly1) = self.active_clip_px();
        let px_cx = cx * self.scale;
        let px_cy = cy * self.scale;
        let px_r = radius * self.scale;
        let x0 = ((px_cx - px_r - 1.5).floor() as i32).max(clx0);
        let y0 = ((px_cy - px_r - 1.5).floor() as i32).max(cly0);
        let x1 = ((px_cx + px_r + 1.5).ceil() as i32).min(clx1);
        let y1 = ((px_cy + px_r + 1.5).ceil() as i32).min(cly1);

        for py in y0..y1 {
            let dy = py as f32 + 0.5 - px_cy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - px_cx;
                let d = (dx * dx + dy * dy).sqrt() - px_r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_pixel(px, py, color, cov);
            }
        }
    }

    /// Stroke an anti-aliased circle ring.
    pub fn stroke_circle(&mut self, cx: f32, cy: f32, radius: f32, stroke_width: f32, color: Color) {
        if radius <= 0.0 || stroke_width <= 0.0 || color.a == 0 {
            return;
        }
        let (clx0, cly0, clx1, cly1) = self.active_clip_px();
        let px_cx = cx * self.scale;
        let px_cy = cy * self.scale;
        let px_r = radius * self.scale;
        let half_sw = (stroke_width * self.scale * 0.5).max(0.45);
        let pad = px_r + half_sw + 1.5;
        let x0 = ((px_cx - pad).floor() as i32).max(clx0);
        let y0 = ((px_cy - pad).floor() as i32).max(cly0);
        let x1 = ((px_cx + pad).ceil() as i32).min(clx1);
        let y1 = ((px_cy + pad).ceil() as i32).min(cly1);

        for py in y0..y1 {
            let dy = py as f32 + 0.5 - px_cy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - px_cx;
                let d = ((dx * dx + dy * dy).sqrt() - px_r).abs() - half_sw;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_pixel(px, py, color, cov);
            }
        }
    }

    /// Draw an anti-aliased line segment with rounded end caps.
    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color) {
        if width <= 0.0 || color.a == 0 {
            return;
        }
        let (clx0, cly0, clx1, cly1) = self.active_clip_px();
        let ax = x0 * self.scale;
        let ay = y0 * self.scale;
        let bx = x1 * self.scale;
        let by = y1 * self.scale;
        let half_w = (width * self.scale * 0.5).max(0.45);
        let pad = half_w + 1.5;
        let min_x = ((ax.min(bx) - pad).floor() as i32).max(clx0);
        let min_y = ((ay.min(by) - pad).floor() as i32).max(cly0);
        let max_x = ((ax.max(bx) + pad).ceil() as i32).min(clx1);
        let max_y = ((ay.max(by) + pad).ceil() as i32).min(cly1);

        for py in min_y..max_y {
            let fy = py as f32 + 0.5;
            for px in min_x..max_x {
                let fx = px as f32 + 0.5;
                let d = dist_to_segment(fx, fy, ax, ay, bx, by) - half_w;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_pixel(px, py, color, cov);
            }
        }
    }

    /// Crisp 0.5 DIP horizontal hairline divider.
    pub fn draw_hairline_h(&mut self, x: f32, y: f32, w: f32, color: Color) {
        let thickness = (0.5_f32).max(1.0 / self.scale);
        self.fill_rect(Rect::new(x, y, w, thickness), color);
    }

    /// Crisp 1.0 DIP vertical divider/timeline line.
    pub fn draw_hairline_v(&mut self, x: f32, y: f32, h: f32, width: f32, color: Color) {
        let thickness = width.max(1.0 / self.scale);
        self.fill_rect(Rect::new(x, y, thickness, h), color);
    }

    /// Render the exact Freefall Drop brand mark (`DropShape`: tip `(3, 3)`,
    /// body center `(16, 16)`, radius `9` in a `28×28` coordinate box) with
    /// diagonal Canopy gradient, specular highlight, and crisp white stroke.
    pub fn draw_drop_mark(&mut self, x: f32, y: f32, size: f32, palette: &Palette, state: BuddyState) {
        if size <= 0.0 {
            return;
        }
        let (clx0, cly0, clx1, cly1) = self.active_clip_px();
        let ox = x * self.scale;
        let oy = y * self.scale;
        let s_px = size * self.scale;
        let unit = s_px / BuddyGeometry::SIZE;

        let grad = state.body_gradient(palette);
        let stroke_w = (1.0 * self.scale).max(0.8);
        let stroke_col = Color::WHITE.with_alpha(0.92);

        let x0 = ((ox - 2.0).floor() as i32).max(clx0);
        let y0 = ((oy - 2.0).floor() as i32).max(cly0);
        let x1 = ((ox + s_px + 2.0).ceil() as i32).min(clx1);
        let y1 = ((oy + s_px + 2.0).ceil() as i32).min(cly1);

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let ly = (fy - oy) / unit;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let lx = (fx - ox) / unit;

                let d_unit = sdf_drop_shape(lx, ly);
                let d_px = d_unit * unit;

                if d_px <= 1.5 {
                    let fill_cov = (0.5 - d_px).clamp(0.0, 1.0);
                    if fill_cov > 0.001 {
                        // Diagonal topLeading -> bottomTrailing 3-stop gradient.
                        let t = ((lx + ly) / 50.0).clamp(0.0, 1.0);
                        let base = if t < 0.5 {
                            grad[0].lerp(grad[1], t * 2.0)
                        } else {
                            grad[1].lerp(grad[2], (t - 0.5) * 2.0)
                        };
                        self.blend_pixel(px, py, base, fill_cov);

                        // Specular highlight: 9x6 ellipse rotated -45 deg at (12.5, 12.5).
                        let dx = lx - 12.5;
                        let dy = ly - 12.5;
                        let c45 = std::f32::consts::FRAC_1_SQRT_2;
                        let rx = (dx * c45 - dy * c45) / 4.5;
                        let ry = (dx * c45 + dy * c45) / 3.0;
                        let spec_d = ((rx * rx + ry * ry).sqrt() - 1.0) * 3.0 * unit;
                        let spec_cov = (0.5 - spec_d).clamp(0.0, 1.0) * fill_cov;
                        if spec_cov > 0.001 {
                            self.blend_pixel(px, py, Color::WHITE.with_alpha(0.32), spec_cov);
                        }
                    }

                    // Crisp white border stroke around DropShape perimeter.
                    let ring_d = (d_px + stroke_w * 0.35).abs() - stroke_w * 0.5;
                    let ring_cov = (0.5 - ring_d).clamp(0.0, 1.0);
                    if ring_cov > 0.001 {
                        self.blend_pixel(px, py, stroke_col, ring_cov);
                    }
                }
            }
        }
    }

    /// Render the monochrome Drop outline plus optional status badge dot, used
    /// by the Windows System Tray HICON generator (`StatusIcon` 18×18 geometry).
    pub fn draw_tray_drop_icon(&mut self, stroke_color: Color, badge_color: Option<Color>) {
        let size = self.logical_width.min(self.logical_height);
        let pad = size * (2.0 / 18.0);
        let inner = size * (14.0 / 18.0);
        let unit = (inner * self.scale) / BuddyGeometry::SIZE;
        let ox = pad * self.scale;
        let oy = pad * self.scale;
        let sw = (1.55 * (size / 18.0) * self.scale).max(1.2);
        let half_sw = sw * 0.5;

        for py in 0..self.height as i32 {
            let fy = py as f32 + 0.5;
            let ly = (fy - oy) / unit;
            for px in 0..self.width as i32 {
                let fx = px as f32 + 0.5;
                let lx = (fx - ox) / unit;
                let d_px = sdf_drop_shape(lx, ly) * unit;
                let ring_d = d_px.abs() - half_sw;
                let cov = (0.5 - ring_d).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, stroke_color, cov);
                }
            }
        }

        if let Some(dot) = badge_color {
            let cx = size * (15.0 / 18.0);
            let cy = size * (15.0 / 18.0);
            let r = size * (2.6 / 18.0);
            // Subtle dark halo behind status dot keeps it legible on bright taskbars.
            self.fill_circle(cx, cy, r + size * (0.7 / 18.0), Color::BLACK.with_alpha(0.35));
            self.fill_circle(cx, cy, r, dot);
        }
    }

    // ---------------------------------------------------------------- Vector UI Icons

    /// Settings gear icon centered at `(cx, cy)`.
    pub fn draw_icon_gear(&mut self, cx: f32, cy: f32, size: f32, color: Color) {
        let r_outer = size * 0.34;
        let r_inner = size * 0.16;
        let tooth_r = size * 0.46;
        let sw = (size * 0.11).max(1.1);
        self.stroke_circle(cx, cy, r_outer, sw, color);
        self.stroke_circle(cx, cy, r_inner, sw * 0.85, color);
        for i in 0..8 {
            let angle = (i as f32) * (PI * 0.25);
            let cos_a = angle.cos();
            let sin_a = angle.sin();
            self.draw_line(
                cx + cos_a * (r_outer + 0.2),
                cy + sin_a * (r_outer + 0.2),
                cx + cos_a * tooth_r,
                cy + sin_a * tooth_r,
                sw * 1.15,
                color,
            );
        }
    }

    /// Microphone icon centered at `(cx, cy)`.
    pub fn draw_icon_mic(&mut self, cx: f32, cy: f32, size: f32, color: Color) {
        let cap_w = size * 0.34;
        let cap_h = size * 0.50;
        let cap_rect = Rect::new(cx - cap_w * 0.5, cy - size * 0.40, cap_w, cap_h);
        self.fill_rounded_rect(cap_rect, cap_w * 0.5, color);

        // Cradle arc below capsule.
        let arc_r = size * 0.30;
        let arc_cy = cy - size * 0.05;
        let sw = (size * 0.10).max(1.0);
        let steps = 10;
        let mut prev_x = cx + arc_r;
        let mut prev_y = arc_cy;
        for i in 1..=steps {
            let a = (i as f32 / steps as f32) * PI;
            let nx = cx + a.cos() * arc_r;
            let ny = arc_cy + a.sin() * arc_r;
            self.draw_line(prev_x, prev_y, nx, ny, sw, color);
            prev_x = nx;
            prev_y = ny;
        }
        // Stem and base.
        self.draw_line(cx, arc_cy + arc_r, cx, cy + size * 0.42, sw, color);
        self.draw_line(
            cx - size * 0.18,
            cy + size * 0.42,
            cx + size * 0.18,
            cy + size * 0.42,
            sw,
            color,
        );
    }

    /// Crisp checkmark glyph centered at `(cx, cy)`.
    pub fn draw_icon_check(&mut self, cx: f32, cy: f32, size: f32, stroke: f32, color: Color) {
        let p0 = (cx - size * 0.38, cy + size * 0.02);
        let p1 = (cx - size * 0.10, cy + size * 0.32);
        let p2 = (cx + size * 0.40, cy - size * 0.30);
        self.draw_line(p0.0, p0.1, p1.0, p1.1, stroke, color);
        self.draw_line(p1.0, p1.1, p2.0, p2.1, stroke, color);
    }

    /// Crisp X glyph centered at `(cx, cy)`.
    pub fn draw_icon_cross(&mut self, cx: f32, cy: f32, size: f32, stroke: f32, color: Color) {
        let d = size * 0.32;
        self.draw_line(cx - d, cy - d, cx + d, cy + d, stroke, color);
        self.draw_line(cx + d, cy - d, cx - d, cy + d, stroke, color);
    }

    /// Filled warning triangle with exclamation mark inside.
    pub fn draw_icon_warning(&mut self, cx: f32, cy: f32, size: f32, fill: Color, cutout: Color) {
        let (clx0, cly0, clx1, cly1) = self.active_clip_px();
        let top = (cx * self.scale, (cy - size * 0.44) * self.scale);
        let bl = ((cx - size * 0.48) * self.scale, (cy + size * 0.40) * self.scale);
        let br = ((cx + size * 0.48) * self.scale, (cy + size * 0.40) * self.scale);
        let corner = (size * 0.10 * self.scale).max(0.8);

        let x0 = ((bl.0 - corner - 1.5).floor() as i32).max(clx0);
        let y0 = ((top.1 - corner - 1.5).floor() as i32).max(cly0);
        let x1 = ((br.0 + corner + 1.5).ceil() as i32).min(clx1);
        let y1 = ((br.1 + corner + 1.5).ceil() as i32).min(cly1);

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = sdf_triangle((fx, fy), top, br, bl) - corner * 0.45;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_pixel(px, py, fill, cov);
            }
        }
        // Exclamation bar and dot.
        let sw = (size * 0.12).max(1.0);
        self.draw_line(cx, cy - size * 0.14, cx, cy + size * 0.09, sw, cutout);
        self.fill_circle(cx, cy + size * 0.24, sw * 0.62, cutout);
    }

    /// Small keyboard icon for shortcut notices.
    pub fn draw_icon_keyboard(&mut self, cx: f32, cy: f32, size: f32, color: Color) {
        let w = size * 1.15;
        let h = size * 0.72;
        let r = Rect::new(cx - w * 0.5, cy - h * 0.5, w, h);
        self.stroke_rounded_rect(r, 2.0, 1.0, color);
        let dot_r = (size * 0.065).max(0.6);
        for row in 0..2 {
            let y = r.y + h * (0.35 + row as f32 * 0.30);
            for col in 0..3 {
                let x = r.x + w * (0.26 + col as f32 * 0.24);
                self.fill_circle(x, y, dot_r, color);
            }
        }
    }

    /// Down-arrow-in-circle icon for update notices.
    pub fn draw_icon_download(&mut self, cx: f32, cy: f32, size: f32, color: Color) {
        let sw = (size * 0.11).max(0.9);
        self.stroke_circle(cx, cy, size * 0.44, sw, color);
        self.draw_line(cx, cy - size * 0.22, cx, cy + size * 0.18, sw, color);
        self.draw_line(cx - size * 0.16, cy + size * 0.04, cx, cy + size * 0.20, sw, color);
        self.draw_line(cx + size * 0.16, cy + size * 0.04, cx, cy + size * 0.20, sw, color);
    }

    /// Dropdown chevron icon for combo boxes.
    pub fn draw_icon_chevron_down(&mut self, cx: f32, cy: f32, size: f32, color: Color) {
        let sw = (size * 0.14).max(1.0);
        let dx = size * 0.30;
        let dy = size * 0.16;
        self.draw_line(cx - dx, cy - dy, cx, cy + dy, sw, color);
        self.draw_line(cx, cy + dy, cx + dx, cy - dy, sw, color);
    }

    // ---------------------------------------------------------------- Text Engine

    /// Measure the logical DIP width of `text` in `style`.
    pub fn measure_text(text: &str, style: TypeStyle) -> f32 {
        let mut w = 0.0_f32;
        for ch in text.chars() {
            w += glyph_advance(ch, style);
        }
        w
    }

    /// Wrap at word or CJK boundaries to `max_width` DIPs, clamping to at most `max_lines`
    /// lines (appending `…` on the last line if truncated).
    pub fn wrap_text(text: &str, style: TypeStyle, max_width: f32, max_lines: usize) -> Vec<String> {
        if max_width <= 4.0 || max_lines == 0 {
            return Vec::new();
        }
        let mut lines: Vec<String> = Vec::new();
        let mut paragraphs = text.split('\n').peekable();
        while let Some(paragraph) = paragraphs.next() {
            if lines.len() == max_lines {
                break;
            }
            if paragraph.trim().is_empty() {
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                continue;
            }
            if paragraph.chars().any(is_cjk_wide) {
                let mut rest = paragraph.trim();
                while !rest.is_empty() {
                    let (line, tail) = rest.split_at(cjk_line_end(rest, style, max_width));
                    rest = tail.trim_start();
                    let line = line.trim_end();
                    if lines.len() + 1 == max_lines && (!rest.is_empty() || paragraphs.peek().is_some()) {
                        lines.push(Self::truncate_tail(&format!("{line}…"), style, max_width));
                        return lines;
                    }
                    lines.push(line.to_owned());
                }
                continue;
            }
            let mut current = String::new();
            for word in paragraph.split_whitespace() {
                let candidate = if current.is_empty() {
                    word.to_string()
                } else {
                    format!("{current} {word}")
                };
                if Self::measure_text(&candidate, style) <= max_width {
                    current = candidate;
                } else if current.is_empty() {
                    // Single word exceeds line width: hard-truncate it.
                    lines.push(Self::truncate_tail(word, style, max_width));
                    if lines.len() >= max_lines {
                        return lines;
                    }
                } else {
                    lines.push(current);
                    if lines.len() >= max_lines {
                        if let Some(last) = lines.last_mut() {
                            *last = Self::truncate_tail(&format!("{last} {word}"), style, max_width);
                        }
                        return lines;
                    }
                    current = word.to_string();
                }
            }
            if !current.is_empty() {
                lines.push(current);
                if lines.len() >= max_lines {
                    return lines;
                }
            }
        }
        lines
    }

    /// Truncate `text` at the end with `…` so its width fits `max_width`.
    pub fn truncate_tail(text: &str, style: TypeStyle, max_width: f32) -> String {
        if Self::measure_text(text, style) <= max_width {
            return text.to_string();
        }
        let ell_w = Self::measure_text("…", style);
        let budget = (max_width - ell_w).max(0.0);
        let mut out = String::new();
        let mut w = 0.0_f32;
        for ch in text.chars() {
            let adv = glyph_advance(ch, style);
            if w + adv > budget {
                break;
            }
            out.push(ch);
            w += adv;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
        out
    }

    /// Truncate `text` in the middle with `…` (matches `.truncationMode(.middle)`
    /// for recent task titles in `PopoverView.swift:349`).
    pub fn truncate_middle(text: &str, style: TypeStyle, max_width: f32) -> String {
        if Self::measure_text(text, style) <= max_width {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let ell_w = Self::measure_text("…", style);
        let budget = (max_width - ell_w).max(0.0);
        let mut left = 0usize;
        let mut right = chars.len();
        let mut used = 0.0_f32;
        let mut take_left = true;
        while left < right {
            let idx = if take_left { left } else { right - 1 };
            let adv = glyph_advance(chars[idx], style);
            if used + adv > budget {
                break;
            }
            used += adv;
            if take_left {
                left += 1;
            } else {
                right -= 1;
            }
            take_left = !take_left;
        }
        let prefix: String = chars[..left].iter().collect();
        let suffix: String = chars[right..].iter().collect();
        format!("{}…{}", prefix.trim_end(), suffix.trim_start())
    }

    /// Draw single-line text where `(x, y)` is the top-left of the em box.
    pub fn draw_text(&mut self, x: f32, y: f32, text: &str, style: TypeStyle, color: Color) {
        if text.is_empty() || color.a == 0 {
            return;
        }
        let mut cursor_x = x;
        for ch in text.chars() {
            let adv = glyph_advance(ch, style);
            if !ch.is_whitespace() {
                self.draw_glyph(cursor_x, y, ch, adv, style, color);
            }
            cursor_x += adv;
        }
    }

    /// Draw text horizontally and vertically centered inside `rect`.
    pub fn draw_text_centered(&mut self, rect: Rect, text: &str, style: TypeStyle, color: Color) {
        let w = Self::measure_text(text, style);
        let x = rect.x + (rect.w - w) * 0.5;
        let y = rect.y + (rect.h - style.size) * 0.5 - style.size * 0.03;
        self.draw_text(x, y, text, style, color);
    }

    /// Draw single-line text vertically centered and left-aligned inside `rect`.
    pub fn draw_text_vcenter(&mut self, x: f32, rect_y: f32, rect_h: f32, text: &str, style: TypeStyle, color: Color) {
        let y = rect_y + (rect_h - style.size) * 0.5 - style.size * 0.03;
        self.draw_text(x, y, text, style, color);
    }

    /// Draw single-line text right-aligned to `right_x` and vertically centered.
    pub fn draw_text_right(
        &mut self,
        right_x: f32,
        rect_y: f32,
        rect_h: f32,
        text: &str,
        style: TypeStyle,
        color: Color,
    ) {
        let w = Self::measure_text(text, style);
        self.draw_text_vcenter(right_x - w, rect_y, rect_h, text, style, color);
    }

    /// Draw word-wrapped text and return total height consumed in DIPs.
    pub fn draw_wrapped_text(
        &mut self,
        origin: Point,
        max_width: f32,
        max_lines: usize,
        text: &str,
        style: TypeStyle,
        color: Color,
    ) -> f32 {
        let lines = Self::wrap_text(text, style, max_width, max_lines);
        let lh = style.line_height();
        for (i, line) in lines.iter().enumerate() {
            self.draw_text(origin.x, origin.y + i as f32 * lh, line, style, color);
        }
        if lines.is_empty() {
            0.0
        } else {
            (lines.len() as f32) * lh
        }
    }

    /// Rasterize at the display DPI while keeping advances independent of it.
    fn draw_glyph(&mut self, x: f32, y: f32, ch: char, adv_dip: f32, style: TypeStyle, color: Color) {
        #[cfg(windows)]
        if !is_vector_glyph(ch)
            && let Some(glyph) = crate::win::font::rasterize_glyph(
                ch,
                (style.size * self.scale).round().max(1.0) as u32,
                is_bold(style),
                style.family == FontFamily::Mono,
            )
        {
            // Center the hinted cell in the measured advance and em box.
            let ox = (x * self.scale + (adv_dip * self.scale - glyph.width as f32) * 0.5).round() as i32;
            let oy = (y * self.scale + (style.size * self.scale - glyph.height as f32) * 0.5).round() as i32;
            let (left, top, right, bottom) = self.active_clip_px();
            for py in oy.max(top)..oy.saturating_add(glyph.height as i32).min(bottom) {
                let row = (py - oy) as usize * glyph.width as usize;
                for px in ox.max(left)..ox.saturating_add(glyph.width as i32).min(right) {
                    let coverage = glyph.alpha[row + (px - ox) as usize] as f32 / 255.0;
                    self.blend_pixel(px, py, color, coverage);
                }
            }
            return;
        }

        // Minimum-distance SDF across all strokes and dots prevents dark junctions.
        let spec = glyph_spec(ch);
        let mut segs: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(24);
        let mut dots: Vec<(f32, f32, f32)> = Vec::with_capacity(4);
        expand_glyph(&spec, &mut segs, &mut dots);
        if segs.is_empty() && dots.is_empty() {
            return;
        }

        let (clx0, cly0, clx1, cly1) = self.active_clip_px();
        let em_px = style.size * self.scale;
        let stroke_mul = match style.weight {
            FontWeight::Regular => 0.078,
            FontWeight::Medium => 0.094,
            FontWeight::Semibold => 0.112,
            FontWeight::Bold => 0.130,
        };
        let half_sw = (em_px * stroke_mul * 0.5).max(0.50);

        // Center glyph horizontally in its cell for Mono, or align directly for Sans.
        let glyph_w_px = spec.width * em_px;
        let cell_w_px = adv_dip * self.scale;
        let x_offset = match style.family {
            FontFamily::Mono => (cell_w_px - glyph_w_px) * 0.5,
            FontFamily::Sans => 0.04 * em_px,
        };
        let ox = x * self.scale + x_offset;
        let oy = y * self.scale;

        // Transform segments and dots into physical pixels and compute tight bbox.
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for s in &mut segs {
            s.0 = ox + s.0 * em_px;
            s.1 = oy + s.1 * em_px;
            s.2 = ox + s.2 * em_px;
            s.3 = oy + s.3 * em_px;
            min_x = min_x.min(s.0).min(s.2);
            min_y = min_y.min(s.1).min(s.3);
            max_x = max_x.max(s.0).max(s.2);
            max_y = max_y.max(s.1).max(s.3);
        }
        for d in &mut dots {
            d.0 = ox + d.0 * em_px;
            d.1 = oy + d.1 * em_px;
            d.2 *= half_sw;
            min_x = min_x.min(d.0 - d.2);
            min_y = min_y.min(d.1 - d.2);
            max_x = max_x.max(d.0 + d.2);
            max_y = max_y.max(d.1 + d.2);
        }

        let pad = half_sw + 1.5;
        let bx0 = ((min_x - pad).floor() as i32).max(clx0);
        let by0 = ((min_y - pad).floor() as i32).max(cly0);
        let bx1 = ((max_x + pad).ceil() as i32).min(clx1);
        let by1 = ((max_y + pad).ceil() as i32).min(cly1);

        if bx0 >= bx1 || by0 >= by1 {
            return;
        }

        for py in by0..by1 {
            let fy = py as f32 + 0.5;
            for px in bx0..bx1 {
                let fx = px as f32 + 0.5;
                let mut best = f32::INFINITY;
                for &(ax, ay, bx, by) in &segs {
                    let d = dist_to_segment(fx, fy, ax, ay, bx, by) - half_sw;
                    if d < best {
                        best = d;
                    }
                }
                for &(dx, dy, dr) in &dots {
                    let d = ((fx - dx) * (fx - dx) + (fy - dy) * (fy - dy)).sqrt() - dr;
                    if d < best {
                        best = d;
                    }
                }
                let cov = (0.5 - best).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    // ---------------------------------------------------------------- Native Blit & PNG Export

    /// Convert straight RGBA8 pixels into premultiplied BGRA8 bytes suitable
    /// for Win32 `CreateDIBSection`, `StretchDIBits`, `UpdateLayeredWindow`,
    /// and Direct2D `DXGI_FORMAT_B8G8R8A8_UNORM`.
    pub fn to_bgra_premultiplied(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.pixels.len()];
        for (src, dst) in self.pixels.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
            let a = src[3];
            if a == 255 {
                dst[0] = src[2]; // B
                dst[1] = src[1]; // G
                dst[2] = src[0]; // R
                dst[3] = 255; // A
            } else if a != 0 {
                let a16 = a as u16;
                dst[0] = ((src[2] as u16 * a16 + 127) / 255) as u8;
                dst[1] = ((src[1] as u16 * a16 + 127) / 255) as u8;
                dst[2] = ((src[0] as u16 * a16 + 127) / 255) as u8;
                dst[3] = a;
            }
        }
        out
    }

    /// Encode this canvas as a valid lossless RGBA8 PNG (pure Rust, zero
    /// external crates, PNG Sub scanline filter + RFC 1951 fixed-Huffman LZ77).
    pub fn encode_png(&self) -> Vec<u8> {
        encode_rgba_png(self.width, self.height, &self.pixels, self.scale)
    }
}

// ============================================================================
// Pure-Rust PNG Encoder (IHDR + pHYs + IDAT [Sub filter + Fixed-Huffman LZ77] + IEND)
// ============================================================================

/// Encode straight RGBA8 pixels (`width * height * 4` bytes) into a standard PNG.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8], scale: f32) -> Vec<u8> {
    assert_eq!(rgba.len(), (width as usize) * (height as usize) * 4);
    let mut out = Vec::with_capacity(rgba.len() / 8 + 128);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    // IHDR: width, height, 8-bit, color type 6 (RGBA), deflate 0, filter 0, non-interlaced 0.
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // pHYs: encode physical DPI (96 * scale -> pixels per meter).
    let ppm = (96.0 * scale.max(1.0) / 0.0254).round() as u32;
    let mut phys = [0u8; 9];
    phys[0..4].copy_from_slice(&ppm.to_be_bytes());
    phys[4..8].copy_from_slice(&ppm.to_be_bytes());
    phys[8] = 1; // meters
    write_png_chunk(&mut out, b"pHYs", &phys);

    // Build filtered scanlines using PNG Sub filter (filter byte = 1, bpp = 4).
    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..height as usize {
        raw.push(1u8); // Sub filter
        let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        for i in 0..row_bytes {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            raw.push(row[i].wrapping_sub(left));
        }
    }

    let compressed = zlib_compress(&raw);
    write_png_chunk(&mut out, b"IDAT", &compressed);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32_png(kind, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_png(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in kind.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

/// RFC 1950 zlib stream wrapping an RFC 1951 fixed-Huffman LZ77 deflate block.
fn zlib_compress(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 6 + 64);
    // Zlib header: CMF = 0x78 (deflate, 32K window), FLG = 0x01 (check bits valid).
    out.push(0x78);
    out.push(0x01);

    let mut bw = BitWriter::new();
    // Single final block (BFINAL = 1), fixed Huffman codes (BTYPE = 01).
    bw.write_bits(1, 1);
    bw.write_bits(1, 2);

    // Lightweight 3-byte hash table LZ77 (fast and compresses flat UI PNGs 20-50x).
    const HASH_BITS: usize = 14;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    let mut head = vec![u32::MAX; HASH_SIZE];
    let len = input.len();
    let mut pos = 0usize;

    let hash3 = |slice: &[u8], i: usize| -> usize {
        let v = ((slice[i] as u32) << 16) ^ ((slice[i + 1] as u32) << 8) ^ (slice[i + 2] as u32);
        ((v.wrapping_mul(2_654_435_761)) >> (32 - HASH_BITS)) as usize
    };

    while pos < len {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;

        if pos + 3 <= len {
            let h = hash3(input, pos);
            let prev = head[h];
            head[h] = pos as u32;

            if prev != u32::MAX {
                let prev = prev as usize;
                let dist = pos - prev;
                if dist > 0 && dist <= 32768 {
                    let max_m = (len - pos).min(258);
                    let mut m = 0usize;
                    while m < max_m && input[prev + m] == input[pos + m] {
                        m += 1;
                    }
                    if m >= 3 {
                        best_len = m;
                        best_dist = dist;
                    }
                }
            }
        }

        // Also check direct 4-byte (pixel) or 1-byte RLE match for ultra-clean UI solids.
        if best_len < 16 && pos >= 4 {
            let max_m = (len - pos).min(258);
            let mut m = 0usize;
            while m < max_m && input[pos - 4 + m] == input[pos + m] {
                m += 1;
            }
            if m >= 3 && m > best_len {
                best_len = m;
                best_dist = 4;
            }
        }
        if best_len < 16 && pos >= 1 {
            let max_m = (len - pos).min(258);
            let mut m = 0usize;
            while m < max_m && input[pos - 1 + m] == input[pos + m] {
                m += 1;
            }
            if m >= 3 && m > best_len {
                best_len = m;
                best_dist = 1;
            }
        }

        if best_len >= 3 {
            bw.write_fixed_length(best_len);
            bw.write_fixed_distance(best_dist);
            let end = pos + best_len;
            pos += 1;
            while pos < end && pos + 3 <= len {
                let h = hash3(input, pos);
                head[h] = pos as u32;
                pos += 1;
            }
            pos = end;
        } else {
            bw.write_fixed_literal(input[pos] as u16);
            pos += 1;
        }
    }

    // End-of-block symbol (256).
    bw.write_fixed_literal(256);
    out.extend_from_slice(&bw.finish());
    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

struct BitWriter {
    buf: Vec<u8>,
    bit_buf: u64,
    bit_count: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, value: u32, count: u32) {
        self.bit_buf |= (value as u64) << self.bit_count;
        self.bit_count += count;
        while self.bit_count >= 8 {
            self.buf.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
        }
    }

    #[inline]
    fn write_huffman_msb(&mut self, code: u32, bits: u32) {
        // RFC 1951 Huffman codes are emitted MSB-first into the LSB-first stream.
        let mut rev = 0u32;
        for i in 0..bits {
            if (code >> i) & 1 != 0 {
                rev |= 1 << (bits - 1 - i);
            }
        }
        self.write_bits(rev, bits);
    }

    fn write_fixed_literal(&mut self, sym: u16) {
        match sym {
            0..=143 => self.write_huffman_msb(0x30 + sym as u32, 8),
            144..=255 => self.write_huffman_msb(0x190 + (sym - 144) as u32, 9),
            256..=279 => self.write_huffman_msb((sym - 256) as u32, 7),
            280..=287 => self.write_huffman_msb(0xC0 + (sym - 280) as u32, 8),
            _ => unreachable!("invalid deflate symbol"),
        }
    }

    fn write_fixed_length(&mut self, len: usize) {
        // RFC 1951 Section 3.2.5 length code table (257..=285).
        const BASE: [u16; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195,
            227, 258,
        ];
        const EXTRA: [u8; 29] = [
            0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
        ];
        let l = len as u16;
        let idx = if l == 258 {
            28
        } else {
            let mut k = 0usize;
            while k + 1 < 28 && BASE[k + 1] <= l {
                k += 1;
            }
            k
        };
        self.write_fixed_literal(257 + idx as u16);
        let extra = EXTRA[idx] as u32;
        if extra > 0 {
            self.write_bits((l - BASE[idx]) as u32, extra);
        }
    }

    fn write_fixed_distance(&mut self, dist: usize) {
        // RFC 1951 Section 3.2.5 distance code table (0..=29).
        const BASE: [u16; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073,
            4097, 6145, 8193, 12289, 16385, 24577,
        ];
        const EXTRA: [u8; 30] = [
            0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
        ];
        let d = dist as u16;
        let mut idx = 0usize;
        while idx + 1 < 30 && BASE[idx + 1] <= d {
            idx += 1;
        }
        self.write_huffman_msb(idx as u32, 5);
        let extra = EXTRA[idx] as u32;
        if extra > 0 {
            self.write_bits((d - BASE[idx]) as u32, extra);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            self.buf.push((self.bit_buf & 0xFF) as u8);
        }
        self.buf
    }
}

// ============================================================================
// Signed Distance Field Helpers
// ============================================================================

#[inline]
fn sdf_rounded_box(px: f32, py: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = px.abs() - (half_w - r);
    let qy = py.abs() - (half_h - r);
    let out_x = qx.max(0.0);
    let out_y = qy.max(0.0);
    (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let denom = abx * abx + aby * aby;
    let t = if denom <= 1e-8 {
        0.0
    } else {
        (((px - ax) * abx + (py - ay) * aby) / denom).clamp(0.0, 1.0)
    };
    let cx = ax + abx * t;
    let cy = ay + aby * t;
    ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
}

/// Exact SDF of a 2D triangle (negative inside, positive outside).
fn sdf_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    let (px, py) = p;
    let (x0, y0) = a;
    let (x1, y1) = b;
    let (x2, y2) = c;
    let d0 = dist_to_segment(px, py, x0, y0, x1, y1);
    let d1 = dist_to_segment(px, py, x1, y1, x2, y2);
    let d2 = dist_to_segment(px, py, x2, y2, x0, y0);
    let dist = d0.min(d1).min(d2);

    let cross0 = (x1 - x0) * (py - y0) - (y1 - y0) * (px - x0);
    let cross1 = (x2 - x1) * (py - y1) - (y2 - y1) * (px - x1);
    let cross2 = (x0 - x2) * (py - y2) - (y0 - y2) * (px - x2);
    let inside = (cross0 >= 0.0 && cross1 >= 0.0 && cross2 >= 0.0) || (cross0 <= 0.0 && cross1 <= 0.0 && cross2 <= 0.0);
    if inside { -dist } else { dist }
}

/// Exact SDF of Freefall `DropShape` in its native `28×28` box:
/// union of circle `(16, 16, r=9)` and tangent triangle `(3,3)-(18.43,7.34)-(7.34,18.43)`.
fn sdf_drop_shape(lx: f32, ly: f32) -> f32 {
    let (cx, cy) = BuddyGeometry::CENTER;
    let d_circle = ((lx - cx) * (lx - cx) + (ly - cy) * (ly - cy)).sqrt() - BuddyGeometry::BODY_RADIUS;
    let d_tri = sdf_triangle(
        (lx, ly),
        BuddyGeometry::TIP,
        BuddyGeometry::TANGENT_UPPER,
        BuddyGeometry::TANGENT_LOWER,
    );
    d_circle.min(d_tri)
}

// ============================================================================
// Proportional Analytical Vector Font Engine (Modern Geometric Sans + Mono)
// ============================================================================
//
// Coordinates are normalized to the em square:
//   y = 0.16 : cap top
//   y = 0.38 : x-height
//   y = 0.80 : baseline
//   y = 0.98 : descender

#[derive(Clone, Copy)]
enum StrokeOp {
    Seg(f32, f32, f32, f32),
    Quad(f32, f32, f32, f32, f32, f32),
    Arc(f32, f32, f32, f32, f32, f32),
    Dot(f32, f32, f32),
}

struct GlyphSpec {
    width: f32,
    ops: &'static [StrokeOp],
}

/// Wide script ranges used by both line breaking and Windows font selection.
pub fn is_cjk_wide(ch: char) -> bool {
    // The first range includes CJK punctuation, Hiragana and Katakana.
    matches!(
        ch,
        '\u{2E80}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{20000}'..='\u{2FA1F}'
    )
}

// A subset of Unicode line breaking (UAX #14): prefer word boundaries,
// allow breaks on either side of ideographs, and keep closing marks attached.
fn cjk_line_end(text: &str, style: TypeStyle, max_width: f32) -> usize {
    let mut width = 0.0;
    let mut last_break = 0;
    let mut prev = ' ';
    let mut spaced = false;
    for (i, ch) in text.char_indices() {
        width += glyph_advance(ch, style);
        if ch.is_whitespace() {
            // Decide at the next visible character: it may be a closing mark.
            spaced = true;
            continue;
        }
        let closing = "，。！？；：）、】》」』〉〕〗”’".contains(ch);
        if !closing && !"（【《「『〈〔〖“‘".contains(prev) && (spaced || is_cjk_wide(prev) || is_cjk_wide(ch))
        {
            last_break = i;
        }
        if width > max_width {
            if last_break > 0 {
                return last_break;
            }
            // A word wider than a whole line must split. Always make progress
            // and let punctuation hang if even one glyph plus its mark won't fit.
            if i > 0 && !closing {
                return i;
            }
        }
        prev = ch;
        spaced = false;
    }
    text.len()
}

fn is_vector_glyph(ch: char) -> bool {
    ch.is_ascii() || "’‘–—…“”→·•×✓".contains(ch)
}

#[cfg(windows)]
fn is_bold(style: TypeStyle) -> bool {
    matches!(style.weight, FontWeight::Semibold | FontWeight::Bold)
}

fn glyph_advance(ch: char, style: TypeStyle) -> f32 {
    if !is_vector_glyph(ch) {
        #[cfg(windows)]
        {
            // Layout stays in DIPs, independent of the current monitor DPI.
            let height = (style.size * 2.0).round().max(16.0) as u32;
            if let Some(width) =
                crate::win::font::advance_width_px(ch, height, is_bold(style), style.family == FontFamily::Mono)
            {
                return width / 2.0;
            }
            if is_cjk_wide(ch) {
                return 0.96 * style.size;
            }
        }
        #[cfg(not(windows))]
        if is_cjk_wide(ch) {
            return 0.95 * style.size;
        }
    }
    let base = match style.family {
        FontFamily::Mono => 0.54,
        FontFamily::Sans => glyph_spec(ch).width + 0.11,
    };
    let weight_pad = match style.weight {
        FontWeight::Regular => 1.0,
        FontWeight::Medium => 1.015,
        FontWeight::Semibold => 1.03,
        FontWeight::Bold => 1.05,
    };
    base * style.size * weight_pad
}

fn expand_glyph(spec: &GlyphSpec, segs: &mut Vec<(f32, f32, f32, f32)>, dots: &mut Vec<(f32, f32, f32)>) {
    for &op in spec.ops {
        match op {
            StrokeOp::Seg(x0, y0, x1, y1) => segs.push((x0, y0, x1, y1)),
            StrokeOp::Quad(x0, y0, cx, cy, x1, y1) => {
                const STEPS: usize = 7;
                let mut px = x0;
                let mut py = y0;
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let inv = 1.0 - t;
                    let nx = inv * inv * x0 + 2.0 * inv * t * cx + t * t * x1;
                    let ny = inv * inv * y0 + 2.0 * inv * t * cy + t * t * y1;
                    segs.push((px, py, nx, ny));
                    px = nx;
                    py = ny;
                }
            }
            StrokeOp::Arc(cx, cy, rx, ry, a0_deg, a1_deg) => {
                let sweep = (a1_deg - a0_deg).abs();
                let steps = ((sweep / 22.0).ceil() as usize).clamp(4, 18);
                let a0 = a0_deg * PI / 180.0;
                let a1 = a1_deg * PI / 180.0;
                let mut px = cx + a0.cos() * rx;
                let mut py = cy + a0.sin() * ry;
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    let a = a0 + (a1 - a0) * t;
                    let nx = cx + a.cos() * rx;
                    let ny = cy + a.sin() * ry;
                    segs.push((px, py, nx, ny));
                    px = nx;
                    py = ny;
                }
            }
            StrokeOp::Dot(x, y, r_mul) => dots.push((x, y, r_mul)),
        }
    }
}

fn glyph_spec(ch: char) -> GlyphSpec {
    use StrokeOp::{Arc, Dot, Quad, Seg};
    const TOP: f32 = 0.16;
    const MID: f32 = 0.48;
    const XH: f32 = 0.37;
    const BASE: f32 = 0.80;
    const DESC: f32 = 0.98;

    macro_rules! g {
        ($w:expr, [$($op:expr),* $(,)?]) => {{
            const OPS: &[StrokeOp] = &[$($op),*];
            GlyphSpec { width: $w, ops: OPS }
        }};
    }

    match ch {
        ' ' => g!(0.20, []),
        '!' => g!(0.18, [Seg(0.09, TOP, 0.09, 0.62), Dot(0.09, 0.78, 1.35)]),
        '"' => g!(0.28, [Seg(0.08, TOP, 0.08, 0.33), Seg(0.20, TOP, 0.20, 0.33)]),
        '#' => g!(
            0.50,
            [
                Seg(0.18, 0.18, 0.12, BASE),
                Seg(0.38, 0.18, 0.32, BASE),
                Seg(0.05, 0.39, 0.47, 0.39),
                Seg(0.03, 0.59, 0.45, 0.59),
            ]
        ),
        '$' => g!(
            0.46,
            [
                Seg(0.23, 0.10, 0.23, 0.86),
                Arc(0.23, 0.33, 0.18, 0.14, -20.0, -260.0),
                Arc(0.23, 0.62, 0.19, 0.15, -90.0, 165.0),
            ]
        ),
        '%' => g!(
            0.62,
            [
                Seg(0.52, TOP, 0.10, BASE),
                Arc(0.15, 0.28, 0.09, 0.10, 0.0, 360.0),
                Arc(0.47, 0.68, 0.09, 0.10, 0.0, 360.0),
            ]
        ),
        '&' => g!(
            0.52,
            [
                Arc(0.23, 0.27, 0.11, 0.11, -30.0, 270.0),
                Seg(0.16, 0.36, 0.46, BASE),
                Arc(0.21, 0.64, 0.16, 0.16, 130.0, 360.0),
                Quad(0.10, 0.53, 0.22, 0.43, 0.31, 0.34),
            ]
        ),
        '\'' | '’' | '‘' => g!(0.14, [Quad(0.08, TOP, 0.09, 0.27, 0.05, 0.33)]),
        '(' => g!(0.22, [Quad(0.18, 0.12, 0.02, 0.49, 0.18, 0.86)]),
        ')' => g!(0.22, [Quad(0.04, 0.12, 0.20, 0.49, 0.04, 0.86)]),
        '*' => g!(
            0.36,
            [
                Seg(0.18, 0.20, 0.18, 0.48),
                Seg(0.06, 0.27, 0.30, 0.41),
                Seg(0.30, 0.27, 0.06, 0.41),
            ]
        ),
        '+' => g!(0.44, [Seg(0.22, 0.31, 0.22, 0.69), Seg(0.04, 0.50, 0.40, 0.50)]),
        ',' => g!(0.16, [Dot(0.08, 0.76, 1.25), Quad(0.09, 0.77, 0.09, 0.85, 0.03, 0.90)]),
        '-' | '–' => g!(0.30, [Seg(0.04, 0.52, 0.26, 0.52)]),
        '—' => g!(0.56, [Seg(0.04, 0.52, 0.52, 0.52)]),
        '.' => g!(0.15, [Dot(0.075, 0.77, 1.30)]),
        '/' => g!(0.32, [Seg(0.27, 0.14, 0.05, 0.84)]),
        '0' => g!(0.46, [Arc(0.23, 0.48, 0.19, 0.32, 0.0, 360.0)]),
        '1' => g!(
            0.36,
            [
                Seg(0.08, 0.27, 0.21, TOP),
                Seg(0.21, TOP, 0.21, BASE),
                Seg(0.09, BASE, 0.32, BASE)
            ]
        ),
        '2' => g!(
            0.44,
            [
                Arc(0.22, 0.31, 0.17, 0.15, -165.0, 25.0),
                Quad(0.38, 0.37, 0.30, 0.54, 0.05, BASE),
                Seg(0.05, BASE, 0.40, BASE),
            ]
        ),
        '3' => g!(
            0.44,
            [
                Arc(0.21, 0.31, 0.16, 0.15, -160.0, 90.0),
                Arc(0.22, 0.63, 0.18, 0.17, -90.0, 160.0),
            ]
        ),
        '4' => g!(
            0.46,
            [
                Seg(0.34, BASE, 0.34, TOP),
                Seg(0.34, TOP, 0.04, 0.59),
                Seg(0.04, 0.59, 0.43, 0.59)
            ]
        ),
        '5' => g!(
            0.44,
            [
                Seg(0.38, TOP, 0.09, TOP),
                Seg(0.09, TOP, 0.07, 0.46),
                Arc(0.21, 0.61, 0.18, 0.19, -145.0, 155.0),
            ]
        ),
        '6' => g!(
            0.46,
            [
                Arc(0.24, 0.48, 0.19, 0.32, -45.0, -210.0),
                Arc(0.23, 0.61, 0.18, 0.19, 0.0, 360.0),
            ]
        ),
        '7' => g!(0.42, [Seg(0.04, TOP, 0.39, TOP), Seg(0.39, TOP, 0.14, BASE)]),
        '8' => g!(
            0.46,
            [
                Arc(0.23, 0.31, 0.15, 0.15, 0.0, 360.0),
                Arc(0.23, 0.63, 0.18, 0.17, 0.0, 360.0),
            ]
        ),
        '9' => g!(
            0.46,
            [
                Arc(0.23, 0.35, 0.18, 0.19, 0.0, 360.0),
                Arc(0.22, 0.48, 0.19, 0.32, -30.0, 135.0),
            ]
        ),
        ':' => g!(0.16, [Dot(0.08, 0.45, 1.30), Dot(0.08, 0.77, 1.30)]),
        ';' => g!(
            0.16,
            [
                Dot(0.08, 0.45, 1.30),
                Dot(0.08, 0.76, 1.25),
                Quad(0.09, 0.77, 0.09, 0.85, 0.03, 0.90)
            ]
        ),
        '<' => g!(0.42, [Seg(0.36, 0.31, 0.06, 0.50), Seg(0.06, 0.50, 0.36, 0.69)]),
        '=' => g!(0.44, [Seg(0.04, 0.41, 0.40, 0.41), Seg(0.04, 0.59, 0.40, 0.59)]),
        '>' => g!(0.42, [Seg(0.06, 0.31, 0.36, 0.50), Seg(0.36, 0.50, 0.06, 0.69)]),
        '?' => g!(
            0.42,
            [
                Arc(0.21, 0.30, 0.16, 0.14, -170.0, 40.0),
                Quad(0.34, 0.40, 0.21, 0.48, 0.21, 0.62),
                Dot(0.21, 0.78, 1.35),
            ]
        ),
        '@' => g!(
            0.66,
            [
                Arc(0.33, 0.51, 0.13, 0.14, 0.0, 360.0),
                Seg(0.46, 0.38, 0.46, 0.62),
                Arc(0.33, 0.50, 0.28, 0.32, 0.0, -310.0),
            ]
        ),
        'A' => g!(
            0.54,
            [
                Seg(0.04, BASE, 0.27, TOP),
                Seg(0.27, TOP, 0.50, BASE),
                Seg(0.12, 0.60, 0.42, 0.60)
            ]
        ),
        'B' => g!(
            0.50,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.06, TOP, 0.28, TOP),
                Arc(0.28, 0.31, 0.15, 0.15, -90.0, 90.0),
                Seg(0.06, 0.46, 0.30, 0.46),
                Arc(0.30, 0.63, 0.16, 0.17, -90.0, 90.0),
                Seg(0.06, BASE, 0.30, BASE),
            ]
        ),
        'C' => g!(0.52, [Arc(0.29, MID, 0.23, 0.32, -40.0, -320.0)]),
        'D' => g!(
            0.54,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.06, TOP, 0.24, TOP),
                Seg(0.06, BASE, 0.24, BASE),
                Arc(0.24, MID, 0.25, 0.32, -90.0, 90.0),
            ]
        ),
        'E' => g!(
            0.46,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.06, TOP, 0.42, TOP),
                Seg(0.06, MID, 0.37, MID),
                Seg(0.06, BASE, 0.42, BASE),
            ]
        ),
        'F' => g!(
            0.44,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.06, TOP, 0.41, TOP),
                Seg(0.06, MID, 0.36, MID)
            ]
        ),
        'G' => g!(
            0.56,
            [
                Arc(0.30, MID, 0.24, 0.32, -38.0, -355.0),
                Seg(0.31, 0.51, 0.52, 0.51),
                Seg(0.52, 0.51, 0.52, BASE),
            ]
        ),
        'H' => g!(
            0.54,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.48, TOP, 0.48, BASE),
                Seg(0.06, MID, 0.48, MID)
            ]
        ),
        'I' => g!(0.20, [Seg(0.10, TOP, 0.10, BASE)]),
        'J' => g!(
            0.40,
            [Seg(0.33, TOP, 0.33, 0.62), Arc(0.19, 0.62, 0.14, 0.18, 0.0, 165.0)]
        ),
        'K' => g!(
            0.50,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.45, TOP, 0.07, 0.52),
                Seg(0.19, 0.43, 0.47, BASE)
            ]
        ),
        'L' => g!(0.44, [Seg(0.06, TOP, 0.06, BASE), Seg(0.06, BASE, 0.41, BASE)]),
        'M' => g!(
            0.66,
            [
                Seg(0.06, BASE, 0.06, TOP),
                Seg(0.06, TOP, 0.33, 0.60),
                Seg(0.33, 0.60, 0.60, TOP),
                Seg(0.60, TOP, 0.60, BASE),
            ]
        ),
        'N' => g!(
            0.54,
            [
                Seg(0.06, BASE, 0.06, TOP),
                Seg(0.06, TOP, 0.48, BASE),
                Seg(0.48, BASE, 0.48, TOP)
            ]
        ),
        'O' => g!(0.58, [Arc(0.29, MID, 0.24, 0.32, 0.0, 360.0)]),
        'P' => g!(
            0.48,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.06, TOP, 0.27, TOP),
                Seg(0.06, 0.51, 0.27, 0.51),
                Arc(0.27, 0.335, 0.17, 0.175, -90.0, 90.0),
            ]
        ),
        'Q' => g!(
            0.58,
            [Arc(0.29, MID, 0.24, 0.32, 0.0, 360.0), Seg(0.36, 0.65, 0.54, 0.85)]
        ),
        'R' => g!(
            0.50,
            [
                Seg(0.06, TOP, 0.06, BASE),
                Seg(0.06, TOP, 0.27, TOP),
                Seg(0.06, 0.50, 0.27, 0.50),
                Arc(0.27, 0.33, 0.17, 0.17, -90.0, 90.0),
                Seg(0.28, 0.50, 0.46, BASE),
            ]
        ),
        'S' => g!(
            0.48,
            [
                Arc(0.24, 0.32, 0.18, 0.16, -20.0, -265.0),
                Arc(0.24, 0.64, 0.19, 0.16, -95.0, 165.0),
            ]
        ),
        'T' => g!(0.50, [Seg(0.03, TOP, 0.47, TOP), Seg(0.25, TOP, 0.25, BASE)]),
        'U' => g!(
            0.54,
            [
                Seg(0.06, TOP, 0.06, 0.58),
                Seg(0.48, TOP, 0.48, 0.58),
                Arc(0.27, 0.58, 0.21, 0.22, 0.0, 180.0),
            ]
        ),
        'V' => g!(0.52, [Seg(0.04, TOP, 0.26, BASE), Seg(0.26, BASE, 0.48, TOP)]),
        'W' => g!(
            0.72,
            [
                Seg(0.04, TOP, 0.19, BASE),
                Seg(0.19, BASE, 0.36, 0.30),
                Seg(0.36, 0.30, 0.53, BASE),
                Seg(0.53, BASE, 0.68, TOP),
            ]
        ),
        'X' => g!(0.50, [Seg(0.05, TOP, 0.45, BASE), Seg(0.45, TOP, 0.05, BASE)]),
        'Y' => g!(
            0.50,
            [
                Seg(0.04, TOP, 0.25, 0.50),
                Seg(0.46, TOP, 0.25, 0.50),
                Seg(0.25, 0.50, 0.25, BASE)
            ]
        ),
        'Z' => g!(
            0.48,
            [
                Seg(0.05, TOP, 0.44, TOP),
                Seg(0.44, TOP, 0.05, BASE),
                Seg(0.05, BASE, 0.44, BASE)
            ]
        ),
        '[' => g!(
            0.24,
            [
                Seg(0.18, 0.12, 0.06, 0.12),
                Seg(0.06, 0.12, 0.06, 0.86),
                Seg(0.06, 0.86, 0.18, 0.86)
            ]
        ),
        '\\' => g!(0.32, [Seg(0.05, 0.14, 0.27, 0.84)]),
        ']' => g!(
            0.24,
            [
                Seg(0.06, 0.12, 0.18, 0.12),
                Seg(0.18, 0.12, 0.18, 0.86),
                Seg(0.18, 0.86, 0.06, 0.86)
            ]
        ),
        '^' => g!(0.42, [Seg(0.06, 0.42, 0.21, 0.18), Seg(0.21, 0.18, 0.36, 0.42)]),
        '_' => g!(0.44, [Seg(0.02, 0.88, 0.42, 0.88)]),
        '`' => g!(0.20, [Seg(0.05, TOP, 0.15, 0.27)]),
        'a' => g!(
            0.44,
            [
                Arc(0.21, 0.49, 0.16, 0.12, -155.0, 0.0),
                Seg(0.37, 0.49, 0.37, BASE),
                Arc(0.21, 0.67, 0.16, 0.13, 0.0, 360.0),
            ]
        ),
        'b' => g!(
            0.46,
            [Seg(0.06, 0.12, 0.06, BASE), Arc(0.24, 0.585, 0.18, 0.215, 0.0, 360.0)]
        ),
        'c' => g!(0.42, [Arc(0.24, 0.585, 0.18, 0.215, -40.0, -320.0)]),
        'd' => g!(
            0.46,
            [Seg(0.40, 0.12, 0.40, BASE), Arc(0.22, 0.585, 0.18, 0.215, 0.0, 360.0)]
        ),
        'e' => g!(
            0.45,
            [Arc(0.23, 0.585, 0.18, 0.215, 0.0, -325.0), Seg(0.06, 0.57, 0.41, 0.57),]
        ),
        'f' => g!(
            0.28,
            [
                Arc(0.22, 0.22, 0.10, 0.10, -80.0, -180.0),
                Seg(0.12, 0.22, 0.12, BASE),
                Seg(0.03, XH, 0.24, XH),
            ]
        ),
        'g' => g!(
            0.46,
            [
                Arc(0.22, 0.58, 0.18, 0.20, 0.0, 360.0),
                Seg(0.40, XH, 0.40, 0.84),
                Arc(0.23, 0.84, 0.17, 0.14, 0.0, 155.0),
            ]
        ),
        'h' => g!(
            0.44,
            [
                Seg(0.06, 0.12, 0.06, BASE),
                Arc(0.23, 0.53, 0.17, 0.16, -180.0, 0.0),
                Seg(0.40, 0.53, 0.40, BASE),
            ]
        ),
        'i' => g!(0.16, [Dot(0.08, 0.20, 1.35), Seg(0.08, XH, 0.08, BASE)]),
        'j' => g!(
            0.20,
            [
                Dot(0.13, 0.20, 1.35),
                Seg(0.13, XH, 0.13, 0.85),
                Arc(0.05, 0.85, 0.08, 0.12, 0.0, 140.0)
            ]
        ),
        'k' => g!(
            0.42,
            [
                Seg(0.06, 0.12, 0.06, BASE),
                Seg(0.38, XH, 0.08, 0.62),
                Seg(0.17, 0.54, 0.39, BASE)
            ]
        ),
        'l' => g!(0.16, [Seg(0.08, 0.12, 0.08, BASE)]),
        'm' => g!(
            0.66,
            [
                Seg(0.06, XH, 0.06, BASE),
                Arc(0.20, 0.51, 0.14, 0.14, -180.0, 0.0),
                Seg(0.34, 0.51, 0.34, BASE),
                Arc(0.48, 0.51, 0.14, 0.14, -180.0, 0.0),
                Seg(0.62, 0.51, 0.62, BASE),
            ]
        ),
        'n' => g!(
            0.44,
            [
                Seg(0.06, XH, 0.06, BASE),
                Arc(0.23, 0.53, 0.17, 0.16, -180.0, 0.0),
                Seg(0.40, 0.53, 0.40, BASE),
            ]
        ),
        'o' => g!(0.46, [Arc(0.23, 0.585, 0.18, 0.215, 0.0, 360.0)]),
        'p' => g!(
            0.46,
            [Seg(0.06, XH, 0.06, DESC), Arc(0.24, 0.585, 0.18, 0.215, 0.0, 360.0)]
        ),
        'q' => g!(
            0.46,
            [Seg(0.40, XH, 0.40, DESC), Arc(0.22, 0.585, 0.18, 0.215, 0.0, 360.0)]
        ),
        'r' => g!(
            0.28,
            [Seg(0.06, XH, 0.06, BASE), Arc(0.19, 0.51, 0.13, 0.14, -180.0, -70.0)]
        ),
        's' => g!(
            0.40,
            [
                Arc(0.20, 0.48, 0.14, 0.11, -20.0, -265.0),
                Arc(0.20, 0.69, 0.15, 0.11, -95.0, 165.0),
            ]
        ),
        't' => g!(
            0.30,
            [
                Seg(0.12, 0.20, 0.12, 0.71),
                Arc(0.21, 0.71, 0.09, 0.09, 180.0, 80.0),
                Seg(0.03, XH, 0.25, XH),
            ]
        ),
        'u' => g!(
            0.44,
            [
                Seg(0.06, XH, 0.06, 0.64),
                Arc(0.23, 0.64, 0.17, 0.16, 180.0, 0.0),
                Seg(0.40, XH, 0.40, BASE),
            ]
        ),
        'v' => g!(0.42, [Seg(0.04, XH, 0.21, BASE), Seg(0.21, BASE, 0.38, XH)]),
        'w' => g!(
            0.60,
            [
                Seg(0.04, XH, 0.16, BASE),
                Seg(0.16, BASE, 0.30, 0.44),
                Seg(0.30, 0.44, 0.44, BASE),
                Seg(0.44, BASE, 0.56, XH),
            ]
        ),
        'x' => g!(0.42, [Seg(0.05, XH, 0.37, BASE), Seg(0.37, XH, 0.05, BASE)]),
        'y' => g!(0.42, [Seg(0.04, XH, 0.21, BASE), Seg(0.38, XH, 0.14, DESC)]),
        'z' => g!(
            0.40,
            [
                Seg(0.05, XH, 0.36, XH),
                Seg(0.36, XH, 0.05, BASE),
                Seg(0.05, BASE, 0.36, BASE)
            ]
        ),
        '{' => g!(
            0.28,
            [
                Arc(0.20, 0.20, 0.08, 0.08, -90.0, -180.0),
                Seg(0.12, 0.20, 0.12, 0.43),
                Quad(0.12, 0.43, 0.12, 0.49, 0.04, 0.49),
                Quad(0.04, 0.49, 0.12, 0.49, 0.12, 0.55),
                Seg(0.12, 0.55, 0.12, 0.78),
                Arc(0.20, 0.78, 0.08, 0.08, 180.0, 90.0),
            ]
        ),
        '|' => g!(0.18, [Seg(0.09, 0.12, 0.09, 0.88)]),
        '}' => g!(
            0.28,
            [
                Arc(0.08, 0.20, 0.08, 0.08, -90.0, 0.0),
                Seg(0.16, 0.20, 0.16, 0.43),
                Quad(0.16, 0.43, 0.16, 0.49, 0.24, 0.49),
                Quad(0.24, 0.49, 0.16, 0.49, 0.16, 0.55),
                Seg(0.16, 0.55, 0.16, 0.78),
                Arc(0.08, 0.78, 0.08, 0.08, 0.0, 90.0),
            ]
        ),
        '~' => g!(
            0.46,
            [
                Quad(0.04, 0.52, 0.14, 0.42, 0.23, 0.50),
                Quad(0.23, 0.50, 0.32, 0.58, 0.42, 0.48),
            ]
        ),
        '…' => g!(
            0.40,
            [Dot(0.08, 0.77, 1.25), Dot(0.20, 0.77, 1.25), Dot(0.32, 0.77, 1.25)]
        ),
        '“' => g!(
            0.30,
            [
                Quad(0.12, 0.16, 0.05, 0.22, 0.08, 0.31),
                Quad(0.24, 0.16, 0.17, 0.22, 0.20, 0.31),
            ]
        ),
        '”' => g!(
            0.30,
            [
                Quad(0.08, 0.16, 0.13, 0.23, 0.06, 0.31),
                Quad(0.20, 0.16, 0.25, 0.23, 0.18, 0.31),
            ]
        ),
        '→' => g!(
            0.62,
            [
                Seg(0.06, 0.52, 0.55, 0.52),
                Seg(0.40, 0.36, 0.56, 0.52),
                Seg(0.40, 0.68, 0.56, 0.52),
            ]
        ),
        '·' | '•' => g!(0.22, [Dot(0.11, 0.52, 1.45)]),
        '×' => g!(0.42, [Seg(0.08, 0.36, 0.34, 0.64), Seg(0.34, 0.36, 0.08, 0.64)]),
        '✓' => g!(0.52, [Seg(0.06, 0.54, 0.20, 0.72), Seg(0.20, 0.72, 0.46, 0.28)]),
        _ => g!(
            0.44,
            [
                Seg(0.06, 0.20, 0.38, 0.20),
                Seg(0.38, 0.20, 0.38, BASE),
                Seg(0.38, BASE, 0.06, BASE),
                Seg(0.06, BASE, 0.06, 0.20),
            ]
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::TypeScale;

    #[test]
    fn cjk_width_uses_the_same_script_ranges_for_sans_and_mono() {
        for ch in "中。あア한，\u{f900}\u{20000}\u{2fa1f}".chars() {
            assert!(is_cjk_wide(ch));
            assert!(!is_vector_glyph(ch));
        }
        for ch in (0..=127u8).map(char::from).chain("’‘–—…“”→·•×✓".chars()) {
            assert!(is_vector_glyph(ch));
            assert!(!is_cjk_wide(ch));
        }
        for style in [TypeScale::BODY, TypeScale::MONO_STRONG] {
            #[cfg(not(windows))]
            let expected = 0.95 * style.size;
            #[cfg(windows)]
            let expected = {
                let height = (style.size * 2.0) as u32;
                let mono = style.family == FontFamily::Mono;
                crate::win::font::advance_width_px('中', height, is_bold(style), mono).unwrap() / 2.0
            };
            assert_eq!(Canvas::measure_text("中中", style), expected * 2.0);
        }
    }

    #[test]
    fn wraps_unspaced_chinese_without_dropping_text_or_stranding_punctuation() {
        let style = TypeScale::BODY;
        let width = Canvas::measure_text("你好", style);
        assert_eq!(Canvas::wrap_text("你好世界", style, width, 2), ["你好", "世界"]);
        for mark in "，。！？；：）、】》”".chars() {
            let text = format!("你好{mark}世界");
            let lines = Canvas::wrap_text(&text, style, width, 5);
            assert_eq!(lines.concat(), text);
            assert!(lines.iter().all(|line| !line.starts_with(mark)));
        }
        let lines = Canvas::wrap_text("你好 ，世界", style, width, 5);
        assert!(lines.iter().all(|line| !line.starts_with('，')));
    }

    #[test]
    fn mixed_text_prefers_breaks_around_latin_words() {
        let style = TypeScale::BODY;
        let width = Canvas::measure_text("Freefall", style);
        assert_eq!(
            Canvas::wrap_text("打开Freefall窗口", style, width, 3),
            ["打开", "Freefall", "窗口"]
        );
        assert_eq!(Canvas::wrap_text("go now", style, width, 1), ["go now"]);
    }

    #[test]
    fn truncates_only_the_last_visible_chinese_line() {
        let style = TypeScale::BODY;
        let width = Canvas::measure_text("你好", style);
        let lines = Canvas::wrap_text("你好世界再见", style, width, 2);
        assert_eq!(lines, ["你好", "世…"]);
        assert!(lines.iter().all(|line| Canvas::measure_text(line, style) <= width));
        assert_eq!(Canvas::truncate_tail("你好世界", style, width), "你…");
        assert_eq!(Canvas::wrap_text("你好\n世界", style, width, 1), ["你…"]);
        assert!(Canvas::wrap_text("你好", style, width, 0).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn native_glyph_masks_respect_the_canvas_clip_and_color_alpha() {
        let mut canvas = Canvas::new(64.0, 32.0, 1.5);
        canvas.push_clip(Rect::new(0.0, 0.0, 24.0, 32.0));
        canvas.draw_text(3.0, 4.0, "中文测试", TypeScale::TITLE, Color::rgba(228, 90, 10, 128));
        let mut visible = false;
        for (i, pixel) in canvas.pixels().chunks_exact(4).enumerate() {
            if pixel[3] != 0 {
                visible = true;
                assert!(i % (canvas.width() as usize) < 36);
                assert!(pixel[3] <= 128);
            }
        }
        assert!(visible);
    }
}
