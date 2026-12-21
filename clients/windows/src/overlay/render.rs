//! Pure-Rust anti-aliased premultiplied RGBA canvas, proportional vector-stroke
//! typography, Companion Buddy / Pill / Bubble / Ink renderers, demo showcases,
//! and minimal RFC-compliant PNG encoder (zero external crates).
//!
//! Renders both the live 60 Hz Win32 `UpdateLayeredWindow` premultiplied BGRA
//! surface and headless `--shot overlay` / `overlay-demo` PNG previews in Light
//! and Dark themes.

use std::f64::consts::PI;
use std::io;
use std::path::Path;

use super::flight::{Point, Rect, Size};
use super::model::{Bubble, BubbleStyle, BuddyModel, Confirm, Ink, InkShape, PillLayout, Ripple};
use super::theme::{
    AccessibilitySettings, BuddyState, ColorScheme, FloatingSurfaceStyle, Rgba, buddy, gradient, palette, radius,
    typography::{self, FontWeight, TypeStyle},
};

// ---------------------------------------------------------------------------
// Premultiplied RGBA Canvas
// ---------------------------------------------------------------------------

/// Anti-aliased premultiplied RGBA raster canvas in logical DIP coordinates
/// scaled by `scale` (`1.0` at 96 DPI, `2.0` at 192 DPI / retina).
#[derive(Debug, Clone)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub logical_width: f64,
    pub logical_height: f64,
    pub scale: f64,
    /// Premultiplied RGBA bytes (`width * height * 4`).
    pub pixels: Vec<u8>,
    clip_rects: Option<Vec<Rect>>,
}

impl Canvas {
    pub fn new(logical_width: u32, logical_height: u32, scale: f64) -> Self {
        let scale = scale.max(0.5);
        let width = ((logical_width as f64) * scale).round().max(1.0) as u32;
        let height = ((logical_height as f64) * scale).round().max(1.0) as u32;
        Self {
            width,
            height,
            logical_width: logical_width as f64,
            logical_height: logical_height as f64,
            scale,
            pixels: vec![0u8; (width as usize) * (height as usize) * 4],
            clip_rects: None,
        }
    }

