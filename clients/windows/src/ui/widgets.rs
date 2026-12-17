//! Reusable Canopy UI widgets, hit-testing, and text-input editing state.
//!
//! Matches `app/Sources/FreefallApp/Components.swift` 1:1.

use super::canvas::{Canvas, Point, Rect};
use super::theme::{Accessibility, Color, FontWeight, Palette, Radius, TypeScale, TypeStyle};

/// A clickable/interactive logical rectangle tagged with a domain action.
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion<A> {
    pub rect: Rect,
    pub action: A,
}

/// Ordered list of hit regions; later entries take priority (overlays/popups).
#[derive(Debug, Clone, Default)]
pub struct HitList<A> {
    regions: Vec<HitRegion<A>>,
}

impl<A: Clone> HitList<A> {
    pub fn new() -> Self {
        Self { regions: Vec::new() }
    }

    pub fn push(&mut self, rect: Rect, action: A) {
        self.regions.push(HitRegion { rect, action });
    }

    pub fn regions(&self) -> &[HitRegion<A>] {
        &self.regions
    }

    pub fn hit_test(&self, pt: Point) -> Option<A> {
        self.regions
            .iter()
            .rev()
            .find(|r| r.rect.contains_point(pt))
            .map(|r| r.action.clone())
    }

    pub fn rect_of(&self, action: &A) -> Option<Rect>
    where
        A: PartialEq,
    {
        self.regions.iter().rev().find(|r| &r.action == action).map(|r| r.rect)
    }
}

/// Complete single-line text input state supporting cursor movement,
/// selection, clipboard (`Ctrl+C/X/V/A`), undo/redo (`Ctrl+Z/Y`), and IME
/// preedit composition.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextInputState {
    text: String,
    /// Caret position as a Unicode scalar (`char`) index into `text`.
    cursor: usize,
    /// Selection anchor as a `char` index; `None` when no text is selected.
    anchor: Option<usize>,
    /// Active IME preedit text displayed at the caret before commit.
    ime_preedit: Option<String>,
    undo_stack: Vec<(String, usize)>,
    redo_stack: Vec<(String, usize)>,
}

impl TextInputState {
    const MAX_UNDO: usize = 64;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_text(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self {
            text,
            cursor,
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.ime_preedit.as_deref().unwrap_or("").is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn ime_preedit(&self) -> Option<&str> {
        self.ime_preedit.as_deref()
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        self.anchor.and_then(|a| {
            if a == self.cursor {
                None
            } else {
                Some((a.min(self.cursor), a.max(self.cursor)))
            }
        })
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.push_undo();
        self.text = text.into();
        self.cursor = self.text.chars().count();
        self.anchor = None;
        self.ime_preedit = None;
    }

    pub fn clear(&mut self) {
        if !self.text.is_empty() {
            self.push_undo();
            self.text.clear();
        }
        self.cursor = 0;
        self.anchor = None;
        self.ime_preedit = None;
    }

    pub fn select_all(&mut self) {
        let len = self.char_len();
        if len > 0 {
            self.anchor = Some(0);
            self.cursor = len;
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection_range()?;
        let s_byte = self.byte_index(start);
        let e_byte = self.byte_index(end);
        Some(self.text[s_byte..e_byte].to_string())
    }

    pub fn insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let mut buf = [0u8; 4];
        self.insert_str(ch.encode_utf8(&mut buf));
    }

    pub fn insert_str(&mut self, s: &str) {
        // Strip control characters and flatten newlines for single-line ask input.
        let clean: String = s
            .chars()
            .map(|c| if c == '\r' || c == '\n' || c == '\t' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        if clean.is_empty() && self.selection_range().is_none() {
            return;
        }
        self.push_undo();
        self.delete_selection_internal();
        let idx = self.byte_index(self.cursor);
        self.text.insert_str(idx, &clean);
        self.cursor += clean.chars().count();
        self.anchor = None;
        self.ime_preedit = None;
    }

    pub fn backspace(&mut self) {
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_internal();
            return;
        }
        if self.cursor == 0 {
            return;
        }
        self.push_undo();
        let end = self.byte_index(self.cursor);
        let start = self.byte_index(self.cursor - 1);
        self.text.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete_forward(&mut self) {
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_internal();
            return;
        }
        if self.cursor >= self.char_len() {
            return;
        }
        self.push_undo();
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.text.replace_range(start..end, "");
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some((start, _)) = self.selection_range() {
            self.cursor = start;
            self.anchor = None;
            return;
        }
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        if self.cursor > 0 {
            self.cursor -= 1;
        }
        if !extend {
            self.anchor = None;
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some((_, end)) = self.selection_range() {
            self.cursor = end;
            self.anchor = None;
            return;
        }
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        let len = self.char_len();
        if self.cursor < len {
            self.cursor += 1;
        }
        if !extend {
            self.anchor = None;
        }
    }

    pub fn move_home(&mut self, extend: bool) {
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = 0;
        if !extend {
            self.anchor = None;
        }
    }

    pub fn move_end(&mut self, extend: bool) {
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = self.char_len();
        if !extend {
            self.anchor = None;
        }
    }

    pub fn copy_selection(&self) -> Option<String> {
        self.selected_text()
    }

    pub fn cut_selection(&mut self) -> Option<String> {
        let selected = self.selected_text()?;
        self.push_undo();
        self.delete_selection_internal();
        Some(selected)
    }

    pub fn paste(&mut self, clipboard_text: &str) {
        self.insert_str(clipboard_text);
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor)) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push((self.text.clone(), self.cursor));
        self.text = prev_text;
        self.cursor = prev_cursor.min(self.char_len());
        self.anchor = None;
        self.ime_preedit = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((next_text, next_cursor)) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push((self.text.clone(), self.cursor));
        self.text = next_text;
        self.cursor = next_cursor.min(self.char_len());
        self.anchor = None;
        self.ime_preedit = None;
        true
    }

    pub fn set_ime_preedit(&mut self, preedit: Option<String>) {
        self.ime_preedit = preedit.filter(|s| !s.is_empty());
    }

    pub fn commit_ime(&mut self, text: &str) {
        self.ime_preedit = None;
        self.insert_str(text);
    }

    /// Rendered string combining committed text and active IME preedit at the caret.
    pub fn display_text(&self) -> String {
        match &self.ime_preedit {
            Some(pre) if !pre.is_empty() => {
                let idx = self.byte_index(self.cursor);
                let mut out = String::with_capacity(self.text.len() + pre.len());
                out.push_str(&self.text[..idx]);
                out.push_str(pre);
                out.push_str(&self.text[idx..]);
                out
            }
            _ => self.text.clone(),
        }
    }

    fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= Self::MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push((self.text.clone(), self.cursor));
        self.redo_stack.clear();
    }

