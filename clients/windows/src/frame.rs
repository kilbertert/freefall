//! Captured pixels to the frame that is sent, pure: D3D11 readback rows to a
//! packed BGRA image, the full-screen crop, the Private-mode composite (only
//! the target's own window captures on black, nothing else), password-field
//! pixel blackout before downscaling/JPEG, multi-monitor & mixed Per-Monitor-V2
//! DPI coordinate mapping, clipboard PNG validation/DIB conversion, downscaling,
//! and the 24-bit BGR rows the JPEG encoder takes.

use freefall_client_core::protocol::{DisplayInfo, Mode};

/// Packed 8-bit BGRA, `width * 4` bytes per row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Limit the longer edge before encoding. A second resize by the model
/// can put its pixel coordinates in a different space than the sent frame
/// (and the brain refuses frames over 16 MP).
pub const MAX_EDGE: u32 = 1920;

/// Scale down until neither edge is over `max_edge` (box filter, aspect kept).
pub fn fit(src: Bgra, max_edge: u32) -> Bgra {
    let edge = max_edge.max(1);
    if src.height <= src.width.max(edge) || src.width == 0 {
        return downscale(src, edge);
    }
    // Fix the height directly. A narrow crop may already be one pixel wide.
    let width = ((src.width as u64 * edge as u64) / src.height as u64).max(1) as u32;
    resize(src, width, edge)
}

/// Whether a captured frame's content size has pixels to read. Windows
/// Graphics Capture sends 0x0 (or negative) sizes while a window is
/// minimized or being resized; such a frame is skipped.
pub fn has_pixels(width: i32, height: i32) -> bool {
    width > 0 && height > 0
}

impl Bgra {
    pub fn black(width: u32, height: u32) -> Bgra {
        let mut data = vec![0u8; width as usize * height as usize * 4];
        for px in data.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Bgra { width, height, data }
    }

    /// Rows of a mapped staging texture (`row_pitch` bytes apart, padded).
    pub fn from_rows(width: u32, height: u32, row_pitch: usize, src: &[u8]) -> Result<Bgra, String> {
        let row = width as usize * 4;
        if row_pitch < row || src.len() < row_pitch * (height as usize).saturating_sub(1) + row {
            return Err("capture: short texture readback".into());
        }
        let mut data = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            data.extend_from_slice(&src[y * row_pitch..y * row_pitch + row]);
        }
        Ok(Bgra { width, height, data })
    }

    fn px(&self, x: u32, y: u32) -> &[u8] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        &self.data[i..i + 4]
    }
}

fn clamp_rect(r: [f64; 4], w: u32, h: u32) -> Option<[u32; 4]> {
    let x0 = r[0].floor().max(0.0) as i64;
    let y0 = r[1].floor().max(0.0) as i64;
    let x1 = ((r[0] + r[2]).ceil() as i64).min(w as i64);
    let y1 = ((r[1] + r[3]).ceil() as i64).min(h as i64);
    (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

/// The part of `src` (whose top-left pixel is at global `origin`) inside
/// `region` (global pixels).
pub fn crop(src: &Bgra, origin: [f64; 2], region: [f64; 4]) -> Result<Bgra, String> {
    let local = [region[0] - origin[0], region[1] - origin[1], region[2], region[3]];
    let [x, y, w, h] = clamp_rect(local, src.width, src.height).ok_or("capture: region outside the display")?;
    let mut data = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y..y + h {
        let start = (row as usize * src.width as usize + x as usize) * 4;
        data.extend_from_slice(&src.data[start..start + w as usize * 4]);
    }
    Ok(Bgra {
        width: w,
        height: h,
        data,
    })
}

/// One captured window of the target: its pixels and where they sit
/// (global pixels, top-left), and the parts of it the plan keeps.
pub struct Layer<'a> {
    pub image: &'a Bgra,
    pub origin: [f64; 2],
    pub keep: [f64; 4],
}

/// Private mode: a black frame of `region`, with each layer's own pixels
/// painted inside its `keep` rect, bottom layer first. Pixels from anything
/// but these per-window captures never enter it.
pub fn composite(region: [f64; 4], layers: &[Layer]) -> Bgra {
    let w = region[2].round().max(1.0) as u32;
    let h = region[3].round().max(1.0) as u32;
    let mut out = Bgra::black(w, h);
    for l in layers {
        let local = [l.keep[0] - region[0], l.keep[1] - region[1], l.keep[2], l.keep[3]];
        let Some([x, y, kw, kh]) = clamp_rect(local, w, h) else {
            continue;
        };
        // Find contiguous source columns, then reuse each span across rows.
        let src_x = |ox: u32| region[0] + ox as f64 - l.origin[0];
        let mut ox = x;
        while ox < x + kw {
            let gx = src_x(ox);
            if !(0.0..l.image.width as f64).contains(&gx) {
                ox += 1;
                continue;
            }
            let sx = gx as u32;
            // Usually one run. With fractional origins the global-to-window
            // calculation can repeat or skip a column at a rounding boundary.
            let limit = (x + kw - ox).min(l.image.width - sx);
            let len = (1..limit).find(|&i| src_x(ox + i) as u32 != sx + i).unwrap_or(limit);
            let bytes = len as usize * 4;
            for oy in y..y + kh {
                let gy = region[1] + oy as f64 - l.origin[1];
                if !(0.0..l.image.height as f64).contains(&gy) {
                    continue;
                }
                let s = (gy as usize * l.image.width as usize + sx as usize) * 4;
                let d = (oy as usize * w as usize + ox as usize) * 4;
                let src = &l.image.data[s..s + bytes];
                let dst = &mut out.data[d..d + bytes];
                for (to, from) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    to[..3].copy_from_slice(&from[..3]); // keep the frame opaque
                }
            }
            ox += len;
        }
    }
    out
}

