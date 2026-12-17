//! Pure-Rust deterministic RGBA software renderer and PNG writer for offscreen
//! `draw-shots` verification in Light and Dark themes (zero external crates).
//!
//! 1:1 OS-neutral port of `DrawLayer.swift`, `DrawShots.swift`,
//! `DrawShotsCommand.swift`, and companion `Flight.swift` trail/teardrop rendering.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::board::DrawItem;
use super::geometry::{
    AnswerBlock, DisplayGeometry, DrawCommand, DrawGeometry, DrawLimits, DrawMapping, DrawMetrics, DrawParseOutcome,
    DrawPlacement, DrawShape, Point, Polyline, Rect, Rgba, Size, palette, parse_draw_line, point_to_segment_distance,
    sample_shape_path,
};

// ------------------------------------------------------------------ Theme & Flight

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotTheme {
    Light,
    Dark,
}

impl ShotTheme {
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Companion quadratic Bezier flight (`Flight.swift`) for `pointer` shots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompanionFlight {
    pub start: Point,
    pub control: Point,
    pub end: Point,
    pub duration: f64,
}

impl CompanionFlight {
    pub fn plan(start: Point, end: Point) -> Self {
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let d = dx.hypot(dy).max(0.001);
        let mid = Point::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
        let mut nx = -dy / d;
        let mut ny = dx / d;
        if ny > 0.0 || (ny == 0.0 && nx > 0.0) {
            nx = -nx;
            ny = -ny;
        }
        let lift = (d * 0.22).min(110.0);
        let control = Point::new(mid.x + nx * lift, mid.y + ny * lift);
        let duration = (d / 900.0).clamp(0.55, 1.2);
        Self {
            start,
            control,
            end,
            duration,
        }
    }

    fn ease_in_out_cubic(u: f64) -> f64 {
        if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) * 0.5
        }
    }

    pub fn point_at(&self, u: f64) -> Point {
        let e = Self::ease_in_out_cubic(u.clamp(0.0, 1.0));
        let a = (1.0 - e) * (1.0 - e);
        let b = 2.0 * (1.0 - e) * e;
        let c = e * e;
        Point::new(
            a * self.start.x + b * self.control.x + c * self.end.x,
            a * self.start.y + b * self.control.y + c * self.end.y,
        )
    }

    /// `(point, diameter, opacity)` trail samples behind the companion tip.
    pub fn trail(&self, progress: f64) -> Vec<(Point, f64, f64)> {
        let time = progress.clamp(0.0, 1.0) * self.duration;
        if time >= self.duration {
            return Vec::new();
        }
        let n = 12usize;
        let mut out = Vec::with_capacity(n);
        for i in 1..=n {
            let t = time - (i as f64) * 0.022;
            if t <= 0.0 {
                break;
            }
            let k = (i - 1) as f64 / (n - 1) as f64;
            out.push((self.point_at(t / self.duration), 7.0 - 6.0 * k, 0.45 * (1.0 - k)));
        }
        out
    }
}

/// One offscreen scene specification (`DrawShots.Scene` in `DrawShots.swift`).
#[derive(Debug, Clone, PartialEq)]
pub struct ShotScene {
    pub items: Vec<DrawItem>,
    pub time: f64,
    pub hover: Option<String>,
    pub flight: Option<(Point, Point, f64)>,
    pub companion: Option<Point>,
    pub theme: ShotTheme,
    pub reduce_motion: bool,
}

impl ShotScene {
    pub fn new(items: Vec<DrawItem>) -> Self {
        Self {
            items,
            time: 3.0,
            hover: None,
            flight: None,
            companion: None,
            theme: ShotTheme::Light,
            reduce_motion: false,
        }
    }

    pub fn with_theme(mut self, theme: ShotTheme) -> Self {
        self.theme = theme;
        self
    }

    pub fn with_time(mut self, time: f64) -> Self {
        self.time = time;
        self
    }

    pub fn with_hover(mut self, id: impl Into<String>) -> Self {
        self.hover = Some(id.into());
        self
    }
}

// ------------------------------------------------------------------ RGBA Canvas

/// Deterministic straight-RGBA8 offscreen canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; width as usize * height as usize * 4],
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgba, coverage: f64) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let sa = (color.a * coverage).clamp(0.0, 1.0);
        if sa <= 1e-4 {
            return;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        if sa >= 0.9999 {
            self.pixels[idx] = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.pixels[idx + 1] = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.pixels[idx + 2] = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.pixels[idx + 3] = 255;
            return;
        }
        let dr = self.pixels[idx] as f64 / 255.0;
        let dg = self.pixels[idx + 1] as f64 / 255.0;
        let db = self.pixels[idx + 2] as f64 / 255.0;
        let da = self.pixels[idx + 3] as f64 / 255.0;
        let inv = 1.0 - sa;
        let out_a = sa + da * inv;
        if out_a <= 1e-6 {
            return;
        }
        let out_r = (color.r * sa + dr * da * inv) / out_a;
        let out_g = (color.g * sa + dg * da * inv) / out_a;
        let out_b = (color.b * sa + db * da * inv) / out_a;
        self.pixels[idx] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[idx + 2] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
    }

    pub fn fill_solid(&mut self, color: Rgba) {
        let px = color.to_u8();
        for chunk in self.pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&px);
        }
    }

    /// Diagonal linear gradient from top-left (`c0`) to bottom-right (`c1`).
    pub fn fill_diagonal_gradient(&mut self, c0: Rgba, c1: Rgba) {
        let w = self.width.max(1) as f64;
        let h = self.height.max(1) as f64;
        for y in 0..self.height {
            let fy = y as f64 / h;
            for x in 0..self.width {
                let t = ((x as f64 / w) + fy) * 0.5;
                let c = Rgba::new(
                    c0.r + (c1.r - c0.r) * t,
                    c0.g + (c1.g - c0.g) * t,
                    c0.b + (c1.b - c0.b) * t,
                    c0.a + (c1.a - c0.a) * t,
                );
                let idx = (y as usize * self.width as usize + x as usize) * 4;
                self.pixels[idx..idx + 4].copy_from_slice(&c.to_u8());
            }
        }
    }

    /// Encode this canvas as a deterministic RFC 2083 RGBA PNG byte vector.
    pub fn encode_png(&self) -> Result<Vec<u8>, String> {
        encode_png(self.width, self.height, &self.pixels)
    }

    /// Write this canvas directly to a PNG file on disk.
    pub fn write_png(&self, path: &Path) -> io::Result<()> {
        let bytes = self
            .encode_png()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)
    }
}

/// Scaled vector painter over a `Canvas` (logical points -> device pixels).
struct Painter<'a> {
    canvas: &'a mut Canvas,
    scale: f64,
    origin: Point,
}

impl<'a> Painter<'a> {
    fn new(canvas: &'a mut Canvas, scale: f64, origin: Point) -> Self {
        Self {
            canvas,
            scale: scale.max(0.25),
            origin,
        }
    }

    fn px_rect(&self, r: Rect) -> Rect {
        Rect::new(
            (r.x - self.origin.x) * self.scale,
            (r.y - self.origin.y) * self.scale,
            r.width * self.scale,
            r.height * self.scale,
        )
    }

    fn px_point(&self, p: Point) -> Point {
        Point::new((p.x - self.origin.x) * self.scale, (p.y - self.origin.y) * self.scale)
    }

    fn px_bounds(&self, r: Rect, pad: f64) -> (i32, i32, i32, i32) {
        let x0 = ((r.min_x() - pad).floor() as i32).max(0);
        let y0 = ((r.min_y() - pad).floor() as i32).max(0);
        let x1 = ((r.max_x() + pad).ceil() as i32).min(self.canvas.width as i32);
        let y1 = ((r.max_y() + pad).ceil() as i32).min(self.canvas.height as i32);
        (x0, y0, x1, y1)
    }

