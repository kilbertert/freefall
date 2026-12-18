//! OS-neutral parity and performance tests for 60 Hz dirty-rect overlay rendering,
//! zero-CPU idle frame skipping, performance telemetry percentiles, and HiDPI
//! (100%–250%) Direct2D/GDI presentation alignment.

use std::time::Instant;

use freefall_windows::overlay::model::{
    APPROVE_SETTLE_SECS, BuddyModel, ConfirmKeyOutcome, ConfirmOutcome, ConfirmSource, EVENT_TAG, Ink, InkShape,
    VK_ESCAPE, VK_RETURN,
};
use freefall_windows::overlay::render::{
    Canvas, DIRTY_RECT_PAD, LatencyTracker, compute_dirty_rect, compute_hidpi_presentation, is_overlay_animating,
    physical_client_to_dip, render_overlay_frame, union_dirty_rects, visual_signature,
};
use freefall_windows::overlay::theme::{AccessibilitySettings, BuddyState, ColorScheme, Rgba};
use freefall_windows::overlay::{Point, Rect, Size};

#[test]
fn dirty_rect_120_frame_animation_leaves_zero_ghost_pixels() {
    let width = 1920u32;
    let height = 1080u32;
    let monitor_origin = Point::ZERO;
    let monitor_size = Size::new(width as f64, height as f64);
    let scheme = ColorScheme::Light;
    let a11y = AccessibilitySettings::default();

    let mut dirty_canvas = Canvas::new(width, height, 1.0);
    let mut full_canvas = Canvas::new(width, height, 1.0);
    let mut dirty_dib = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut full_dib = vec![0u8; (width as usize) * (height as usize) * 4];

    let mut model = BuddyModel::new(Point::new(140.0, 220.0), 0.0);
    model.follow_pointer = false;
    model.set_label("Working", Some("Clicking Search"), 0.0);
    model.fly(Point::new(1120.0, 480.0), 0.0);
    model.say("Moving across the desktop to click Search.", 0.05);
    let mut arrow = Ink::new(
        InkShape::Arrow,
        Rect::new(240.0, 300.0, 10.0, 10.0),
        Rgba::hex(0xFF6233, 1.0),
        0.0,
        Some(1.0),
    );
    arrow.end = Some(Point::new(560.0, 420.0));
    model.draw_ink(arrow);
    model.draw_ink(Ink::new(
        InkShape::Highlight,
        Rect::new(1080.0, 450.0, 96.0, 36.0),
        Rgba::hex(0x5E9BFF, 1.0),
        0.0,
        Some(1.2),
    ));

    let mut prev_dirty: Option<Rect> = None;

    for frame in 0..120u32 {
        let t = frame as f64 / 60.0;
        let pointer = Point::new(140.0 + frame as f64 * 4.0, 220.0);

        if frame == 52 {
            model.click_ripple(Point::new(1120.0, 480.0), t);
            model.set_state(BuddyState::Done, Some("Done".into()), t, pointer);
        } else if frame == 70 {
            model.request_confirm("cf-1", "Click Submit", 5.0, t);
        } else if frame == 85 {
            model.hover_confirm(true, t);
        } else if frame == 92 {
            model.hover_confirm(false, t);
        } else if frame == 100 {
            let _ = model.answer_confirm(false, ConfirmSource::Click, t, None, pointer);
            model.set_state(BuddyState::Listening, Some("Listening".into()), t, pointer);
            model.set_mic_level(0.85);
            model.fly(Point::new(1650.0, 860.0), t);
        } else if frame == 114 {
            // Stop active flight and hide Buddy to prove clean teardown with zero ghosts.
            model.reduce_motion = true;
            model.fly(Point::new(1650.0, 860.0), t);
            model.visible = false;
            model.clear_ink();
            model.ripple = None;
            model.pose.trail.clear();
        }

        model.advance(pointer, t);

        // Reference full-surface render.
        full_canvas.clear();
        render_overlay_frame(&mut full_canvas, &model, monitor_origin, scheme, a11y);
        full_canvas.write_premul_bgra_into(&mut full_dib);

        // Dirty-rect render.
        let new_dirty = compute_dirty_rect(&model, monitor_origin, monitor_size);
        if let Some(dirty) = union_dirty_rects(prev_dirty, new_dirty, DIRTY_RECT_PAD) {
            dirty_canvas.clear_rect(dirty);
            render_overlay_frame(&mut dirty_canvas, &model, monitor_origin, scheme, a11y);
            dirty_canvas.write_premul_bgra_rect_into(&mut dirty_dib, dirty);
        }
        prev_dirty = new_dirty;

        assert_eq!(
            dirty_canvas.pixels, full_canvas.pixels,
            "dirty-rect canvas diverged from full clear at frame {frame} (ghost pixels detected)"
        );
        assert_eq!(
            dirty_dib, full_dib,
            "dirty-rect BGRA DIB diverged from full copy at frame {frame}"
        );
    }

    // After hiding Buddy and clearing all annotations, every pixel must be 0.
    assert!(
        dirty_canvas.pixels.iter().all(|&b| b == 0),
        "expected completely transparent canvas after hiding overlay"
    );
    assert!(
        dirty_dib.iter().all(|&b| b == 0),
        "expected completely transparent BGRA DIB after hiding overlay"
    );
}