/// Scale down to at most `max_width` wide (box filter), keeping the aspect.
pub fn downscale(src: Bgra, max_width: u32) -> Bgra {
    if src.width <= max_width {
        return src;
    }
    let w = max_width;
    let h = ((src.height as u64 * w as u64) / src.width as u64).max(1) as u32;
    resize(src, w, h)
}

fn resize(src: Bgra, w: u32, h: u32) -> Bgra {
    let mut data = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        let y0 = y as u64 * src.height as u64 / h as u64;
        let y1 = ((y as u64 + 1) * src.height as u64 / h as u64).max(y0 + 1);
        for x in 0..w {
            let x0 = x as u64 * src.width as u64 / w as u64;
            let x1 = ((x as u64 + 1) * src.width as u64 / w as u64).max(x0 + 1);
            let mut acc = [0u64; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = src.px(sx as u32, sy as u32);
                    for c in 0..4 {
                        acc[c] += p[c] as u64;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let i = (y as usize * w as usize + x as usize) * 4;
            for c in 0..4 {
                data[i + c] = (acc[c] / n) as u8;
            }
        }
    }
    Bgra {
        width: w,
        height: h,
        data,
    }
}

/// 24-bit BGR rows (GUID_WICPixelFormat24bppBGR), each padded to 4 bytes.
/// Returns the stride and the buffer.
pub fn to_bgr24(src: &Bgra) -> (u32, Vec<u8>) {
    let stride = (src.width as usize * 3).div_ceil(4) * 4;
    let mut out = vec![0u8; stride * src.height as usize];
    for y in 0..src.height as usize {
        for x in 0..src.width as usize {
            let s = (y * src.width as usize + x) * 4;
            let d = y * stride + x * 3;
            out[d..d + 3].copy_from_slice(&src.data[s..s + 3]);
        }
    }
    (stride as u32, out)
}

/// Why Windows.Graphics.Capture cannot start, or None when it can (public
/// #1266, from public #1013). `session`: this process's Windows session id;
/// `supported`: what `GraphicsCaptureSession::IsSupported` returned. The
/// check's own error is kept: it used to read as "not supported", which on
/// Windows 11 sent people looking at their Windows version. Session 0 (an
/// SSH or service logon) has no desktop to capture.
pub fn capture_unavailable(session: Option<u32>, supported: Result<bool, String>) -> Option<String> {
    if session == Some(0) {
        return Some(
            "capture: this process runs in Windows session 0 (an SSH or service logon), which has no desktop \
             to capture. Run freefall-windows from a signed-in desktop session, or use --fake"
                .into(),
        );
    }
    match supported {
        Ok(true) => None,
        Ok(false) => Some(
            "capture: Windows says screen capture (Windows.Graphics.Capture) is not available in this session. \
             It needs Windows 10 1903 or later and a desktop with a display driver: a remote, virtual or \
             locked-down session (no GPU or Basic Display Adapter only, capture blocked by policy) can turn it \
             off. Run freefall-windows from the signed-in desktop of this PC, or use --fake to check the rest"
                .into(),
        ),
        Err(e) => Some(format!(
            "capture: the Windows.Graphics.Capture check failed: {e}. Run freefall-windows from the signed-in \
             desktop of this PC, and include this line if you report it"
        )),
    }
}

/// Standard Windows 100% DPI baseline (96 DPI = scale 1.0).
pub const STANDARD_DPI: f64 = 96.0;

/// Largest clipboard PNG payload accepted for `copy X Y W H` (12 MiB, matching `Executor.maxClipboardPNG`).
pub const MAX_CLIPBOARD_PNG: usize = 12 * 1024 * 1024;

/// 8-byte PNG signature.
pub const PNG_MAGIC: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Guide mode refusal string for `copy`.
const COPY_GUIDE_REFUSAL: &str = "guide_mode: Guide never acts; point, circle or say instead";

/// Paint solid black (`[0, 0, 0, 255]`) over every global screen rect in `rects`
/// inside `img` (representing `region` in global physical pixels) with `margin_px`
/// outward expansion. MUST run BEFORE downscale (`fit`) and JPEG encoding so
/// password pixels never bleed via box filtering and never leave the machine.
pub fn blackout_bgra(img: &mut Bgra, region: [f64; 4], rects: &[[f64; 4]], margin_px: f64) -> usize {
    if rects.is_empty() || img.width == 0 || img.height == 0 || region[2] <= 0.0 || region[3] <= 0.0 {
        return 0;
    }
    let sx = img.width as f64 / region[2];
    let sy = img.height as f64 / region[3];
    let margin = margin_px.max(0.0);
    let mut painted = 0usize;
    for &r in rects {
        if !r.iter().all(|v| v.is_finite()) || r[2] <= 0.0 || r[3] <= 0.0 {
            continue;
        }
        let local = [
            (r[0] - region[0]) * sx - margin,
            (r[1] - region[1]) * sy - margin,
            r[2] * sx + 2.0 * margin,
            r[3] * sy + 2.0 * margin,
        ];
        let Some([x, y, w, h]) = clamp_rect(local, img.width, img.height) else {
            continue;
        };
        for row in y..y + h {
            let start = (row as usize * img.width as usize + x as usize) * 4;
            let end = start + w as usize * 4;
            for px in img.data[start..end].chunks_exact_mut(4) {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                px[3] = 255;
            }
        }
        painted += 1;
    }
    painted
}

/// Paint solid black (`[0, 0, 0]`) over every global screen rect in `rects`
/// inside a packed 24-bit RGB buffer (`width * height * 3` bytes) BEFORE encoding.
pub fn blackout_rgb24(
    rgb: &mut [u8],
    width: u32,
    height: u32,
    region: [f64; 4],
    rects: &[[f64; 4]],
    margin_px: f64,
) -> usize {
    let needed = width as usize * height as usize * 3;
    if rects.is_empty() || width == 0 || height == 0 || rgb.len() < needed || region[2] <= 0.0 || region[3] <= 0.0 {
        return 0;
    }
    let sx = width as f64 / region[2];
    let sy = height as f64 / region[3];
    let margin = margin_px.max(0.0);
    let mut painted = 0usize;
    for &r in rects {
        if !r.iter().all(|v| v.is_finite()) || r[2] <= 0.0 || r[3] <= 0.0 {
            continue;
        }
        let local = [
            (r[0] - region[0]) * sx - margin,
            (r[1] - region[1]) * sy - margin,
            r[2] * sx + 2.0 * margin,
            r[3] * sy + 2.0 * margin,
        ];
        let Some([x, y, w, h]) = clamp_rect(local, width, height) else {
            continue;
        };
        for row in y..y + h {
            let start = (row as usize * width as usize + x as usize) * 3;
            let end = start + w as usize * 3;
            rgb[start..end].fill(0);
        }
        painted += 1;
    }
    painted
}

/// One physical display under Windows Per-Monitor-V2 DPI awareness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorInfo {
    /// 1-based display id (primary display first, matching `WinCapture`).
    pub id: u32,
    pub primary: bool,
    /// Physical pixel bounds `[x, y, width, height]` in virtual desktop coordinates.
    pub rect: [f64; 4],
    /// Horizontal effective DPI (`GetDpiForMonitor` / `MDT_EFFECTIVE_DPI`, default 96).
    pub dpi_x: u32,
    /// Vertical effective DPI (`GetDpiForMonitor` / `MDT_EFFECTIVE_DPI`, default 96).
    pub dpi_y: u32,
}