    fn sdf_rounded_rect(p: Point, r: Rect, radius: f64) -> f64 {
        let cx = r.mid_x();
        let cy = r.mid_y();
        let hx = (r.width * 0.5).max(0.0);
        let hy = (r.height * 0.5).max(0.0);
        let rad = radius.min(hx).min(hy).max(0.0);
        let qx = (p.x - cx).abs() - (hx - rad);
        let qy = (p.y - cy).abs() - (hy - rad);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad
    }

    fn fill_rounded_rect(&mut self, rect: Rect, radius: f64, color: Rgba) {
        if color.a <= 1e-4 || rect.is_empty() {
            return;
        }
        let pr = self.px_rect(rect);
        let rad = radius * self.scale;
        let (x0, y0, x1, y1) = self.px_bounds(pr, 1.5);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Self::sdf_rounded_rect(Point::new(x as f64 + 0.5, y as f64 + 0.5), pr, rad);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.canvas.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn stroke_rounded_rect(&mut self, rect: Rect, radius: f64, line_width: f64, color: Rgba) {
        if color.a <= 1e-4 || rect.is_empty() {
            return;
        }
        let pr = self.px_rect(rect);
        let rad = radius * self.scale;
        let half_w = (line_width * self.scale * 0.5).max(0.4);
        let (x0, y0, x1, y1) = self.px_bounds(pr, half_w + 1.5);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Self::sdf_rounded_rect(Point::new(x as f64 + 0.5, y as f64 + 0.5), pr, rad).abs() - half_w;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.canvas.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn draw_shadow_rounded_rect(&mut self, rect: Rect, radius: f64, blur: f64, y_offset: f64, color: Rgba) {
        if color.a <= 1e-4 || rect.is_empty() {
            return;
        }
        let shifted = rect.offset_by(0.0, y_offset);
        let pr = self.px_rect(shifted);
        let rad = radius * self.scale;
        let spread = (blur * self.scale).max(1.0);
        let (x0, y0, x1, y1) = self.px_bounds(pr, spread * 1.5);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Self::sdf_rounded_rect(Point::new(x as f64 + 0.5, y as f64 + 0.5), pr, rad);
                if d < spread {
                    let t = (1.0 - (d / spread).max(0.0)).clamp(0.0, 1.0);
                    let cov = t * t;
                    if cov > 1e-3 {
                        self.canvas.blend_pixel(x, y, color, cov);
                    }
                }
            }
        }
    }