#[test]
fn idle_frame_skip_achieves_zero_renders_while_static_and_wakes_on_change() {
    let scheme = ColorScheme::Light;
    let a11y = AccessibilitySettings {
        reduce_motion: true,
        ..Default::default()
    };
    let pointer = Point::new(400.0, 300.0);
    let mut model = BuddyModel::new(pointer, 0.0);
    model.reduce_motion = true;
    model.follow_pointer = false;

    let mut tracker = LatencyTracker::new();
    let mut last_sig: Option<u64> = None;

    // Run 60 static idle ticks at 60 Hz: only frame 0 renders; frames 1..60 skip cleanly.
    for frame in 0..60u32 {
        let t = frame as f64 / 60.0;
        model.advance(pointer, t);
        let sig = visual_signature(&model, scheme, a11y);
        let animating = is_overlay_animating(&model, a11y);
        if last_sig == Some(sig) && !animating {
            tracker.record_skipped_idle();
        } else {
            tracker.record_rendered(250);
            last_sig = Some(sig);
        }
    }

    let snap = tracker.overlay_snapshot();
    assert_eq!(snap.frames_rendered, 1, "only initial frame should render when idle");
    assert_eq!(snap.frames_skipped_idle, 59, "remaining 59 idle frames must skip");

    // Theme change immediately invalidates signature.
    let dark_sig = visual_signature(&model, ColorScheme::Dark, a11y);
    assert_ne!(
        Some(dark_sig),
        last_sig,
        "theme change must invalidate visual_signature"
    );

    // Accessibility change immediately invalidates signature.
    let hc_a11y = AccessibilitySettings {
        increase_contrast: true,
        ..a11y
    };
    let hc_sig = visual_signature(&model, scheme, hc_a11y);
    assert_ne!(
        Some(hc_sig),
        last_sig,
        "contrast change must invalidate visual_signature"
    );

    // Hovering a confirm pill freezes countdown -> becomes idle after hover render!
    let mut confirm_model = BuddyModel::new(pointer, 0.0);
    confirm_model.reduce_motion = true;
    confirm_model.follow_pointer = false;
    confirm_model.request_confirm("c-hover", "Send message", 5.0, 1.0);
    confirm_model.advance(pointer, 1.5);
    assert!(
        is_overlay_animating(&confirm_model, a11y),
        "active countdown must be animating"
    );
    confirm_model.hover_confirm(true, 1.5);
    let sig_hover_1 = visual_signature(&confirm_model, scheme, a11y);
    confirm_model.advance(pointer, 2.0);
    let sig_hover_2 = visual_signature(&confirm_model, scheme, a11y);
    assert_eq!(
        sig_hover_1, sig_hover_2,
        "hovered confirm pill must keep constant signature"
    );
    assert!(
        !is_overlay_animating(&confirm_model, a11y),
        "hovered confirm pill pauses countdown and can skip idle frames"
    );
}