    fn delete_selection_internal(&mut self) {
        if let Some((start, end)) = self.selection_range() {
            let s_byte = self.byte_index(start);
            let e_byte = self.byte_index(end);
            self.text.replace_range(s_byte..e_byte, "");
            self.cursor = start;
            self.anchor = None;
        }
    }
}

/// Visual status for a 16pt [`draw_step_glyph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepGlyphStatus {
    Done,
    Active,
    Waiting,
    Todo,
    Failed,
}

/// Draw a floating surface honoring `reduce_transparency` and `increase_contrast`.
pub fn draw_floating_surface(canvas: &mut Canvas, rect: Rect, radius: f32, palette: &Palette, a11y: Accessibility) {
    let fill = a11y.floating_surface_fill(palette);
    let (border, bw) = a11y.floating_surface_border(palette);
    canvas.draw_drop_shadow(rect, radius, 0.0, 6.0, 9.0, Color::BLACK.with_alpha(0.16));
    canvas.draw_drop_shadow(rect, radius, 0.0, 1.0, 1.0, Color::BLACK.with_alpha(0.10));
    canvas.fill_rounded_rect(rect, radius, fill);
    canvas.stroke_rounded_rect(rect, radius, bw, border);
}

/// Draw a rounded card with optional border.
pub fn draw_card(canvas: &mut Canvas, rect: Rect, radius: f32, fill: Color, border: Option<(Color, f32)>) {
    canvas.fill_rounded_rect(rect, radius, fill);
    if let Some((col, w)) = border {
        canvas.stroke_rounded_rect(rect, radius, w, col);
    }
}

/// Draw a standard Canopy horizontal hairline divider.
pub fn draw_divider(canvas: &mut Canvas, x: f32, y: f32, width: f32, palette: &Palette) {
    canvas.draw_hairline_h(x, y, width, palette.hairline);
}