    /// Create a canvas sized to exact physical pixels `(width, height)` with DPI `scale`.
    pub fn with_physical_size(width: u32, height: u32, scale: f64) -> Self {
        let scale = scale.max(0.5);
        let w = width.max(1);
        let h = height.max(1);
        Self {
            width: w,
            height: h,
            logical_width: w as f64 / scale,
            logical_height: h as f64 / scale,
            scale,
            pixels: vec![0u8; (w as usize) * (h as usize) * 4],
            clip_rects: None,
        }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    /// Zero only the premultiplied RGBA pixels intersecting logical `rect`.
    /// Avoids touching megabytes of transparent backdrop on 1080p/4K surfaces.
    pub fn clear_rect(&mut self, rect: Rect) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, 0.0);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let row_bytes = (self.width as usize) * 4;
        let start_col = (x0 as usize) * 4;
        let end_col = (x1 as usize) * 4;
        for py in (y0 as usize)..(y1 as usize) {
            let base = py * row_bytes;
            self.pixels[base + start_col..base + end_col].fill(0);
        }
    }

    pub fn set_clip(&mut self, rects: Option<Vec<Rect>>) {
        self.clip_rects = rects;
    }

    fn is_clipped_out(&self, lx: f64, ly: f64) -> bool {
        let Some(rects) = &self.clip_rects else {
            return false;
        };
        let p = Point::new(lx, ly);
        !rects.iter().any(|r| r.contains(p))
    }

    /// Porter-Duff source-over composite of straight `color` with AA `coverage` in `0..=1`.
    #[inline]
    pub fn blend_pixel(&mut self, px: i32, py: i32, color: Rgba, coverage: f32) {
        if px < 0 || py < 0 || px >= self.width as i32 || py >= self.height as i32 {
            return;
        }
        let sa = (color.a * coverage).clamp(0.0, 1.0);
        if sa <= 0.0005 {
            return;
        }
        if self.clip_rects.is_some() {
            let lx = (px as f64 + 0.5) / self.scale;
            let ly = (py as f64 + 0.5) / self.scale;
            if self.is_clipped_out(lx, ly) {
                return;
            }
        }
        let idx = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
        let inv = 1.0 - sa;
        let sr = (color.r as f32) * sa;
        let sg = (color.g as f32) * sa;
        let sb = (color.b as f32) * sa;
        let dr = self.pixels[idx] as f32;
        let dg = self.pixels[idx + 1] as f32;
        let db = self.pixels[idx + 2] as f32;
        let da = self.pixels[idx + 3] as f32;
        self.pixels[idx] = (sr + dr * inv).round().clamp(0.0, 255.0) as u8;
        self.pixels[idx + 1] = (sg + dg * inv).round().clamp(0.0, 255.0) as u8;
        self.pixels[idx + 2] = (sb + db * inv).round().clamp(0.0, 255.0) as u8;
        self.pixels[idx + 3] = (sa * 255.0 + da * inv).round().clamp(0.0, 255.0) as u8;
    }

    /// Fill the entire canvas with a solid opaque or translucent colour.
    pub fn fill_solid(&mut self, color: Rgba) {
        let px = color.to_premul_rgba();
        for chunk in self.pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&px);
        }
    }

    /// Fill a logical rect with a vertical multi-stop gradient.
    pub fn fill_vertical_gradient(&mut self, rect: Rect, stops: &[Rgba]) {
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, 0.0);
        let h = rect.height.max(1.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            let t = ((ly - rect.y) / h) as f32;
            let c = gradient::sample(stops, t);
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                if lx >= rect.x && lx <= rect.max_x() && ly >= rect.y && ly <= rect.max_y() {
                    self.blend_pixel(px, py, c, 1.0);
                }
            }
        }
    }

    /// Convert premultiplied RGBA into premultiplied BGRA for Win32 `UpdateLayeredWindow`.
    pub fn to_premul_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len());
        for px in self.pixels.chunks_exact(4) {
            out.push(px[2]);
            out.push(px[1]);
            out.push(px[0]);
            out.push(px[3]);
        }
        out
    }

    /// Write premultiplied BGRA directly into a Win32 DIB buffer of matching length.
    pub fn write_premul_bgra_into(&self, dst: &mut [u8]) {
        let n = self.pixels.len().min(dst.len()) & !3;
        for (src, out) in self.pixels[..n].chunks_exact(4).zip(dst[..n].chunks_exact_mut(4)) {
            out[0] = src[2];
            out[1] = src[1];
            out[2] = src[0];
            out[3] = src[3];
        }
    }

    /// Write premultiplied BGRA for pixels intersecting logical `rect` directly
    /// into a matching Win32 DIB buffer, skipping untouched rows and columns.
    pub fn write_premul_bgra_rect_into(&self, dst: &mut [u8], rect: Rect) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let expected_len = (self.width as usize) * (self.height as usize) * 4;
        if dst.len() < expected_len {
            self.write_premul_bgra_into(dst);
            return;
        }
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, 0.0);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let row_bytes = (self.width as usize) * 4;
        let start_col = (x0 as usize) * 4;
        let end_col = (x1 as usize) * 4;
        for py in (y0 as usize)..(y1 as usize) {
            let base = py * row_bytes;
            let src_row = &self.pixels[base + start_col..base + end_col];
            let dst_row = &mut dst[base + start_col..base + end_col];
            let len = src_row.len() & !3;
            let mut i = 0usize;
            while i < len {
                dst_row[i] = src_row[i + 2];
                dst_row[i + 1] = src_row[i + 1];
                dst_row[i + 2] = src_row[i];
                dst_row[i + 3] = src_row[i + 3];
                i += 4;
            }
        }
    }

    /// Convert premultiplied RGBA into straight RGBA for PNG encoding.
    pub fn to_straight_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len());
        for px in self.pixels.chunks_exact(4) {
            let a = px[3];
            if a == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else if a == 255 {
                out.extend_from_slice(px);
            } else {
                let inv = 255.0 / (a as f32);
                out.push(((px[0] as f32) * inv).round().clamp(0.0, 255.0) as u8);
                out.push(((px[1] as f32) * inv).round().clamp(0.0, 255.0) as u8);
                out.push(((px[2] as f32) * inv).round().clamp(0.0, 255.0) as u8);
                out.push(a);
            }
        }
        out
    }

    fn pixel_bounds(&self, rect: Rect, pad: f64) -> (i32, i32, i32, i32) {
        let x0 = (((rect.x - pad) * self.scale).floor() as i32).clamp(0, self.width as i32);
        let y0 = (((rect.y - pad) * self.scale).floor() as i32).clamp(0, self.height as i32);
        let x1 = (((rect.max_x() + pad) * self.scale).ceil() as i32).clamp(0, self.width as i32);
        let y1 = (((rect.max_y() + pad) * self.scale).ceil() as i32).clamp(0, self.height as i32);
        (x0, y0, x1, y1)
    }

    /// Blit another canvas onto `self` at logical `(dx, dy)` (same scale).
    pub fn blit(&mut self, src: &Canvas, dx: f64, dy: f64) {
        let ox = (dx * self.scale).round() as i32;
        let oy = (dy * self.scale).round() as i32;
        for sy in 0..src.height as i32 {
            let ty = oy + sy;
            if ty < 0 || ty >= self.height as i32 {
                continue;
            }
            for sx in 0..src.width as i32 {
                let tx = ox + sx;
                if tx < 0 || tx >= self.width as i32 {
                    continue;
                }
                let sidx = ((sy as usize) * (src.width as usize) + (sx as usize)) * 4;
                let sa = src.pixels[sidx + 3];
                if sa == 0 {
                    continue;
                }
                let didx = ((ty as usize) * (self.width as usize) + (tx as usize)) * 4;
                let inv = 1.0 - (sa as f32 / 255.0);
                for c in 0..4 {
                    let v = src.pixels[sidx + c] as f32 + (self.pixels[didx + c] as f32) * inv;
                    self.pixels[didx + c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Analytical SDF anti-aliased primitives
    // -----------------------------------------------------------------------

    #[inline]
    fn aa_cov(&self, sdf_logical: f64) -> f32 {
        (0.5 - sdf_logical * self.scale).clamp(0.0, 1.0) as f32
    }

    pub fn fill_rounded_rect(&mut self, rect: Rect, corner_r: f64, color: Rgba) {
        if color.a <= 0.0005 {
            return;
        }
        let r = corner_r.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, 2.0);
        let cx = rect.mid_x();
        let cy = rect.mid_y();
        let hx = rect.width * 0.5 - r;
        let hy = rect.height * 0.5 - r;
        let scale = self.scale;
        let inv_scale = 1.0 / scale;
        let has_clip = self.clip_rects.is_some();
        let width = self.width as usize;
        let cr = color.r as f32;
        let cg = color.g as f32;
        let cb = color.b as f32;
        let ca = color.a;
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) * inv_scale;
            let qy = (ly - cy).abs() - hy;
            let row_base = (py as usize) * width;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) * inv_scale;
                let qx = (lx - cx).abs() - hx;
                let d = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - r
                } else {
                    qx.max(qy) - r
                };
                let cov = (0.5 - d * scale).clamp(0.0, 1.0) as f32;
                if cov <= 0.0 {
                    continue;
                }
                if has_clip {
                    self.blend_pixel(px, py, color, cov);
                } else {
                    let sa = (ca * cov).clamp(0.0, 1.0);
                    if sa <= 0.0005 {
                        continue;
                    }
                    let idx = (row_base + px as usize) * 4;
                    let inv = 1.0 - sa;
                    self.pixels[idx] = (cr * sa + self.pixels[idx] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 1] =
                        (cg * sa + self.pixels[idx + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 2] =
                        (cb * sa + self.pixels[idx + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 3] = (sa * 255.0 + self.pixels[idx + 3] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    pub fn stroke_rounded_rect(&mut self, rect: Rect, corner_r: f64, stroke_w: f64, color: Rgba) {
        if color.a <= 0.0005 {
            return;
        }
        let r = corner_r.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
        let half = stroke_w * 0.5;
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, half + 2.0);
        let cx = rect.mid_x();
        let cy = rect.mid_y();
        let hx = rect.width * 0.5 - r;
        let hy = rect.height * 0.5 - r;
        let scale = self.scale;
        let inv_scale = 1.0 / scale;
        let inner_skip = -(half + inv_scale);
        let has_clip = self.clip_rects.is_some();
        let width = self.width as usize;
        let cr = color.r as f32;
        let cg = color.g as f32;
        let cb = color.b as f32;
        let ca = color.a;
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) * inv_scale;
            let qy = (ly - cy).abs() - hy;
            let row_base = (py as usize) * width;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) * inv_scale;
                let qx = (lx - cx).abs() - hx;
                let d_rect = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - r
                } else {
                    qx.max(qy) - r
                };
                if d_rect < inner_skip {
                    continue;
                }
                let d = d_rect.abs() - half;
                let cov = (0.5 - d * scale).clamp(0.0, 1.0) as f32;
                if cov <= 0.0 {
                    continue;
                }
                if has_clip {
                    self.blend_pixel(px, py, color, cov);
                } else {
                    let sa = (ca * cov).clamp(0.0, 1.0);
                    if sa <= 0.0005 {
                        continue;
                    }
                    let idx = (row_base + px as usize) * 4;
                    let inv = 1.0 - sa;
                    self.pixels[idx] = (cr * sa + self.pixels[idx] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 1] =
                        (cg * sa + self.pixels[idx + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 2] =
                        (cb * sa + self.pixels[idx + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 3] = (sa * 255.0 + self.pixels[idx + 3] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    /// Dashed rounded rectangle stroke (`[dash_on, dash_off]`, e.g. `[6, 4]` for legacy Ink `rect`).
    pub fn stroke_dashed_rounded_rect(
        &mut self,
        rect: Rect,
        corner_r: f64,
        stroke_w: f64,
        dash_on: f64,
        dash_off: f64,
        color: Rgba,
    ) {
        let r = corner_r.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
        let half = stroke_w * 0.5;
        let period = (dash_on + dash_off).max(1.0);
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, half + 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let p = Point::new(lx, ly);
                let d = sdf_rounded_rect(p, rect, r).abs() - half;
                let cov = self.aa_cov(d);
                if cov <= 0.0 {
                    continue;
                }
                // Perimeter coordinate along the nearest edge.
                let dx_top = (ly - rect.y).abs();
                let dx_bot = (ly - rect.max_y()).abs();
                let dx_left = (lx - rect.x).abs();
                let dx_right = (lx - rect.max_x()).abs();
                let perim = if dx_top.min(dx_bot) <= dx_left.min(dx_right) {
                    lx - rect.x
                } else {
                    ly - rect.y
                };
                if perim.rem_euclid(period) <= dash_on {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    pub fn draw_rounded_shadow(&mut self, rect: Rect, corner_r: f64, color: Rgba, blur_r: f64, y_offset: f64) {
        if color.a <= 0.001 || blur_r <= 0.0 {
            return;
        }
        let shifted = rect.offset_by(0.0, y_offset);
        let r = corner_r.min(shifted.width * 0.5).min(shifted.height * 0.5).max(0.0);
        let pad = blur_r * 2.2 + 2.0;
        let (x0, y0, x1, y1) = self.pixel_bounds(shifted, pad);
        let sigma = (blur_r * 0.72).max(0.5);
        let inv_sigma = 1.0 / sigma;
        let max_d = sigma * 3.5;
        let cx = shifted.mid_x();
        let cy = shifted.mid_y();
        let hx = shifted.width * 0.5 - r;
        let hy = shifted.height * 0.5 - r;
        let inv_scale = 1.0 / self.scale;
        let has_clip = self.clip_rects.is_some();
        let width = self.width as usize;
        let cr = color.r as f32;
        let cg = color.g as f32;
        let cb = color.b as f32;
        let ca = color.a;
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) * inv_scale;
            let qy = (ly - cy).abs() - hy;
            let row_base = (py as usize) * width;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) * inv_scale;
                let qx = (lx - cx).abs() - hx;
                let d = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - r
                } else {
                    qx.max(qy) - r
                };
                let falloff = if d <= 0.0 {
                    1.0
                } else if d > max_d {
                    continue;
                } else {
                    let t = d * inv_sigma;
                    (-0.5 * t * t).exp()
                };
                if falloff <= 0.004 {
                    continue;
                }
                if has_clip {
                    self.blend_pixel(px, py, color, falloff as f32);
                } else {
                    let sa = (ca * falloff as f32).clamp(0.0, 1.0);
                    if sa <= 0.0005 {
                        continue;
                    }
                    let idx = (row_base + px as usize) * 4;
                    let inv = 1.0 - sa;
                    self.pixels[idx] = (cr * sa + self.pixels[idx] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 1] =
                        (cg * sa + self.pixels[idx + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 2] =
                        (cb * sa + self.pixels[idx + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    self.pixels[idx + 3] = (sa * 255.0 + self.pixels[idx + 3] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    pub fn fill_circle(&mut self, center: Point, radius_pt: f64, color: Rgba) {
        let rect = Rect::new(
            center.x - radius_pt,
            center.y - radius_pt,
            radius_pt * 2.0,
            radius_pt * 2.0,
        );
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let d = (lx - center.x).hypot(ly - center.y) - radius_pt;
                let cov = self.aa_cov(d);
                if cov > 0.0 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    pub fn stroke_circle(&mut self, center: Point, radius_pt: f64, stroke_w: f64, color: Rgba) {
        let half = stroke_w * 0.5;
        let rect = Rect::new(
            center.x - radius_pt,
            center.y - radius_pt,
            radius_pt * 2.0,
            radius_pt * 2.0,
        );
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, half + 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let d = ((lx - center.x).hypot(ly - center.y) - radius_pt).abs() - half;
                let cov = self.aa_cov(d);
                if cov > 0.0 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    /// Stroke a circular arc clockwise from `-90 deg` (12 o'clock) by `fraction` of `2*pi`,
    /// with rounded caps (used for the `ConfirmPill` countdown ring).
    pub fn stroke_arc_top_cw(&mut self, center: Point, radius_pt: f64, stroke_w: f64, fraction: f64, color: Rgba) {
        let frac = fraction.clamp(0.0, 1.0);
        if frac <= 0.001 {
            return;
        }
        if frac >= 0.999 {
            self.stroke_circle(center, radius_pt, stroke_w, color);
            return;
        }
        let half = stroke_w * 0.5;
        let sweep = frac * 2.0 * PI;
        let start_ang = -PI * 0.5;
        let end_ang = start_ang + sweep;
        let p_start = Point::new(
            center.x + radius_pt * start_ang.cos(),
            center.y + radius_pt * start_ang.sin(),
        );
        let p_end = Point::new(
            center.x + radius_pt * end_ang.cos(),
            center.y + radius_pt * end_ang.sin(),
        );
        let rect = Rect::new(
            center.x - radius_pt,
            center.y - radius_pt,
            radius_pt * 2.0,
            radius_pt * 2.0,
        );
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, half + 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let p = Point::new(lx, ly);
                let ang = (ly - center.y).atan2(lx - center.x);
                let delta = (ang - start_ang).rem_euclid(2.0 * PI);
                let d = if delta <= sweep {
                    ((lx - center.x).hypot(ly - center.y) - radius_pt).abs() - half
                } else {
                    p.distance(p_start).min(p.distance(p_end)) - half
                };
                let cov = self.aa_cov(d);
                if cov > 0.0 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    pub fn stroke_ellipse(&mut self, rect: Rect, stroke_w: f64, color: Rgba) {
        let rx = (rect.width * 0.5).max(0.5);
        let ry = (rect.height * 0.5).max(0.5);
        let cx = rect.mid_x();
        let cy = rect.mid_y();
        let half = stroke_w * 0.5;
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, half + 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let nx = (lx - cx) / rx;
                let ny = (ly - cy) / ry;
                let k0 = nx.hypot(ny);
                if k0 <= 1e-6 {
                    continue;
                }
                let k1 = (nx / rx).hypot(ny / ry);
                let d = (k0 * (k0 - 1.0) / k1.max(1e-6)).abs() - half;
                let cov = self.aa_cov(d);
                if cov > 0.0 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    /// Draw an anti-aliased line segment with rounded caps.
    pub fn stroke_line(&mut self, a: Point, b: Point, stroke_w: f64, color: Rgba) {
        let half = stroke_w * 0.5;
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let rect = Rect::new(
            min_x,
            min_y,
            (a.x.max(b.x) - min_x).max(0.1),
            (a.y.max(b.y) - min_y).max(0.1),
        );
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, half + 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let d = dist_to_segment(Point::new(lx, ly), a, b) - half;
                let cov = self.aa_cov(d);
                if cov > 0.0 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    pub fn fill_triangle(&mut self, a: Point, b: Point, c: Point, color: Rgba) {
        let min_x = a.x.min(b.x).min(c.x);
        let max_x = a.x.max(b.x).max(c.x);
        let min_y = a.y.min(b.y).min(c.y);
        let max_y = a.y.max(b.y).max(c.y);
        let rect = Rect::new(min_x, min_y, (max_x - min_x).max(0.1), (max_y - min_y).max(0.1));
        let (x0, y0, x1, y1) = self.pixel_bounds(rect, 2.0);
        for py in y0..y1 {
            let ly = (py as f64 + 0.5) / self.scale;
            for px in x0..x1 {
                let lx = (px as f64 + 0.5) / self.scale;
                let p = Point::new(lx, ly);
                let dist = dist_to_segment(p, a, b)
                    .min(dist_to_segment(p, b, c))
                    .min(dist_to_segment(p, c, a));
                let sdf = if point_in_triangle(p, a, b, c) { -dist } else { dist };
                let cov = self.aa_cov(sdf);
                if cov > 0.0 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    /// Floating surface (capsule or rounded rect) matching `Theme.FloatingSurface`.
    pub fn draw_floating_surface(
        &mut self,
        rect: Rect,
        corner_r: f64,
        scheme: ColorScheme,
        a11y: AccessibilitySettings,
    ) {
        let style = FloatingSurfaceStyle::resolve(scheme, a11y);
        for (sc, sr, sy) in style.shadows {
            self.draw_rounded_shadow(rect, corner_r, sc, sr, sy);
        }
        // Subtle frosted base beneath materialTint when not solid.
        if !style.solid {
            let frost = match scheme {
                ColorScheme::Light => Rgba::hex(0xF6F7FA, 0.58),
                ColorScheme::Dark => Rgba::hex(0x161820, 0.64),
            };
            self.fill_rounded_rect(rect, corner_r, frost);
        }
        self.fill_rounded_rect(rect, corner_r, style.fill);
        self.stroke_rounded_rect(rect, corner_r, style.border_width, style.border_color);
    }
}

// ---------------------------------------------------------------------------
// Analytical SDF Geometry Helpers
// ---------------------------------------------------------------------------

fn sdf_rounded_rect(p: Point, rect: Rect, r: f64) -> f64 {
    let cx = rect.mid_x();
    let cy = rect.mid_y();
    let hx = rect.width * 0.5 - r;
    let hy = rect.height * 0.5 - r;
    let qx = (p.x - cx).abs() - hx;
    let qy = (p.y - cy).abs() - hy;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn dist_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-12 {
        let dx = p.x - a.x;
        let dy = p.y - a.y;
        return (dx * dx + dy * dy).sqrt();
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    let dx = p.x - (a.x + abx * t);
    let dy = p.y - (a.y + aby * t);
    (dx * dx + dy * dy).sqrt()
}

fn point_in_triangle(p: Point, a: Point, b: Point, c: Point) -> bool {
    fn cross(o: Point, u: Point, v: Point) -> f64 {
        (u.x - o.x) * (v.y - o.y) - (u.y - o.y) * (v.x - o.x)
    }
    let d1 = cross(p, a, b);
    let d2 = cross(p, b, c);
    let d3 = cross(p, c, a);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

/// Exact signed distance function of `DropShape` in its canonical `28 x 28` box:
/// circle `(16, 16, r=9)` union tangent cone to tip `(3, 3)`.
pub fn sdf_drop_canonical(p: Point) -> f64 {
    // Precomputed tangent angles for (TANGENT_UPPER - BODY_CENTER) and (TANGENT_LOWER - BODY_CENTER).
    // (18.43 - 16.0, 7.34 - 16.0) -> atan2(-8.66, 2.43) = -1.2971316370392342
    // (7.34 - 16.0, 18.43 - 16.0) -> atan2(2.43, -8.66) =  2.867927963834131
    const A0: f64 = -1.297_131_637_039_234_2;
    const A1: f64 = 2.867_927_963_834_131;

    let tip = Point::new(buddy::TIP.0, buddy::TIP.1);
    let center = Point::new(buddy::BODY_CENTER.0, buddy::BODY_CENTER.1);
    let t_upper = Point::new(buddy::TANGENT_UPPER.0, buddy::TANGENT_UPPER.1);
    let t_lower = Point::new(buddy::TANGENT_LOWER.0, buddy::TANGENT_LOWER.1);
    let r = buddy::BODY_RADIUS;

    let dcx = p.x - center.x;
    let dcy = p.y - center.y;
    let d_center = (dcx * dcx + dcy * dcy).sqrt();
    let inside = d_center <= r || point_in_triangle(p, tip, t_upper, t_lower);

    let d_seg1 = dist_to_segment(p, tip, t_upper);
    let d_seg2 = dist_to_segment(p, tip, t_lower);

    let ang = dcy.atan2(dcx);
    let d_arc = if (A0..=A1).contains(&ang) {
        (d_center - r).abs()
    } else {
        let udx = p.x - t_upper.x;
        let udy = p.y - t_upper.y;
        let ldx = p.x - t_lower.x;
        let ldy = p.y - t_lower.y;
        (udx * udx + udy * udy).sqrt().min((ldx * ldx + ldy * ldy).sqrt())
    };

    let boundary_dist = d_seg1.min(d_seg2).min(d_arc);
    if inside { -boundary_dist } else { boundary_dist }
}

/// Signed distance for `BubbleShape`: rounded rect + smooth triangular-bezier tail.
fn sdf_bubble(p: Point, body_rect: Rect, corner_r: f64, tail_on_left: bool) -> f64 {
    let d_body = sdf_rounded_rect(p, body_rect, corner_r);
    let cy = body_rect.mid_y();
    let tail = Bubble::TAIL_LENGTH;
    let (tip, top, bot) = if tail_on_left {
        (
            Point::new(body_rect.x - tail, cy),
            Point::new(body_rect.x + 1.5, cy - 5.2),
            Point::new(body_rect.x + 1.5, cy + 5.2),
        )
    } else {
        (
            Point::new(body_rect.max_x() + tail, cy),
            Point::new(body_rect.max_x() - 1.5, cy - 5.2),
            Point::new(body_rect.max_x() - 1.5, cy + 5.2),
        )
    };
    let tri_dist = dist_to_segment(p, tip, top)
        .min(dist_to_segment(p, tip, bot))
        .min(dist_to_segment(p, top, bot));
    let d_tail = if point_in_triangle(p, tip, top, bot) {
        -tri_dist
    } else {
        tri_dist
    };
    d_body.min(d_tail)
}

// ---------------------------------------------------------------------------
// Proportional Anti-Aliased Vector-Stroke Font
// ---------------------------------------------------------------------------

struct Glyph {
    advance: f64,
    /// Polylines in normalized `(x in 0..advance, y in 0..1)` em-box coordinates
    /// (cap top = `0.10`, x-height = `0.36`, baseline = `0.80`, descender = `0.98`).
    strokes: &'static [&'static [(f64, f64)]],
}

fn glyph_for(ch: char) -> Glyph {
    match ch {
        ' ' => Glyph {
            advance: 0.30,
            strokes: &[],
        },
        '!' => Glyph {
            advance: 0.28,
            strokes: &[&[(0.14, 0.10), (0.14, 0.58)], &[(0.14, 0.74), (0.14, 0.79)]],
        },
        '+' => Glyph {
            advance: 0.56,
            strokes: &[&[(0.10, 0.52), (0.46, 0.52)], &[(0.28, 0.34), (0.28, 0.70)]],
        },
        '"' => Glyph {
            advance: 0.38,
            strokes: &[&[(0.12, 0.10), (0.12, 0.28)], &[(0.26, 0.10), (0.26, 0.28)]],
        },
        '\'' | '’' => Glyph {
            advance: 0.22,
            strokes: &[&[(0.12, 0.10), (0.10, 0.28)]],
        },
        '(' => Glyph {
            advance: 0.32,
            strokes: &[&[(0.22, 0.08), (0.12, 0.30), (0.10, 0.50), (0.12, 0.70), (0.22, 0.90)]],
        },
        ')' => Glyph {
            advance: 0.32,
            strokes: &[&[(0.10, 0.08), (0.20, 0.30), (0.22, 0.50), (0.20, 0.70), (0.10, 0.90)]],
        },
        ',' => Glyph {
            advance: 0.26,
            strokes: &[&[(0.14, 0.74), (0.10, 0.90)]],
        },
        '-' => Glyph {
            advance: 0.40,
            strokes: &[&[(0.08, 0.52), (0.32, 0.52)]],
        },
        '.' => Glyph {
            advance: 0.24,
            strokes: &[&[(0.12, 0.75), (0.12, 0.79)]],
        },
        '…' => Glyph {
            advance: 0.68,
            strokes: &[
                &[(0.12, 0.76), (0.12, 0.79)],
                &[(0.34, 0.76), (0.34, 0.79)],
                &[(0.56, 0.76), (0.56, 0.79)],
            ],
        },
        '/' => Glyph {
            advance: 0.44,
            strokes: &[&[(0.34, 0.10), (0.10, 0.84)]],
        },
        ':' => Glyph {
            advance: 0.26,
            strokes: &[&[(0.13, 0.38), (0.13, 0.42)], &[(0.13, 0.75), (0.13, 0.79)]],
        },
        ';' => Glyph {
            advance: 0.26,
            strokes: &[&[(0.13, 0.38), (0.13, 0.42)], &[(0.14, 0.74), (0.10, 0.90)]],
        },
        '?' => Glyph {
            advance: 0.50,
            strokes: &[
                &[
                    (0.10, 0.24),
                    (0.16, 0.12),
                    (0.32, 0.10),
                    (0.42, 0.20),
                    (0.40, 0.34),
                    (0.25, 0.46),
                    (0.25, 0.58),
                ],
                &[(0.25, 0.75), (0.25, 0.79)],
            ],
        },
        '0' => Glyph {
            advance: 0.56,
            strokes: &[&[
                (0.28, 0.10),
                (0.14, 0.18),
                (0.10, 0.45),
                (0.14, 0.72),
                (0.28, 0.80),
                (0.42, 0.72),
                (0.46, 0.45),
                (0.42, 0.18),
                (0.28, 0.10),
            ]],
        },
        '1' => Glyph {
            advance: 0.46,
            strokes: &[
                &[(0.12, 0.24), (0.26, 0.10), (0.26, 0.80)],
                &[(0.12, 0.80), (0.38, 0.80)],
            ],
        },
        '2' => Glyph {
            advance: 0.54,
            strokes: &[&[
                (0.10, 0.24),
                (0.18, 0.12),
                (0.34, 0.10),
                (0.44, 0.20),
                (0.44, 0.34),
                (0.10, 0.80),
                (0.46, 0.80),
            ]],
        },
        '3' => Glyph {
            advance: 0.54,
            strokes: &[&[
                (0.10, 0.20),
                (0.20, 0.10),
                (0.36, 0.10),
                (0.44, 0.22),
                (0.40, 0.38),
                (0.24, 0.44),
                (0.42, 0.50),
                (0.46, 0.66),
                (0.36, 0.80),
                (0.18, 0.80),
                (0.08, 0.70),
            ]],
        },
        '4' => Glyph {
            advance: 0.56,
            strokes: &[&[(0.38, 0.80), (0.38, 0.10), (0.08, 0.58), (0.48, 0.58)]],
        },
        '5' => Glyph {
            advance: 0.54,
            strokes: &[&[
                (0.42, 0.10),
                (0.14, 0.10),
                (0.12, 0.42),
                (0.28, 0.38),
                (0.42, 0.46),
                (0.46, 0.62),
                (0.38, 0.78),
                (0.22, 0.80),
                (0.10, 0.72),
            ]],
        },
        '6' => Glyph {
            advance: 0.54,
            strokes: &[&[
                (0.42, 0.18),
                (0.30, 0.10),
                (0.16, 0.18),
                (0.10, 0.46),
                (0.14, 0.72),
                (0.28, 0.80),
                (0.42, 0.72),
                (0.44, 0.54),
                (0.34, 0.42),
                (0.16, 0.44),
                (0.10, 0.54),
            ]],
        },
        '7' => Glyph {
            advance: 0.52,
            strokes: &[&[(0.08, 0.10), (0.44, 0.10), (0.20, 0.80)]],
        },
        '8' => Glyph {
            advance: 0.54,
            strokes: &[
                &[
                    (0.27, 0.44),
                    (0.14, 0.36),
                    (0.12, 0.22),
                    (0.20, 0.10),
                    (0.34, 0.10),
                    (0.42, 0.22),
                    (0.40, 0.36),
                    (0.27, 0.44),
                ],
                &[
                    (0.27, 0.44),
                    (0.12, 0.52),
                    (0.10, 0.68),
                    (0.18, 0.80),
                    (0.36, 0.80),
                    (0.44, 0.68),
                    (0.42, 0.52),
                    (0.27, 0.44),
                ],
            ],
        },
        '9' => Glyph {
            advance: 0.54,
            strokes: &[&[
                (0.12, 0.72),
                (0.24, 0.80),
                (0.38, 0.72),
                (0.44, 0.44),
                (0.40, 0.18),
                (0.26, 0.10),
                (0.12, 0.20),
                (0.10, 0.36),
                (0.20, 0.48),
                (0.38, 0.46),
                (0.44, 0.36),
            ]],
        },
        'A' => Glyph {
            advance: 0.62,
            strokes: &[
                &[(0.08, 0.80), (0.31, 0.10), (0.54, 0.80)],
                &[(0.16, 0.56), (0.46, 0.56)],
            ],
        },
        'B' => Glyph {
            advance: 0.60,
            strokes: &[
                &[(0.12, 0.80), (0.12, 0.10)],
                &[
                    (0.12, 0.10),
                    (0.36, 0.10),
                    (0.46, 0.18),
                    (0.46, 0.34),
                    (0.36, 0.44),
                    (0.12, 0.44),
                ],
                &[
                    (0.12, 0.44),
                    (0.40, 0.44),
                    (0.50, 0.54),
                    (0.50, 0.70),
                    (0.38, 0.80),
                    (0.12, 0.80),
                ],
            ],
        },
        'C' => Glyph {
            advance: 0.60,
            strokes: &[&[
                (0.50, 0.22),
                (0.40, 0.12),
                (0.24, 0.12),
                (0.12, 0.26),
                (0.10, 0.46),
                (0.12, 0.66),
                (0.24, 0.80),
                (0.40, 0.80),
                (0.50, 0.68),
            ]],
        },
        'D' => Glyph {
            advance: 0.64,
            strokes: &[&[
                (0.12, 0.80),
                (0.12, 0.10),
                (0.34, 0.10),
                (0.48, 0.20),
                (0.54, 0.45),
                (0.48, 0.70),
                (0.34, 0.80),
                (0.12, 0.80),
            ]],
        },
        'E' => Glyph {
            advance: 0.54,
            strokes: &[
                &[(0.46, 0.10), (0.12, 0.10), (0.12, 0.80), (0.46, 0.80)],
                &[(0.12, 0.44), (0.40, 0.44)],
            ],
        },
        'F' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.44, 0.10), (0.12, 0.10), (0.12, 0.80)],
                &[(0.12, 0.44), (0.38, 0.44)],
            ],
        },
        'G' => Glyph {
            advance: 0.64,
            strokes: &[&[
                (0.52, 0.22),
                (0.40, 0.10),
                (0.24, 0.10),
                (0.12, 0.24),
                (0.10, 0.46),
                (0.12, 0.68),
                (0.26, 0.80),
                (0.44, 0.80),
                (0.52, 0.68),
                (0.52, 0.48),
                (0.34, 0.48),
            ]],
        },
        'H' => Glyph {
            advance: 0.62,
            strokes: &[
                &[(0.12, 0.10), (0.12, 0.80)],
                &[(0.50, 0.10), (0.50, 0.80)],
                &[(0.12, 0.44), (0.50, 0.44)],
            ],
        },
        'I' => Glyph {
            advance: 0.30,
            strokes: &[&[(0.15, 0.10), (0.15, 0.80)]],
        },
        'J' => Glyph {
            advance: 0.48,
            strokes: &[&[(0.36, 0.10), (0.36, 0.64), (0.28, 0.78), (0.16, 0.80), (0.08, 0.70)]],
        },
        'K' => Glyph {
            advance: 0.58,
            strokes: &[
                &[(0.12, 0.10), (0.12, 0.80)],
                &[(0.48, 0.10), (0.12, 0.48), (0.50, 0.80)],
            ],
        },
        'L' => Glyph {
            advance: 0.50,
            strokes: &[&[(0.12, 0.10), (0.12, 0.80), (0.44, 0.80)]],
        },
        'M' => Glyph {
            advance: 0.74,
            strokes: &[&[(0.10, 0.80), (0.10, 0.10), (0.37, 0.54), (0.64, 0.10), (0.64, 0.80)]],
        },
        'N' => Glyph {
            advance: 0.62,
            strokes: &[&[(0.12, 0.80), (0.12, 0.10), (0.50, 0.80), (0.50, 0.10)]],
        },
        'O' => Glyph {
            advance: 0.64,
            strokes: &[&[
                (0.32, 0.10),
                (0.16, 0.18),
                (0.10, 0.45),
                (0.16, 0.72),
                (0.32, 0.80),
                (0.48, 0.72),
                (0.54, 0.45),
                (0.48, 0.18),
                (0.32, 0.10),
            ]],
        },
        'P' => Glyph {
            advance: 0.56,
            strokes: &[&[
                (0.12, 0.80),
                (0.12, 0.10),
                (0.36, 0.10),
                (0.48, 0.20),
                (0.48, 0.36),
                (0.36, 0.46),
                (0.12, 0.46),
            ]],
        },
        'Q' => Glyph {
            advance: 0.64,
            strokes: &[
                &[
                    (0.32, 0.10),
                    (0.16, 0.18),
                    (0.10, 0.45),
                    (0.16, 0.72),
                    (0.32, 0.80),
                    (0.48, 0.72),
                    (0.54, 0.45),
                    (0.48, 0.18),
                    (0.32, 0.10),
                ],
                &[(0.38, 0.64), (0.56, 0.86)],
            ],
        },
        'R' => Glyph {
            advance: 0.58,
            strokes: &[
                &[
                    (0.12, 0.80),
                    (0.12, 0.10),
                    (0.36, 0.10),
                    (0.48, 0.20),
                    (0.48, 0.36),
                    (0.36, 0.46),
                    (0.12, 0.46),
                ],
                &[(0.32, 0.46), (0.50, 0.80)],
            ],
        },
        'S' => Glyph {
            advance: 0.56,
            strokes: &[&[
                (0.46, 0.20),
                (0.36, 0.10),
                (0.20, 0.10),
                (0.10, 0.22),
                (0.12, 0.36),
                (0.28, 0.44),
                (0.44, 0.52),
                (0.46, 0.68),
                (0.36, 0.80),
                (0.18, 0.80),
                (0.08, 0.70),
            ]],
        },
        'T' => Glyph {
            advance: 0.54,
            strokes: &[&[(0.06, 0.10), (0.48, 0.10)], &[(0.27, 0.10), (0.27, 0.80)]],
        },
        'U' => Glyph {
            advance: 0.62,
            strokes: &[&[
                (0.12, 0.10),
                (0.12, 0.62),
                (0.20, 0.76),
                (0.31, 0.80),
                (0.42, 0.76),
                (0.50, 0.62),
                (0.50, 0.10),
            ]],
        },
        'V' => Glyph {
            advance: 0.60,
            strokes: &[&[(0.08, 0.10), (0.30, 0.80), (0.52, 0.10)]],
        },
        'W' => Glyph {
            advance: 0.80,
            strokes: &[&[(0.08, 0.10), (0.22, 0.80), (0.40, 0.34), (0.58, 0.80), (0.72, 0.10)]],
        },
        'X' => Glyph {
            advance: 0.58,
            strokes: &[&[(0.10, 0.10), (0.48, 0.80)], &[(0.48, 0.10), (0.10, 0.80)]],
        },
        'Y' => Glyph {
            advance: 0.58,
            strokes: &[
                &[(0.08, 0.10), (0.29, 0.46), (0.50, 0.10)],
                &[(0.29, 0.46), (0.29, 0.80)],
            ],
        },
        'Z' => Glyph {
            advance: 0.56,
            strokes: &[&[(0.10, 0.10), (0.46, 0.10), (0.10, 0.80), (0.46, 0.80)]],
        },
        'a' => Glyph {
            advance: 0.50,
            strokes: &[
                &[(0.10, 0.42), (0.18, 0.34), (0.32, 0.34), (0.40, 0.42), (0.40, 0.80)],
                &[
                    (0.40, 0.54),
                    (0.20, 0.54),
                    (0.10, 0.62),
                    (0.10, 0.74),
                    (0.20, 0.80),
                    (0.32, 0.80),
                    (0.40, 0.72),
                ],
            ],
        },
        'b' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.10, 0.08), (0.10, 0.80)],
                &[
                    (0.10, 0.44),
                    (0.20, 0.34),
                    (0.34, 0.34),
                    (0.42, 0.46),
                    (0.42, 0.68),
                    (0.34, 0.80),
                    (0.20, 0.80),
                    (0.10, 0.70),
                ],
            ],
        },
        'c' => Glyph {
            advance: 0.46,
            strokes: &[&[
                (0.38, 0.44),
                (0.30, 0.34),
                (0.18, 0.34),
                (0.09, 0.46),
                (0.09, 0.68),
                (0.18, 0.80),
                (0.30, 0.80),
                (0.38, 0.70),
            ]],
        },
        'd' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.42, 0.08), (0.42, 0.80)],
                &[
                    (0.42, 0.44),
                    (0.32, 0.34),
                    (0.18, 0.34),
                    (0.10, 0.46),
                    (0.10, 0.68),
                    (0.18, 0.80),
                    (0.32, 0.80),
                    (0.42, 0.70),
                ],
            ],
        },
        'e' => Glyph {
            advance: 0.50,
            strokes: &[&[
                (0.10, 0.56),
                (0.42, 0.56),
                (0.40, 0.42),
                (0.30, 0.34),
                (0.18, 0.34),
                (0.10, 0.46),
                (0.10, 0.68),
                (0.20, 0.80),
                (0.34, 0.80),
                (0.40, 0.74),
            ]],
        },
        'f' => Glyph {
            advance: 0.34,
            strokes: &[
                &[(0.30, 0.10), (0.20, 0.10), (0.14, 0.18), (0.14, 0.80)],
                &[(0.06, 0.36), (0.28, 0.36)],
            ],
        },
        'g' => Glyph {
            advance: 0.52,
            strokes: &[
                &[
                    (0.42, 0.44),
                    (0.32, 0.34),
                    (0.18, 0.34),
                    (0.10, 0.46),
                    (0.10, 0.66),
                    (0.18, 0.78),
                    (0.32, 0.78),
                    (0.42, 0.68),
                ],
                &[(0.42, 0.34), (0.42, 0.86), (0.34, 0.96), (0.20, 0.98), (0.12, 0.92)],
            ],
        },
        'h' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.10, 0.08), (0.10, 0.80)],
                &[(0.10, 0.46), (0.20, 0.34), (0.34, 0.34), (0.42, 0.44), (0.42, 0.80)],
            ],
        },
        'i' => Glyph {
            advance: 0.24,
            strokes: &[&[(0.12, 0.34), (0.12, 0.80)], &[(0.12, 0.14), (0.12, 0.18)]],
        },
        'j' => Glyph {
            advance: 0.28,
            strokes: &[
                &[(0.18, 0.34), (0.18, 0.88), (0.12, 0.98), (0.04, 0.96)],
                &[(0.18, 0.14), (0.18, 0.18)],
            ],
        },
        'k' => Glyph {
            advance: 0.48,
            strokes: &[
                &[(0.10, 0.08), (0.10, 0.80)],
                &[(0.40, 0.34), (0.10, 0.58), (0.42, 0.80)],
            ],
        },
        'l' => Glyph {
            advance: 0.24,
            strokes: &[&[(0.12, 0.08), (0.12, 0.80)]],
        },
        'm' => Glyph {
            advance: 0.74,
            strokes: &[
                &[(0.10, 0.34), (0.10, 0.80)],
                &[(0.10, 0.44), (0.18, 0.34), (0.30, 0.34), (0.37, 0.44), (0.37, 0.80)],
                &[(0.37, 0.44), (0.45, 0.34), (0.57, 0.34), (0.64, 0.44), (0.64, 0.80)],
            ],
        },
        'n' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.10, 0.34), (0.10, 0.80)],
                &[(0.10, 0.46), (0.20, 0.34), (0.34, 0.34), (0.42, 0.44), (0.42, 0.80)],
            ],
        },
        'o' => Glyph {
            advance: 0.52,
            strokes: &[&[
                (0.26, 0.34),
                (0.14, 0.42),
                (0.10, 0.57),
                (0.14, 0.72),
                (0.26, 0.80),
                (0.38, 0.72),
                (0.42, 0.57),
                (0.38, 0.42),
                (0.26, 0.34),
            ]],
        },
        'p' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.10, 0.34), (0.10, 0.98)],
                &[
                    (0.10, 0.44),
                    (0.20, 0.34),
                    (0.34, 0.34),
                    (0.42, 0.46),
                    (0.42, 0.68),
                    (0.34, 0.80),
                    (0.20, 0.80),
                    (0.10, 0.70),
                ],
            ],
        },
        'q' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.42, 0.34), (0.42, 0.98)],
                &[
                    (0.42, 0.44),
                    (0.32, 0.34),
                    (0.18, 0.34),
                    (0.10, 0.46),
                    (0.10, 0.68),
                    (0.18, 0.80),
                    (0.32, 0.80),
                    (0.42, 0.70),
                ],
            ],
        },
        'r' => Glyph {
            advance: 0.34,
            strokes: &[
                &[(0.10, 0.34), (0.10, 0.80)],
                &[(0.10, 0.48), (0.18, 0.36), (0.30, 0.34)],
            ],
        },
        's' => Glyph {
            advance: 0.46,
            strokes: &[&[
                (0.36, 0.42),
                (0.28, 0.34),
                (0.16, 0.34),
                (0.09, 0.42),
                (0.12, 0.52),
                (0.26, 0.56),
                (0.36, 0.62),
                (0.38, 0.72),
                (0.28, 0.80),
                (0.14, 0.80),
                (0.08, 0.72),
            ]],
        },
        't' => Glyph {
            advance: 0.34,
            strokes: &[
                &[(0.14, 0.16), (0.14, 0.72), (0.20, 0.80), (0.30, 0.80)],
                &[(0.06, 0.34), (0.28, 0.34)],
            ],
        },
        'u' => Glyph {
            advance: 0.52,
            strokes: &[
                &[(0.10, 0.34), (0.10, 0.68), (0.18, 0.80), (0.32, 0.80), (0.42, 0.68)],
                &[(0.42, 0.34), (0.42, 0.80)],
            ],
        },
        'v' => Glyph {
            advance: 0.48,
            strokes: &[&[(0.08, 0.34), (0.24, 0.80), (0.40, 0.34)]],
        },
        'w' => Glyph {
            advance: 0.68,
            strokes: &[&[(0.08, 0.34), (0.20, 0.80), (0.34, 0.44), (0.48, 0.80), (0.60, 0.34)]],
        },
        'x' => Glyph {
            advance: 0.48,
            strokes: &[&[(0.10, 0.34), (0.38, 0.80)], &[(0.38, 0.34), (0.10, 0.80)]],
        },
        'y' => Glyph {
            advance: 0.48,
            strokes: &[
                &[(0.08, 0.34), (0.24, 0.78)],
                &[(0.40, 0.34), (0.18, 0.96), (0.10, 0.98)],
            ],
        },
        'z' => Glyph {
            advance: 0.46,
            strokes: &[&[(0.10, 0.34), (0.38, 0.34), (0.10, 0.80), (0.38, 0.80)]],
        },
        _ => Glyph {
            advance: 0.50,
            strokes: &[&[(0.10, 0.14), (0.40, 0.14), (0.40, 0.78), (0.10, 0.78), (0.10, 0.14)]],
        },
    }
}