    fn fill_circle(&mut self, center: Point, radius: f64, color: Rgba) {
        if color.a <= 1e-4 || radius <= 0.0 {
            return;
        }
        let pc = self.px_point(center);
        let pr = radius * self.scale;
        let box_r = Rect::new(pc.x - pr, pc.y - pr, pr * 2.0, pr * 2.0);
        let (x0, y0, x1, y1) = self.px_bounds(box_r, 1.5);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = (x as f64 + 0.5 - pc.x).hypot(y as f64 + 0.5 - pc.y) - pr;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.canvas.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn stroke_circle(&mut self, center: Point, radius: f64, line_width: f64, color: Rgba) {
        if color.a <= 1e-4 || radius <= 0.0 {
            return;
        }
        let pc = self.px_point(center);
        let pr = radius * self.scale;
        let half_w = (line_width * self.scale * 0.5).max(0.4);
        let box_r = Rect::new(pc.x - pr, pc.y - pr, pr * 2.0, pr * 2.0);
        let (x0, y0, x1, y1) = self.px_bounds(box_r, half_w + 1.5);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f64 + 0.5 - pc.x).hypot(y as f64 + 0.5 - pc.y) - pr).abs() - half_w;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.canvas.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn fill_triangle(&mut self, a: Point, b: Point, c: Point, color: Rgba) {
        if color.a <= 1e-4 {
            return;
        }
        let pa = self.px_point(a);
        let pb = self.px_point(b);
        let pc = self.px_point(c);
        let bounds = DrawGeometry::bounding(&[pa, pb, pc]);
        let (x0, y0, x1, y1) = self.px_bounds(bounds, 1.5);
        let area = edge_fn(pa, pb, pc);
        if area.abs() < 1e-6 {
            return;
        }
        let sign = area.signum();
        let l0 = (pb.x - pa.x).hypot(pb.y - pa.y).max(1e-6);
        let l1 = (pc.x - pb.x).hypot(pc.y - pb.y).max(1e-6);
        let l2 = (pa.x - pc.x).hypot(pa.y - pc.y).max(1e-6);
        for y in y0..y1 {
            for x in x0..x1 {
                let q = Point::new(x as f64 + 0.5, y as f64 + 0.5);
                let d0 = sign * edge_fn(pa, pb, q) / l0;
                let d1 = sign * edge_fn(pb, pc, q) / l1;
                let d2 = sign * edge_fn(pc, pa, q) / l2;
                let min_d = d0.min(d1).min(d2);
                let cov = (min_d + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.canvas.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    /// Stroke a polyline with anti-aliased round caps and joins.
    /// Evaluates minimum distance across all segments per pixel so joins never
    /// double-blend translucent strokes (critical for `marker`).
    fn stroke_polyline(&mut self, pts: &[Point], line_width: f64, color: Rgba) {
        if pts.is_empty() || color.a <= 1e-4 {
            return;
        }
        let scaled: Vec<Point> = pts.iter().map(|&p| self.px_point(p)).collect();
        let half_w = (line_width * self.scale * 0.5).max(0.4);
        let bounds = DrawGeometry::bounding(&scaled);
        let (x0, y0, x1, y1) = self.px_bounds(bounds, half_w + 1.5);
        if scaled.len() == 1 {
            let p0 = scaled[0];
            for y in y0..y1 {
                for x in x0..x1 {
                    let d = (x as f64 + 0.5 - p0.x).hypot(y as f64 + 0.5 - p0.y) - half_w;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.canvas.blend_pixel(x, y, color, cov);
                    }
                }
            }
            return;
        }
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            for x in x0..x1 {
                let p = Point::new(x as f64 + 0.5, py);
                let mut best = f64::INFINITY;
                for seg in scaled.windows(2) {
                    let d = point_to_segment_distance(p, seg[0], seg[1]);
                    if d < best {
                        best = d;
                    }
                }
                let cov = (0.5 - (best - half_w)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.canvas.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn stroke_polyline_soft_glow(&mut self, pts: &[Point], line_width: f64, color: Rgba) {
        if pts.is_empty() || color.a <= 1e-4 {
            return;
        }
        let scaled: Vec<Point> = pts.iter().map(|&p| self.px_point(p)).collect();
        let core_half = (line_width * self.scale * 0.5).max(0.5);
        let glow_spread = (5.0 * self.scale).max(2.0);
        let bounds = DrawGeometry::bounding(&scaled);
        let (x0, y0, x1, y1) = self.px_bounds(bounds, core_half + glow_spread + 1.0);
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            for x in x0..x1 {
                let p = Point::new(x as f64 + 0.5, py);
                let mut best = f64::INFINITY;
                for seg in scaled.windows(2) {
                    let d = point_to_segment_distance(p, seg[0], seg[1]);
                    if d < best {
                        best = d;
                    }
                }
                let edge = (best - core_half).max(0.0);
                if edge < glow_spread {
                    let t = 1.0 - edge / glow_spread;
                    let cov = t * t * 0.45;
                    if cov > 1e-3 {
                        self.canvas.blend_pixel(x, y, color, cov);
                    }
                }
            }
        }
    }

    fn stroke_dashed_line(&mut self, a: Point, b: Point, dash: f64, gap: f64, line_width: f64, color: Rgba) {
        let total = (b.x - a.x).hypot(b.y - a.y);
        if total <= 1e-4 {
            return;
        }
        let dx = (b.x - a.x) / total;
        let dy = (b.y - a.y) / total;
        let mut pos = 0.0;
        let step = (dash + gap).max(1.0);
        while pos < total {
            let end = (pos + dash).min(total);
            let p0 = Point::new(a.x + dx * pos, a.y + dy * pos);
            let p1 = Point::new(a.x + dx * end, a.y + dy * end);
            self.stroke_polyline(&[p0, p1], line_width, color);
            pos += step;
        }
    }

    /// Draw a single line of text using the embedded deterministic 5x7 bitmap font.
    /// `top_left` is the top-left of the text cell in logical points.
    fn draw_text_line(&mut self, text: &str, top_left: Point, font_size: f64, bold: bool, color: Rgba) {
        if text.is_empty() || color.a <= 1e-4 {
            return;
        }
        let adv = DrawMetrics::char_advance(font_size);
        let glyph_w = adv * 0.82;
        let glyph_h = font_size * 0.78;
        let cell_w = glyph_w / 5.0;
        let cell_h = glyph_h / 7.0;
        let y_pad = (DrawMetrics::line_height(font_size) - glyph_h) * 0.5;
        let mut pen_x = top_left.x;
        let base_y = top_left.y + y_pad;

        for ch in text.chars() {
            let bitmap = glyph_5x7(ch);
            for (row, &bits) in bitmap.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                for col in 0..5 {
                    if (bits & (1 << (4 - col))) != 0 {
                        let rx = pen_x + col as f64 * cell_w;
                        let ry = base_y + row as f64 * cell_h;
                        let w = if bold { cell_w * 1.25 } else { cell_w * 1.05 };
                        self.fill_rounded_rect(Rect::new(rx, ry, w, cell_h * 1.05), 0.25, color);
                    }
                }
            }
            pen_x += adv;
        }
    }

    fn draw_text_centered(&mut self, text: &str, center: Point, font_size: f64, bold: bool, color: Rgba) {
        let w = text.chars().count() as f64 * DrawMetrics::char_advance(font_size);
        let h = DrawMetrics::line_height(font_size);
        self.draw_text_line(
            text,
            Point::new(center.x - w * 0.5, center.y - h * 0.5),
            font_size,
            bold,
            color,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_wrapped_text(
        &mut self,
        text: &str,
        top_left: Point,
        max_width: f64,
        font_size: f64,
        bold: bool,
        color: Rgba,
        max_y: f64,
    ) -> f64 {
        let lh = DrawMetrics::line_height(font_size);
        let mut y = top_left.y;
        for line in DrawMetrics::wrap_lines(text, font_size, max_width) {
            if y + lh > max_y {
                break;
            }
            self.draw_text_line(&line, Point::new(top_left.x, y), font_size, bold, color);
            y += lh;
        }
        y
    }
}

#[inline]
fn edge_fn(a: Point, b: Point, c: Point) -> f64 {
    (c.x - a.x) * (b.y - a.y) - (c.y - a.y) * (b.x - a.x)
}

// ------------------------------------------------------------------ Drawing layer renderer

/// Options for rendering the drawing layer (`render_layer`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerRenderOptions<'a> {
    pub time: f64,
    pub bounds: Rect,
    pub hover: Option<&'a str>,
    pub pointer: Point,
    pub theme: ShotTheme,
    pub reduce_motion: bool,
    pub scale: f64,
}

/// Render the drawing layer (`DrawLayerContent` in `DrawLayer.swift`) onto `canvas`.
pub fn render_layer(canvas: &mut Canvas, items: &[DrawItem], opts: &LayerRenderOptions<'_>) {
    let time = opts.time;
    let bounds = opts.bounds;
    let hover = opts.hover;
    let pointer = opts.pointer;
    let dark = opts.theme.is_dark();
    let reduce_motion = opts.reduce_motion;
    let mut p = Painter::new(canvas, opts.scale, bounds.origin());

    // 1. Non-card shapes & marks
    for item in items.iter().filter(|it| !it.is_card()) {
        draw_item(
            &mut p,
            item,
            time,
            bounds,
            hover == Some(item.id.as_str()),
            dark,
            reduce_motion,
        );
    }

    // 2. Card connectors
    for item in items
        .iter()
        .filter(|it| it.is_card() && (it.spec.element.is_some() || !it.spec.nums.is_empty()))
    {
        let card = DrawMetrics::card_rect(&item.spec, &item.place, item.on_element, bounds, pointer);
        draw_connector(&mut p, item, card, time, dark);
    }

    // 3. NoteCards & AnswerCards
    for item in items.iter().filter(|it| it.is_card()) {
        let alpha = item.opacity(time);
        if alpha <= 0.001 {
            continue;
        }
        let card = DrawMetrics::card_rect(&item.spec, &item.place, item.on_element, bounds, pointer);
        let accent = item.color(dark).mul_alpha(alpha);
        let text = item.spec.text.as_deref().unwrap_or("");
        if item.spec.shape == DrawShape::Answer {
            draw_answer_card(&mut p, card, text, accent, alpha, dark);
        } else {
            draw_note_card(&mut p, card, text, accent, alpha, dark);
        }
    }
}

fn draw_item(
    p: &mut Painter<'_>,
    item: &DrawItem,
    time: f64,
    bounds: Rect,
    hover: bool,
    dark: bool,
    reduce_motion: bool,
) {
    let alpha = item.opacity(time);
    if alpha <= 0.001 {
        return;
    }
    let k = item.progress(time, reduce_motion);
    let color = item.color(dark).mul_alpha(alpha);
    let w = item.line_width();

    match item.spec.shape {
        DrawShape::Step => draw_step_badge(p, item, k, alpha, bounds, dark, reduce_motion),
        DrawShape::Label => {
            let text = item.spec.text.as_deref().unwrap_or("");
            draw_pill(p, text, item.spec.icon.as_deref(), item.place.anchor, color, alpha);
        }
        DrawShape::Text => {
            let text = item.spec.text.as_deref().unwrap_or("");
            draw_free_text(p, text, item.place.anchor, color, alpha);
        }
        _ => {
            if let Some(full) = sample_shape_path(&item.spec, &item.place) {
                let path = if k < 1.0 {
                    Polyline::trimmed(&full, k)
                } else {
                    full.clone()
                };
                if item.spec.shape == DrawShape::Marker {
                    p.stroke_polyline(&path, w, color.mul_alpha(0.38));
                } else {
                    p.stroke_polyline_soft_glow(&path, w + 4.0, color.mul_alpha(0.55));
                    p.stroke_polyline(&path, w + 2.5, Rgba::new(0.0, 0.0, 0.0, 0.28 * alpha));
                    p.stroke_polyline(&path, w, color);

                    if matches!(item.spec.shape, DrawShape::Box | DrawShape::Highlight) && k >= 1.0 {
                        let rad = (item.place.rect.width.min(item.place.rect.height) / 3.0).clamp(0.0, 8.0);
                        p.fill_rounded_rect(item.place.rect, rad, color.mul_alpha(0.08));
                    }
                    if item.spec.shape == DrawShape::Arrow
                        && k > 0.8
                        && let (Some(&a), Some(&b)) = (item.place.points.first(), item.place.points.last())
                    {
                        let head_alpha = alpha * ((k - 0.8) / 0.2).min(1.0);
                        draw_arrow_head(p, a, b, item.spec.straight, w, item.color(dark).mul_alpha(head_alpha));
                    }
                    if let Some(label) = &item.spec.text
                        && !label.is_empty()
                        && k > 0.6
                    {
                        let la = alpha * ((k - 0.6) / 0.4).min(1.0);
                        let anchor = DrawMetrics::label_anchor(&item.spec, &item.place, Some(bounds));
                        draw_pill(p, label, None, anchor, item.color(dark).mul_alpha(la), la);
                    }
                }
            }
        }
    }

    if hover {
        draw_close_button(p, DrawMetrics::close_rect(&item.spec, &item.place), dark);
    }
}

fn draw_arrow_head(p: &mut Painter<'_>, a: Point, b: Point, straight: bool, width: f64, color: Rgba) {
    let control = DrawGeometry::arrow_control(a, b, straight);
    let angle = DrawGeometry::head_angle(a, b, control);
    let size = 11.0 + width * 1.6;
    let (l, r) = DrawGeometry::head_corners(b, angle, size);
    let halo = Rgba::new(0.0, 0.0, 0.0, 0.28 * color.a);
    p.stroke_polyline(&[b, l, r, b], 2.5, halo);
    p.fill_triangle(b, l, r, color);
}

fn draw_freefall_mark(p: &mut Painter<'_>, center: Point, disc: Rgba, ink: Rgba) {
    p.fill_circle(center, DrawMetrics::MARK * 0.5, disc);
    p.draw_text_centered("F", center, 9.5, true, ink);
}

fn draw_pill(p: &mut Painter<'_>, text: &str, icon: Option<&str>, anchor: Point, color: Rgba, alpha: f64) {
    if text.is_empty() {
        return;
    }
    let r = DrawMetrics::label_rect(text, icon, anchor);
    let rad = r.height * 0.5;
    p.draw_shadow_rounded_rect(r, rad, 4.0, 2.0, Rgba::new(0.0, 0.0, 0.0, 0.25 * alpha));
    p.fill_rounded_rect(r, rad, color);
    p.stroke_rounded_rect(r, rad, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.85 * alpha));

    let mut x = r.min_x() + 8.0;
    draw_freefall_mark(
        p,
        Point::new(x + DrawMetrics::MARK * 0.5, r.mid_y()),
        Rgba::new(1.0, 1.0, 1.0, alpha),
        color,
    );
    x += DrawMetrics::MARK_SPAN + 2.0;
    if icon.is_some() {
        // Small geometric icon indicator matching SF Symbol slot.
        p.fill_circle(
            Point::new(x + 7.0, r.mid_y()),
            4.5,
            Rgba::new(1.0, 1.0, 1.0, 0.9 * alpha),
        );
        x += 18.0;
    }
    let lh = DrawMetrics::line_height(DrawMetrics::LABEL_FONT_SIZE);
    p.draw_text_line(
        text,
        Point::new(x, r.mid_y() - lh * 0.5),
        DrawMetrics::LABEL_FONT_SIZE,
        true,
        Rgba::new(1.0, 1.0, 1.0, alpha),
    );
}

fn draw_free_text(p: &mut Painter<'_>, text: &str, anchor: Point, color: Rgba, alpha: f64) {
    draw_freefall_mark(
        p,
        Point::new(anchor.x + DrawMetrics::MARK * 0.5, anchor.y),
        color,
        Rgba::new(1.0, 1.0, 1.0, alpha),
    );
    let lh = DrawMetrics::line_height(DrawMetrics::TEXT_FONT_SIZE);
    let top_left = Point::new(anchor.x + DrawMetrics::MARK_SPAN, anchor.y - lh * 0.5);
    p.draw_text_line(
        text,
        top_left.offset_by(1.0, 1.0),
        DrawMetrics::TEXT_FONT_SIZE,
        true,
        Rgba::new(0.0, 0.0, 0.0, 0.55 * alpha),
    );
    p.draw_text_line(text, top_left, DrawMetrics::TEXT_FONT_SIZE, true, color);
}

fn draw_step_badge(
    p: &mut Painter<'_>,
    item: &DrawItem,
    k: f64,
    alpha: f64,
    bounds: Rect,
    dark: bool,
    reduce_motion: bool,
) {
    let center = item.place.anchor;
    let s = if reduce_motion {
        1.0
    } else if k < 0.7 {
        0.6 + 0.48 * k / 0.7
    } else {
        1.08 - 0.08 * (k - 0.7) / 0.3
    };
    let d = DrawMetrics::BADGE * s;
    let r = Rect::new(center.x - d * 0.5, center.y - d * 0.5, d, d);
    let color = item.color(dark).mul_alpha(alpha);
    p.draw_shadow_rounded_rect(r, d * 0.5, 4.0, 2.0, Rgba::new(0.0, 0.0, 0.0, 0.30 * alpha));
    p.fill_circle(center, d * 0.5, color);
    p.stroke_circle(center, d * 0.5, 2.0, Rgba::new(1.0, 1.0, 1.0, alpha));
    let num = item.spec.step.unwrap_or(1).to_string();
    p.draw_text_centered(&num, center, 13.0 * s, true, Rgba::new(1.0, 1.0, 1.0, alpha));

    if let Some(label) = &item.spec.text
        && !label.is_empty()
        && k > 0.5
    {
        let mut a = DrawMetrics::label_anchor(&item.spec, &item.place, Some(bounds));
        if item.spec.icon.is_some() {
            a.x += 9.0;
        }
        draw_pill(p, label, item.spec.icon.as_deref(), a, color, alpha);
    }
}

fn draw_close_button(p: &mut Painter<'_>, r: Rect, dark: bool) {
    let c = r.center();
    let rad = r.width * 0.5;
    p.draw_shadow_rounded_rect(r, rad, 3.0, 1.0, Rgba::new(0.0, 0.0, 0.0, 0.30));
    p.fill_circle(c, rad, palette::surface(dark).with_alpha(0.95));
    p.stroke_circle(c, rad, 0.8, palette::ink(dark).with_alpha(0.15));
    let i = r.inset_by(5.5, 5.5);
    let x_col = palette::ink(dark).with_alpha(0.8);
    p.stroke_polyline(
        &[Point::new(i.min_x(), i.min_y()), Point::new(i.max_x(), i.max_y())],
        1.6,
        x_col,
    );
    p.stroke_polyline(
        &[Point::new(i.max_x(), i.min_y()), Point::new(i.min_x(), i.max_y())],
        1.6,
        x_col,
    );
}

fn draw_connector(p: &mut Painter<'_>, item: &DrawItem, card: Rect, time: f64, dark: bool) {
    let target = if item.on_element {
        item.place.rect
    } else {
        Rect::from_origin_size(item.place.anchor, Size::ZERO)
    };
    let from = DrawGeometry::edge_point(card, target.center(), card.center());
    let to = DrawGeometry::edge_point(target.inset_by(-4.0, -4.0), from, target.center());
    if (to.x - from.x).hypot(to.y - from.y) <= 12.0 {
        return;
    }
    let col = item.color(dark).mul_alpha(item.opacity(time) * 0.8);
    p.stroke_dashed_line(from, to, 4.0, 4.0, 1.5, col);
    p.fill_circle(to, 3.0, col);
}

fn draw_floating_surface(p: &mut Painter<'_>, r: Rect, radius: f64, alpha: f64, dark: bool) {
    p.draw_shadow_rounded_rect(r, radius, 9.0, 6.0, Rgba::new(0.0, 0.0, 0.0, 0.16 * alpha));
    p.draw_shadow_rounded_rect(r, radius, 1.5, 1.0, Rgba::new(0.0, 0.0, 0.0, 0.10 * alpha));
    p.fill_rounded_rect(r, radius, palette::surface(dark).with_alpha(0.92 * alpha));
    p.stroke_rounded_rect(r, radius, 0.8, palette::hairline(dark).mul_alpha(alpha));
}

fn draw_note_card(p: &mut Painter<'_>, r: Rect, text: &str, accent: Rgba, alpha: f64, dark: bool) {
    draw_floating_surface(p, r, 10.0, alpha, dark);
    // Left 3pt accent bar
    p.fill_rounded_rect(
        Rect::new(r.min_x() + 4.0, r.min_y() + 8.0, 3.0, (r.height - 16.0).max(4.0)),
        1.5,
        accent,
    );
    // Header: icon dot + "Freefall"
    let header_y = r.min_y() + 11.0;
    p.fill_circle(Point::new(r.min_x() + 18.0, header_y + 7.0), 4.0, accent);
    p.draw_text_line(
        "Freefall",
        Point::new(r.min_x() + 26.0, header_y),
        11.0,
        true,
        palette::ink2(dark).mul_alpha(alpha),
    );
    // Body
    p.draw_wrapped_text(
        text,
        Point::new(r.min_x() + 14.0, header_y + DrawMetrics::CARD_HEADER),
        r.width - 28.0,
        DrawMetrics::CARD_FONT_SIZE,
        false,
        palette::ink(dark).mul_alpha(alpha),
        r.max_y() - 8.0,
    );
}

fn draw_answer_card(p: &mut Painter<'_>, r: Rect, text: &str, accent: Rgba, alpha: f64, dark: bool) {
    draw_floating_surface(p, r, 14.0, alpha, dark);
    let ink = palette::ink(dark).mul_alpha(alpha);
    let ink2 = palette::ink2(dark).mul_alpha(alpha);

    // Header row: icon + "Freefall" + Copy & X capsule buttons
    let header_y = r.min_y() + 10.0;
    p.fill_circle(Point::new(r.min_x() + 19.0, header_y + 10.0), 4.5, accent);
    p.draw_text_line(
        "Freefall",
        Point::new(r.min_x() + 28.0, header_y + 3.0),
        11.0,
        true,
        ink2,
    );

    let btn_bg = palette::ink(dark).with_alpha(0.08 * alpha);
    let close_btn = Rect::new(r.max_x() - 36.0, header_y, 22.0, 22.0);
    p.fill_rounded_rect(close_btn, 11.0, btn_bg);
    p.draw_text_centered("x", close_btn.center(), 10.5, true, ink2);

    let copy_btn = Rect::new(close_btn.min_x() - 52.0, header_y, 46.0, 22.0);
    p.fill_rounded_rect(copy_btn, 11.0, btn_bg);
    p.draw_text_centered("Copy", copy_btn.center(), 10.0, true, ink2);

    // Markdown blocks
    let mut y = header_y + 28.0;
    let max_y = r.max_y() - 10.0;
    let body_x = r.min_x() + 14.0;
    let body_w = r.width - 28.0;
    for block in AnswerBlock::parse(text) {
        if y >= max_y {
            break;
        }
        match block {
            AnswerBlock::Heading { level, text } => {
                let sz = if level == 1 { 15.0 } else { 13.5 };
                y = p.draw_wrapped_text(
                    &strip_inline_md(&text),
                    Point::new(body_x, y + 2.0),
                    body_w,
                    sz,
                    true,
                    ink,
                    max_y,
                );
                y += 6.0;
            }
            AnswerBlock::Paragraph(text) => {
                y = p.draw_wrapped_text(
                    &strip_inline_md(&text),
                    Point::new(body_x, y),
                    body_w,
                    DrawMetrics::ANSWER_FONT_SIZE,
                    false,
                    ink,
                    max_y,
                );
                y += 6.0;
            }
            AnswerBlock::Bullet(text) => {
                p.fill_circle(Point::new(body_x + 4.0, y + 8.0), 2.5, accent);
                y = p.draw_wrapped_text(
                    &strip_inline_md(&text),
                    Point::new(body_x + 14.0, y),
                    body_w - 14.0,
                    DrawMetrics::ANSWER_FONT_SIZE,
                    false,
                    ink,
                    max_y,
                );
                y += 5.0;
            }
            AnswerBlock::Numbered { n, text } => {
                let badge_c = Point::new(body_x + 9.0, y + 9.0);
                p.fill_circle(badge_c, 8.5, accent);
                p.draw_text_centered(&n.to_string(), badge_c, 10.0, true, Rgba::new(1.0, 1.0, 1.0, alpha));
                y = p.draw_wrapped_text(
                    &strip_inline_md(&text),
                    Point::new(body_x + 24.0, y),
                    body_w - 24.0,
                    DrawMetrics::ANSWER_FONT_SIZE,
                    false,
                    ink,
                    max_y,
                );
                y += 5.0;
            }
            AnswerBlock::Code(code) => {
                let lines = DrawMetrics::wrap_lines(&code, 11.0, body_w - 16.0);
                let box_h = (lines.len() as f64 * DrawMetrics::line_height(11.0) + 14.0).min((max_y - y).max(0.0));
                if box_h > 8.0 {
                    p.fill_rounded_rect(
                        Rect::new(body_x, y, body_w, box_h),
                        6.0,
                        palette::surface_sunken(dark).mul_alpha(alpha),
                    );
                    let _ = p.draw_wrapped_text(
                        &code,
                        Point::new(body_x + 8.0, y + 7.0),
                        body_w - 16.0,
                        11.0,
                        false,
                        ink,
                        y + box_h - 4.0,
                    );
                    y += box_h + 6.0;
                }
            }
            AnswerBlock::Rule => {
                p.fill_rounded_rect(
                    Rect::new(body_x, y + 2.0, body_w, 1.0),
                    0.5,
                    palette::hairline(dark).mul_alpha(alpha),
                );
                y += 8.0;
            }
        }
    }
}

fn strip_inline_md(s: &str) -> String {
    s.replace("**", "").replace(['*', '`'], "")
}

// ------------------------------------------------------------------ FixtureApp scene + Companion

/// Render the `FixtureWindow` chrome and controls (`DrawShots.swift` & `DrawShotsCommand.swift`).
fn render_fixture_window(p: &mut Painter<'_>, window_origin: Point, dark: bool) {
    let win = Rect::new(window_origin.x, window_origin.y, 420.0, 368.0);
    p.draw_shadow_rounded_rect(win, 10.0, 18.0, 10.0, Rgba::new(0.0, 0.0, 0.0, 0.28));

    let bg = if dark {
        Rgba::new(0.15, 0.15, 0.17, 1.0)
    } else {
        Rgba::new(1.0, 1.0, 1.0, 1.0)
    };
    p.fill_rounded_rect(win, 10.0, bg);

    // Title bar (420x28)
    let titlebar = Rect::new(win.x, win.y, 420.0, 28.0);
    let tb_bg = if dark {
        Rgba::new(0.20, 0.20, 0.22, 1.0)
    } else {
        Rgba::new(0.93, 0.93, 0.94, 1.0)
    };
    p.fill_rounded_rect(titlebar, 10.0, tb_bg);
    p.fill_rounded_rect(Rect::new(win.x, win.y + 18.0, 420.0, 10.0), 0.0, tb_bg);

    let dots = [
        Rgba::new(1.0, 0.37, 0.34, 1.0),
        Rgba::new(1.0, 0.74, 0.18, 1.0),
        Rgba::new(0.16, 0.79, 0.25, 1.0),
    ];
    for (i, c) in dots.into_iter().enumerate() {
        p.fill_circle(Point::new(win.x + 18.0 + i as f64 * 20.0, win.y + 14.0), 6.0, c);
    }
    let title_ink = if dark {
        Rgba::new(0.85, 0.85, 0.88, 1.0)
    } else {
        Rgba::new(0.25, 0.25, 0.28, 1.0)
    };
    p.draw_text_centered(
        "FixtureApp",
        Point::new(win.mid_x(), win.y + 14.0),
        12.5,
        true,
        title_ink,
    );

    // Content controls matching `DrawShotsCommand` coordinates
    let content = Point::new(win.x, win.y + 28.0);
    let field = Rect::new(content.x + 20.0, content.y + 58.0, 306.0, 24.0);
    let search = Rect::new(content.x + 334.0, content.y + 58.0, 66.0, 24.0);
    let send = Rect::new(content.x + 20.0, content.y + 261.0, 55.0, 24.0);
    let well = palette::surface_sunken(dark);
    let border = palette::hairline(dark);
    let text_ink = palette::ink(dark);
    let muted = palette::ink2(dark);

    p.fill_rounded_rect(field, 6.0, well);
    p.stroke_rounded_rect(field, 6.0, 1.0, border);
    p.draw_text_line(
        "invoice",
        Point::new(field.x + 8.0, field.y + 4.0),
        12.0,
        false,
        text_ink,
    );

    p.fill_rounded_rect(search, 6.0, well);
    p.stroke_rounded_rect(search, 6.0, 1.0, border);
    p.draw_text_centered("Search", search.center(), 11.5, true, text_ink);

    p.draw_text_line(
        "3 results for invoice",
        Point::new(content.x + 20.0, content.y + 96.0),
        12.0,
        true,
        muted,
    );
    p.draw_text_line(
        "invoice result 1",
        Point::new(content.x + 20.0, content.y + 126.0),
        12.0,
        false,
        text_ink,
    );
    p.draw_text_line(
        "invoice result 2",
        Point::new(content.x + 20.0, content.y + 156.0),
        12.0,
        false,
        text_ink,
    );

    p.fill_rounded_rect(send, 6.0, Rgba::from_hex(0x007AFF, 1.0));
    p.draw_text_centered("Send", send.center(), 11.5, true, Rgba::new(1.0, 1.0, 1.0, 1.0));

    p.stroke_rounded_rect(win, 10.0, 0.8, Rgba::new(0.0, 0.0, 0.0, 0.18));
}

fn render_companion(p: &mut Painter<'_>, tip: Point, trail: &[(Point, f64, f64)], dark: bool) {
    let accent = palette::canopy(dark);
    for &(pt, d, a) in trail {
        p.fill_circle(pt, d * 0.5, accent.with_alpha(a));
    }
    // Teardrop body: tip at `tip`, circle centered at `tip + (13, 13)`, radius 9.
    let center = tip.offset_by(13.0, 13.0);
    let r = 9.0;
    let p_a = tip.offset_by(15.43, 4.34);
    let p_b = tip.offset_by(4.34, 15.43);
    p.fill_circle(center.offset_by(0.0, 4.0), r + 2.0, accent.with_alpha(0.35));
    p.fill_triangle(tip, p_a, p_b, accent);
    p.fill_circle(center, r, accent);
    p.stroke_circle(center, r, 1.6, Rgba::new(1.0, 1.0, 1.0, 0.95));
    p.fill_circle(center.offset_by(-3.0, -3.0), 2.8, Rgba::new(1.0, 1.0, 1.0, 0.35));
}

/// Render a full `ShotScene` (desktop gradient, FixtureWindow, drawings, companion)
/// to an RGBA `Canvas`.
pub fn render_scene(scene: &ShotScene, size: Size, window_origin: Point, scale: f64) -> Canvas {
    let w = (size.width * scale).round().max(1.0) as u32;
    let h = (size.height * scale).round().max(1.0) as u32;
    let mut canvas = Canvas::new(w, h);
    let dark = scene.theme.is_dark();

    if dark {
        canvas.fill_diagonal_gradient(Rgba::new(0.16, 0.16, 0.16, 1.0), palette::stratos());
    } else {
        canvas.fill_diagonal_gradient(Rgba::new(0.80, 0.86, 0.95, 1.0), Rgba::new(0.97, 0.84, 0.75, 1.0));
    }

    let bounds = Rect::new(0.0, 0.0, size.width, size.height);
    {
        let mut p = Painter::new(&mut canvas, scale, Point::ZERO);
        render_fixture_window(&mut p, window_origin, dark);
    }

    render_layer(
        &mut canvas,
        &scene.items,
        &LayerRenderOptions {
            time: scene.time,
            bounds,
            hover: scene.hover.as_deref(),
            pointer: Point::new(size.width - 40.0, 40.0),
            theme: scene.theme,
            reduce_motion: scene.reduce_motion,
            scale,
        },
    );

    let (tip, trail) = if let Some((from, to, progress)) = scene.flight {
        let fl = CompanionFlight::plan(from, to);
        (Some(fl.point_at(progress)), fl.trail(progress))
    } else {
        (scene.companion, Vec::new())
    };
    if let Some(tip) = tip {
        let mut p = Painter::new(&mut canvas, scale, Point::ZERO);
        render_companion(&mut p, tip, &trail, dark);
    }

    canvas
}

// ------------------------------------------------------------------ Canonical `draw-shots` catalog

pub const SCENE_SIZE: Size = Size::new(960.0, 600.0);
pub const FIXTURE_WINDOW_ORIGIN: Point = Point::new(270.0, 120.0);

fn fx(x: f64, y: f64) -> Point {
    Point::new(FIXTURE_WINDOW_ORIGIN.x + x, FIXTURE_WINDOW_ORIGIN.y + 28.0 + y)
}

fn fr(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect::from_origin_size(fx(x, y), Size::new(w, h))
}

fn scene_item(line: &str, element: Option<Rect>, start: f64) -> DrawItem {
    let w = SCENE_SIZE.width as i64;
    let h = SCENE_SIZE.height as i64;
    let mapping = DrawMapping::new(
        w as u32,
        h as u32,
        DisplayGeometry::new(1, 0.0, 0.0, SCENE_SIZE.width, SCENE_SIZE.height, 2.0),
    );
    let bounds = Rect::new(0.0, 0.0, SCENE_SIZE.width, SCENE_SIZE.height);
    let spec = match parse_draw_line(line, Some(w), Some(h)) {
        Some(DrawParseOutcome::Command(DrawCommand::Draw(spec))) => spec,
        other => panic!("draw-shots: bad line `{line}`: {other:?}"),
    };
    let place = DrawGeometry::place(&spec, Some(mapping), element, Some(bounds))
        .or_else(|| {
            (spec.shape == DrawShape::Answer)
                .then(|| DrawPlacement::with_points(Rect::ZERO, Vec::new(), Some(Point::ZERO)))
        })
        .unwrap_or_else(|| panic!("draw-shots: cannot place `{line}`"));
    let draw_time = DrawItem::default_draw_time(&spec, &place);
    DrawItem::with_options(
        super::board::next_item_id(),
        spec,
        place,
        start,
        DrawLimits::LIFE,
        draw_time,
        None,
        element.is_some(),
    )
}

/// All 15 canonical `draw-shots` scenes mirrored 1:1 from `DrawShotsCommand.swift`,
/// plus a `highlight` primitive showcase.
pub fn default_draw_shots() -> Vec<(String, ShotScene)> {
    let f = fr(20.0, 58.0, 306.0, 24.0);
    let s = fr(334.0, 58.0, 66.0, 24.0);
    let results = fr(20.0, 96.0, 165.0, 18.0);
    let r1 = fr(20.0, 126.0, 92.0, 18.0);
    let r2 = fr(20.0, 156.0, 94.0, 18.0);
    let snd = fr(20.0, 261.0, 55.0, 24.0);

    let long_answer = [
        "## Export the search results as a PDF",
        "You can do it from this window in four steps:",
        "1. Type what you want in the **Search** field (it already says `invoice`).",
        "2. Click **Search**. The results list shows 3 invoices.",
        "3. Open the one you need, for example *invoice result 1*.",
        "4. Press `ctrl+p`, then choose **Save as PDF** in the print dialog.",
        "### Good to know",
        "- The PDF keeps the result's links.",
        "- Large results take about 2 seconds to render.",
        "- Nothing is sent until you click **Send**.",
        "```",
        "File > Print... > PDF > Save as PDF",
        "```",
    ]
    .join("\\n");

    let hover_item = scene_item(r#"box #2 "Click Search" @search"#, Some(s), 0.0);
    let hover_id = hover_item.id.clone();

    vec![
        (
            "box".into(),
            ShotScene::new(vec![
                scene_item(r#"box #2 "Click Search""#, Some(s), 0.0),
                scene_item(r#"highlight #1 "Search field" color=orange"#, Some(f), 0.0),
            ]),
        ),
        (
            "circle".into(),
            ShotScene::new(vec![
                scene_item(r#"ellipse #4 "This one""#, Some(r2), 0.0),
                scene_item(
                    &format!("circle {} {} 34 color=green", snd.mid_x() as i64, snd.mid_y() as i64),
                    None,
                    0.0,
                ),
            ]),
        ),
        (
            "arrow".into(),
            ShotScene::new(vec![
                scene_item(
                    &format!(
                        "arrow {} {} {} {} \"Send it\"",
                        (snd.max_x() + 150.0) as i64,
                        (snd.min_y() - 90.0) as i64,
                        (snd.max_x() + 6.0) as i64,
                        (snd.mid_y() - 2.0) as i64
                    ),
                    None,
                    0.0,
                ),
                scene_item(r#"arrow #1 "Type here" color=blue"#, Some(f), 0.0),
            ]),
        ),
        (
            "stroke".into(),
            ShotScene::new(vec![
                scene_item(
                    &format!(
                        "stroke {} {} {} {} {} {} {} {}",
                        results.min_x() as i64,
                        (results.max_y() + 3.0) as i64,
                        (results.min_x() + 50.0) as i64,
                        (results.max_y() + 6.0) as i64,
                        (results.min_x() + 110.0) as i64,
                        (results.max_y() + 2.0) as i64,
                        (results.max_x() + 4.0) as i64,
                        (results.max_y() + 5.0) as i64
                    ),
                    None,
                    0.0,
                ),
                scene_item(
                    &format!(
                        "marker {} {} {} 0",
                        (r1.min_x() - 2.0) as i64,
                        r1.mid_y() as i64,
                        (r1.width + 6.0) as i64
                    ),
                    None,
                    0.0,
                ),
                scene_item(
                    &format!(
                        "line {} {} {} {} width=2 color=gray",
                        (r2.max_x() + 20.0) as i64,
                        r2.mid_y() as i64,
                        (r2.max_x() + 120.0) as i64,
                        r2.mid_y() as i64
                    ),
                    None,
                    0.0,
                ),
            ]),
        ),
        (
            "pen-drawing".into(),
            ShotScene {
                items: vec![scene_item(
                    &format!(
                        "pen {} {} 40 4 40 -3 40 4 40 -2 40 3 40 -2 speed=normal",
                        (f.min_x() + 6.0) as i64,
                        (f.max_y() + 6.0) as i64
                    ),
                    None,
                    0.0,
                )],
                time: 0.22,
                hover: None,
                flight: None,
                companion: Some(Point::new(f.min_x() + 6.0 + 0.6 * 240.0, f.max_y() + 7.0)),
                theme: ShotTheme::Light,
                reduce_motion: false,
            },
        ),
        (
            "step".into(),
            ShotScene::new(vec![
                scene_item(r#"step 1 #1 "Type the name""#, Some(f), 0.0),
                scene_item(r#"step 2 #2 "Search""#, Some(s), 0.0),
                scene_item(r#"step 3 #3 "Open it""#, Some(r1), 0.0),
            ]),
        ),
        (
            "label".into(),
            ShotScene::new(vec![
                scene_item(r#"label #1 "Your search term" icon=magnifyingglass"#, Some(f), 0.0),
                scene_item(
                    &format!(
                        "text {} {} \"3 results\" color=purple",
                        (results.max_x() + 16.0) as i64,
                        results.mid_y() as i64
                    ),
                    None,
                    0.0,
                ),
            ]),
        ),
        (
            "pointer".into(),
            ShotScene {
                items: vec![scene_item(
                    &format!(
                        "label {} {} \"Search here\"",
                        s.mid_x() as i64,
                        (s.max_y() + 34.0) as i64
                    ),
                    None,
                    0.0,
                )],
                time: 3.0,
                hover: None,
                flight: Some((Point::new(120.0, 520.0), s.center(), 0.62)),
                companion: None,
                theme: ShotTheme::Light,
                reduce_motion: false,
            },
        ),
        (
            "card".into(),
            ShotScene::new(vec![scene_item(
                r#"card #5 "Sends to the whole team.\nCheck the recipient first." icon=exclamationmark.triangle.fill color=orange"#,
                Some(snd),
                0.0,
            )]),
        ),
        (
            "answer-short".into(),
            ShotScene::new(vec![scene_item(
                r#"answer "The **Search** button is right of the field. Type a name, then click it.""#,
                None,
                0.0,
            )]),
        ),
        (
            "answer-long".into(),
            ShotScene::new(vec![
                scene_item(&format!("answer #2 \"{long_answer}\""), Some(s), 0.0),
                scene_item("step 1 #1", Some(f), 0.0),
                scene_item("step 2 #2", Some(s), 0.0),
            ]),
        ),
        (
            "draw-on".into(),
            ShotScene::new(vec![
                scene_item(r#"box #2 "Click Search""#, Some(s), 0.0),
                scene_item(r#"arrow #1 "Type here""#, Some(f), 0.0),
            ])
            .with_time(0.2),
        ),
        (
            "hover-close".into(),
            ShotScene::new(vec![hover_item]).with_hover(hover_id),
        ),
        (
            "all-dark".into(),
            ShotScene::new(vec![
                scene_item(r#"step 1 #1 "Type the name""#, Some(f), 0.0),
                scene_item(r#"box #2 "Search""#, Some(s), 0.0),
                scene_item(r#"ellipse #4 "This one""#, Some(r2), 0.0),
                scene_item(r#"arrow #5 "Send it""#, Some(snd), 0.0),
                scene_item(
                    &format!(
                        "marker {} {} {} 0 color=yellow",
                        (r1.min_x() - 2.0) as i64,
                        r1.mid_y() as i64,
                        (r1.width + 6.0) as i64
                    ),
                    None,
                    0.0,
                ),
                scene_item(r###"answer "## Two steps\n1. Search\n2. Send""###, None, 0.0),
            ])
            .with_theme(ShotTheme::Dark),
        ),
        (
            "all-light".into(),
            ShotScene::new(vec![
                scene_item(r#"step 1 #1 "Type the name""#, Some(f), 0.0),
                scene_item(r#"box #2 "Search""#, Some(s), 0.0),
                scene_item(r#"ellipse #4 "This one""#, Some(r2), 0.0),
                scene_item(r#"arrow #5 "Send it""#, Some(snd), 0.0),
                scene_item(
                    &format!(
                        "marker {} {} {} 0 color=yellow",
                        (r1.min_x() - 2.0) as i64,
                        r1.mid_y() as i64,
                        (r1.width + 6.0) as i64
                    ),
                    None,
                    0.0,
                ),
            ]),
        ),
    ]
}

/// Render all canonical `draw-shots` scenes to `draw-<name>.png` in `out_dir`.
pub fn render_draw_shots(out_dir: &Path, scale: f64) -> io::Result<Vec<PathBuf>> {
    fs::create_dir_all(out_dir)?;
    let mut written = Vec::new();
    for (name, scene) in default_draw_shots() {
        let canvas = render_scene(&scene, SCENE_SIZE, FIXTURE_WINDOW_ORIGIN, scale);
        let path = out_dir.join(format!("draw-{name}.png"));
        canvas.write_png(&path)?;
        written.push(path);
    }
    Ok(written)
}

/// Render every drawing scene in BOTH Light and Dark themes (`draw-<name>-light.png`
/// and `draw-<name>-dark.png`) to `out_dir`.
pub fn render_draw_shots_both_themes(out_dir: &Path, scale: f64) -> io::Result<Vec<PathBuf>> {
    fs::create_dir_all(out_dir)?;
    let mut written = Vec::new();
    for (name, scene) in default_draw_shots() {
        for theme in [ShotTheme::Light, ShotTheme::Dark] {
            let themed = scene.clone().with_theme(theme);
            let canvas = render_scene(&themed, SCENE_SIZE, FIXTURE_WINDOW_ORIGIN, scale);
            let path = out_dir.join(format!("draw-{name}-{}.png", theme.as_str()));
            canvas.write_png(&path)?;
            written.push(path);
        }
    }
    Ok(written)
}

// ------------------------------------------------------------------ Pure-Rust PNG Encoder (RFC 2083 + RFC 1950 + RFC 1951)

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Encode straight RGBA8 pixels (`width * height * 4` bytes) into a valid PNG.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("png dimensions must be non-zero".into());
    }
    let row_bytes = width as usize * 4;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| "png size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!("expected {expected} RGBA bytes, got {}", rgba.len()));
    }

    // Build filtered scanlines (filter byte 0 = None per scanline).
    let raw_len = (row_bytes + 1) * height as usize;
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..height as usize {
        raw.push(0u8);
        raw.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
    }

    let idat = zlib_store(&raw);

    let mut out = Vec::with_capacity(64 + idat.len());
    out.extend_from_slice(&PNG_SIGNATURE);

    // IHDR: width, height, bit depth 8, color type 6 (RGBA), compression 0, filter 0, interlace 0
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    write_png_chunk(&mut out, *b"IHDR", &ihdr);
    write_png_chunk(&mut out, *b"IDAT", &idat);
    write_png_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

/// Validate a PNG byte buffer (signature, IHDR, every chunk CRC-32, zlib
/// header, stored DEFLATE blocks, scanline byte length, Adler-32, and IEND)
/// and return `(width, height, color_type)`.
pub fn verify_png_bytes(bytes: &[u8]) -> Result<(u32, u32, u8), String> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIGNATURE {
        return Err("invalid PNG signature".into());
    }
    let mut pos = 8usize;
    let mut dims = None;
    let mut idat = Vec::new();
    let mut saw_iend = false;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| "chunk length overflow".to_string())?;
        if data_end + 4 > bytes.len() {
            return Err("truncated PNG chunk".into());
        }
        let expected_crc = u32::from_be_bytes(bytes[data_end..data_end + 4].try_into().unwrap());
        let actual_crc = crc32(&bytes[pos + 4..data_end]);
        if actual_crc != expected_crc {
            return Err(format!("PNG chunk CRC mismatch ({actual_crc:#x} != {expected_crc:#x})"));
        }
        if kind == b"IHDR" {
            if len != 13 {
                return Err("bad IHDR length".into());
            }
            let w = u32::from_be_bytes(bytes[data_start..data_start + 4].try_into().unwrap());
            let h = u32::from_be_bytes(bytes[data_start + 4..data_start + 8].try_into().unwrap());
            let color_type = bytes[data_start + 9];
            dims = Some((w, h, color_type));
        } else if kind == b"IDAT" {
            idat.extend_from_slice(&bytes[data_start..data_end]);
        } else if kind == b"IEND" {
            saw_iend = true;
            break;
        }
        pos = data_end + 4;
    }
    if idat.len() < 6 || !saw_iend {
        return Err("missing IDAT or IEND chunk".into());
    }
    let (w, h, color_type) = dims.ok_or_else(|| "missing IHDR chunk".to_string())?;

    // Verify zlib header & stored DEFLATE blocks emitted by `zlib_store`.
    let cmf_flg = u16::from_be_bytes([idat[0], idat[1]]);
    if cmf_flg % 31 != 0 || (idat[0] & 0x0F) != 8 {
        return Err("invalid zlib header".into());
    }
    let mut zpos = 2usize;
    let body_end = idat.len() - 4;
    let mut raw = Vec::new();
    let mut saw_final = false;
    while zpos < body_end {
        let hdr = idat[zpos];
        zpos += 1;
        let bfinal = (hdr & 0x01) != 0;
        let btype = (hdr >> 1) & 0x03;
        if btype != 0 {
            return Err(format!("unexpected DEFLATE block type {btype}"));
        }
        if zpos + 4 > body_end {
            return Err("truncated DEFLATE stored block header".into());
        }
        let blen = u16::from_le_bytes([idat[zpos], idat[zpos + 1]]);
        let bnlen = u16::from_le_bytes([idat[zpos + 2], idat[zpos + 3]]);
        if blen != !bnlen {
            return Err("corrupt DEFLATE stored block length complement".into());
        }
        zpos += 4;
        let block_end = zpos + blen as usize;
        if block_end > body_end {
            return Err("truncated DEFLATE stored block payload".into());
        }
        raw.extend_from_slice(&idat[zpos..block_end]);
        zpos = block_end;
        if bfinal {
            saw_final = true;
            break;
        }
    }
    if !saw_final || zpos != body_end {
        return Err("incomplete DEFLATE stream".into());
    }
    let expected_adler = u32::from_be_bytes(idat[body_end..].try_into().unwrap());
    let actual_adler = adler32(&raw);
    if actual_adler != expected_adler {
        return Err(format!(
            "zlib Adler-32 mismatch ({actual_adler:#x} != {expected_adler:#x})"
        ));
    }
    let expected_raw = (w as usize * 4 + 1) * h as usize;
    if raw.len() != expected_raw {
        return Err(format!(
            "decompressed scanline length mismatch ({} != {expected_raw})",
            raw.len()
        ));
    }
    Ok((w, h, color_type))
}

fn write_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn zlib_store(data: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65_535;
    let blocks = data.len().div_ceil(MAX_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + blocks * 5 + data.len() + 4);
    // CMF=0x78 (deflate, 32K window), FLG=0x01 (check bits: 0x7801 % 31 == 0)
    out.push(0x78);
    out.push(0x01);

    if data.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut offset = 0;
        while offset < data.len() {
            let end = (offset + MAX_BLOCK).min(data.len());
            let is_last = end == data.len();
            let block_len = (end - offset) as u16;
            out.push(u8::from(is_last)); // BFINAL | BTYPE=00 (stored)
            out.extend_from_slice(&block_len.to_le_bytes());
            out.extend_from_slice(&(!block_len).to_le_bytes());
            out.extend_from_slice(&data[offset..end]);
            offset = end;
        }
    }

    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

// ------------------------------------------------------------------ Embedded 5x7 ASCII bitmap font

/// Minimal crisp 5x7 pixel font for printable ASCII `0x20..=0x7E` (MSB of 5-bit row is left).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '"' => [0x0A, 0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '*' => [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        '\\' => [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '`' => [0x08, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00],
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0E, 0x10, 0x10, 0x11, 0x0E],
        'd' => [0x01, 0x01, 0x0D, 0x13, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x09, 0x08, 0x1C, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => [0x00, 0x00, 0x16, 0x19, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0x00, 0x00, 0x0D, 0x13, 0x0F, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0E, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1C, 0x08, 0x08, 0x09, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x00, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '{' => [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '}' => [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
        '~' => [0x00, 0x08, 0x15, 0x02, 0x00, 0x00, 0x00],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}