/// Draw a section header (`Caption` in `ink3`) with an optional trailing link button.
/// Returns the bounding rect of the trailing link when present.
pub fn draw_section_header(
    canvas: &mut Canvas,
    rect: Rect,
    title: &str,
    trailing: Option<&str>,
    palette: &Palette,
) -> Option<Rect> {
    canvas.draw_text_vcenter(rect.x, rect.y, rect.h, title, TypeScale::CAPTION, palette.ink3);
    trailing.map(|label| {
        let w = Canvas::measure_text(label, TypeScale::CALLOUT) + 6.0;
        let btn = Rect::new(rect.max_x() - w, rect.y, w, rect.h);
        canvas.draw_text_right(rect.max_x(), rect.y, rect.h, label, TypeScale::CALLOUT, palette.ink2);
        btn
    })
}

/// Canopy primary button: height `28`, radius `7`, linear Canopy gradient, white semibold text.
pub fn draw_primary_button(
    canvas: &mut Canvas,
    rect: Rect,
    label: &str,
    palette: &Palette,
    enabled: bool,
    hovered: bool,
    pressed: bool,
) {
    if enabled {
        let top = if hovered {
            palette.canopy_hi.lerp(Color::WHITE, 0.08)
        } else {
            palette.canopy_hi
        };
        let bot = if pressed { palette.canopy_deep } else { palette.canopy };
        canvas.draw_drop_shadow(rect, Radius::BUTTON, 0.0, 2.0, 4.0, palette.canopy.with_alpha(0.35));
        canvas.fill_rounded_rect_vgradient(rect, Radius::BUTTON, top, bot);
        canvas.draw_text_centered(rect, label, TypeScale::BUTTON, Color::WHITE);
    } else {
        canvas.fill_rounded_rect(rect, Radius::BUTTON, palette.canopy.with_alpha(0.35));
        canvas.draw_text_centered(rect, label, TypeScale::BUTTON, Color::WHITE.with_alpha(0.75));
    }
}

/// Canopy secondary button: height `28`, radius `7`, `surface` fill, `hairline_strong` border.
pub fn draw_secondary_button(
    canvas: &mut Canvas,
    rect: Rect,
    label: &str,
    palette: &Palette,
    hovered: bool,
    pressed: bool,
) {
    let fill = if hovered {
        palette.surface.lerp(palette.ink, 0.03)
    } else {
        palette.surface
    };
    let alpha = if pressed { 0.7 } else { 1.0 };
    canvas.fill_rounded_rect(rect, Radius::BUTTON, fill.with_alpha(alpha));
    canvas.stroke_rounded_rect(rect, Radius::BUTTON, 0.5, palette.hairline_strong);
    canvas.draw_text_centered(rect, label, TypeScale::BUTTON_SECONDARY, palette.ink.with_alpha(alpha));
}

/// Plain text link button (`Callout`, `ink2` by default).
pub fn draw_link_button(canvas: &mut Canvas, rect: Rect, label: &str, color: Color, hovered: bool, pressed: bool) {
    let c = if pressed { color.with_alpha(0.6) } else { color };
    canvas.draw_text_centered(rect, label, TypeScale::CALLOUT, c);
    if hovered {
        let tw = Canvas::measure_text(label, TypeScale::CALLOUT);
        let lx = rect.x + (rect.w - tw) * 0.5;
        let ly = rect.y + (rect.h + TypeScale::CALLOUT.size) * 0.5 - 1.0;
        canvas.draw_hairline_h(lx, ly, tw, c.with_alpha(0.55));
    }
}

/// Canopy toggle switch (`32×19` capsule, tinted Canopy in every window state).
pub fn draw_canopy_switch(canvas: &mut Canvas, x: f32, y: f32, on: bool, disabled: bool, palette: &Palette) -> Rect {
    let rect = Rect::new(x, y, 32.0, 19.0);
    let track_col = if on {
        if disabled {
            palette.canopy.with_alpha(0.4)
        } else {
            palette.canopy
        }
    } else {
        palette.ink.with_alpha(if disabled { 0.07 } else { 0.12 })
    };
    canvas.fill_rounded_rect(rect, 9.5, track_col);
    let thumb_x = if on { x + 32.0 - 17.0 - 1.0 } else { x + 1.0 };
    let thumb_cx = thumb_x + 8.5;
    let thumb_cy = y + 9.5;
    canvas.fill_circle(thumb_cx, thumb_cy + 0.6, 8.7, Color::BLACK.with_alpha(0.18));
    canvas.fill_circle(
        thumb_cx,
        thumb_cy,
        8.5,
        Color::WHITE.with_alpha(if disabled { 0.7 } else { 1.0 }),
    );
    rect
}