impl MonitorInfo {
    pub fn scale_x(&self) -> f64 {
        if self.dpi_x == 0 {
            1.0
        } else {
            self.dpi_x as f64 / STANDARD_DPI
        }
    }

    pub fn scale_y(&self) -> f64 {
        if self.dpi_y == 0 {
            1.0
        } else {
            self.dpi_y as f64 / STANDARD_DPI
        }
    }

    pub fn scale(&self) -> f64 {
        self.scale_x()
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.rect[0] && x < self.rect[0] + self.rect[2] && y >= self.rect[1] && y < self.rect[1] + self.rect[3]
    }

    pub fn contains_rect(&self, r: [f64; 4]) -> bool {
        r[2] > 0.0
            && r[3] > 0.0
            && r[0] >= self.rect[0]
            && r[1] >= self.rect[1]
            && r[0] + r[2] <= self.rect[0] + self.rect[2]
            && r[1] + r[3] <= self.rect[1] + self.rect[3]
    }

    /// Convert logical DIP offsets on this monitor into physical pixels.
    pub fn dip_to_physical(&self, dx_dip: f64, dy_dip: f64) -> (f64, f64) {
        (dx_dip * self.scale_x(), dy_dip * self.scale_y())
    }

    /// Convert physical pixel offsets on this monitor into logical DIPs.
    pub fn physical_to_dip(&self, dx_px: f64, dy_px: f64) -> (f64, f64) {
        (dx_px / self.scale_x(), dy_px / self.scale_y())
    }

    /// Protocol `DisplayInfo` with real Per-Monitor-V2 DPI scale and virtual origin.
    pub fn to_display_info(&self) -> DisplayInfo {
        DisplayInfo {
            id: self.id,
            width_pt: self.rect[2],
            height_pt: self.rect[3],
            scale: self.scale(),
            origin: [self.rect[0], self.rect[1]],
        }
    }
}

fn rect_intersection_area(a: [f64; 4], b: [f64; 4]) -> f64 {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    if x1 > x0 && y1 > y0 { (x1 - x0) * (y1 - y0) } else { 0.0 }
}

/// Select the monitor containing global point `(x, y)`, falling back to the primary
/// monitor (never assuming display id 1 unconditionally).
pub fn select_display_for_point(monitors: &[MonitorInfo], x: f64, y: f64) -> Option<u32> {
    monitors
        .iter()
        .find(|m| m.contains(x, y))
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())
        .map(|m| m.id)
}

/// Select the monitor showing the largest part of the first visible target window
/// (in topmost-first z-order). On ties, keeps the earlier monitor (primary first).
pub fn select_display_for_windows(monitors: &[MonitorInfo], windows: &[[f64; 4]]) -> Option<u32> {
    for &w in windows {
        if w[2] <= 0.0 || w[3] <= 0.0 {
            continue;
        }
        let mut best: Option<(u32, f64)> = None;
        for m in monitors {
            let area = rect_intersection_area(w, m.rect);
            if area > 0.0 && best.is_none_or(|(_, prev)| area > prev) {
                best = Some((m.id, area));
            }
        }
        if let Some((id, _)) = best {
            return Some(id);
        }
    }
    None
}