#[inline]
fn is_cjk_wide(ch: char) -> bool {
    // Covers CJK Radicals/Kangxi, CJK Symbols/Hiragana/Katakana (\u{3000}..=\u{30FF}),
    // CJK Unified Ideographs (\u{2E80}..=\u{9FFF}), Hangul Syllables (\u{AC00}..=\u{D7AF}),
    // and Halfwidth/Fullwidth Forms (\u{FF00}..=\u{FFEF}).
    matches!(
        ch,
        '\u{2E80}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}' | '\u{FF00}'..='\u{FFEF}'
    )
}

#[inline]
fn char_advance(ch: char, size: f64) -> f64 {
    if is_cjk_wide(ch) {
        0.95 * size
    } else {
        glyph_for(ch).advance * size
    }
}

/// Measure proportional width of `text` in logical DIPs for font size `size`.
pub fn measure_text(text: &str, size: f64) -> f64 {
    text.chars().map(|ch| char_advance(ch, size)).sum()
}

/// Truncate `text` with a trailing `…` so its measured width never exceeds `max_width` DIPs.
pub fn truncate_text_to_width(text: &str, size: f64, max_width: f64) -> String {
    if measure_text(text, size) <= max_width {
        return text.to_string();
    }
    let ellipsis_w = measure_text("…", size);
    if max_width <= ellipsis_w {
        return "…".to_string();
    }
    let budget = max_width - ellipsis_w;
    let mut out = String::new();
    let mut width = 0.0;
    for ch in text.chars() {
        let cw = char_advance(ch, size);
        if width + cw > budget {
            break;
        }
        out.push(ch);
        width += cw;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Word-wrap `text` into at most `max_lines` lines fitting `max_width` DIPs.
pub fn wrap_text(text: &str, size: f64, max_width: f64, max_lines: usize) -> Vec<String> {
    if text.is_empty() || max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let candidate = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if measure_text(&candidate, size) <= max_width || cur.is_empty() {
            cur = candidate;
        } else {
            lines.push(cur);
            if lines.len() >= max_lines {
                return lines;
            }
            cur = word.to_string();
        }
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    lines
}

impl Canvas {
    /// Render crisp anti-aliased vector-stroke text at top-left `(x, y)` in logical DIPs.
    pub fn draw_text(&mut self, text: &str, origin: Point, style: TypeStyle, color: Rgba) {
        let stroke_w = style.size
            * match style.weight {
                FontWeight::Regular => 0.082,
                FontWeight::Medium => 0.098,
                FontWeight::Semibold => 0.114,
                FontWeight::Heavy => 0.145,
            };
        let mut cursor_x = origin.x;
        for ch in text.chars() {
            #[cfg(windows)]
            if !ch.is_ascii()
                && !matches!(
                    ch,
                    '\u{2019}'
                        | '\u{2018}'
                        | '\u{2013}'
                        | '\u{2014}'
                        | '\u{2026}'
                        | '\u{201C}'
                        | '\u{201D}'
                        | '→'
                        | '·'
                        | '•'
                        | '×'
                        | '✓'
                )
                && let Some(glyph) = crate::win::font::rasterize_glyph(
                    ch,
                    (style.size * self.scale).round().max(8.0) as u32,
                    matches!(style.weight, FontWeight::Semibold | FontWeight::Heavy),
                    style.monospace,
                )
            {
                let ox = (cursor_x * self.scale).round() as i32;
                let oy = (origin.y * self.scale).round() as i32;
                let gw = glyph.width as i32;
                let gh = glyph.height as i32;
                for py in 0..gh {
                    let row = (py as usize) * (glyph.width as usize);
                    for px in 0..gw {
                        let cov = glyph.alpha[row + px as usize] as f32 / 255.0;
                        if cov > 0.004 {
                            self.blend_pixel(ox + px, oy + py, color, cov);
                        }
                    }
                }
                cursor_x += (glyph.advance_px as f64 / self.scale).max(0.5 * style.size);
                continue;
            }
            let g = glyph_for(ch);
            let adv = if is_cjk_wide(ch) {
                0.95 * style.size
            } else if style.monospace {
                0.58 * style.size
            } else {
                g.advance * style.size
            };
            let x_pad = if style.monospace {
                (adv - g.advance * style.size) * 0.5
            } else {
                0.0
            };
            for poly in g.strokes {
                if poly.len() == 1 {
                    let pt = Point::new(
                        cursor_x + x_pad + poly[0].0 * style.size,
                        origin.y + poly[0].1 * style.size,
                    );
                    self.fill_circle(pt, stroke_w * 0.65, color);
                } else {
                    for seg in poly.windows(2) {
                        let a = Point::new(
                            cursor_x + x_pad + seg[0].0 * style.size,
                            origin.y + seg[0].1 * style.size,
                        );
                        let b = Point::new(
                            cursor_x + x_pad + seg[1].0 * style.size,
                            origin.y + seg[1].1 * style.size,
                        );
                        self.stroke_line(a, b, stroke_w, color);
                    }
                }
            }
            cursor_x += adv;
        }
    }
}

// ---------------------------------------------------------------------------
// Companion Buddy, Pill, Speech Bubble & Ink Renderers
// ---------------------------------------------------------------------------

/// Parameters for drawing a single Companion Buddy (`BuddyView`).
#[derive(Debug, Clone, Copy)]
pub struct BuddyDrawParams {
    /// Top-left of the canonical `28 x 28` Drop box in canvas-local DIPs.
    pub box_origin: Point,
    pub state: BuddyState,
    pub mic_level: f64,
    pub time: f64,
    pub breath: f64,
    pub burst_elapsed: Option<f64>,
    pub scale: f64,
    pub tilt_deg: f64,
    pub scheme: ColorScheme,
    pub a11y: AccessibilitySettings,
}

/// Draw the Companion Buddy (rings, done burst, drop glow, gradient teardrop,
/// thinking shimmer, rotated specular highlight, contrast & white borders,
/// and state inner glyph).
pub fn render_buddy(canvas: &mut Canvas, p: BuddyDrawParams) {
    let pal = palette::resolve(p.scheme);
    let total_scale = p.scale * (1.0 + 0.035 * p.breath);
    let anchor = Point::new(buddy::BODY_CENTER.0, buddy::BODY_CENTER.1); // (16, 16)
    let center_canvas = Point::new(
        p.box_origin.x + anchor.x * p.scale,
        p.box_origin.y + anchor.y * p.scale - 1.5 * p.breath * p.scale,
    );

    // 1. Listening mic rings behind the Drop.
    if p.state == BuddyState::Listening {
        let lv = p.mic_level;
        let base_r = 11.0 * p.scale;
        let r1 = base_r * if p.a11y.reduce_motion { 1.3 } else { 1.0 + lv * 0.9 };
        let a1 = if p.a11y.reduce_motion { 0.2 + lv * 0.5 } else { 0.55 } as f32;
        canvas.stroke_circle(center_canvas, r1, 1.6 * p.scale, pal.canopy.with_alpha(a1));
        if !p.a11y.reduce_motion {
            let r2 = base_r * (1.3 + lv * 1.3);
            canvas.stroke_circle(center_canvas, r2, 1.2 * p.scale, pal.canopy.with_alpha(0.22));
        }
    }

    // 2. Done burst ring.
    if let Some(b) = p.burst_elapsed
        && (0.0..0.6).contains(&b)
    {
        let br = 11.0 * p.scale * (0.6 + 1.6 * (b / 0.6));
        let ba = (0.5 * (1.0 - b / 0.6)) as f32;
        canvas.stroke_circle(center_canvas, br, 2.0 * p.scale, pal.landed.with_alpha(ba));
    }

    // 3. Transform parameters: canvas-local point -> canonical 28x28 Drop point.
    let rad = -p.tilt_deg.to_radians();
    let (sin_r, cos_r) = rad.sin_cos();

    let (glow_color, glow_r, glow_y) = p.state.glow(p.scheme);
    let body_stops = gradient::body_colors(p.state, p.scheme);
    let pad = (glow_r * 2.4 + 20.0) * total_scale;
    let bounds = Rect::new(
        center_canvas.x - pad,
        center_canvas.y - pad,
        pad * 2.0,
        pad * 2.0 + glow_y * total_scale,
    );
    let (x0, y0, x1, y1) = canvas.pixel_bounds(bounds, 2.0);
    let sigma = (glow_r * 0.72 * total_scale).max(0.5);

    // Shimmer parameters for `Thinking`.
    let shimmer_x = BuddyModel::shimmer_offset(p.time);
    let shimmer_ang = (-25.0_f64).to_radians();
    let (sh_sin, sh_cos) = shimmer_ang.sin_cos();
    let shimmer_stops = [
        Rgba::TRANSPARENT,
        Rgba::white(0.80),
        pal.sky.with_alpha(0.50),
        Rgba::TRANSPARENT,
    ];

    // Specular ellipse at (12.5, 12.5), 9x6, rotated -45 deg.
    let spec_ang = (45.0_f64).to_radians();
    let (sp_sin, sp_cos) = spec_ang.sin_cos();

    let inv_scale = 1.0 / canvas.scale;
    let inv_total = 1.0 / total_scale;
    let inv_sigma = 1.0 / sigma;
    let max_shadow_d = sigma * 3.5;
    let shadow_margin = max_shadow_d * inv_total;
    let body_margin = (buddy::HIGH_CONTRAST_STROKE_WIDTH * 0.5 + 1.5 * inv_scale * inv_total).max(2.5);
    // Precompute canonical offset corresponding to world (0, -glow_y * total_scale).
    let sh_dx = glow_y * sin_r;
    let sh_dy = -glow_y * cos_r;

    for py in y0..y1 {
        let ly = (py as f64 + 0.5) * inv_scale;
        let dy_w = (ly - center_canvas.y) * inv_total;
        for px in x0..x1 {
            let lx = (px as f64 + 0.5) * inv_scale;
            let dx_w = (lx - center_canvas.x) * inv_total;
            let cp = Point::new(
                dx_w * cos_r - dy_w * sin_r + anchor.x,
                dx_w * sin_r + dy_w * cos_r + anchor.y,
            );

            // Drop glow shadow (offset by glow_y downward).
            let shadow_c = Point::new(cp.x + sh_dx, cp.y + sh_dy);
            if shadow_c.x >= 3.0 - shadow_margin
                && shadow_c.x <= 25.0 + shadow_margin
                && shadow_c.y >= 3.0 - shadow_margin
                && shadow_c.y <= 25.0 + shadow_margin
            {
                let d_shadow = sdf_drop_canonical(shadow_c) * total_scale;
                let sh_falloff = if d_shadow <= 0.0 {
                    1.0
                } else if d_shadow > max_shadow_d {
                    0.0
                } else {
                    let t = d_shadow * inv_sigma;
                    (-0.5 * t * t).exp()
                };
                if sh_falloff > 0.004 {
                    canvas.blend_pixel(px, py, glow_color, sh_falloff as f32);
                }
            }

            if cp.x < 3.0 - body_margin
                || cp.x > 25.0 + body_margin
                || cp.y < 3.0 - body_margin
                || cp.y > 25.0 + body_margin
            {
                continue;
            }
            let d_can = sdf_drop_canonical(cp);
            let d_world = d_can * total_scale;

            // High-contrast outer stroke (2.6pt ink @ 0.60).
            if p.a11y.increase_contrast {
                let hc_half = buddy::HIGH_CONTRAST_STROKE_WIDTH * 0.5 * total_scale;
                let cov_hc = canvas.aa_cov(d_world.abs() - hc_half);
                if cov_hc > 0.0 {
                    canvas.blend_pixel(px, py, pal.ink.with_alpha(buddy::HIGH_CONTRAST_STROKE_ALPHA), cov_hc);
                }
            }

            // Teardrop body fill with 3-stop topLeading -> bottomTrailing gradient.
            let cov_body = canvas.aa_cov(d_world);
            if cov_body > 0.0 {
                let gt = (((cp.x + cp.y) / (2.0 * buddy::SIZE)) as f32).clamp(0.0, 1.0);
                let base_col = gradient::sample(&body_stops, gt);
                canvas.blend_pixel(px, py, base_col, cov_body);

                // Thinking diagonal shimmer band clipped to teardrop.
                if p.state == BuddyState::Thinking && !p.a11y.reduce_motion {
                    let sx = cp.x - 14.0 - shimmer_x;
                    let sy = cp.y - 14.0;
                    let band_x = sx * sh_cos - sy * sh_sin;
                    if band_x.abs() <= 7.0 {
                        let u = ((band_x + 7.0) / 14.0) as f32;
                        let scol = gradient::sample(&shimmer_stops, u);
                        canvas.blend_pixel(px, py, scol, cov_body);
                    }
                }

                // Specular highlight: 9x6 ellipse rotated -45 deg at (12.5, 12.5).
                let ex = cp.x - 12.5;
                let ey = cp.y - 12.5;
                let rx = ex * sp_cos - ey * sp_sin;
                let ry = ex * sp_sin + ey * sp_cos;
                let ed = ((rx / 4.5).hypot(ry / 3.0) - 1.0) * 3.5 * total_scale;
                let cov_spec = canvas.aa_cov(ed);
                if cov_spec > 0.0 {
                    canvas.blend_pixel(px, py, Rgba::white(0.35), cov_body * cov_spec);
                }
            }

            // Crisp white teardrop outline (1.6pt white @ 0.95).
            let border_half = buddy::BORDER_STROKE_WIDTH * 0.5 * total_scale;
            let cov_border = canvas.aa_cov(d_world.abs() - border_half);
            if cov_border > 0.0 {
                canvas.blend_pixel(px, py, Rgba::white(buddy::BORDER_STROKE_ALPHA), cov_border);
            }
        }
    }

    // 4. Inner glyph centered at (16, 16) in canonical space.
    match p.state {
        BuddyState::Paused | BuddyState::Waiting => {
            let bw = 2.2 * total_scale;
            let bh = 7.0 * total_scale;
            let gap = 2.2 * total_scale;
            let br = 0.8 * total_scale;
            let left = Rect::new(center_canvas.x - gap * 0.5 - bw, center_canvas.y - bh * 0.5, bw, bh);
            let right = Rect::new(center_canvas.x + gap * 0.5, center_canvas.y - bh * 0.5, bw, bh);
            canvas.fill_rounded_rect(left, br, Rgba::WHITE);
            canvas.fill_rounded_rect(right, br, Rgba::WHITE);
        }
        BuddyState::Error => {
            let sw = 1.9 * total_scale;
            canvas.stroke_line(
                Point::new(center_canvas.x, center_canvas.y - 3.6 * total_scale),
                Point::new(center_canvas.x, center_canvas.y + 0.8 * total_scale),
                sw,
                Rgba::WHITE,
            );
            canvas.fill_circle(
                Point::new(center_canvas.x, center_canvas.y + 3.4 * total_scale),
                1.15 * total_scale,
                Rgba::WHITE,
            );
        }
        BuddyState::Done => {
            let sw = 1.75 * total_scale;
            let p0 = Point::new(center_canvas.x - 3.4 * total_scale, center_canvas.y + 0.3 * total_scale);
            let p1 = Point::new(center_canvas.x - 0.8 * total_scale, center_canvas.y + 2.9 * total_scale);
            let p2 = Point::new(center_canvas.x + 3.8 * total_scale, center_canvas.y - 2.6 * total_scale);
            canvas.stroke_line(p0, p1, sw, Rgba::WHITE);
            canvas.stroke_line(p1, p2, sw, Rgba::WHITE);
        }
        _ => {}
    }
}

/// Draw the `LabelPill` capsule: state dot + word + circular Stop button.
pub fn render_label_pill(
    canvas: &mut Canvas,
    layout: PillLayout,
    state: BuddyState,
    text: &str,
    time: f64,
    scheme: ColorScheme,
    a11y: AccessibilitySettings,
) {
    let PillLayout::Label {
        frame,
        dot_center,
        stop_btn,
    } = layout
    else {
        return;
    };
    let pal = palette::resolve(scheme);
    canvas.draw_floating_surface(frame, frame.height * 0.5, scheme, a11y);

    let dot_alpha = if state == BuddyState::Listening {
        (0.55 + 0.45 * (2.0 * PI * time / 1.2).cos()) as f32
    } else {
        1.0
    };
    canvas.fill_circle(dot_center, 3.0, state.dot(scheme).with_alpha(dot_alpha));

    let text_origin = Point::new(dot_center.x + 3.0 + 7.0, frame.y + (frame.height - 11.5) * 0.5);
    canvas.draw_text(text, text_origin, typography::LABEL, pal.ink);

    // Circular stop button with inner 7x7 rounded square.
    let stop_c = Point::new(stop_btn.mid_x(), stop_btn.mid_y());
    canvas.fill_circle(stop_c, 9.0, pal.ink.with_alpha(0.10));
    canvas.fill_rounded_rect(Rect::new(stop_c.x - 3.5, stop_c.y - 3.5, 7.0, 7.0), 1.5, pal.ink);
}

/// Draw the `ConfirmPill` capsule: countdown ring + summary + `"in N s"` + divider + Cancel + Now.
pub fn render_confirm_pill(
    canvas: &mut Canvas,
    layout: PillLayout,
    confirm: &Confirm,
    time: f64,
    scheme: ColorScheme,
    a11y: AccessibilitySettings,
) {
    let PillLayout::Confirm {
        frame,
        ring_center,
        divider_x,
        cancel_btn,
        now_btn,
    } = layout
    else {
        return;
    };
    let pal = palette::resolve(scheme);
    canvas.draw_floating_surface(frame, frame.height * 0.5, scheme, a11y);

    let rem = confirm.remaining(time);
    let secs = confirm.display_seconds(time);
    let frac = if confirm.total > 0.0 { rem / confirm.total } else { 0.0 };

    // 22x22 countdown ring track + hold arc + centered mono digits.
    let track_col = if confirm.is_hovering() {
        pal.hold.with_alpha(0.20)
    } else {
        pal.ink.with_alpha(0.12)
    };
    let ring_r = (Confirm::RING_SIZE - Confirm::RING_STROKE) * 0.5;
    canvas.stroke_circle(ring_center, ring_r, Confirm::RING_STROKE, track_col);
    canvas.stroke_arc_top_cw(ring_center, ring_r, Confirm::RING_STROKE, frac, pal.hold);
    let sec_str = secs.to_string();
    let sec_w = measure_text(&sec_str, typography::MONO_STRONG.size);
    canvas.draw_text(
        &sec_str,
        Point::new(
            ring_center.x - sec_w * 0.5,
            ring_center.y - typography::MONO_STRONG.size * 0.48,
        ),
        typography::MONO_STRONG,
        pal.ink,
    );

    // Summary text (strictly truncated to 240 DIPs) + "in N s" callout.
    let text_y = frame.y + (frame.height - 11.5) * 0.5;
    let summary_x = frame.x + 6.0 + 22.0 + 8.0;
    let fitted_summary = truncate_text_to_width(&confirm.summary, typography::LABEL.size, 240.0);
    canvas.draw_text(
        &fitted_summary,
        Point::new(summary_x, text_y),
        typography::LABEL,
        pal.ink,
    );
    let summary_w = measure_text(&confirm.summary, typography::LABEL.size).min(240.0);
    let in_str = format!("in {secs} s");
    canvas.draw_text(
        &in_str,
        Point::new(summary_x + summary_w + 8.0, text_y),
        typography::CALLOUT,
        pal.ink2,
    );

    // Vertical hairlineStrong divider (0.5 x 18).
    let div_y = frame.y + (frame.height - 18.0) * 0.5;
    canvas.fill_rounded_rect(Rect::new(divider_x, div_y, 0.75, 18.0), 0.2, pal.hairline_strong);

    // Cancel button (filled capsule ink @ 0.07) + Now button (canopy text).
    canvas.fill_rounded_rect(cancel_btn, cancel_btn.height * 0.5, pal.ink.with_alpha(0.07));
    let cancel_tw = measure_text("Cancel", typography::LABEL.size);
    canvas.draw_text(
        "Cancel",
        Point::new(
            cancel_btn.mid_x() - cancel_tw * 0.5,
            cancel_btn.y + (cancel_btn.height - 11.5) * 0.5,
        ),
        typography::LABEL,
        pal.ink,
    );

    let now_tw = measure_text("Now", typography::LABEL.size);
    canvas.draw_text(
        "Now",
        Point::new(
            now_btn.mid_x() - now_tw * 0.5,
            now_btn.y + (now_btn.height - 11.5) * 0.5,
        ),
        typography::LABEL,
        pal.canopy,
    );
}

/// Draw the `SpeechBubble` beside `buddy_center_local` with automatic left-flip.
pub fn render_speech_bubble(
    canvas: &mut Canvas,
    bubble: &Bubble,
    buddy_center_local: Point,
    screen_size: Size,
    time: f64,
    scheme: ColorScheme,
    a11y: AccessibilitySettings,
) {
    let opacity = bubble.opacity(time) as f32;
    if opacity <= 0.005 {
        return;
    }
    let pal = palette::resolve(scheme);
    let shown = bubble.visible_text(time);
    let lines = wrap_text(
        shown,
        typography::BUBBLE.size,
        Bubble::MAX_TEXT_WIDTH,
        Bubble::LINE_LIMIT,
    );
    let max_line_w = lines
        .iter()
        .map(|l| measure_text(l, typography::BUBBLE.size))
        .fold(0.0_f64, f64::max)
        .max(24.0);
    let caret_extra = if bubble.style == BubbleStyle::Transcript {
        4.0
    } else {
        0.0
    };
    let line_h = typography::BUBBLE.size * 1.32;
    let body_w = (max_line_w + caret_extra + 24.0).min(240.0);
    let body_h = (lines.len().max(1) as f64 * line_h + 18.0).min(Bubble::CONTAINER_HEIGHT);
    let layout = Bubble::layout(buddy_center_local, screen_size);
    let dy = bubble.y_offset(time);
    let body_x = if layout.tail_on_left {
        buddy_center_local.x + Bubble::EDGE_GAP
    } else {
        buddy_center_local.x - Bubble::EDGE_GAP - body_w
    };
    let body_rect = Rect::new(body_x, buddy_center_local.y - body_h * 0.5 + dy, body_w, body_h);
    let corner_r = radius::BUBBLE.min(body_h * 0.5);

    let style = FloatingSurfaceStyle::resolve(scheme, a11y);
    for (sc, sr, sy) in style.shadows {
        canvas.draw_rounded_shadow(body_rect, corner_r, sc.scale_alpha(opacity), sr, sy);
    }

    // Fill and stroke unified BubbleShape (body + tail).
    let bounds = Rect::new(
        body_rect.x - Bubble::TAIL_LENGTH - 2.0,
        body_rect.y - 2.0,
        body_rect.width + Bubble::TAIL_LENGTH * 2.0 + 4.0,
        body_rect.height + 4.0,
    );
    let (x0, y0, x1, y1) = canvas.pixel_bounds(bounds, 2.0);
    let fill_col = if style.solid {
        style.fill.scale_alpha(opacity)
    } else {
        match scheme {
            ColorScheme::Light => Rgba::hex(0xFFFFFF, 0.88 * opacity),
            ColorScheme::Dark => Rgba::hex(0x1E2028, 0.90 * opacity),
        }
    };
    let border_col = style.border_color.scale_alpha(opacity);
    let half_b = style.border_width * 0.5;
    for py in y0..y1 {
        let ly = (py as f64 + 0.5) / canvas.scale;
        for px in x0..x1 {
            let lx = (px as f64 + 0.5) / canvas.scale;
            let d = sdf_bubble(Point::new(lx, ly), body_rect, corner_r, layout.tail_on_left);
            let cov_f = canvas.aa_cov(d);
            if cov_f > 0.0 {
                canvas.blend_pixel(px, py, fill_col, cov_f);
            }
            let cov_b = canvas.aa_cov(d.abs() - half_b);
            if cov_b > 0.0 {
                canvas.blend_pixel(px, py, border_col, cov_b);
            }
        }
    }

    let text_col = if bubble.style == BubbleStyle::Transcript {
        pal.ink2.scale_alpha(opacity)
    } else {
        pal.ink.scale_alpha(opacity)
    };
    let mut y = body_rect.y + 9.0;
    let mut last_end_x = body_rect.x + 12.0;
    let mut last_y = y;
    for line in &lines {
        canvas.draw_text(line, Point::new(body_rect.x + 12.0, y), typography::BUBBLE, text_col);
        last_end_x = body_rect.x + 12.0 + measure_text(line, typography::BUBBLE.size);
        last_y = y;
        y += line_h;
    }

    if bubble.caret_visible(time) {
        canvas.fill_rounded_rect(
            Rect::new(last_end_x + 2.0, last_y + 1.0, 1.5, 15.0),
            0.5,
            pal.canopy.scale_alpha(opacity),
        );
    }
}

/// Parse an optional leading step number such as `"#1 Click Search"` or `"1. Click Search"`.
fn parse_step_prefix(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix('#') {
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (1..=2).contains(&digits_len) {
            let num = &rest[..digits_len];
            let after = &rest[digits_len..];
            if after.is_empty() {
                return Some((num, ""));
            }
            if let Some(tail) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(' '))
                .or_else(|| after.strip_prefix(':'))
            {
                return Some((num, tail.trim_start()));
            }
        }
    } else {
        let digits_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (1..=2).contains(&digits_len) {
            let num = &trimmed[..digits_len];
            let after = &trimmed[digits_len..];
            if let Some(tail) = after.strip_prefix('.')
                && (tail.is_empty() || tail.starts_with(char::is_whitespace))
            {
                return Some((num, tail.trim_start()));
            }
        }
    }
    None
}

struct InkPillMetrics {
    width: f64,
    height: f64,
    step_num: Option<String>,
    body: String,
    badge_d: f64,
}

fn measure_ink_pill(txt: &str, style: TypeStyle) -> InkPillMetrics {
    let h = style.size + 12.0;
    if let Some((num, body)) = parse_step_prefix(txt) {
        let badge_d = (style.size + 4.0).max(16.0);
        if body.is_empty() {
            InkPillMetrics {
                width: 6.0 + badge_d + 6.0,
                height: h,
                step_num: Some(num.to_string()),
                body: String::new(),
                badge_d,
            }
        } else {
            let fitted = truncate_text_to_width(body, style.size, 260.0);
            let tw = measure_text(&fitted, style.size).min(260.0);
            InkPillMetrics {
                width: 6.0 + badge_d + 6.0 + tw + 10.0,
                height: h,
                step_num: Some(num.to_string()),
                body: fitted,
                badge_d,
            }
        }
    } else {
        let fitted = truncate_text_to_width(txt, style.size, 280.0);
        let tw = measure_text(&fitted, style.size).min(280.0);
        InkPillMetrics {
            width: tw + 20.0,
            height: h,
            step_num: None,
            body: fitted,
            badge_d: 0.0,
        }
    }
}

/// Anchor a sleek floating pill badge just above the top-left of `anchor` (clamped on screen).
fn anchor_pill_above_top_left(anchor: Rect, w: f64, h: f64, screen_w: f64, screen_h: f64) -> Rect {
    let pad = 6.0;
    let x = anchor.x.clamp(pad, (screen_w - w - pad).max(pad));
    let y = if anchor.y - pad - h >= pad {
        anchor.y - pad - h
    } else {
        (anchor.max_y() + pad).clamp(pad, (screen_h - h - pad).max(pad))
    };
    Rect::new(x, y, w, h)
}

/// Anchor a standalone `InkShape::Label` pill below (or above) `anchor` (clamped on screen).
fn anchor_label_pill(anchor: Rect, w: f64, h: f64, screen_w: f64, screen_h: f64) -> Rect {
    let below = anchor.max_y() + 10.0 + h < screen_h;
    let x = (anchor.mid_x() - w * 0.5).clamp(8.0, (screen_w - w - 8.0).max(8.0));
    let y = if below {
        anchor.max_y() + 10.0
    } else {
        (anchor.min_y() - 10.0 - h).clamp(8.0, (screen_h - h - 8.0).max(8.0))
    };
    Rect::new(x, y, w, h)
}

/// Anchor a standalone `InkShape::Text` pill centered on `anchor` (clamped on screen).
fn anchor_text_pill(anchor: Rect, w: f64, h: f64, screen_w: f64, screen_h: f64) -> Rect {
    let pad = 6.0;
    let x = (anchor.mid_x() - w * 0.5).clamp(pad, (screen_w - w - pad).max(pad));
    let y = (anchor.mid_y() - h * 0.5).clamp(pad, (screen_h - h - pad).max(pad));
    Rect::new(x, y, w, h)
}

fn draw_ink_pill(canvas: &mut Canvas, box_r: Rect, metrics: &InkPillMetrics, style: TypeStyle, accent: Rgba, op: f32) {
    let corner_r = box_r.height * 0.5;
    // Soft elevation shadow so floating Canopy badges stay legible on any desktop backdrop.
    canvas.draw_rounded_shadow(box_r, corner_r, Rgba::black(0.22 * op), 4.0, 2.0);
    // Sleek dark Canopy pill surface with colored accent stroke.
    let fill = Rgba::hex(0x161820, 0.92 * op);
    canvas.fill_rounded_rect(box_r, corner_r, fill);
    canvas.stroke_rounded_rect(box_r, corner_r, 1.25, accent.scale_alpha(0.88));

    let text_y = box_r.y + (box_r.height - style.size) * 0.5 - 0.5;
    if let Some(num) = &metrics.step_num {
        let cx = box_r.x + 6.0 + metrics.badge_d * 0.5;
        let cy = box_r.mid_y();
        let badge_col = palette::CANOPY.light.scale_alpha(op);
        canvas.fill_circle(Point::new(cx, cy), metrics.badge_d * 0.5, badge_col);
        let num_w = measure_text(num, typography::CAPTION.size);
        canvas.draw_text(
            num,
            Point::new(cx - num_w * 0.5, cy - typography::CAPTION.size * 0.48),
            typography::CAPTION,
            Rgba::white(op),
        );
        if !metrics.body.is_empty() {
            canvas.draw_text(
                &metrics.body,
                Point::new(box_r.x + 6.0 + metrics.badge_d + 6.0, text_y),
                style,
                Rgba::white(op),
            );
        }
    } else if !metrics.body.is_empty() {
        canvas.draw_text(
            &metrics.body,
            Point::new(box_r.x + 10.0, text_y),
            style,
            Rgba::white(op),
        );
    }
}

/// Draw `InkLayer` annotations (`circle`, `highlight`, `arrow`, `label`, `text`, `rect`)
/// with 1:1 macOS Canopy visual fidelity (floating label badges, 360° directional
/// arrowheads, and numbered step-prefix badges).
pub fn render_ink_layer(canvas: &mut Canvas, inks: &[Ink], origin: Point, time: f64) {
    let screen_w = canvas.logical_width;
    let screen_h = canvas.logical_height;
    for ink in inks {
        let op = ink.opacity(time) as f32;
        if op <= 0.005 {
            continue;
        }
        let col = ink.color.scale_alpha(op);
        let r = ink.rect.offset_by(-origin.x, -origin.y);
        if ink.shape.respects_clip() {
            if let Some(clips) = &ink.clip {
                let local_clips = clips.iter().map(|c| c.offset_by(-origin.x, -origin.y)).collect();
                canvas.set_clip(Some(local_clips));
            }
        }
        let mut badge_anchor: Option<Rect> = None;
        match ink.shape {
            InkShape::Circle => {
                if (r.width - r.height).abs() <= 1.0 {
                    let rad = (r.width.min(r.height) * 0.5).max(0.5);
                    canvas.stroke_circle(Point::new(r.mid_x(), r.mid_y()), rad, 3.0, col);
                } else {
                    canvas.stroke_ellipse(r, 3.0, col);
                }
                badge_anchor = Some(r);
            }
            InkShape::Highlight => {
                let hr = r.inset_by(-3.0, -3.0);
                canvas.fill_rounded_rect(hr, 6.0, ink.color.with_alpha(0.24 * op));
                canvas.stroke_rounded_rect(hr, 6.0, 2.0, col.scale_alpha(0.85));
                badge_anchor = Some(hr);
            }
            InkShape::Arrow => {
                let start = Point::new(r.x, r.y);
                let end = ink
                    .end
                    .map(|e| e - origin)
                    .unwrap_or_else(|| Point::new(r.max_x(), r.max_y()));
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let len = dx.hypot(dy);
                if len > 0.5 {
                    let angle = dy.atan2(dx);
                    let head_len = (len * 0.35).clamp(10.0, 16.0);
                    let wing_angle = PI / 6.5;
                    let shaft_end = Point::new(
                        end.x - angle.cos() * head_len * 0.65,
                        end.y - angle.sin() * head_len * 0.65,
                    );
                    canvas.stroke_line(start, shaft_end, 3.0, col);
                    let left = Point::new(
                        end.x - (angle - wing_angle).cos() * head_len,
                        end.y - (angle - wing_angle).sin() * head_len,
                    );
                    let right = Point::new(
                        end.x - (angle + wing_angle).cos() * head_len,
                        end.y - (angle + wing_angle).sin() * head_len,
                    );
                    canvas.fill_triangle(end, left, right, col);
                    canvas.stroke_line(end, left, 2.2, col);
                    canvas.stroke_line(end, right, 2.2, col);
                }
                let min_x = start.x.min(end.x);
                let min_y = start.y.min(end.y);
                badge_anchor = Some(Rect::new(
                    min_x,
                    min_y,
                    (start.x.max(end.x) - min_x).max(1.0),
                    (start.y.max(end.y) - min_y).max(1.0),
                ));
            }
            InkShape::Label => {
                if let Some(txt) = &ink.text
                    && !txt.trim().is_empty()
                {
                    let metrics = measure_ink_pill(txt, typography::HEADLINE);
                    let box_r = anchor_label_pill(r, metrics.width, metrics.height, screen_w, screen_h);
                    draw_ink_pill(canvas, box_r, &metrics, typography::HEADLINE, col, op);
                }
            }
            InkShape::Text => {
                if let Some(txt) = &ink.text
                    && !txt.trim().is_empty()
                {
                    let metrics = measure_ink_pill(txt, typography::HEADLINE);
                    let box_r = anchor_text_pill(r, metrics.width, metrics.height, screen_w, screen_h);
                    draw_ink_pill(canvas, box_r, &metrics, typography::HEADLINE, col, op);
                }
            }
            InkShape::Rect => {
                canvas.stroke_dashed_rounded_rect(r, 6.0, 2.5, 6.0, 4.0, col);
                badge_anchor = Some(r);
            }
        }
        canvas.set_clip(None);

        // Optional floating Canopy pill badge anchored just above top-left of shape.
        if let (Some(anchor), Some(txt)) = (badge_anchor, &ink.text)
            && !txt.trim().is_empty()
        {
            let metrics = measure_ink_pill(txt, typography::LABEL);
            let box_r = anchor_pill_above_top_left(anchor, metrics.width, metrics.height, screen_w, screen_h);
            draw_ink_pill(canvas, box_r, &metrics, typography::LABEL, col, op);
        }
    }
}

/// Render the full live overlay onto `canvas` in exact z-order matching `OverlayRootView`:
/// InkLayer -> Trail -> Ripple -> Buddy -> SpeechBubble -> Pill (Confirm or Label).
/// Returns the rendered [`PillLayout`] in global DIPs (if a pill is visible).
pub fn render_overlay_frame(
    canvas: &mut Canvas,
    model: &BuddyModel,
    origin: Point,
    scheme: ColorScheme,
    a11y: AccessibilitySettings,
) -> Option<PillLayout> {
    let pal = palette::resolve(scheme);
    let pose = &model.pose;
    let time = pose.time;
    let tip = pose.tip - origin;
    let center = Point::new(tip.x + buddy::TIP_TO_CENTER.0, tip.y + buddy::TIP_TO_CENTER.1);
    let screen_size = Size::new(canvas.logical_width, canvas.logical_height);
    let screen_local = Rect::new(0.0, 0.0, canvas.logical_width, canvas.logical_height);
    let screen_global = Rect::new(origin.x, origin.y, canvas.logical_width, canvas.logical_height);
    let owns_tip = screen_local.contains_half_open(tip);
    let on_screen = owns_tip || screen_local.inset_by(-28.0, -28.0).contains(tip);

    // 1. Legacy Ink layer.
    if !model.ink.is_empty() {
        render_ink_layer(canvas, &model.ink, origin, time);
    }

    // 2. Flight trail dots (newest first).
    if !pose.trail.is_empty() && !a11y.reduce_motion {
        for dot in &pose.trail {
            let p = dot.point - origin;
            canvas.fill_circle(p, dot.size * 0.5, pal.canopy.with_alpha(dot.alpha as f32));
        }
    }

    // 3. Click landing ripple.
    if let Some(rip) = model.ripple {
        let (scale, op) = rip.params(time);
        if op > 0.005 {
            canvas.stroke_circle(
                rip.point - origin,
                Ripple::BASE_DIAMETER * 0.5 * scale,
                Ripple::STROKE_WIDTH,
                pal.canopy.with_alpha(op as f32),
            );
        }
    }

    if !model.visible || !on_screen {
        return None;
    }

    // 4. Companion Buddy body.
    render_buddy(
        canvas,
        BuddyDrawParams {
            box_origin: Point::new(tip.x - buddy::TIP.0 + pose.shake, tip.y - buddy::TIP.1),
            state: model.state,
            mic_level: model.mic_level,
            time,
            breath: pose.breath,
            burst_elapsed: model.burst_start.map(|b| time - b),
            scale: pose.scale,
            tilt_deg: pose.tilt,
            scheme,
            a11y,
        },
    );

    // 5. Speech / transcript bubble & 6. Active pill: rendered strictly on the
    // single monitor owning `tip` so multi-monitor boundaries never duplicate UI.
    if !owns_tip {
        return None;
    }
    if let Some(b) = &model.bubble {
        render_speech_bubble(canvas, b, center, screen_size, time, scheme, a11y);
    }

    let layout = model.pill_layout_with(screen_global, measure_text);
    if let Some(global_layout) = layout {
        let local_layout = offset_pill_layout(global_layout, -origin.x, -origin.y);
        if let Some(c) = &model.confirm {
            render_confirm_pill(canvas, local_layout, c, time, scheme, a11y);
        } else {
            render_label_pill(canvas, local_layout, model.state, &model.label_text, time, scheme, a11y);
        }
    }
    layout
}

fn offset_pill_layout(layout: PillLayout, dx: f64, dy: f64) -> PillLayout {
    match layout {
        PillLayout::Confirm {
            frame,
            ring_center,
            divider_x,
            cancel_btn,
            now_btn,
        } => PillLayout::Confirm {
            frame: frame.offset_by(dx, dy),
            ring_center: ring_center.offset(dx, dy),
            divider_x: divider_x + dx,
            cancel_btn: cancel_btn.offset_by(dx, dy),
            now_btn: now_btn.offset_by(dx, dy),
        },
        PillLayout::Label {
            frame,
            dot_center,
            stop_btn,
        } => PillLayout::Label {
            frame: frame.offset_by(dx, dy),
            dot_center: dot_center.offset(dx, dy),
            stop_btn: stop_btn.offset_by(dx, dy),
        },
    }
}

// ---------------------------------------------------------------------------
// `--shot overlay` / `overlay-demo` Showcases (Light & Dark)
// ---------------------------------------------------------------------------

/// Render the `DemoStageView` backdrop (Altitude sky gradient + light Directory search card).
pub fn render_demo_stage_backdrop(canvas: &mut Canvas, query: &str, result: &str) {
    let stage = Rect::new(0.0, 0.0, canvas.logical_width, canvas.logical_height);
    canvas.fill_vertical_gradient(stage, &gradient::ALTITUDE);

    let card_w = 360.0;
    let card_h = 190.0;
    let card = Rect::new(
        (canvas.logical_width - card_w) * 0.5 - 60.0,
        (canvas.logical_height - card_h) * 0.5 - 20.0,
        card_w,
        card_h,
    );
    canvas.draw_rounded_shadow(card, radius::WINDOW, Rgba::black(0.18), 20.0, 12.0);
    canvas.fill_rounded_rect(card, radius::WINDOW, Rgba::WHITE);

    // Window dots.
    let dot_y = card.y + 21.5;
    for (i, hex) in [0xFF5F57u32, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
        canvas.fill_circle(
            Point::new(card.x + 21.5 + i as f64 * 17.0, dot_y),
            5.5,
            Rgba::hex(hex, 1.0),
        );
    }

    let ink = Rgba::hex(0x15171C, 1.0);
    let ink2 = Rgba::hex(0x5A606C, 1.0);
    canvas.draw_text(
        "Directory",
        Point::new(card.x + 16.0, card.y + 40.0),
        typography::TITLE,
        ink,
    );

    // Search input field + Search button.
    let field = Rect::new(card.x + 16.0, card.y + 68.0, 220.0, 26.0);
    canvas.fill_rounded_rect(field, 7.0, Rgba::WHITE);
    let field_border = if query.is_empty() {
        Rgba::black(0.12)
    } else {
        Rgba::black(0.35)
    };
    canvas.stroke_rounded_rect(field, 7.0, if query.is_empty() { 0.75 } else { 1.5 }, field_border);
    let display_q = if query.is_empty() { "Search" } else { query };
    let q_col = if query.is_empty() {
        Rgba::hex(0x8C919C, 1.0)
    } else {
        ink
    };
    canvas.draw_text(
        display_q,
        Point::new(field.x + 10.0, field.y + 6.5),
        typography::BODY,
        q_col,
    );

    let btn = Rect::new(field.max_x() + 8.0, field.y, 70.0, 26.0);
    canvas.fill_rounded_rect(btn, 7.0, Rgba::hex(0xF2F3F5, 1.0));
    canvas.stroke_rounded_rect(btn, 7.0, 0.75, Rgba::black(0.12));
    let bw = measure_text("Search", typography::HEADLINE.size);
    canvas.draw_text(
        "Search",
        Point::new(btn.mid_x() - bw * 0.5, btn.y + 6.5),
        typography::HEADLINE,
        ink,
    );

    canvas.draw_text(
        result,
        Point::new(card.x + 16.0, card.y + 108.0),
        typography::MONO,
        ink2,
    );
}

/// Render the 7-state Companion Buddy strip (`BuddySheetView`), `1162 x 204` DIPs.
pub fn render_buddy_sheet(scheme: ColorScheme, a11y: AccessibilitySettings, time: f64, scale: f64) -> Canvas {
    let pal = palette::resolve(scheme);
    let items: [(BuddyState, &str, &str, &str); 7] = [
        (BuddyState::Idle, "Idle", "Idle", "Follows your cursor"),
        (
            BuddyState::Listening,
            "Listening",
            "Listening",
            "Rings follow your voice",
        ),
        (BuddyState::Thinking, "Thinking", "Thinking", "A light shimmer"),
        (BuddyState::Working, "Working", "Working", "Flies, leaves a trail"),
        (BuddyState::Paused, "Paused", "Paused", "Amber and still"),
        (
            BuddyState::Error,
            "Can't find Search",
            "Error",
            "One shake, plain words",
        ),
        (BuddyState::Done, "Done", "Done", "Landed, verified"),
    ];
    let card_w = 162.0;
    let gap = 12.0;
    let pad = 16.0;
    let total_w = (pad * 2.0 + items.len() as f64 * card_w + (items.len() - 1) as f64 * gap).round() as u32;
    let total_h = 204u32;
    let mut canvas = Canvas::new(total_w, total_h, scale);
    canvas.fill_solid(pal.surface_sunken);

    for (idx, (state, pill_text, heading, subtitle)) in items.into_iter().enumerate() {
        let cx = pad + idx as f64 * (card_w + gap);
        let card = Rect::new(cx, pad, card_w, 172.0);
        canvas.fill_rounded_rect(card, radius::CARD, pal.surface);
        canvas.stroke_rounded_rect(card, radius::CARD, 0.75, pal.hairline);

        let stage = Rect::new(card.x + 1.0, card.y + 1.0, card.width - 2.0, 118.0);
        canvas.fill_rounded_rect(stage, radius::CARD - 1.0, pal.surface_sunken);

        let buddy_scale = 1.6;
        let box_w = buddy::SIZE * buddy_scale;
        let box_origin = Point::new(stage.mid_x() - box_w * 0.5, stage.y + 18.0);
        render_buddy(
            &mut canvas,
            BuddyDrawParams {
                box_origin,
                state,
                mic_level: 0.65,
                time,
                breath: 0.0,
                burst_elapsed: (state == BuddyState::Done).then_some(0.22),
                scale: buddy_scale,
                tilt_deg: 0.0,
                scheme,
                a11y,
            },
        );

        if state != BuddyState::Idle {
            let text_w = measure_text(pill_text, typography::LABEL.size);
            let pw = (10.0 + 6.0 + 7.0 + text_w + 7.0 + 18.0 + 4.0).min(card_w - 8.0);
            let ph = 26.0;
            let frame = Rect::new(stage.mid_x() - pw * 0.5, stage.y + 82.0, pw, ph);
            let layout = PillLayout::Label {
                frame,
                dot_center: Point::new(frame.x + 13.0, frame.mid_y()),
                stop_btn: Rect::new(frame.max_x() - 22.0, frame.y + 4.0, 18.0, 18.0),
            };
            render_label_pill(&mut canvas, layout, state, pill_text, time, scheme, a11y);
        }

        canvas.draw_text(
            heading,
            Point::new(card.x + 10.0, card.y + 128.0),
            typography::HEADLINE,
            pal.ink,
        );
        canvas.draw_text(
            subtitle,
            Point::new(card.x + 10.0, card.y + 146.0),
            typography::CAPTION,
            pal.ink2,
        );
    }
    canvas
}

/// Render a full `--shot overlay` / `overlay-demo` composite showcase in Light or Dark:
/// - Top row: all 7 visible Buddy states (`BuddySheetView`)
/// - Bottom-left stage: Altitude backdrop + Bezier flight with 12 trail dots + click ripple + Speech Bubble
/// - Bottom-right stage: Altitude backdrop + Buddy parked on Search button + active Confirmation Pill
pub fn render_overlay_showcase(scheme: ColorScheme, a11y: AccessibilitySettings, scale: f64) -> Canvas {
    let pal = palette::resolve(scheme);
    let sheet = render_buddy_sheet(scheme, a11y, 0.35, scale);
    let stage_w = ((sheet.logical_width - 44.0) * 0.5).floor() as u32;
    let stage_h = 320u32;
    let pad = 16.0;
    let gap = 12.0;
    let total_w = sheet.logical_width.round() as u32;
    let total_h = (sheet.logical_height + gap + stage_h as f64 + pad).round() as u32;

    let mut out = Canvas::new(total_w, total_h, scale);
    out.fill_solid(pal.surface_sunken);
    out.blit(&sheet, 0.0, 0.0);

    // Bottom-left stage: mid-flight trail + landing ripple + speech bubble.
    let mut left_stage = Canvas::new(stage_w, stage_h, scale);
    render_demo_stage_backdrop(&mut left_stage, "Jev", "Results for Jev");
    let mut m_left = BuddyModel::new(Point::new(70.0, 220.0), 0.0);
    m_left.follow_pointer = false;
    m_left.set_label("Working", Some("Typing in Search"), 0.1);
    m_left.click_ripple(Point::new(172.0, 128.0), 0.35);
    m_left.fly(Point::new(280.0, 132.0), 0.20);
    // Advance mid-flight so all 12 trail dots and tilt are visible.
    m_left.advance(Point::new(70.0, 220.0), 0.52);
    m_left.say("Found Jev. One result.", 0.0);
    render_overlay_frame(&mut left_stage, &m_left, Point::ZERO, scheme, a11y);

    // Bottom-right stage: Confirmation Pill over Search button target.
    let mut right_stage = Canvas::new(stage_w, stage_h, scale);
    render_demo_stage_backdrop(&mut right_stage, "Jev", "No search yet");
    let mut m_right = BuddyModel::new(Point::new(286.0, 108.0), 0.0);
    m_right.follow_pointer = false;
    m_right.pose.tip = Point::new(304.0, 128.0);
    m_right.request_confirm("demo-1", "Press Search", 5.0, 0.0);
    m_right.advance(Point::new(304.0, 128.0), 1.8);
    render_overlay_frame(&mut right_stage, &m_right, Point::ZERO, scheme, a11y);

    let row_y = sheet.logical_height + gap * 0.5;
    let right_x = total_w as f64 - pad - stage_w as f64;
    out.blit(&left_stage, pad, row_y);
    out.blit(&right_stage, right_x, row_y);
    out.stroke_rounded_rect(
        Rect::new(pad, row_y, stage_w as f64, stage_h as f64),
        radius::CARD,
        1.0,
        pal.hairline,
    );
    out.stroke_rounded_rect(
        Rect::new(right_x, row_y, stage_w as f64, stage_h as f64),
        radius::CARD,
        1.0,
        pal.hairline,
    );
    out
}

// ---------------------------------------------------------------------------
// Minimal Pure-Rust PNG Encoder (Zero External Crates)
// ---------------------------------------------------------------------------

/// Encode `canvas` as a spec-compliant 8-bit RGBA PNG byte vector using
/// uncompressed RFC 1951 DEFLATE stored blocks inside an RFC 1950 zlib stream.
pub fn encode_png(canvas: &Canvas) -> Vec<u8> {
    let straight = canvas.to_straight_rgba();
    let row_bytes = (canvas.width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (canvas.height as usize));
    for y in 0..(canvas.height as usize) {
        raw.push(0u8); // Filter type 0 (None)
        let start = y * row_bytes;
        raw.extend_from_slice(&straight[start..start + row_bytes]);
    }
    let idat = zlib_stored(&raw);

    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&canvas.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&canvas.height.to_be_bytes());
    ihdr[8] = 8; // Bit depth
    ihdr[9] = 6; // Color type: RGBA
    ihdr[10] = 0; // Compression
    ihdr[11] = 0; // Filter
    ihdr[12] = 0; // Interlace
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"IDAT", &idat);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