/// Shortcut keycap pill (`height 20`, `radius 5`, `mono 11pt`).
pub fn draw_keycap(canvas: &mut Canvas, x: f32, y: f32, text: &str, lit: bool, palette: &Palette) -> Rect {
    let tw = Canvas::measure_text(text, TypeScale::MONO);
    let rect = Rect::new(x, y, (tw + 10.0).max(22.0), 20.0);
    canvas.fill_rounded_rect(rect, Radius::KEYCAP_INLINE, palette.surface);
    let (border, bw) = if lit {
        (palette.canopy, 1.5)
    } else {
        (palette.hairline_strong, 0.5)
    };
    canvas.stroke_rounded_rect(rect, Radius::KEYCAP_INLINE, bw, border);
    canvas.draw_text_centered(rect, text, TypeScale::MONO, palette.ink2);
    rect
}

/// 6×6 status dot centered at `(cx, cy)`.
pub fn draw_status_dot(canvas: &mut Canvas, cx: f32, cy: f32, color: Color) {
    canvas.fill_circle(cx, cy, 3.0, color);
}

/// 16×16 step/task status glyph (`Components.swift:87-112`).
pub fn draw_step_glyph(
    canvas: &mut Canvas,
    x: f32,
    y: f32,
    status: StepGlyphStatus,
    backing: Color,
    palette: &Palette,
) {
    let cx = x + 8.0;
    let cy = y + 8.0;
    // Mask timeline vertical line behind glyph.
    canvas.fill_circle(cx, cy, 8.0, backing);
    match status {
        StepGlyphStatus::Done => {
            canvas.fill_circle(cx, cy, 8.0, palette.canopy_soft);
            canvas.draw_icon_check(cx, cy, 8.5, 1.6, palette.canopy);
        }
        StepGlyphStatus::Active => {
            canvas.fill_circle(cx, cy, 8.0, palette.canopy_soft);
            canvas.fill_circle(cx, cy, 3.0, palette.canopy);
        }
        StepGlyphStatus::Waiting => {
            canvas.stroke_circle(cx, cy, 5.5, 2.0, palette.hold);
        }
        StepGlyphStatus::Todo => {
            canvas.stroke_circle(cx, cy, 6.0, 1.0, palette.ink3);
        }
        StepGlyphStatus::Failed => {
            canvas.fill_circle(cx, cy, 8.0, palette.cutaway.with_alpha(0.14));
            canvas.draw_icon_cross(cx, cy, 8.0, 1.5, palette.cutaway);
        }
    }
}

/// Segmented control (`Dry-run | Background | Drive | Guide`) on a sunken track.
/// Each item is `(label, enabled)`. Returns each segment's rect.
pub fn draw_segmented_control(
    canvas: &mut Canvas,
    rect: Rect,
    items: &[(&str, bool)],
    selected: usize,
    palette: &Palette,
) -> Vec<Rect> {
    canvas.fill_rounded_rect(rect, Radius::SEGMENT_TRACK, palette.surface_sunken);
    if items.is_empty() {
        return Vec::new();
    }
    let pad = 2.0;
    let gap = 2.0;
    let count = items.len();
    let total_gap = gap * (count.saturating_sub(1) as f32);
    let seg_w = ((rect.w - 2.0 * pad - total_gap) / count as f32).max(1.0);
    let seg_h = (rect.h - 2.0 * pad).max(1.0);
    let mut out = Vec::with_capacity(count);

    for (i, &(label, enabled)) in items.iter().enumerate() {
        let sx = rect.x + pad + (i as f32) * (seg_w + gap);
        let sr = Rect::new(sx, rect.y + pad, seg_w, seg_h);
        let is_selected = i == selected;
        if is_selected {
            canvas.draw_drop_shadow(sr, Radius::SEGMENT, 0.0, 1.0, 1.5, Color::BLACK.with_alpha(0.08));
            canvas.fill_rounded_rect(sr, Radius::SEGMENT, palette.surface);
        }
        let style = TypeStyle::sans(
            12.0,
            if is_selected {
                FontWeight::Semibold
            } else {
                FontWeight::Regular
            },
        );
        let fg = if !enabled { palette.ink3 } else { palette.ink };
        canvas.draw_text_centered(sr, label, style, fg);
        out.push(sr);
    }
    out
}