/// Detect when EVERY normal window of the bound app left `current` display and
/// moved cleanly onto one other display (matching `Capture.swift:movedDisplay`).
pub fn moved_display(current: u32, monitors: &[MonitorInfo], windows: &[[f64; 4]]) -> Option<u32> {
    let rects: Vec<[f64; 4]> = windows.iter().copied().filter(|r| r[2] >= 8.0 && r[3] >= 8.0).collect();
    if rects.is_empty() {
        return None;
    }
    let mut destination: Option<u32> = None;
    for m in monitors {
        if m.id == current && rects.iter().any(|&r| rect_intersection_area(r, m.rect) > 0.0) {
            return None;
        }
        if rects.iter().all(|&r| m.contains_rect(r)) {
            if destination.is_some() {
                return None;
            }
            destination = Some(m.id);
        }
    }
    destination
}

/// Active Per-Monitor-V2 DPI scale at global physical point `(x, y)` (defaults to 1.0).
pub fn dpi_scale_at(monitors: &[MonitorInfo], x: f64, y: f64) -> f64 {
    monitors
        .iter()
        .find(|m| m.contains(x, y))
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())
        .map_or(1.0, MonitorInfo::scale)
}

/// Map a frame pixel `(px, py)` (in `0..frame[0]`, `0..frame[1]`) to global physical
/// screen coordinates across any monitor origin/DPI.
pub fn map_frame_to_screen(region: [f64; 4], frame: [u32; 2], px: i64, py: i64) -> Result<(f64, f64), String> {
    if frame[0] == 0 || frame[1] == 0 || region[2] <= 0.0 || region[3] <= 0.0 {
        return Err("no_frame_mapping".into());
    }
    freefall_client_core::plan::Mapping { region, frame }.to_global(px, py)
}

/// Map a global physical screen point `(gx, gy)` back into frame pixels (`None` if outside `region`).
pub fn map_screen_to_frame(region: [f64; 4], frame: [u32; 2], gx: f64, gy: f64) -> Option<(i64, i64)> {
    if frame[0] == 0 || frame[1] == 0 || region[2] <= 0.0 || region[3] <= 0.0 || !gx.is_finite() || !gy.is_finite() {
        return None;
    }
    let lx = gx - region[0];
    let ly = gy - region[1];
    if lx < 0.0 || ly < 0.0 || lx >= region[2] || ly >= region[3] {
        return None;
    }
    let px = ((lx * frame[0] as f64) / region[2]).floor() as i64;
    let py = ((ly * frame[1] as f64) / region[3]).floor() as i64;
    Some((px.clamp(0, frame[0] as i64 - 1), py.clamp(0, frame[1] as i64 - 1)))
}

/// Parsed PNG header summary for clipboard validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PngHeader {
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

/// Validate a PNG payload for `copy X Y W H`:
/// - Non-empty and `<= 12 MiB` (`MAX_CLIPBOARD_PNG`)
/// - Starts with the 8-byte PNG signature (`89 50 4E 47 0D 0A 1A 0A`)
/// - If an `IHDR` chunk is present (>= 24 bytes), verifies positive width/height (`<= 16384`).
pub fn validate_clipboard_png(png: &[u8]) -> Result<PngHeader, String> {
    if png.is_empty() || png.len() > MAX_CLIPBOARD_PNG || !png.starts_with(&PNG_MAGIC) {
        return Err("bad_command: copy came without a picture".into());
    }
    if png.len() >= 24 && &png[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
            return Err("bad_command: copy came without a picture".into());
        }
        return Ok(PngHeader {
            width,
            height,
            bytes: png.len(),
        });
    }
    Ok(PngHeader {
        width: 0,
        height: 0,
        bytes: png.len(),
    })
}

/// Decode base64 PNG from `computer.commands[].image`, failing fast if the decoded
/// payload would exceed `MAX_CLIPBOARD_PNG` (12 MiB) or fails PNG signature validation.
pub fn decode_base64_png(b64: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity((b64.len() / 4).saturating_mul(3).min(MAX_CLIPBOARD_PNG));
    let mut quad = [0u8; 4];
    let mut qlen = 0usize;
    let mut pad = 0usize;
    let mut finished = false;
    for b in b64.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if finished || (pad > 0 && b != b'=') {
            return Err("bad_command: copy came without a picture".into());
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            _ => return Err("bad_command: copy came without a picture".into()),
        };
        quad[qlen] = v;
        qlen += 1;
        if qlen == 4 {
            if pad > 2 {
                return Err("bad_command: copy came without a picture".into());
            }
            let emit = 3 - pad;
            if out.len() + emit > MAX_CLIPBOARD_PNG {
                return Err("bad_command: copy came without a picture".into());
            }
            out.push((quad[0] << 2) | (quad[1] >> 4));
            if emit >= 2 {
                out.push((quad[1] << 4) | (quad[2] >> 2));
            }
            if emit == 3 {
                out.push((quad[2] << 6) | quad[3]);
            }
            qlen = 0;
            if pad > 0 {
                finished = true;
            }
        }
    }
    if qlen != 0 {
        return Err("bad_command: copy came without a picture".into());
    }
    validate_clipboard_png(&out)?;
    Ok(out)
}

/// Outcome of executing `copy X Y W H`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyResult {
    pub ok: bool,
    pub via: &'static str,
    pub error: Option<String>,
}