/// Encode and write `canvas` as a PNG file to `path`.
pub fn write_png(canvas: &Canvas, path: &Path) -> io::Result<()> {
    std::fs::write(path, encode_png(canvas))
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_two(&chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65_535;
    let block_count = data.len().div_ceil(MAX_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + data.len() + block_count * 5 + 4);
    // RFC 1950 header: CMF=0x78 (DEFLATE, 32K window), FLG=0x01 (FCHECK makes 0x7801 % 31 == 0).
    out.push(0x78);
    out.push(0x01);

    if data.is_empty() {
        out.push(0x01); // BFINAL=1, BTYPE=00
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut offset = 0;
        while offset < data.len() {
            let end = (offset + MAX_BLOCK).min(data.len());
            let is_final = end == data.len();
            let len = (end - offset) as u16;
            out.push(if is_final { 0x01 } else { 0x00 });
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(&data[offset..end]);
            offset = end;
        }
    }

    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

/// IEEE 802.3 CRC-32 over two contiguous slices (`chunk_type` + `data`).
pub fn crc32_two(head: &[u8], body: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in head.iter().chain(body.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

// ---------------------------------------------------------------------------
// Dirty-Rect Geometry, Visual Signature & Performance / HiDPI Helpers
// ---------------------------------------------------------------------------

/// Default safety padding (logical DIPs) applied around dirty-rect unions so
/// anti-aliased fringes and sub-pixel rounding never leave ghost trails.
pub const DIRTY_RECT_PAD: f64 = 4.0;

fn union_rect_raw(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.max_x().max(b.max_x());
    let y1 = a.max_y().max(b.max_y());
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

fn include_dirty(acc: &mut Option<Rect>, r: Rect) {
    if r.width <= 0.0 || r.height <= 0.0 {
        return;
    }
    *acc = Some(match *acc {
        Some(prev) => union_rect_raw(prev, r),
        None => r,
    });
}

fn clamp_rect_to_size(r: Rect, size: Size) -> Option<Rect> {
    let x0 = r.x.clamp(0.0, size.width);
    let y0 = r.y.clamp(0.0, size.height);
    let x1 = r.max_x().clamp(0.0, size.width);
    let y1 = r.max_y().clamp(0.0, size.height);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

/// Union `prev` and `next` dirty rects and expand by `pad` logical DIPs on all sides.
pub fn union_dirty_rects(prev: Option<Rect>, next: Option<Rect>, pad: f64) -> Option<Rect> {
    let merged = match (prev, next) {
        (Some(a), Some(b)) => Some(union_rect_raw(a, b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }?;
    Some(merged.inset_by(-pad.max(0.0), -pad.max(0.0)))
}

/// Compute the conservative monitor-local logical bounding rectangle covering
/// every pixel that [`render_overlay_frame`] can draw for `model` on the monitor
/// at `(monitor_origin, monitor_size)`. Returns `None` when nothing intersects
/// this monitor.
pub fn compute_dirty_rect(model: &BuddyModel, monitor_origin: Point, monitor_size: Size) -> Option<Rect> {
    if monitor_size.width <= 0.0 || monitor_size.height <= 0.0 {
        return None;
    }
    let pose = &model.pose;
    let time = pose.time;
    let tip = pose.tip - monitor_origin;
    let center = Point::new(tip.x + buddy::TIP_TO_CENTER.0, tip.y + buddy::TIP_TO_CENTER.1);
    let screen_local = Rect::new(0.0, 0.0, monitor_size.width, monitor_size.height);
    let screen_global = Rect::new(
        monitor_origin.x,
        monitor_origin.y,
        monitor_size.width,
        monitor_size.height,
    );
    let owns_tip = screen_local.contains_half_open(tip);
    let on_screen = owns_tip || screen_local.inset_by(-28.0, -28.0).contains(tip);

    let mut acc: Option<Rect> = None;

    // 1. Legacy Ink layer.
    for ink in &model.ink {
        if ink.opacity(time) <= 0.005 {
            continue;
        }
        let r = ink.rect.offset_by(-monitor_origin.x, -monitor_origin.y);
        let mut badge_anchor: Option<Rect> = None;
        let bounds = match ink.shape {
            InkShape::Circle => {
                badge_anchor = Some(r);
                r.inset_by(-6.0, -6.0)
            }
            InkShape::Highlight => {
                let hr = r.inset_by(-3.0, -3.0);
                badge_anchor = Some(hr);
                hr.inset_by(-5.0, -5.0)
            }
            InkShape::Arrow => {
                let a = Point::new(r.x, r.y);
                let b = ink
                    .end
                    .map(|e| e - monitor_origin)
                    .unwrap_or_else(|| Point::new(r.max_x(), r.max_y()));
                let min_x = a.x.min(b.x);
                let min_y = a.y.min(b.y);
                let max_x = a.x.max(b.x);
                let max_y = a.y.max(b.y);
                let arrow_rect = Rect::new(min_x, min_y, (max_x - min_x).max(1.0), (max_y - min_y).max(1.0));
                badge_anchor = Some(arrow_rect);
                arrow_rect.inset_by(-22.0, -22.0)
            }
            InkShape::Label => {
                if let Some(txt) = &ink.text
                    && !txt.trim().is_empty()
                {
                    let metrics = measure_ink_pill(txt, typography::HEADLINE);
                    let box_r = anchor_label_pill(
                        r,
                        metrics.width,
                        metrics.height,
                        monitor_size.width,
                        monitor_size.height,
                    );
                    box_r.inset_by(-14.0, -14.0)
                } else {
                    Rect::ZERO
                }
            }
            InkShape::Text => {
                if let Some(txt) = &ink.text
                    && !txt.trim().is_empty()
                {
                    let metrics = measure_ink_pill(txt, typography::HEADLINE);
                    let box_r = anchor_text_pill(
                        r,
                        metrics.width,
                        metrics.height,
                        monitor_size.width,
                        monitor_size.height,
                    );
                    box_r.inset_by(-14.0, -14.0)
                } else {
                    Rect::ZERO
                }
            }
            InkShape::Rect => {
                badge_anchor = Some(r);
                r.inset_by(-6.0, -6.0)
            }
        };
        include_dirty(&mut acc, bounds);
        if let (Some(anchor), Some(txt)) = (badge_anchor, &ink.text)
            && !txt.trim().is_empty()
        {
            let metrics = measure_ink_pill(txt, typography::LABEL);
            let box_r = anchor_pill_above_top_left(
                anchor,
                metrics.width,
                metrics.height,
                monitor_size.width,
                monitor_size.height,
            );
            include_dirty(&mut acc, box_r.inset_by(-14.0, -14.0));
        }
    }

    // 2. Flight trail dots.
    for dot in &pose.trail {
        let p = dot.point - monitor_origin;
        let rad = dot.size * 0.5 + 3.0;
        include_dirty(&mut acc, Rect::new(p.x - rad, p.y - rad, rad * 2.0, rad * 2.0));
    }

    // 3. Click landing ripple.
    if let Some(rip) = model.ripple {
        let (scale, op) = rip.params(time);
        if op > 0.005 {
            let p = rip.point - monitor_origin;
            let rad = Ripple::BASE_DIAMETER * 0.5 * scale + Ripple::STROKE_WIDTH * 0.5 + 3.0;
            include_dirty(&mut acc, Rect::new(p.x - rad, p.y - rad, rad * 2.0, rad * 2.0));
        }
    }

    // 4. Companion Buddy body + glow + listening rings + done burst.
    if model.visible && on_screen {
        let box_origin = Point::new(tip.x - buddy::TIP.0 + pose.shake, tip.y - buddy::TIP.1);
        let total_scale = pose.scale * (1.0 + 0.035 * pose.breath);
        let center_canvas = Point::new(
            box_origin.x + buddy::BODY_CENTER.0 * pose.scale,
            box_origin.y + buddy::BODY_CENTER.1 * pose.scale - 1.5 * pose.breath * pose.scale,
        );
        let (_, glow_r, glow_y) = model.state.glow(ColorScheme::Light);
        let pad = (glow_r * 2.4 + 20.0) * total_scale + 3.0;
        include_dirty(
            &mut acc,
            Rect::new(
                center_canvas.x - pad,
                center_canvas.y - pad,
                pad * 2.0,
                pad * 2.0 + glow_y * total_scale,
            ),
        );

        if model.state == BuddyState::Listening {
            let ring_r = 11.0 * pose.scale * (1.3 + model.mic_level * 1.3).max(1.3) + 1.6 * pose.scale + 3.0;
            include_dirty(
                &mut acc,
                Rect::new(
                    center_canvas.x - ring_r,
                    center_canvas.y - ring_r,
                    ring_r * 2.0,
                    ring_r * 2.0,
                ),
            );
        }

        if let Some(b) = model.burst_start {
            let elapsed = time - b;
            if (0.0..0.6).contains(&elapsed) {
                let br = 11.0 * pose.scale * (0.6 + 1.6 * (elapsed / 0.6)) + 2.0 * pose.scale + 3.0;
                include_dirty(
                    &mut acc,
                    Rect::new(center_canvas.x - br, center_canvas.y - br, br * 2.0, br * 2.0),
                );
            }
        }

        // 5. Speech / transcript bubble (single monitor owning `tip`).
        if owns_tip {
            if let Some(b) = &model.bubble
                && b.opacity(time) > 0.005
            {
                let shown = b.visible_text(time);
                let lines = wrap_text(
                    shown,
                    typography::BUBBLE.size,
                    Bubble::MAX_TEXT_WIDTH,
                    Bubble::LINE_LIMIT,
                );
                let max_line_w = lines
                    .iter()
                    .map(|l| measure_text(l, typography::BUBBLE.size))
                    .fold(0.0_f64, f64::max)
                    .max(24.0);
                let caret_extra = if b.style == BubbleStyle::Transcript { 4.0 } else { 0.0 };
                let line_h = typography::BUBBLE.size * 1.32;
                let body_w = (max_line_w + caret_extra + 24.0).min(240.0);
                let body_h = (lines.len().max(1) as f64 * line_h + 18.0).min(Bubble::CONTAINER_HEIGHT);
                let layout = Bubble::layout(center, monitor_size);
                let dy = b.y_offset(time);
                let body_x = if layout.tail_on_left {
                    center.x + Bubble::EDGE_GAP
                } else {
                    center.x - Bubble::EDGE_GAP - body_w
                };
                let body_rect = Rect::new(body_x, center.y - body_h * 0.5 + dy, body_w, body_h);
                // Covers Bubble tail (8 DIP) and FloatingSurface shadow (blur 9 * 2.2 + 2 + y_off 6).
                include_dirty(
                    &mut acc,
                    Rect::new(
                        body_rect.x - 24.0,
                        body_rect.y - 24.0,
                        body_rect.width + 48.0,
                        body_rect.height + 54.0,
                    ),
                );
            }

            // 6. Active pill (Confirm or Label) + FloatingSurface shadow.
            if let Some(global_layout) = model.pill_layout_with(screen_global, measure_text) {
                let local_frame = global_layout.frame().offset_by(-monitor_origin.x, -monitor_origin.y);
                include_dirty(
                    &mut acc,
                    Rect::new(
                        local_frame.x - 24.0,
                        local_frame.y - 24.0,
                        local_frame.width + 48.0,
                        local_frame.height + 54.0,
                    ),
                );
            }
        }
    }

    acc.and_then(|r| clamp_rect_to_size(r, monitor_size))
}

struct Fnv64(u64);

impl Fnv64 {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    #[inline]
    fn write_u8(&mut self, b: u8) {
        self.0 ^= b as u64;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }

    #[inline]
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u8(b);
        }
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_i64(&mut self, v: i64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_q(&mut self, v: f64, scale: f64) {
        let q = if v.is_finite() {
            (v * scale).round() as i64
        } else {
            i64::MIN
        };
        self.write_i64(q);
    }

    #[inline]
    fn write_str(&mut self, s: &str) {
        self.write_u64(s.len() as u64);
        self.write_bytes(s.as_bytes());
    }
}

/// Deterministic 64-bit visual fingerprint of everything [`render_overlay_frame`]
/// draws for `(model, scheme, a11y)`.
///
/// When two consecutive ticks produce the same signature, zero pixels would
/// change so rasterization and `UpdateLayeredWindow` can be skipped completely.
pub fn visual_signature(model: &BuddyModel, scheme: ColorScheme, a11y: AccessibilitySettings) -> u64 {
    let mut h = Fnv64::new();
    let time = model.pose.time;

    h.write_u8(match scheme {
        ColorScheme::Light => 0,
        ColorScheme::Dark => 1,
    });
    h.write_u8(
        (a11y.reduce_motion as u8)
            | ((a11y.reduce_transparency as u8) << 1)
            | ((a11y.increase_contrast as u8) << 2)
            | ((a11y.force_solid as u8) << 3)
            | ((model.visible as u8) << 4),
    );

    // 1. Legacy Ink layer.
    h.write_u64(model.ink.len() as u64);
    for ink in &model.ink {
        let op = ink.opacity(time);
        if op <= 0.005 {
            continue;
        }
        h.write_u64(ink.id);
        h.write_u8(ink.shape as u8);
        h.write_q(ink.rect.x, 32.0);
        h.write_q(ink.rect.y, 32.0);
        h.write_q(ink.rect.width, 32.0);
        h.write_q(ink.rect.height, 32.0);
        h.write_u8(ink.color.r);
        h.write_u8(ink.color.g);
        h.write_u8(ink.color.b);
        h.write_q(ink.color.a as f64, 255.0);
        h.write_q(op, 255.0);
        if let Some(end) = ink.end {
            h.write_u8(1);
            h.write_q(end.x, 32.0);
            h.write_q(end.y, 32.0);
        } else {
            h.write_u8(0);
        }
        if let Some(txt) = &ink.text {
            h.write_u8(1);
            h.write_str(txt);
        } else {
            h.write_u8(0);
        }
        if let Some(clips) = &ink.clip {
            h.write_u64(clips.len() as u64);
            for c in clips {
                h.write_q(c.x, 16.0);
                h.write_q(c.y, 16.0);
                h.write_q(c.width, 16.0);
                h.write_q(c.height, 16.0);
            }
        } else {
            h.write_u64(0);
        }
    }

    // 2. Trail dots (only rendered when !reduce_motion).
    if !a11y.reduce_motion {
        h.write_u64(model.pose.trail.len() as u64);
        for dot in &model.pose.trail {
            h.write_q(dot.point.x, 32.0);
            h.write_q(dot.point.y, 32.0);
            h.write_q(dot.size, 32.0);
            h.write_q(dot.alpha, 255.0);
        }
    }

    // 3. Click landing ripple.
    if let Some(rip) = model.ripple {
        let (scale, op) = rip.params(time);
        if op > 0.005 {
            h.write_u8(1);
            h.write_q(rip.point.x, 32.0);
            h.write_q(rip.point.y, 32.0);
            h.write_q(scale, 128.0);
            h.write_q(op, 255.0);
        } else {
            h.write_u8(0);
        }
    } else {
        h.write_u8(0);
    }

    // 4-6. Buddy, Bubble, Pill (only affect pixels when `model.visible`).
    if model.visible {
        h.write_u8(model.state as u8);
        h.write_str(&model.label_text);
        h.write_q(model.pose.tip.x, 64.0);
        h.write_q(model.pose.tip.y, 64.0);
        h.write_q(model.pose.tilt, 32.0);
        h.write_q(model.pose.scale, 128.0);
        h.write_q(if a11y.reduce_motion { 0.0 } else { model.pose.breath }, 32.0);
        h.write_q(model.pose.shake, 64.0);

        // Thinking diagonal shimmer sweep.
        if model.state == BuddyState::Thinking && !a11y.reduce_motion {
            h.write_q(BuddyModel::shimmer_offset(time), 4.0);
        }

        // Listening mic rings + pulsing label dot.
        if model.state == BuddyState::Listening {
            h.write_q(model.mic_level, 64.0);
            let dot_alpha = 0.55 + 0.45 * (2.0 * PI * time / 1.2).cos();
            h.write_q(dot_alpha, 64.0);
        }

        // Done burst ring.
        if let Some(b) = model.burst_start {
            let elapsed = time - b;
            if (0.0..0.6).contains(&elapsed) {
                h.write_u8(1);
                h.write_q(elapsed, 60.0);
            } else {
                h.write_u8(0);
            }
        } else {
            h.write_u8(0);
        }

        // Speech / transcript bubble.
        if let Some(b) = &model.bubble {
            let op = b.opacity(time);
            if op > 0.005 {
                h.write_u8(1);
                h.write_u8(b.style as u8);
                h.write_u64(b.visible_chars(time) as u64);
                h.write_str(&b.text);
                h.write_q(op, 255.0);
                h.write_u8(b.caret_visible(time) as u8);
            } else {
                h.write_u8(0);
            }
        } else {
            h.write_u8(0);
        }

        // Confirmation countdown pill.
        if let Some(c) = &model.confirm {
            h.write_u8(1);
            h.write_str(&c.id);
            h.write_str(&c.summary);
            h.write_u8(c.is_hovering() as u8);
            h.write_u64(c.display_seconds(time));
            let frac = if c.total > 0.0 {
                c.remaining(time) / c.total
            } else {
                0.0
            };
            h.write_q(frac, 360.0);
        } else {
            h.write_u8(0);
        }
    }

    h.0
}

/// True when `model` has an active time-driven visual animation (flight, shimmer,
/// listening rings/pulse, burst, ripple, error shake, bubble typing/fade/caret,
/// un-hovered confirm countdown, or fading ink).
pub fn is_overlay_animating(model: &BuddyModel, a11y: AccessibilitySettings) -> bool {
    let time = model.pose.time;
    if model.flight().is_some() || !model.pose.trail.is_empty() {
        return true;
    }
    if let Some(rip) = model.ripple
        && rip.params(time).1 > 0.005
    {
        return true;
    }
    if model
        .ink
        .iter()
        .any(|i| i.fade > 0.0 && time >= i.until - i.fade && time <= i.until)
    {
        return true;
    }
    if !model.visible {
        return false;
    }
    if model.state == BuddyState::Thinking && !a11y.reduce_motion {
        return true;
    }
    if model.state == BuddyState::Listening {
        return true;
    }
    if let Some(b) = model.burst_start
        && (0.0..0.6).contains(&(time - b))
    {
        return true;
    }
    if model.pose.shake.abs() > 1e-4 {
        return true;
    }
    if let Some(b) = &model.bubble {
        if b.style == BubbleStyle::Transcript {
            return true;
        }
        let elapsed = time - b.start;
        if elapsed < b.typed_duration() || time >= b.fade_start() {
            return true;
        }
    }
    if let Some(c) = &model.confirm
        && !c.is_hovering()
        && c.remaining(time) > 0.0
    {
        return true;
    }
    false
}

/// Runtime performance telemetry snapshot for the 60 Hz overlay renderer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverlayPerfSnapshot {
    pub frames_rendered: u64,
    pub frames_skipped_idle: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

/// Runtime paint telemetry snapshot for a native `WindowHost`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowPaintSnapshot {
    pub paint_count: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
}

const PERF_RING_CAP: usize = 1024;

/// Fixed-memory rolling latency tracker for overlay ticks and window paints.
#[derive(Debug, Clone)]
pub struct LatencyTracker {
    rendered: u64,
    skipped_idle: u64,
    max_us: u64,
    samples: Vec<u64>,
    write_idx: usize,
}

impl Default for LatencyTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyTracker {
    pub fn new() -> Self {
        Self {
            rendered: 0,
            skipped_idle: 0,
            max_us: 0,
            samples: Vec::with_capacity(64),
            write_idx: 0,
        }
    }

    pub fn record_rendered(&mut self, duration_us: u64) {
        self.rendered = self.rendered.saturating_add(1);
        self.max_us = self.max_us.max(duration_us);
        if self.samples.len() < PERF_RING_CAP {
            self.samples.push(duration_us);
        } else {
            self.samples[self.write_idx] = duration_us;
            self.write_idx = (self.write_idx + 1) % PERF_RING_CAP;
        }
    }

    pub fn record_skipped_idle(&mut self) {
        self.skipped_idle = self.skipped_idle.saturating_add(1);
    }

    fn percentiles(&self) -> (u64, u64, u64) {
        if self.samples.is_empty() {
            return (0, 0, 0);
        }
        let mut sorted = self.samples.clone();
        sorted.sort_unstable();
        let n = sorted.len();
        let at = |pct: usize| -> u64 {
            let rank = (n * pct).div_ceil(100).saturating_sub(1).min(n - 1);
            sorted[rank]
        };
        (at(50), at(95), at(99))
    }

    pub fn overlay_snapshot(&self) -> OverlayPerfSnapshot {
        let (p50_us, p95_us, p99_us) = self.percentiles();
        OverlayPerfSnapshot {
            frames_rendered: self.rendered,
            frames_skipped_idle: self.skipped_idle,
            p50_us,
            p95_us,
            p99_us,
            max_us: self.max_us,
        }
    }

    pub fn paint_snapshot(&self) -> WindowPaintSnapshot {
        let (p50_us, p95_us, _) = self.percentiles();
        WindowPaintSnapshot {
            paint_count: self.rendered,
            p50_us,
            p95_us,
            max_us: self.max_us,
        }
    }
}

/// Computed Direct2D / GDI HiDPI presentation geometry for a native window host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HidpiPresentation {
    /// Physical render target width in device pixels (`>= 1`).
    pub target_width_px: u32,
    /// Physical render target height in device pixels (`>= 1`).
    pub target_height_px: u32,
    /// Render target DPI (`96.0 * window_dpi_scale`).
    pub target_dpi: f32,
    /// Destination width in logical DIPs (`target_width_px / window_dpi_scale`).
    pub dest_width_dip: f32,
    /// Destination height in logical DIPs (`target_height_px / window_dpi_scale`).
    pub dest_height_dip: f32,
    /// True when canvas pixel size differs from physical client size (use linear/halftone).
    pub needs_scaling: bool,
}

/// Compute exact HiDPI target pixel dimensions, DPI, logical destination rect,
/// and interpolation mode for presenting a `canvas` into a physical client rect.
///
/// Guarantees every painted control aligns 1:1 with `lparam_point_dip` mouse
/// coordinates across 100%, 125%, 150%, 175%, 200%, and 250% Windows DPI.
pub fn compute_hidpi_presentation(
    canvas_w_px: u32,
    canvas_h_px: u32,
    client_w_px: u32,
    client_h_px: u32,
    window_dpi_scale: f32,
) -> HidpiPresentation {
    let scale = if window_dpi_scale.is_finite() && window_dpi_scale > 0.25 {
        window_dpi_scale
    } else {
        1.0
    };
    let target_width_px = if client_w_px > 0 {
        client_w_px
    } else {
        canvas_w_px.max(1)
    };
    let target_height_px = if client_h_px > 0 {
        client_h_px
    } else {
        canvas_h_px.max(1)
    };
    HidpiPresentation {
        target_width_px,
        target_height_px,
        target_dpi: 96.0 * scale,
        dest_width_dip: target_width_px as f32 / scale,
        dest_height_dip: target_height_px as f32 / scale,
        needs_scaling: canvas_w_px != target_width_px || canvas_h_px != target_height_px,
    }
}

/// Map a physical client pixel `(px, py)` into logical DIPs using the exact
/// inverse of [`compute_hidpi_presentation`] (matching `lparam_point_dip`).
pub fn physical_client_to_dip(px: f32, py: f32, window_dpi_scale: f32) -> (f32, f32) {
    let scale = if window_dpi_scale.is_finite() && window_dpi_scale > 0.25 {
        window_dpi_scale
    } else {
        1.0
    };
    (px / scale, py / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(canvas: &Canvas, lx: u32, ly: u32) -> u8 {
        let idx = ((ly as usize) * (canvas.width as usize) + (lx as usize)) * 4 + 3;
        canvas.pixels[idx]
    }

    fn rgb_at(canvas: &Canvas, lx: u32, ly: u32) -> (u8, u8, u8, u8) {
        let idx = ((ly as usize) * (canvas.width as usize) + (lx as usize)) * 4;
        (
            canvas.pixels[idx],
            canvas.pixels[idx + 1],
            canvas.pixels[idx + 2],
            canvas.pixels[idx + 3],
        )
    }

    #[test]
    fn directional_arrow_renders_360_down_right_and_up_left() {
        // 1. Arrow pointing down-right via fallback rect bottom-right (end == None).
        let mut c_dr = Canvas::new(200, 200, 1.0);
        let arrow_dr = Ink::new(
            InkShape::Arrow,
            Rect::new(30.0, 30.0, 100.0, 100.0),
            palette::CANOPY.light,
            0.0,
            None,
        );
        render_ink_layer(&mut c_dr, &[arrow_dr], Point::ZERO, 0.0);
        // Shaft midpoint (80, 80) and arrowhead tip (130, 130) must be painted.
        assert!(alpha_at(&c_dr, 80, 80) > 180, "down-right arrow shaft must paint");
        assert!(alpha_at(&c_dr, 128, 128) > 180, "down-right arrowhead must paint");
        // Region behind start (15, 15) must remain empty.
        assert_eq!(alpha_at(&c_dr, 15, 15), 0);

        // 2. Arrow pointing up-left via explicit `end`.
        let mut c_ul = Canvas::new(200, 200, 1.0);
        let mut arrow_ul = Ink::new(
            InkShape::Arrow,
            Rect::new(150.0, 150.0, 10.0, 10.0),
            palette::SKY.light,
            0.0,
            None,
        );
        arrow_ul.end = Some(Point::new(50.0, 50.0));
        render_ink_layer(&mut c_ul, &[arrow_ul], Point::ZERO, 0.0);
        // Shaft midpoint (100, 100) and arrowhead near tip (52, 52) must be painted.
        assert!(alpha_at(&c_ul, 100, 100) > 180, "up-left arrow shaft must paint");
        assert!(alpha_at(&c_ul, 52, 52) > 180, "up-left arrowhead must paint");
        // Tip extends into (50, 50) without leaking past it to (35, 35).
        assert_eq!(alpha_at(&c_ul, 35, 35), 0);
    }

    #[test]
    fn rect_with_floating_label_pill_and_numbered_step_badge_render() {
        let mut canvas = Canvas::new(260, 160, 1.0);
        let mut rect_ink = Ink::new(
            InkShape::Rect,
            Rect::new(40.0, 60.0, 140.0, 60.0),
            palette::CANOPY.light,
            0.0,
            None,
        );
        rect_ink.text = Some("Click Submit".to_string());
        render_ink_layer(&mut canvas, &[rect_ink], Point::ZERO, 0.0);

        // Floating pill badge anchored above top-left of rect (y in ~30..54, x >= 40).
        assert!(
            alpha_at(&canvas, 60, 42) > 200,
            "floating label pill above Rect top-left must render opaquely"
        );

        // Numbered step prefix ("#1 " / "1.") draws Canopy orange circle badge beside text.
        let mut step_canvas = Canvas::new(260, 120, 1.0);
        let mut label = Ink::new(
            InkShape::Text,
            Rect::new(20.0, 20.0, 220.0, 60.0),
            palette::SKY.light,
            0.0,
            None,
        );
        label.text = Some("1. Open Settings".to_string());
        render_ink_layer(&mut step_canvas, &[label], Point::ZERO, 0.0);

        let metrics = measure_ink_pill("1. Open Settings", typography::HEADLINE);
        let pill = anchor_text_pill(
            Rect::new(20.0, 20.0, 220.0, 60.0),
            metrics.width,
            metrics.height,
            260.0,
            120.0,
        );
        let badge_cx = (pill.x + 6.0 + metrics.badge_d * 0.5).round() as u32;
        let badge_cy = pill.mid_y().round() as u32;
        // Sample inside the Canopy orange circle (just off-center to avoid white digit stroke).
        let (r, _g, b, a) = rgb_at(&step_canvas, badge_cx + 4, badge_cy);
        assert!(a > 200, "step badge circle must be opaque");
        assert!(r > b + 80, "step badge circle must be Canopy orange, got r={r} b={b}");
    }

    #[test]
    fn measure_text_gives_cjk_wide_advance() {
        let size = 14.0;
        assert!((measure_text("中文", size) - 2.0 * 0.95 * size).abs() < 1e-6);
        assert!((measure_text("あいう", size) - 3.0 * 0.95 * size).abs() < 1e-6);
        assert!((measure_text("한글", size) - 2.0 * 0.95 * size).abs() < 1e-6);
        assert!((measure_text("Ａ", size) - 0.95 * size).abs() < 1e-6);
    }
}