/// Text input box (height 40, radius 8, `surface_sunken`, optional leading inset for mic button).
pub fn draw_text_input(
    canvas: &mut Canvas,
    rect: Rect,
    input: &TextInputState,
    placeholder: &str,
    focused: bool,
    leading_inset: f32,
    palette: &Palette,
) {
    canvas.fill_rounded_rect(rect, Radius::FIELD, palette.surface_sunken);
    let (border, bw) = if focused {
        (palette.canopy.with_alpha(0.60), 1.5)
    } else {
        (palette.hairline, 0.5)
    };
    canvas.stroke_rounded_rect(rect, Radius::FIELD, bw, border);

    let text_x = rect.x + leading_inset;
    let text_w = (rect.max_x() - 8.0 - text_x).max(0.0);
    let clip = Rect::new(text_x, rect.y + 2.0, text_w, rect.h - 4.0);
    canvas.push_clip(clip);

    let display = input.display_text();
    if display.is_empty() {
        canvas.draw_text_vcenter(text_x, rect.y, rect.h, placeholder, TypeScale::BODY, palette.ink3);
    } else {
        // Draw selection highlight if any.
        if let Some((sel_s, sel_e)) = input.selection_range() {
            let prefix_s: String = input.text().chars().take(sel_s).collect();
            let prefix_e: String = input.text().chars().take(sel_e).collect();
            let sx0 = text_x + Canvas::measure_text(&prefix_s, TypeScale::BODY);
            let sx1 = text_x + Canvas::measure_text(&prefix_e, TypeScale::BODY);
            let sel_rect = Rect::new(sx0, rect.y + 9.0, (sx1 - sx0).max(2.0), rect.h - 18.0);
            canvas.fill_rounded_rect(sel_rect, 3.0, palette.canopy_soft);
        }
        canvas.draw_text_vcenter(text_x, rect.y, rect.h, &display, TypeScale::BODY, palette.ink);
    }

    if focused {
        let preedit_len = input.ime_preedit().map(|s| s.chars().count()).unwrap_or(0);
        let prefix: String = display.chars().take(input.cursor() + preedit_len).collect();
        let caret_x = (text_x + Canvas::measure_text(&prefix, TypeScale::BODY)).min(rect.max_x() - 10.0);
        canvas.fill_rect(Rect::new(caret_x, rect.y + 10.0, 1.5, rect.h - 20.0), palette.canopy);
    }

    canvas.pop_clip();
}

/// Dropdown / combo-box field (`App to share` picker in Private mode).
pub fn draw_dropdown_field(
    canvas: &mut Canvas,
    rect: Rect,
    text: &str,
    is_placeholder: bool,
    open: bool,
    palette: &Palette,
) {
    canvas.fill_rounded_rect(rect, Radius::BUTTON, palette.surface);
    let (border, bw) = if open {
        (palette.canopy.with_alpha(0.70), 1.2)
    } else {
        (palette.hairline_strong, 0.7)
    };
    canvas.stroke_rounded_rect(rect, Radius::BUTTON, bw, border);
    let max_text_w = (rect.w - 30.0).max(8.0);
    let clipped = Canvas::truncate_tail(text, TypeScale::CALLOUT, max_text_w);
    let fg = if is_placeholder { palette.ink3 } else { palette.ink };
    canvas.draw_text_vcenter(rect.x + 10.0, rect.y, rect.h, &clipped, TypeScale::CALLOUT, fg);
    canvas.draw_icon_chevron_down(rect.max_x() - 12.0, rect.mid_y(), 8.5, palette.ink2);
}

/// Subtle right-edge scrollbar indicator for scrollable content viewports.
pub fn draw_scrollbar(canvas: &mut Canvas, viewport: Rect, content_height: f32, scroll_offset: f32, palette: &Palette) {
    if content_height <= viewport.h + 1.0 || viewport.h <= 12.0 {
        return;
    }
    let track_h = viewport.h - 8.0;
    let thumb_h = (track_h * (viewport.h / content_height)).clamp(20.0, track_h);
    let max_scroll = (content_height - viewport.h).max(1.0);
    let ratio = (scroll_offset / max_scroll).clamp(0.0, 1.0);
    let thumb_y = viewport.y + 4.0 + ratio * (track_h - thumb_h);
    let thumb = Rect::new(viewport.max_x() - 5.5, thumb_y, 3.0, thumb_h);
    canvas.fill_rounded_rect(thumb, 1.5, palette.ink.with_alpha(0.22));
}

/// Duration formatter matching `Components.swift:188-193` 1:1.
pub fn format_duration(seconds: f64) -> String {
    let s = seconds.max(0.0);
    if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{s:.0} s")
    } else if s < 3600.0 {
        format!("{:.0} min", s / 60.0)
    } else {
        format!("{:.0} h", s / 3600.0)
    }
}

/// Elapsed timer formatter matching `PopoverView.swift:369` (`m:ss`).
pub fn format_elapsed(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}