/// Execute `copy X Y W H` respecting mode rules and the `12 MiB` PNG safety cap.
pub fn copy_picture(
    mode: Mode,
    png: Option<&[u8]>,
    write_clipboard: impl FnOnce(&[u8]) -> Result<(), String>,
) -> CopyResult {
    if mode == Mode::Guide {
        return CopyResult {
            ok: false,
            via: "none",
            error: Some(COPY_GUIDE_REFUSAL.into()),
        };
    }
    let Some(bytes) = png else {
        return CopyResult {
            ok: false,
            via: "none",
            error: Some("bad_command: copy came without a picture".into()),
        };
    };
    if let Err(e) = validate_clipboard_png(bytes) {
        return CopyResult {
            ok: false,
            via: "none",
            error: Some(e),
        };
    }
    if mode == Mode::DryRun {
        return CopyResult {
            ok: true,
            via: "dry-run",
            error: None,
        };
    }
    match write_clipboard(bytes) {
        Ok(()) => CopyResult {
            ok: true,
            via: "clipboard",
            error: None,
        },
        Err(_) => CopyResult {
            ok: false,
            via: "none",
            error: Some("copy_failed".into()),
        },
    }
}

/// Encode a `Bgra` image into a Win32 `CF_DIB` buffer (`BITMAPINFOHEADER` + bottom-up 32bpp BGRA)
/// for universal Windows clipboard paste compatibility alongside registered `"PNG"`.
pub fn bgra_to_dib(img: &Bgra) -> Vec<u8> {
    let header_size: u32 = 40;
    let row_bytes = img.width as usize * 4;
    let image_size = row_bytes * img.height as usize;
    let mut out = Vec::with_capacity(header_size as usize + image_size);
    // BITMAPINFOHEADER (40 bytes, little-endian)
    out.extend_from_slice(&header_size.to_le_bytes()); // biSize
    out.extend_from_slice(&(img.width as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(img.height as i32).to_le_bytes()); // biHeight (positive = bottom-up DIB)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&(image_size as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    for y in (0..img.height as usize).rev() {
        let start = y * row_bytes;
        out.extend_from_slice(&img.data[start..start + row_bytes]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_in_session_zero_names_the_session_not_the_windows_version() {
        let why = capture_unavailable(Some(0), Err("the specified service is not installed".into())).unwrap();
        assert!(why.contains("session 0"), "{why}");
        assert!(!why.contains("1903"), "{why}");
    }

    #[test]
    fn capture_reports_the_real_error_and_what_to_try() {
        assert_eq!(capture_unavailable(Some(7), Ok(true)), None);
        assert_eq!(capture_unavailable(None, Ok(true)), None);
        let off = capture_unavailable(Some(7), Ok(false)).unwrap();
        assert!(
            off.contains("not available in this session") && off.contains("--fake"),
            "{off}"
        );
        let why = capture_unavailable(Some(7), Err("Class not registered (0x80040154)".into())).unwrap();
        assert!(
            why.contains("0x80040154") && why.contains("check failed") && !why.contains("1903"),
            "{why}"
        );
        // A session id that cannot be read does not count as session 0.
        assert!(capture_unavailable(None, Ok(false)).unwrap().contains("not available"));
    }

    #[test]
    fn empty_capture_frames_have_no_pixels() {
        assert!(!has_pixels(0, 720));
        assert!(!has_pixels(1280, 0));
        assert!(!has_pixels(-1, -1));
        assert!(has_pixels(1280, 720));
    }

    #[test]
    fn fit_caps_the_height_of_portrait_frames() {
        // Capping only the width left the longer edge over the limit.
        for ((w, h), want) in [
            ((2160, 3840), (1080, 1920)), // was 1920x3413
            ((1600, 2560), (1200, 1920)), // was sent as it is
            ((1920, 2880), (1280, 1920)), // was sent as it is
            ((1, 2160), (1, 1920)),       // width cannot shrink any further
            ((2, 4096), (1, 1920)),
            ((1001, 3000), (640, 1920)), // round only the short edge
        ] {
            let out = fit(Bgra::black(w, h), MAX_EDGE);
            assert_eq!((out.width, out.height), want, "{w}x{h}");
        }
        // Landscape frames keep the size the width cap gave them.
        for ((w, h), want) in [
            ((3840, 2160), (1920, 1080)),
            ((3440, 1440), (1920, 803)),
            ((1920, 1080), (1920, 1080)),
            ((1080, 1920), (1080, 1920)),
        ] {
            let out = fit(Bgra::black(w, h), MAX_EDGE);
            assert_eq!((out.width, out.height), want, "{w}x{h}");
        }
    }

    #[test]
    fn fit_averages_rows_even_when_the_width_cannot_shrink() {
        let mut strip = Bgra::black(1, 4);
        for (i, px) in strip.data.chunks_exact_mut(4).enumerate() {
            px[0] = 20 * i as u8;
        }
        let out = fit(strip, 2);
        assert_eq!((out.width, out.height), (1, 2));
        assert_eq!(out.data, [10, 0, 0, 255, 50, 0, 0, 255]);
    }

    #[test]
    fn fit_keeps_both_edges_within_the_cap_and_the_aspect() {
        for w in 1..=40 {
            for h in 1..=40 {
                let src = Bgra::black(w, h);
                let out = fit(src.clone(), 16);
                let got = format!("{w}x{h} -> {}x{}", out.width, out.height);
                if w.max(h) <= 16 {
                    assert_eq!(out, src, "{got}");
                    continue;
                }
                if h <= w {
                    assert_eq!(out, downscale(src, 16), "{got}");
                }
                assert_eq!(out.width.max(out.height), 16, "{got}");
                assert!(out.width.min(out.height) >= 1, "{got}");
                let skew = (out.width * h).abs_diff(out.height * w);
                assert!(skew <= w.max(h), "{got}");
            }
        }
    }

    /// Frame pixel -> global point, the way the session maps a click on
    /// the frame it sent (`Mapping` in the core).
    fn click(region: [f64; 4], out: &Bgra, px: i64, py: i64) -> (f64, f64) {
        freefall_client_core::plan::Mapping {
            region,
            frame: [out.width, out.height],
        }
        .to_global(px, py)
        .unwrap()
    }

    #[test]
    fn clicks_on_a_fitted_portrait_frame_land_on_both_axes() {
        // A 2160x3840 portrait monitor to the right of a 1920-wide one. The
        // width-only cap sent this as 1920x3413, over the long-edge limit.
        let region = [1920.0, 0.0, 2160.0, 3840.0];
        let old = downscale(Bgra::black(2160, 3840), MAX_EDGE);
        assert_eq!((old.width, old.height), (1920, 3413));
        let out = fit(Bgra::black(2160, 3840), MAX_EDGE);
        assert_eq!((out.width, out.height), (1080, 1920));
        // Each frame pixel covers 2x2 screen pixels; its centre is +1.
        assert_eq!(click(region, &out, 0, 0), (1921.0, 1.0));
        assert_eq!(click(region, &out, 540, 960), (1920.0 + 1081.0, 1921.0));
        assert_eq!(click(region, &out, 1079, 1919), (1920.0 + 2159.0, 3839.0));
        // The bottom row of the frame reaches the bottom of the monitor,
        // and a point past the frame is refused rather than clamped.
        let map = freefall_client_core::plan::Mapping {
            region,
            frame: [out.width, out.height],
        };
        assert!(map.to_global(0, 1920).is_err());
        assert!(map.to_global(1080, 0).is_err());
        // A narrow crop that does not divide evenly keeps each axis on
        // its own scale: the last pixel still lands inside the region.
        let region = [0.0, 0.0, 1001.0, 3000.0];
        let out = fit(Bgra::black(1001, 3000), MAX_EDGE);
        assert_eq!((out.width, out.height), (640, 1920));
        let (x, y) = click(region, &out, 639, 1919);
        assert!(
            (1000.0..1001.0).contains(&x) && (2998.0..3000.0).contains(&y),
            "{x},{y}"
        );
    }

    #[test]
    fn clicks_on_a_landscape_frame_map_as_before() {
        // Landscape frames are fitted exactly as the width-only cap did.
        let region = [0.0, 0.0, 3840.0, 2160.0];
        let out = fit(Bgra::black(3840, 2160), MAX_EDGE);
        assert_eq!(out, downscale(Bgra::black(3840, 2160), MAX_EDGE));
        assert_eq!((out.width, out.height), (1920, 1080));
        assert_eq!(click(region, &out, 0, 0), (1.0, 1.0));
        assert_eq!(click(region, &out, 960, 540), (1921.0, 1081.0));
        assert_eq!(click(region, &out, 1919, 1079), (3839.0, 2159.0));
        // A 1920x1080 screen is sent as it is: one frame pixel per point.
        let region = [-1920.0, 0.0, 1920.0, 1080.0];
        let out = fit(Bgra::black(1920, 1080), MAX_EDGE);
        assert_eq!((out.width, out.height), (1920, 1080));
        assert_eq!(click(region, &out, 100, 200), (-1820.0 + 0.5, 200.5));
    }

    fn solid(w: u32, h: u32, bgr: [u8; 3]) -> Bgra {
        let mut b = Bgra::black(w, h);
        for px in b.data.chunks_exact_mut(4) {
            px[..3].copy_from_slice(&bgr);
        }
        b
    }

    #[test]
    fn readback_strips_row_padding() {
        let mut rows = vec![0u8; 2 * 16];
        rows[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        rows[16..24].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);
        let b = Bgra::from_rows(2, 2, 16, &rows).unwrap();
        assert_eq!(b.data, (1..=16).collect::<Vec<u8>>());
        assert!(Bgra::from_rows(2, 2, 4, &rows).is_err());
        assert!(Bgra::from_rows(2, 3, 16, &rows).is_err());
    }

    #[test]
    fn crop_takes_the_region_from_a_display_with_an_origin() {
        let mut d = solid(4, 2, [0, 0, 0]);
        let (x, y, width) = (3, 1, 4);
        d.data[(y * width + x) * 4] = 77; // pixel (3, 1)
        let c = crop(&d, [-4.0, 0.0], [-1.0, 1.0, 1.0, 1.0]).unwrap();
        assert_eq!((c.width, c.height, c.data[0]), (1, 1, 77));
        assert!(crop(&d, [0.0, 0.0], [10.0, 10.0, 5.0, 5.0]).is_err());
    }

    #[test]
    fn composite_holds_only_the_target_windows_on_black() {
        let red = solid(4, 4, [0, 0, 255]);
        let blue = solid(4, 4, [255, 0, 0]);
        // Region 10x6 at (100, 100). Red window at (101, 101), blue at (104, 102) on top of it.
        let layers = [
            Layer {
                image: &red,
                origin: [101.0, 101.0],
                keep: [101.0, 101.0, 4.0, 4.0],
            },
            Layer {
                image: &blue,
                origin: [104.0, 102.0],
                keep: [104.0, 102.0, 4.0, 4.0],
            },
        ];
        let out = composite([100.0, 100.0, 10.0, 6.0], &layers);
        let at = |x: usize, y: usize| out.data[(y * 10 + x) * 4..(y * 10 + x) * 4 + 3].to_vec();
        assert_eq!((out.width, out.height), (10, 6));
        assert_eq!(at(0, 0), vec![0, 0, 0], "padding is black");
        assert_eq!(at(1, 1), vec![0, 0, 255]);
        assert_eq!(at(4, 2), vec![255, 0, 0], "upper window wins");
        assert_eq!(at(9, 0), vec![0, 0, 0]);
        // A keep rect larger than the capture: the uncaptured part stays black.
        let small = solid(1, 1, [9, 9, 9]);
        let out = composite(
            [0.0, 0.0, 3.0, 1.0],
            &[Layer {
                image: &small,
                origin: [0.0, 0.0],
                keep: [0.0, 0.0, 3.0, 1.0],
            }],
        );
        assert_eq!(&out.data[..3], &[9, 9, 9]);
        assert_eq!(&out.data[4..7], &[0, 0, 0]);
    }

    #[test]
    fn composite_keeps_lower_pixels_outside_the_upper_capture() {
        let region = [-3.0, -1.0, 5.0, 3.0];
        let lower = solid(5, 3, [9, 7, 8]);
        let mut upper = solid(3, 2, [0, 7, 8]);
        for (i, pixel) in upper.data.chunks_exact_mut(4).enumerate() {
            pixel[0] = i as u8 + 1;
            pixel[3] = 0;
        }
        // The upper window's keep rect is larger than its captured pixels.
        let layers = [
            Layer {
                image: &lower,
                origin: [-3.0, -1.0],
                keep: region,
            },
            Layer {
                image: &upper,
                origin: [-2.0, -1.0],
                keep: region,
            },
        ];
        let out = composite(region, &layers);
        let expected = [9, 1, 2, 3, 9, 9, 4, 5, 6, 9, 9, 9, 9, 9, 9];
        let pixels: Vec<_> = expected.into_iter().flat_map(|blue| [blue, 7, 8, 255]).collect();
        assert_eq!(out.data, pixels);
    }

    #[test]
    fn composite_keeps_the_pixel_mapping_at_fractional_origins() {
        let mut image = solid(7, 1, [0, 0, 0]);
        for (i, pixel) in image.data.chunks_exact_mut(4).enumerate() {
            pixel[0] = i as u8 + 1;
        }
        let layer = Layer {
            image: &image,
            origin: [0.1, 0.0],
            keep: [1.1, 0.0, 5.0, 1.0],
        };
        // At x=4, (0.1 + 4) - 0.1 rounds just below 4, repeating column 3.
        let out = composite([0.1, 0.0, 7.0, 1.0], &[layer]);
        let blue: Vec<_> = out.data.chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(blue, [0, 2, 3, 4, 4, 6, 0]);
    }

    /// The per-pixel compositor `composite` replaced: one window lookup per
    /// pixel. The column runs must give the same bytes.
    fn composite_per_pixel(region: [f64; 4], layers: &[Layer]) -> Bgra {
        let w = region[2].round().max(1.0) as u32;
        let h = region[3].round().max(1.0) as u32;
        let mut out = Bgra::black(w, h);
        for l in layers {
            let local = [l.keep[0] - region[0], l.keep[1] - region[1], l.keep[2], l.keep[3]];
            let Some([x, y, kw, kh]) = clamp_rect(local, w, h) else {
                continue;
            };
            for oy in y..y + kh {
                for ox in x..x + kw {
                    let gx = region[0] + ox as f64 - l.origin[0];
                    let gy = region[1] + oy as f64 - l.origin[1];
                    if gx < 0.0 || gy < 0.0 || gx >= l.image.width as f64 || gy >= l.image.height as f64 {
                        continue;
                    }
                    let src = l.image.px(gx as u32, gy as u32);
                    let i = (oy as usize * w as usize + ox as usize) * 4;
                    out.data[i..i + 3].copy_from_slice(&src[..3]);
                }
            }
        }
        out
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// A whole number in [-span, span] plus a fraction. Region and
        /// origins share these fractions, so global-to-window positions land
        /// just below or above whole columns as often as they do on screen.
        fn coord(&mut self, span: u64) -> f64 {
            const FRACTIONS: [f64; 8] = [0.0, 0.0, 0.1, 0.2, 0.25, 0.3, 0.7, 0.9];
            let whole = (self.next() % (2 * span + 1)) as f64 - span as f64;
            whole + FRACTIONS[(self.next() % 8) as usize]
        }
    }

    #[test]
    fn composite_matches_the_per_pixel_mapping_on_random_layouts() {
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..2_000 {
            let region = [
                r.coord(50),
                r.coord(50),
                r.coord(30).abs() + 1.0,
                r.coord(20).abs() + 1.0,
            ];
            let images: Vec<Bgra> = (0..1 + r.next() % 3)
                .map(|_| {
                    let (w, h) = (1 + r.next() % 40, 1 + r.next() % 30);
                    let data = (0..w * h * 4).map(|_| r.next() as u8).collect();
                    Bgra {
                        width: w as u32,
                        height: h as u32,
                        data,
                    }
                })
                .collect();
            let layers: Vec<Layer> = images
                .iter()
                .map(|image| Layer {
                    image,
                    origin: [r.coord(60), r.coord(60)],
                    keep: [r.coord(60), r.coord(60), r.coord(45).abs(), r.coord(45).abs()],
                })
                .collect();
            assert_eq!(
                composite(region, &layers).data,
                composite_per_pixel(region, &layers).data,
                "region {region:?}"
            );
        }
    }

    #[test]
    fn downscale_keeps_aspect_and_averages() {
        let mut b = solid(4, 2, [0, 0, 0]);
        b.data[0] = 200; // (0,0) blue 200
        let d = downscale(b.clone(), 2);
        assert_eq!((d.width, d.height), (2, 1));
        assert_eq!(d.data[0], 50, "four pixels averaged");
        assert_eq!(downscale(b.clone(), 1920), b, "small frames untouched");
    }

    #[test]
    fn bgr24_rows_are_padded_to_four_bytes() {
        let (stride, buf) = to_bgr24(&solid(3, 2, [1, 2, 3]));
        assert_eq!(stride, 12);
        assert_eq!(&buf[..9], &[1, 2, 3, 1, 2, 3, 1, 2, 3]);
        assert_eq!(buf.len(), 24);
    }

    #[test]
    fn multi_monitor_selection_and_mixed_dpi_mapping() {
        let monitors = [
            MonitorInfo {
                id: 1,
                primary: true,
                rect: [0.0, 0.0, 2560.0, 1440.0],
                dpi_x: 144, // 150%
                dpi_y: 144,
            },
            MonitorInfo {
                id: 2,
                primary: false,
                rect: [-1920.0, 0.0, 1920.0, 1080.0],
                dpi_x: 96, // 100%
                dpi_y: 96,
            },
            MonitorInfo {
                id: 3,
                primary: false,
                rect: [2560.0, 0.0, 3840.0, 2160.0],
                dpi_x: 192, // 200%
                dpi_y: 192,
            },
        ];
        assert_eq!(monitors[0].scale(), 1.5);
        assert_eq!(monitors[1].scale(), 1.0);
        assert_eq!(monitors[2].scale(), 2.0);
        assert_eq!(select_display_for_point(&monitors, -500.0, 200.0), Some(2));
        assert_eq!(select_display_for_point(&monitors, 3000.0, 500.0), Some(3));
        assert_eq!(dpi_scale_at(&monitors, 3000.0, 500.0), 2.0);
        assert_eq!(monitors[2].dip_to_physical(48.0, 48.0), (96.0, 96.0));
        // Target window mostly on display 3 -> selects display 3 (not hardcoded to display 1).
        assert_eq!(
            select_display_for_windows(&monitors, &[[2500.0, 100.0, 800.0, 600.0]]),
            Some(3)
        );
        // Moved cleanly from display 1 to display 2.
        assert_eq!(moved_display(1, &monitors, &[[-1500.0, 100.0, 600.0, 400.0]]), Some(2));
        // Straddling displays 1 and 2 is NOT a move.
        assert_eq!(moved_display(1, &monitors, &[[-200.0, 100.0, 600.0, 400.0]]), None);
        // Round-trip frame <-> screen on negative-origin display 2.
        let region = [-1920.0, 0.0, 1920.0, 1080.0];
        let frame = [960, 540];
        let (gx, gy) = map_frame_to_screen(region, frame, 100, 50).unwrap();
        assert_eq!((gx, gy), (-1719.0, 101.0));
        assert_eq!(map_screen_to_frame(region, frame, gx, gy), Some((100, 50)));
    }

    #[test]
    fn clipboard_png_validation_base64_and_dib() {
        let mut valid_png = Vec::new();
        valid_png.extend_from_slice(&PNG_MAGIC);
        valid_png.extend_from_slice(&13u32.to_be_bytes());
        valid_png.extend_from_slice(b"IHDR");
        valid_png.extend_from_slice(&2u32.to_be_bytes());
        valid_png.extend_from_slice(&3u32.to_be_bytes());
        let hdr = validate_clipboard_png(&valid_png).unwrap();
        assert_eq!((hdr.width, hdr.height), (2, 3));

        // Oversized (> 12 MiB) refused.
        let mut huge = vec![0u8; MAX_CLIPBOARD_PNG + 1];
        huge[..8].copy_from_slice(&PNG_MAGIC);
        assert!(validate_clipboard_png(&huge).is_err());

        // Non-PNG refused.
        assert!(validate_clipboard_png(b"not a png").is_err());

        // Mode gating: Guide refuses, DryRun skips write, Background/Drive writes.
        assert!(!copy_picture(Mode::Guide, Some(&valid_png), |_| Ok(())).ok);
        let dry = copy_picture(Mode::DryRun, Some(&valid_png), |_| panic!("must not write"));
        assert_eq!((dry.ok, dry.via), (true, "dry-run"));
        let ok = copy_picture(Mode::Background, Some(&valid_png), |_| Ok(()));
        assert_eq!((ok.ok, ok.via), (true, "clipboard"));
        let fail = copy_picture(Mode::Drive, Some(&valid_png), |_| Err("denied".into()));
        assert_eq!((fail.ok, fail.error.as_deref()), (false, Some("copy_failed")));

        // Base64 decode of minimal valid PNG header ("iVBORw0KGgo=" = 8-byte PNG_MAGIC).
        let decoded = decode_base64_png("iVBORw0KGgo=").unwrap();
        assert_eq!(decoded, PNG_MAGIC);

        // DIB encoding produces 40-byte BITMAPINFOHEADER + bottom-up rows.
        let mut img = Bgra::black(2, 2);
        img.data[0] = 11; // top row
        img.data[8] = 22; // bottom row
        let dib = bgra_to_dib(&img);
        assert_eq!(dib.len(), 40 + 16);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(dib[40], 22, "bottom row comes first in bottom-up CF_DIB");
        assert_eq!(dib[48], 11, "top row comes last");
    }
}