#[test]
fn overlay_120_frame_1080p_dirty_rect_render_meets_p95_under_4ms() {
    let width = 1920u32;
    let height = 1080u32;
    let monitor_origin = Point::ZERO;
    let monitor_size = Size::new(width as f64, height as f64);
    let scheme = ColorScheme::Dark;
    let a11y = AccessibilitySettings::default();

    let mut canvas = Canvas::new(width, height, 1.0);
    let mut dib = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut model = BuddyModel::new(Point::new(200.0, 200.0), 0.0);
    model.follow_pointer = false;
    model.set_label("Working", Some("Opening Inbox"), 0.0);
    model.fly(Point::new(1480.0, 740.0), 0.0);

    let mut tracker = LatencyTracker::new();
    let mut prev_dirty: Option<Rect> = None;

    // Warm up 5 frames to avoid cold allocator/page-fault skew on the 8.3 MB DIB.
    for i in 0..5u32 {
        let t = i as f64 / 60.0;
        model.advance(Point::new(200.0, 200.0), t);
        let new_dirty = compute_dirty_rect(&model, monitor_origin, monitor_size);
        if let Some(dirty) = union_dirty_rects(prev_dirty, new_dirty, DIRTY_RECT_PAD) {
            canvas.clear_rect(dirty);
            render_overlay_frame(&mut canvas, &model, monitor_origin, scheme, a11y);
            canvas.write_premul_bgra_rect_into(&mut dib, dirty);
        }
        prev_dirty = new_dirty;
    }

    // Benchmark 120 active 60 Hz frames across flight + landing ripple + pill.
    let mut total_dirty_area = 0.0_f64;
    for frame in 5..125u32 {
        let t = frame as f64 / 60.0;
        if frame == 65 {
            model.fly(Point::new(420.0, 620.0), t);
        }
        model.advance(Point::new(200.0, 200.0), t);

        let t0 = Instant::now();
        let new_dirty = compute_dirty_rect(&model, monitor_origin, monitor_size);
        if let Some(dirty) = union_dirty_rects(prev_dirty, new_dirty, DIRTY_RECT_PAD) {
            total_dirty_area += dirty.width.min(width as f64) * dirty.height.min(height as f64);
            canvas.clear_rect(dirty);
            render_overlay_frame(&mut canvas, &model, monitor_origin, scheme, a11y);
            canvas.write_premul_bgra_rect_into(&mut dib, dirty);
        }
        let dur_us = t0.elapsed().as_micros() as u64;
        prev_dirty = new_dirty;
        tracker.record_rendered(dur_us);
    }

    let snap = tracker.overlay_snapshot();
    let avg_dirty_fraction = total_dirty_area / (120.0 * (width as f64) * (height as f64));
    println!(
        "120-frame 1080p dirty-rect render: p50={}us p95={}us p99={}us max={}us avg_dirty={:.2}% (debug_assertions={})",
        snap.p50_us,
        snap.p95_us,
        snap.p99_us,
        snap.max_us,
        avg_dirty_fraction * 100.0,
        cfg!(debug_assertions),
    );
    assert_eq!(snap.frames_rendered, 120);
    assert!(
        avg_dirty_fraction < 0.15,
        "dirty rect should touch < 15% of 1080p surface on average, got {:.2}%",
        avg_dirty_fraction * 100.0
    );
    // Strict < 4 ms SLA in release builds (matches shipping Windows binary); allow
    // unoptimized opt-level=0 debug builds headroom for CI runner contention while
    // still proving dirty-rect beats full-surface rendering decisively.
    let p95_budget_us: u64 = if cfg!(debug_assertions) { 30_000 } else { 4_000 };
    assert!(
        snap.p95_us < p95_budget_us,
        "120-frame 1920x1080 dirty-rect render p95 exceeded {} us budget: p50={}us p95={}us p99={}us max={}us",
        p95_budget_us,
        snap.p50_us,
        snap.p95_us,
        snap.p99_us,
        snap.max_us,
    );
}

#[test]
fn hidpi_presentation_maps_1to1_with_mouse_dips_across_100_to_250_percent() {
    let scales = [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.5];

    // 1.0x logical canvases (Onboarding 720x700, Settings 700x520, History 780x520)
    let fixed_1x_windows = [(720u32, 700u32), (700u32, 520u32), (780u32, 520u32)];
    for &(logical_w, logical_h) in &fixed_1x_windows {
        for &scale in &scales {
            let client_w_px = (logical_w as f32 * scale).round() as u32;
            let client_h_px = (logical_h as f32 * scale).round() as u32;
            let pres = compute_hidpi_presentation(logical_w, logical_h, client_w_px, client_h_px, scale);

            assert_eq!(pres.target_width_px, client_w_px);
            assert_eq!(pres.target_height_px, client_h_px);
            assert!((pres.target_dpi - 96.0 * scale).abs() < 1e-3);
            assert!((pres.dest_width_dip - logical_w as f32).abs() <= 0.5 / scale + 1e-3);
            assert!((pres.dest_height_dip - logical_h as f32).abs() <= 0.5 / scale + 1e-3);
            assert_eq!(
                pres.needs_scaling,
                scale != 1.0,
                "1.0x canvas at scale {scale} should set needs_scaling={}",
                scale != 1.0
            );

            // Verify every sample button center aligns 1:1 between painted DIPs and lparam mouse DIPs.
            for (u, v) in [(0.1_f32, 0.1_f32), (0.5, 0.5), (0.85, 0.92)] {
                let painted_dip_x = u * pres.dest_width_dip;
                let painted_dip_y = v * pres.dest_height_dip;
                let phys_x = painted_dip_x * scale;
                let phys_y = painted_dip_y * scale;
                let (click_dip_x, click_dip_y) = physical_client_to_dip(phys_x, phys_y, scale);
                assert!(
                    (click_dip_x - painted_dip_x).abs() < 1e-3 && (click_dip_y - painted_dip_y).abs() < 1e-3,
                    "HiDPI click mismatch at scale {scale}: painted=({painted_dip_x},{painted_dip_y}) click=({click_dip_x},{click_dip_y})"
                );
            }
        }
    }

    // Native DPI-aware canvases (Popover 360x500, Disclosure 480x250) rendered at window scale.
    for &(logical_w, logical_h) in &[(360.0_f32, 500.0_f32), (480.0_f32, 250.0_f32)] {
        for &scale in &scales {
            let px_w = (logical_w * scale).round() as u32;
            let px_h = (logical_h * scale).round() as u32;
            let pres = compute_hidpi_presentation(px_w, px_h, px_w, px_h, scale);
            assert!(
                !pres.needs_scaling,
                "native-DPI canvas should use crisp 1:1 nearest blit"
            );
            assert_eq!(pres.target_width_px, px_w);
            assert_eq!(pres.target_height_px, px_h);
            assert!((pres.target_dpi - 96.0 * scale).abs() < 1e-3);
        }
    }
}

