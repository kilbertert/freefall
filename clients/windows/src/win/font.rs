//! GDI fallback for glyphs outside the canvas's built-in stroke font.
//! Only CPU-side masks are shared; each memory DC stays on its creating thread.

use std::collections::HashMap;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CLR_INVALID, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DeleteDC, DeleteObject, FW_BOLD,
    FW_NORMAL, GdiFlush, GetTextExtentPoint32W, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT, TextOutW,
};
use windows::core::w;

use crate::ui::canvas::is_cjk_wide;

pub struct RasterGlyph {
    pub width: u32,
    pub height: u32,
    pub advance_px: f32,
    /// Top-down, row-major coverage, one byte per pixel.
    pub alpha: Vec<u8>,
}

type FontCache = HashMap<(char, u32, bool, bool), Arc<RasterGlyph>>;
static CACHE: OnceLock<Mutex<FontCache>> = OnceLock::new();

pub fn advance_width_px(ch: char, px_height: u32, bold: bool, mono: bool) -> Option<f32> {
    rasterize_glyph(ch, px_height, bold, mono).map(|glyph| glyph.advance_px)
}

pub fn rasterize_glyph(ch: char, px_height: u32, bold: bool, mono: bool) -> Option<Arc<RasterGlyph>> {
    let key = (ch, px_height, bold, mono);
    let cache = CACHE.get_or_init(Mutex::default);
    if let Some(glyph) = cache.lock().ok()?.get(&key) {
        return Some(Arc::clone(glyph));
    }

    // Don't hold the cache lock across calls into the system font mapper.
    let glyph = Arc::new(render(ch, px_height, bold, mono)?);
    let mut cache = cache.lock().ok()?;
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(key, Arc::clone(&glyph));
    Some(glyph)
}

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: this DC was created by CreateCompatibleDC on this thread.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

/// Own the new font or bitmap, restoring the previous selection even on error.
struct Selection<'a> {
    dc: &'a MemoryDc,
    object: HGDIOBJ,
    previous: HGDIOBJ,
}

impl MemoryDc {
    fn select(&self, object: HGDIOBJ) -> Option<Selection<'_>> {
        if object.is_invalid() {
            return None;
        }
        // SAFETY: callers transfer a newly created font or DIB to this DC.
        let previous = unsafe { SelectObject(self.0, object) };
        let selection = Selection {
            dc: self,
            object,
            previous,
        };
        (!previous.is_invalid()).then_some(selection)
    }
}

impl Drop for Selection<'_> {
    fn drop(&mut self) {
        // SAFETY: the DC outlives us. Delete only our object, once deselected.
        unsafe {
            if !self.previous.is_invalid() {
                SelectObject(self.dc.0, self.previous);
            }
            let _ = DeleteObject(self.object);
        }
    }
}

fn render(ch: char, px_height: u32, bold: bool, mono: bool) -> Option<RasterGlyph> {
    let em = i32::try_from(px_height).ok()?;
    if em == 0 {
        return None;
    }
    let face = if is_cjk_wide(ch) {
        w!("Microsoft YaHei UI")
    } else if mono {
        w!("Consolas")
    } else {
        w!("Segoe UI")
    };
    let weight = if bold { FW_BOLD } else { FW_NORMAL };
    let mut utf16 = [0; 2];
    let text = ch.encode_utf16(&mut utf16);

    // SAFETY: private DC, scoped selections, constant NUL-terminated face names.
    // Both measurement and drawing receive the complete UTF-16 scalar.
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let dc = MemoryDc(hdc);
        let font = CreateFontW(
            -em,
            0,
            0,
            0,
            weight.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            DEFAULT_PITCH.0.into(),
            face,
        );
        let _font = dc.select(font.into())?;
        let mut size = SIZE::default();
        if !GetTextExtentPoint32W(hdc, text, &mut size).as_bool() || size.cx < 0 || size.cy <= 0 {
            return None;
        }
        let width = size.cx.max(1);
        let height = size.cy;
        // BI_RGB at 32bpp has no row padding. Keep pointer offsets within
        // isize::MAX even on 32-bit Windows.
        let len = width.checked_mul(height)?.checked_mul(4)? as usize;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let _bitmap = dc.select(bitmap.into())?;
        if bits.is_null()
            || SetBkMode(hdc, TRANSPARENT) == 0
            || SetTextColor(hdc, COLORREF(0x00FF_FFFF)).0 == CLR_INVALID
        {
            return None;
        }

        bits.cast::<u8>().write_bytes(0, len);
        if !TextOutW(hdc, 0, 0, text).as_bool() || !GdiFlush().as_bool() {
            return None;
        }
        // The DIB is still selected and alive, and all GDI writes have completed.
        let alpha = std::slice::from_raw_parts(bits.cast::<u8>(), len)
            .chunks_exact(4)
            .map(|p| ((p[0] as u16 + 2 * p[1] as u16 + p[2] as u16) / 4) as u8)
            .collect();
        Some(RasterGlyph {
            width: width as u32,
            height: height as u32,
            advance_px: size.cx as f32,
            alpha,
        })
    }
}