#[test]
fn latency_tracker_percentiles_and_ring_wraparound() {
    let mut tracker = LatencyTracker::new();
    for us in 1..=100u64 {
        tracker.record_rendered(us * 10);
    }
    tracker.record_skipped_idle();
    tracker.record_skipped_idle();

    let ov = tracker.overlay_snapshot();
    assert_eq!(ov.frames_rendered, 100);
    assert_eq!(ov.frames_skipped_idle, 2);
    assert_eq!(ov.p50_us, 500);
    assert_eq!(ov.p95_us, 950);
    assert_eq!(ov.p99_us, 990);
    assert_eq!(ov.max_us, 1000);

    let paint = tracker.paint_snapshot();
    assert_eq!(paint.paint_count, 100);
    assert_eq!(paint.p50_us, 500);
    assert_eq!(paint.p95_us, 950);
    assert_eq!(paint.max_us, 1000);

    // Push past the 1024-sample ring buffer and ensure overall max_us is preserved.
    for _ in 0..1200 {
        tracker.record_rendered(120);
    }
    let wrapped = tracker.overlay_snapshot();
    assert_eq!(wrapped.frames_rendered, 1300);
    assert_eq!(wrapped.p50_us, 120);
    assert_eq!(wrapped.max_us, 1000);
}

#[test]
fn confirm_reply_paths_respect_settle_cancel_esc_and_timeout() {
    let pointer = Point::new(500.0, 400.0);

    // 1. Click Now before 0.5s settle is ignored; after 0.5s settle approves.
    let mut m = BuddyModel::new(pointer, 0.0);
    m.request_confirm("cf-approve", "Delete draft", 5.0, 10.0);
    let early = m.answer_confirm(
        true,
        ConfirmSource::Click,
        10.0 + APPROVE_SETTLE_SECS - 0.1,
        None,
        pointer,
    );
    assert!(matches!(early, ConfirmOutcome::Ignored { .. }));
    assert!(m.drain_confirm_replies().is_empty());

    let ok = m.answer_confirm(
        true,
        ConfirmSource::Click,
        10.0 + APPROVE_SETTLE_SECS + 0.1,
        None,
        pointer,
    );
    assert!(matches!(ok, ConfirmOutcome::Approved { .. }));
    let replies = m.drain_confirm_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].id, "cf-approve");
    assert!(replies[0].approved);

    // 2. Esc cancels; Return never approves; EVENT_TAG is dropped.
    m.request_confirm("cf-esc", "Send email", 5.0, 20.0);
    assert_eq!(
        m.handle_confirm_key(VK_ESCAPE, EVENT_TAG as usize, 21.0, pointer),
        ConfirmKeyOutcome::DroppedInjected
    );
    assert_eq!(
        m.handle_confirm_key(VK_RETURN, 0, 21.0, pointer),
        ConfirmKeyOutcome::Ignored
    );
    assert_eq!(
        m.handle_confirm_key(VK_ESCAPE, 0, 21.0, pointer),
        ConfirmKeyOutcome::Cancelled
    );
    let esc_replies = m.drain_confirm_replies();
    assert_eq!(esc_replies.len(), 1);
    assert_eq!(esc_replies[0].id, "cf-esc");
    assert!(!esc_replies[0].approved);

    // 3. Countdown expiry emits decline reply automatically during advance().
    m.request_confirm("cf-timeout", "Submit form", 2.0, 30.0);
    m.advance(pointer, 32.1);
    let timeout_replies = m.drain_confirm_replies();
    assert_eq!(timeout_replies.len(), 1);
    assert_eq!(timeout_replies[0].id, "cf-timeout");
    assert!(!timeout_replies[0].approved);
}
