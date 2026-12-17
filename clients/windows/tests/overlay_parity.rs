//! Comprehensive macOS-to-Windows 1:1 parity tests for the 60 Hz Companion
//! Buddy physics, Theme design tokens, Bezier flights, Speech Bubble,
//! Confirmation Pill anti-injection guards, legacy Ink, OwnWindows registry,
//! and pure-Rust RGBA/PNG renderer.

use freefall_windows::overlay::{
    APPROVE_SETTLE_SECS, AccessibilitySettings, Bubble, BubbleStyle, BuddyModel, BuddyState, Canvas, ColorScheme,
    ConfirmKeyOutcome, ConfirmOutcome, ConfirmReply, ConfirmSource, DEFAULT_INK_FADE_SECS, DisplayLayout, EVENT_TAG,
    Flight, FloatingSurfaceStyle, GUIDE_INK_SECONDS, InjectedInput, Ink, InkShape, MAX_INK_ITEMS, OverlayInputKind,
    OverlayLayerKind, OwnWindows, PhysicalMonitor, PillHit, PillLayout, Point, Rect, Rgba, Size,
    TERMINAL_STATE_RESET_SECS, VK_ESCAPE, VK_RETURN, buddy, drops_injected, duration, encode_png,
    exclude_from_capture_for_layer, fit_notice, gradient, live_injected_reason, measure_text, motion, ob, palette,
    polyline_duration, polyline_length, polyline_point, radius, render_buddy_sheet, render_overlay_frame,
    render_overlay_showcase, sdf_drop_canonical, should_exclude_companion, should_exclude_from_capture, space,
    truncate_text_to_width, typography,
};

fn approx(a: f64, b: f64, eps: f64) {
    assert!((a - b).abs() <= eps, "expected {a} ≈ {b} (eps {eps})");
}

// ---------------------------------------------------------------------------
// 1. Theme & Design Tokens
// ---------------------------------------------------------------------------

#[test]
fn canopy_light_and_dark_palette_match_macos_tokens() {
    let l = palette::resolve(ColorScheme::Light);
    let d = palette::resolve(ColorScheme::Dark);

    assert_eq!((l.canopy.hex_rgb(), d.canopy.hex_rgb()), (0xFF6233, 0xFF7246));
    assert_eq!((l.canopy_hi.hex_rgb(), d.canopy_hi.hex_rgb()), (0xFF8F61, 0xFF9C73));
    assert_eq!((l.canopy_deep.hex_rgb(), d.canopy_deep.hex_rgb()), (0xE34A1C, 0xF0582B));
    assert_eq!((l.canopy_soft.hex_rgb(), d.canopy_soft.hex_rgb()), (0xFF6233, 0xFF7246));
    approx(l.canopy_soft.a as f64, 0.12, 1e-6);
    approx(d.canopy_soft.a as f64, 0.16, 1e-6);

    assert_eq!((l.sky.hex_rgb(), d.sky.hex_rgb()), (0x5E9BFF, 0x7EAFFF));
    assert_eq!((l.hold.hex_rgb(), d.hold.hex_rgb()), (0xF2A600, 0xFFBB2E));
    assert_eq!((l.hold_deep.hex_rgb(), d.hold_deep.hex_rgb()), (0xD48A00, 0xE8A010));
    assert_eq!((l.cutaway.hex_rgb(), d.cutaway.hex_rgb()), (0xE3365A, 0xFF5577));
    assert_eq!((l.landed.hex_rgb(), d.landed.hex_rgb()), (0x1FA971, 0x38C98B));
    assert_eq!((l.ink.hex_rgb(), d.ink.hex_rgb()), (0x15171C, 0xF3F4F7));
    assert_eq!((l.ink2.hex_rgb(), d.ink2.hex_rgb()), (0x5A606C, 0xA4A9B5));
    assert_eq!((l.ink3.hex_rgb(), d.ink3.hex_rgb()), (0x8C919C, 0x6D7380));
    assert_eq!((l.hairline.hex_rgb(), d.hairline.hex_rgb()), (0x15171C, 0xFFFFFF));
    approx(l.hairline.a as f64, 0.10, 1e-6);
    approx(d.hairline.a as f64, 0.09, 1e-6);
    assert_eq!(
        (l.hairline_strong.hex_rgb(), d.hairline_strong.hex_rgb()),
        (0x15171C, 0xFFFFFF)
    );
    approx(l.hairline_strong.a as f64, 0.16, 1e-6);
    approx(d.hairline_strong.a as f64, 0.16, 1e-6);

    assert_eq!((l.surface.hex_rgb(), d.surface.hex_rgb()), (0xFFFFFF, 0x1D1F26));
    assert_eq!(
        (l.surface_sunken.hex_rgb(), d.surface_sunken.hex_rgb()),
        (0xF2F3F5, 0x15171C)
    );
    assert_eq!(
        (l.material_tint.hex_rgb(), d.material_tint.hex_rgb()),
        (0xFFFFFF, 0x1E2028)
    );
    approx(l.material_tint.a as f64, 0.72, 1e-6);
    approx(d.material_tint.a as f64, 0.78, 1e-6);
    assert_eq!((l.stratos.hex_rgb(), d.stratos.hex_rgb()), (0x0E1222, 0x0E1222));
}

#[test]
fn gradients_tokens_accessibility_and_buddy_geometry_match_spec() {
    let wait_grad = gradient::body_colors(BuddyState::Waiting, ColorScheme::Light);
    assert_eq!(wait_grad[1].hex_rgb(), 0xF2A600);
    assert_eq!(wait_grad[2].hex_rgb(), 0xD48A00);
    approx(wait_grad[0].a as f64, 0.85, 1e-6);

    let err_grad = gradient::body_colors(BuddyState::Error, ColorScheme::Dark);
    assert_eq!(err_grad[1].hex_rgb(), 0xFF5577);
    approx(err_grad[0].a as f64, 0.85, 1e-6);

    let idle_grad = gradient::body_colors(BuddyState::Idle, ColorScheme::Light);
    assert_eq!(
        [idle_grad[0].hex_rgb(), idle_grad[1].hex_rgb(), idle_grad[2].hex_rgb()],
        [0xFF8F61, 0xFF6233, 0xE34A1C]
    );
    assert_eq!(
        gradient::ALTITUDE.map(Rgba::hex_rgb),
        [0x8DB3EC, 0xC9D3EA, 0xF6C9A8, 0xF4A27C]
    );

    assert_eq!(radius::BUBBLE, 14.0);
    assert_eq!(radius::CARD, 10.0);
    assert_eq!(space::POPOVER_PADDING, 14.0);
    assert_eq!(
        (duration::MICRO, duration::FAST, duration::BASE, duration::SLOW),
        (0.12, 0.18, 0.24, 0.40)
    );
    assert_eq!(typography::BUBBLE.size, 13.5);
    assert_eq!(
        motion::resolve(motion::SNAPPY, false),
        motion::AnimationSpec::Spring(motion::SNAPPY)
    );
    assert_eq!(
        motion::resolve(motion::BUDDY, true),
        motion::AnimationSpec::EaseOut { duration: 0.20 }
    );

    // Floating surface honours reduce_transparency, increase_contrast, and FREEFALL_SOLID.
    let normal = FloatingSurfaceStyle::resolve(ColorScheme::Light, AccessibilitySettings::default());
    assert!(!normal.solid);
    assert_eq!(normal.border_width, 0.5);
    let hc = FloatingSurfaceStyle::resolve(
        ColorScheme::Light,
        AccessibilitySettings {
            increase_contrast: true,
            ..Default::default()
        },
    );
    assert!(hc.solid);
    assert_eq!(hc.fill.hex_rgb(), 0xFFFFFF);
    assert_eq!(hc.border_width, 1.0);
    approx(hc.border_color.a as f64, 0.35, 1e-6);

    // Buddy geometry & speeds.
    assert_eq!(buddy::SIZE, 28.0);
    assert_eq!(buddy::TIP, (3.0, 3.0));
    assert_eq!(buddy::TIP_TO_CENTER, (13.0, 13.0));
    assert_eq!(buddy::REST_OFFSET, (24.0, 20.0));
    assert_eq!(buddy::PILL_GAP, 22.0);
    assert_eq!(buddy::Speed::Slow.factor(), 0.65);
    assert_eq!(buddy::Speed::Normal.factor(), 1.0);
    assert_eq!(buddy::Speed::Fast.factor(), 1.6);
    approx(buddy::flight_duration(100.0, buddy::Speed::Normal), 0.55, 1e-9);
    approx(buddy::flight_duration(2000.0, buddy::Speed::Normal), 1.2, 1e-9);
    approx(buddy::flight_duration(900.0, buddy::Speed::Slow), 1.0 / 0.65, 1e-9);
    approx(buddy::flight_duration(900.0, buddy::Speed::Fast), 1.0 / 1.6, 1e-9);
    approx(buddy::arc_lift(200.0), 44.0, 1e-9);
    approx(buddy::arc_lift(1000.0), 110.0, 1e-9);

    // Onboarding OB contrast pairs meet WCAG AA (>= 4.5:1) in Light & Dark.
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        for (fg, bg) in [
            (ob::INK, ob::SURFACE),
            (ob::INK2, ob::SURFACE),
            (ob::INK, ob::CARD),
            (ob::ACCENT_TEXT, ob::CARD_ON),
            (ob::OK, ob::SURFACE),
            (ob::ACTION_TEXT, ob::ACTION),
        ] {
            let ratio = ob::contrast(fg.resolve(scheme).hex_rgb(), bg.resolve(scheme).hex_rgb());
            assert!(ratio >= 4.5, "WCAG AA failed for {scheme:?}: {ratio:.2}");
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Quadratic Bezier Flight, Tilt, Scale & 12-Dot Trail
// ---------------------------------------------------------------------------

#[test]
fn flight_bezier_arches_upward_with_exact_tilt_scale_and_12_trail_dots() {
    let f = Flight::plan(
        Point::new(100.0, 400.0),
        Point::new(700.0, 400.0),
        10.0,
        buddy::Speed::Normal,
    );
    assert!(f.control.y < 400.0, "flight must arch upward (negative Y)");
    approx(f.control.x, 400.0, 1e-6);
    approx(f.control.y, 400.0 - buddy::arc_lift(600.0), 1e-6);

    // Vertical flight (n.y == 0) picks n.x <= 0.
    let fv = Flight::plan(
        Point::new(300.0, 100.0),
        Point::new(300.0, 500.0),
        0.0,
        buddy::Speed::Normal,
    );
    assert!(fv.control.x <= 300.0);

    // Start, midpoint, and end poses.
    let p0 = f.pose(10.0);
    approx(p0.point.x, 100.0, 1e-6);
    approx(p0.point.y, 400.0, 1e-6);
    approx(p0.tilt, 0.0, 1e-6);
    approx(p0.scale, 1.0, 1e-6);

    let mid_t = 10.0 + f.duration * 0.5;
    let pm = f.pose(mid_t);
    assert!(pm.point.y < 400.0);
    assert!(pm.tilt.abs() <= buddy::MAX_TILT);
    approx(pm.scale, 1.12, 1e-6);

    let p1 = f.pose(10.0 + f.duration);
    approx(p1.point.x, 700.0, 1e-6);
    approx(p1.point.y, 400.0, 1e-6);
    approx(p1.tilt, 0.0, 1e-6);
    approx(p1.scale, 1.0, 1e-6);

    // Trail produces up to 12 dots, newest first, tapering 7..1 and alpha 0.45..0.
    let trail = f.trail(10.0 + f.duration - 0.05);
    assert_eq!(trail.len(), 12);
    approx(trail[0].diameter, 7.0, 1e-6);
    approx(trail[0].alpha, 0.45, 1e-6);
    approx(trail[11].diameter, 1.0, 1e-6);
    approx(trail[11].alpha, 0.0, 1e-6);
    assert!(f.trail(10.0 + f.duration).is_empty());

    // Polyline length, interpolation, and clamped duration.
    let pts = [Point::new(0.0, 0.0), Point::new(100.0, 0.0), Point::new(100.0, 100.0)];
    approx(polyline_length(&pts), 200.0, 1e-6);
    let mid = polyline_point(&pts, 0.5).unwrap();
    approx(mid.x, 100.0, 1e-6);
    approx(mid.y, 0.0, 1e-6);
    approx(polyline_duration(&pts, 10000.0), 0.2, 1e-6);
    approx(polyline_duration(&pts, 1.0), 6.0, 1e-6);
}

// ---------------------------------------------------------------------------
// 3. All 8 BuddyState Values, Resting Label Rule, Auto-Reset & Physics
// ---------------------------------------------------------------------------

#[test]
fn all_eight_states_resting_label_rule_and_four_second_reset() {
    assert_eq!(BuddyState::ALL.len(), 8);
    assert_eq!(BuddyState::from_protocol_label("Listening", false), BuddyState::Idle);
    assert_eq!(
        BuddyState::from_protocol_label("Listening", true),
        BuddyState::Listening
    );

    let mut m = BuddyModel::new(Point::new(100.0, 100.0), 0.0);
    // Resting label "Listening" with mic closed shows Idle + empty label (#1242).
    m.set_protocol_label("Listening", None, false, 1.0);
    assert_eq!(m.state, BuddyState::Idle);
    assert!(m.label_text.is_empty());

    // With mic open, "Listening" stays Listening.
    m.set_protocol_label("Listening", None, true, 1.2);
    assert_eq!(m.state, BuddyState::Listening);
    assert_eq!(m.label_text, "Listening");

    // Working truncates detail to 28 characters.
    let long_detail = "Typing into the very long search input field";
    m.set_protocol_label("Working", Some(long_detail), false, 2.0);
    assert_eq!(m.state, BuddyState::Working);
    assert_eq!(m.label_text.chars().count(), 28);

    // Error uses CompanionNotice.fit (<= 40 chars, word-boundary, strips trailing punctuation, adds ellipsis).
    m.show_error(
        "This is a very long error message that exceeds forty characters: clearly",
        3.0,
    );
    assert_eq!(m.state, BuddyState::Error);
    assert!(m.label_text.chars().count() <= 40);
    assert!(m.label_text.ends_with('…'));
    assert_eq!(fit_notice("Short error", 40), "Short error");
    assert_eq!(
        fit_notice("alpha beta gamma delta epsilon zeta eta theta", 20),
        "alpha beta gamma…"
    );

    // Error shake active during [0, 0.4s) and clears at >= 0.4s.
    m.advance(Point::new(100.0, 100.0), 3.03);
    assert!(m.pose.shake.abs() > 0.5 && m.pose.shake.abs() <= 6.0);
    m.advance(Point::new(100.0, 100.0), 3.45);
    assert_eq!(m.pose.shake, 0.0);

    // Error auto-resets to Idle after 4.0 s.
    m.advance(Point::new(100.0, 100.0), 3.0 + TERMINAL_STATE_RESET_SECS - 0.05);
    assert_eq!(m.state, BuddyState::Error);
    m.advance(Point::new(100.0, 100.0), 3.0 + TERMINAL_STATE_RESET_SECS + 0.05);
    assert_eq!(m.state, BuddyState::Idle);
    assert!(m.label_text.is_empty());

    // Done burst + 4.0 s auto-reset.
    m.set_state(BuddyState::Done, None, 10.0, Point::ZERO);
    assert!(m.done_burst(10.2).is_some());
    assert!(m.done_burst(10.65).is_none());
    m.advance(Point::ZERO, 10.75);
    assert!(m.burst_start.is_none());
    m.advance(Point::ZERO, 14.05);
    assert_eq!(m.state, BuddyState::Idle);
}

#[test]
fn spring_follow_breathing_mic_smoothing_and_preview_cancel() {
    // Spring physics (k=120, damp=2*sqrt(120)*0.72) moves toward pointer + restOffset (24, 20).
    let mut m = BuddyModel::new(Point::new(0.0, 0.0), 0.0);
    let target_ptr = Point::new(200.0, 150.0);
    let mut t = 0.0;
    for _ in 0..180 {
        t += 1.0 / 60.0;
        m.advance(target_ptr, t);
    }
    approx(m.pose.tip.x, 224.0, 0.5);
    approx(m.pose.tip.y, 170.0, 0.5);
    // Breathing starts > 2.0 s after last_state_change (0.0).
    assert!(m.pose.breath > 0.0 && m.pose.breath <= 1.0);

    // Mic level smooths faster on attack (40 ms) than release (180 ms).
    m.set_state(BuddyState::Listening, None, 5.0, target_ptr);
    m.set_mic_level(1.0);
    m.advance(target_ptr, 5.04);
    let after_attack = m.mic_level;
    assert!(after_attack > 0.55);
    let rings = m.mic_rings().unwrap();
    assert!(rings.secondary.is_some());
    m.set_mic_level(0.0);
    m.advance(target_ptr, 5.08);
    let drop = after_attack - m.mic_level;
    assert!(drop < after_attack * 0.4, "release should decay slower than attack");

    // Preview flight lands WITHOUT click ripple; cancel_preview flies home WITHOUT ripple.
    let target = Point::new(600.0, 300.0);
    m.preview(target, 6.0);
    assert!(m.is_previewing());
    let land_t = 6.0 + m.flight().unwrap().duration + 0.02;
    m.advance(target_ptr, land_t);
    assert!(m.ripple.is_none(), "preview flight must never emit click ripple");

    m.preview(target, 8.0);
    m.cancel_preview(target_ptr, 8.1);
    assert!(!m.is_previewing());
    let home = Point::new(target_ptr.x + buddy::REST_OFFSET.0, target_ptr.y + buddy::REST_OFFSET.1);
    assert_eq!(m.flight().unwrap().end, home);
    let home_t = 8.1 + m.flight().unwrap().duration + 0.02;
    m.advance(target_ptr, home_t);
    assert!(m.ripple.is_none(), "cancelled preview must not emit click ripple");

    // Normal flight DOES emit click ripple and fires landing token 50 ms after landing.
    let token = m.fly_with_landing(target, 10.0);
    let dur = m.flight().unwrap().duration;
    m.advance(target_ptr, 10.0 + dur + 0.01);
    assert!(m.ripple.is_some());
    assert!(m.drain_fired_landings().is_empty());
    m.advance(target_ptr, 10.0 + dur + 0.06);
    assert_eq!(m.drain_fired_landings(), vec![token]);
}

// ---------------------------------------------------------------------------
// 4. Speech Bubble Type-On, Hold, Fade & Left-Edge Flip
// ---------------------------------------------------------------------------

#[test]
fn bubble_type_on_hold_fade_caret_and_left_flip() {
    // 22 ms/char for short text, capped at 0.9 s for long text.
    let short = Bubble {
        text: "Hello world".into(), // 11 chars, 2 words
        style: BubbleStyle::Say,
        start: 10.0,
    };
    assert_eq!(short.visible_chars(10.0), 0);
    assert_eq!(short.visible_chars(10.0 + 0.022 * 5.0 + 0.001), 5);
    assert_eq!(short.visible_text(10.111), "Hello");
    approx(short.typed_duration(), 11.0 * 0.022, 1e-6);
    approx(short.hold_duration(), 3.0 + 0.04 * 2.0, 1e-6);
    let fade_start = short.fade_start();
    approx(short.opacity(fade_start - 0.01), 1.0, 1e-6);
    approx(short.opacity(fade_start + 0.2), 0.5, 1e-6);
    approx(short.y_offset(fade_start + 0.2), -2.0, 1e-6);
    assert!(!short.expired(fade_start + 0.39));
    assert!(short.expired(fade_start + 0.41));

    let long = Bubble {
        text: "a".repeat(200),
        style: BubbleStyle::Say,
        start: 0.0,
    };
    approx(long.typed_duration(), 0.9, 1e-6);
    assert_eq!(long.visible_chars(0.9), 200);

    let tr = Bubble {
        text: "search for Je".into(),
        style: BubbleStyle::Transcript,
        start: 0.0,
    };
    assert_eq!(tr.visible_chars(0.0), tr.char_count());
    assert!(!tr.expired(1000.0));
    assert!(tr.caret_visible(0.25));
    assert!(!tr.caret_visible(0.75));

    // Left-edge flip when center.x + 24 + 240 > screen_width.
    assert!(!Bubble::flips_left(700.0, 1200.0));
    assert!(Bubble::tail_on_left(700.0, 1200.0));
    assert!(Bubble::flips_left(940.0, 1200.0));
    assert!(!Bubble::tail_on_left(940.0, 1200.0));
    let layout = Bubble::layout(Point::new(940.0, 300.0), Size::new(1200.0, 800.0));
    assert!(layout.flipped && !layout.tail_on_left);
}

// ---------------------------------------------------------------------------
// 5. Confirmation Pill Hover Pause, Approve Settle, Esc-Only & EVENT_TAG Guard
// ---------------------------------------------------------------------------

#[test]
fn confirm_pill_hover_pause_settle_esc_no_return_and_strict_injected_drop() {
    assert_eq!(EVENT_TAG, 0x05C7_D1FE);
    assert!(InjectedInput::is_ours(EVENT_TAG as usize));
    assert!(!InjectedInput::is_ours(0));
    assert!(!InjectedInput::is_ours(0x1234));

    // Overlay WndProc filter drops ALL keyboard & mouse button events tagged EVENT_TAG.
    for msg in [
        0x0100u32, 0x0101, 0x0104, 0x0105, 0x0201, 0x0202, 0x0204, 0x0205, 0x0207, 0x0208, 0x020B, 0x020C,
    ] {
        let kind = OverlayInputKind::from_wm(msg);
        assert!(!drops_injected(kind, 0), "user message {msg:#x} must pass");
        assert!(
            drops_injected(kind, EVENT_TAG as usize),
            "Freefall-tagged message {msg:#x} must drop"
        );
    }

    // InjectedInput tracker enforces nested begin/end + 0.3 s grace window.
    let tracker = InjectedInput::new();
    assert!(!tracker.is_posting_at(50.0));
    tracker.begin();
    assert!(tracker.is_posting_at(50.0));
    tracker.begin();
    tracker.end_at(50.0);
    assert!(tracker.is_posting_at(50.0)); // outer post still active
    tracker.end_at(50.0);
    assert!(tracker.is_posting_at(50.0 + InjectedInput::GRACE_SECS * 0.5));
    assert!(!tracker.is_posting_at(50.0 + InjectedInput::GRACE_SECS + 0.01));

    // 1) Approve settle guard (< 0.5 s refused, >= 0.5 s accepted and logged).
    let mut m = BuddyModel::new(Point::ZERO, 100.0);
    m.request_confirm("c1", "Press Send", 10.0, 100.0);
    assert_eq!(m.state, BuddyState::Waiting);

    let early = m.answer_confirm(true, ConfirmSource::Click, 100.4, None, Point::ZERO);
    assert!(matches!(early, ConfirmOutcome::Ignored { .. }));
    assert!(m.confirm.is_some());
    assert_eq!(
        m.take_logs(),
        vec![format!(
            "confirmation c1: approval by click ignored: it came less than {APPROVE_SETTLE_SECS} s after the pill appeared"
        )]
    );

    // 2) Hover pauses countdown cleanly.
    m.hover_confirm(true, 101.0);
    approx(m.confirm.as_ref().unwrap().remaining(101.0), 9.0, 1e-6);
    approx(m.confirm.as_ref().unwrap().remaining(106.0), 9.0, 1e-6);
    m.hover_confirm(false, 106.0);
    approx(m.confirm.as_ref().unwrap().remaining(107.0), 8.0, 1e-6);

    // 3) Injected input (EVENT_TAG or posting+0.3s) NEVER approves for any source.
    tracker.begin();
    tracker.end_at(107.0);
    let reason_tag = live_injected_reason(Some(EVENT_TAG), &tracker, 108.0);
    assert_eq!(reason_tag, Some("the event was posted by Freefall"));
    let reason_post = live_injected_reason(None, &tracker, 107.15);
    assert_eq!(reason_post, Some("Freefall was posting input"));
    for reason in [reason_tag, reason_post] {
        for source in [
            ConfirmSource::Click,
            ConfirmSource::Key,
            ConfirmSource::Accessibility,
            ConfirmSource::Program,
        ] {
            let out = m.answer_confirm(true, source, 107.15, reason, Point::ZERO);
            assert!(matches!(out, ConfirmOutcome::Ignored { .. }));
        }
    }
    assert!(m.confirm.is_some());
    assert!(m.drain_confirm_replies().is_empty());

    // 4) Return key NEVER approves; tagged Esc is dropped; real Esc cancels!
    assert_eq!(
        m.handle_confirm_key(VK_RETURN, 0, 108.0, Point::ZERO),
        ConfirmKeyOutcome::Ignored
    );
    assert!(m.confirm.is_some(), "Return must never approve or dismiss confirmation");
    assert_eq!(
        m.handle_confirm_key(VK_ESCAPE, EVENT_TAG as usize, 108.0, Point::ZERO),
        ConfirmKeyOutcome::DroppedInjected
    );
    assert!(m.confirm.is_some());
    assert_eq!(
        m.handle_confirm_key(VK_ESCAPE, 0, 108.0, Point::ZERO),
        ConfirmKeyOutcome::Cancelled
    );
    assert!(m.confirm.is_none());
    assert_eq!(
        m.drain_confirm_replies(),
        vec![ConfirmReply {
            id: "c1".into(),
            approved: false
        }]
    );

    // 5) Genuine user click after settle approves & logs with source.
    m.request_confirm("c2", "Press Send", 5.0, 200.0);
    m.take_logs();
    let ok = m.answer_confirm(true, ConfirmSource::Click, 200.6, None, Point::ZERO);
    assert_eq!(
        ok,
        ConfirmOutcome::Approved {
            id: "c2".into(),
            source: ConfirmSource::Click
        }
    );
    assert_eq!(m.take_logs(), vec!["confirmation c2 approved (click)"]);
    assert_eq!(m.state, BuddyState::Working);

    // 6) Leaving Waiting while confirm pending auto-declines; timeout also declines.
    m.request_confirm("c3", "Delete file", 2.0, 300.0);
    m.set_state(BuddyState::Paused, None, 300.5, Point::ZERO);
    assert!(m.confirm.is_none());
    assert_eq!(
        m.drain_confirm_replies(),
        vec![
            ConfirmReply {
                id: "c2".into(),
                approved: true
            },
            ConfirmReply {
                id: "c3".into(),
                approved: false
            }
        ]
    );

    m.request_confirm("c4", "Submit form", 2.0, 400.0);
    m.advance(Point::ZERO, 402.1);
    assert!(m.confirm.is_none());
    assert_eq!(
        m.drain_confirm_replies(),
        vec![ConfirmReply {
            id: "c4".into(),
            approved: false
        }]
    );

    // 7) Pill layout hit-testing hits Cancel, Now, and Label Stop accurately.
    m.pose.tip = Point::new(300.0, 200.0);
    m.request_confirm("c5", "Press Search", 5.0, 500.0);
    let screen = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let layout = m.pill_layout_with(screen, measure_text).unwrap();
    let PillLayout::Confirm {
        cancel_btn, now_btn, ..
    } = layout
    else {
        panic!("expected confirm pill layout");
    };
    assert_eq!(
        BuddyModel::hit_test_pill(layout, Point::new(cancel_btn.mid_x(), cancel_btn.mid_y())),
        Some(PillHit::ConfirmCancel)
    );
    assert_eq!(
        BuddyModel::hit_test_pill(layout, Point::new(now_btn.mid_x(), now_btn.mid_y())),
        Some(PillHit::ConfirmNow)
    );
    assert_eq!(BuddyModel::hit_test_pill(layout, Point::new(10.0, 10.0)), None);
}

// ---------------------------------------------------------------------------
// 6. Legacy Ink & OwnWindows Registry + Capture Exclusion Policy
// ---------------------------------------------------------------------------

#[test]
fn legacy_ink_limits_fade_clip_and_own_windows_tracking() {
    let mut m = BuddyModel::new(Point::ZERO, 0.0);
    assert_eq!(GUIDE_INK_SECONDS, 6.0);
    assert_eq!(DEFAULT_INK_FADE_SECS, 0.8);
    assert_eq!(MAX_INK_ITEMS, 24);

    for i in 0..30 {
        let item = Ink::new(
            InkShape::Circle,
            Rect::new(i as f64 * 10.0, 20.0, 40.0, 40.0),
            palette::CANOPY.light,
            1.0 + i as f64 * 0.01,
            None,
        );
        m.draw_ink(item);
    }
    assert_eq!(m.ink.len(), 24, "must evict oldest beyond 24");
    assert_eq!(m.ink[0].id, 7);

    // Fade over last 0.8 s, removed once t > until.
    let first = &m.ink[0];
    approx(first.opacity(first.until - 0.8), 1.0, 1e-6);
    approx(first.opacity(first.until - 0.4), 0.5, 1e-6);
    approx(first.opacity(first.until), 0.0, 1e-6);
    assert!(InkShape::Rect.respects_clip());
    assert!(!InkShape::Label.respects_clip());

    m.advance(Point::ZERO, 20.0);
    assert!(m.ink.is_empty());

    // OwnWindows click-through & taking-clicks region registry.
    let ow = OwnWindows::new();
    ow.set_click_through(0, true); // null hwnd ignored
    ow.set_click_through(101, true);
    ow.set_pill_rect(Some(Rect::new(100.0, 200.0, 180.0, 34.0)));
    ow.set_taking_clicks("drawings", vec![Rect::new(50.0, 50.0, 40.0, 40.0)]);
    let snap = ow.snapshot();
    assert!(snap.click_through.contains(&101) && !snap.click_through.contains(&0));
    assert_eq!(snap.taking_clicks.len(), 2);
    // Pill rect is expanded by 2pt on all sides.
    assert!(ow.takes_click_at(Point::new(99.0, 210.0)));
    assert!(!ow.takes_click_at(Point::new(500.0, 500.0)));

    ow.set_draw_windows(vec![202, 203], true);
    assert_eq!(ow.draw_layer(), (vec![202, 203], true));

    // Capture affinity rule: WDA_EXCLUDEFROMCAPTURE unless drawings_visible && !private_mode.
    assert!(should_exclude_from_capture(false, false));
    assert!(should_exclude_from_capture(false, true));
    assert!(should_exclude_from_capture(true, true));
    assert!(!should_exclude_from_capture(true, false));
    assert!(should_exclude_companion(false));
    assert!(!should_exclude_companion(true));
}

// ---------------------------------------------------------------------------
// 7. Pure-Rust Anti-Aliased Canvas, Drop SDF, Clipping & PNG Encoder
// ---------------------------------------------------------------------------

fn verify_valid_png(bytes: &[u8], expected_w: u32, expected_h: u32) {
    assert!(bytes.len() > 64);
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let mut pos = 8;
    let mut saw_ihdr = false;
    let mut saw_idat = false;
    let mut saw_iend = false;
    while pos < bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data = &bytes[pos + 8..pos + 8 + len];
        let stored_crc = u32::from_be_bytes(bytes[pos + 8 + len..pos + 12 + len].try_into().unwrap());
        let calc_crc = freefall_windows::overlay::render::crc32_two(chunk_type, data);
        assert_eq!(
            stored_crc,
            calc_crc,
            "bad CRC on chunk {:?}",
            std::str::from_utf8(chunk_type)
        );
        match chunk_type {
            b"IHDR" => {
                saw_ihdr = true;
                let w = u32::from_be_bytes(data[0..4].try_into().unwrap());
                let h = u32::from_be_bytes(data[4..8].try_into().unwrap());
                assert_eq!((w, h), (expected_w, expected_h));
                assert_eq!(data[8], 8);
                assert_eq!(data[9], 6);
            }
            b"IDAT" => {
                saw_idat = true;
                assert_eq!(&data[0..2], &[0x78, 0x01]);
            }
            b"IEND" => saw_iend = true,
            _ => {}
        }
        pos += 12 + len;
    }
    assert!(saw_ihdr && saw_idat && saw_iend);
}

#[test]
fn drop_sdf_ink_clip_and_light_dark_png_showcases_render_cleanly() {
    // Exact DropShape geometry.
    approx(sdf_drop_canonical(Point::new(3.0, 3.0)), 0.0, 1e-6);
    approx(sdf_drop_canonical(Point::new(16.0, 16.0)), -9.0, 0.01);
    assert!(sdf_drop_canonical(Point::new(18.43, 7.34)).abs() < 0.02);
    assert!(sdf_drop_canonical(Point::new(7.34, 18.43)).abs() < 0.02);
    assert!(sdf_drop_canonical(Point::new(0.0, 0.0)) > 2.0);

    // BGRA conversion preserves premultiplied channels and swaps R/B.
    let mut small = Canvas::new(4, 4, 1.0);
    small.fill_solid(Rgba::hex(0xFF6233, 0.5));
    let bgra = small.to_premul_bgra();
    assert_eq!(bgra[0], small.pixels[2]);
    assert_eq!(bgra[1], small.pixels[1]);
    assert_eq!(bgra[2], small.pixels[0]);
    assert_eq!(bgra[3], small.pixels[3]);

    // Legacy Ink clip: Rect stays inside clip, Label ignores clip.
    let mut m = BuddyModel::new(Point::new(400.0, 400.0), 0.0);
    m.visible = false;
    let mut rect_ink = Ink::new(
        InkShape::Rect,
        Rect::new(10.0, 10.0, 80.0, 40.0),
        palette::CANOPY.light,
        0.0,
        None,
    );
    rect_ink.clip = Some(vec![Rect::new(0.0, 0.0, 40.0, 100.0)]);
    m.draw_ink(rect_ink);
    let mut label_ink = Ink::new(
        InkShape::Label,
        Rect::new(60.0, 10.0, 20.0, 20.0),
        palette::SKY.light,
        0.0,
        None,
    );
    label_ink.text = Some("Hi".into());
    label_ink.clip = Some(vec![Rect::new(0.0, 0.0, 10.0, 10.0)]);
    m.draw_ink(label_ink);
    let mut clip_canvas = Canvas::new(140, 80, 1.0);
    render_overlay_frame(
        &mut clip_canvas,
        &m,
        Point::ZERO,
        ColorScheme::Light,
        AccessibilitySettings::default(),
    );
    // Rect right border at x=90 must be clipped out (alpha == 0).
    let idx_clipped = (25 * 140 + 90) * 4 + 3;
    assert_eq!(clip_canvas.pixels[idx_clipped], 0);
    // Label pill centered at x=70, y=45 ignores clip and paints opaque pixels.
    let idx_label = (48 * 140 + 70) * 4 + 3;
    assert!(clip_canvas.pixels[idx_label] > 200);

    // Light & Dark BuddySheet and Showcase PNGs encode cleanly and differ visually.
    let a11y = AccessibilitySettings::default();
    let sheet_light = render_buddy_sheet(ColorScheme::Light, a11y, 0.3, 1.0);
    let sheet_dark = render_buddy_sheet(ColorScheme::Dark, a11y, 0.3, 1.0);
    let png_sl = encode_png(&sheet_light);
    let png_sd = encode_png(&sheet_dark);
    verify_valid_png(&png_sl, sheet_light.width, sheet_light.height);
    verify_valid_png(&png_sd, sheet_dark.width, sheet_dark.height);
    assert_ne!(sheet_light.pixels[0..4], sheet_dark.pixels[0..4]);

    let show_light = render_overlay_showcase(ColorScheme::Light, a11y, 1.0);
    let show_dark = render_overlay_showcase(ColorScheme::Dark, a11y, 1.0);
    let png_light = encode_png(&show_light);
    let png_dark = encode_png(&show_dark);
    verify_valid_png(&png_light, show_light.width, show_light.height);
    verify_valid_png(&png_dark, show_dark.width, show_dark.height);

    if let Ok(dir) = std::env::var("FREEFALL_OVERLAY_SHOT_DIR") {
        let out = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(out);
        let _ = std::fs::write(out.join("overlay-light.png"), &png_light);
        let _ = std::fs::write(out.join("overlay-dark.png"), &png_dark);
    }
}

// ---------------------------------------------------------------------------
// 8. Regression Tests: Mixed-DPI Layout, Text Truncation, Layer Capture Policy
// ---------------------------------------------------------------------------

#[test]
fn mixed_dpi_monitors_stay_disjoint_and_never_duplicate_buddy_or_pill() {
    // Classic mixed-DPI layout: 1080p@1.0 primary, 4K@2.0 on the right, 1440p@1.25 on the left.
    let layout = DisplayLayout::from_physical(&[
        PhysicalMonitor {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
        },
        PhysicalMonitor {
            left: 1920,
            top: 0,
            width: 3840,
            height: 2160,
            scale: 2.0,
        },
        PhysicalMonitor {
            left: -2560,
            top: 0,
            width: 2560,
            height: 1440,
            scale: 1.25,
        },
    ]);
    assert_eq!(layout.monitors.len(), 3);
    let m1 = layout.monitors[0];
    let m2 = layout.monitors[1];
    let m3 = layout.monitors[2];

    // Monitor 2 starts at logical x = 1920 (NOT 1920/2 = 960), strictly disjoint from Monitor 1.
    approx(m1.logical.x, 0.0, 1e-6);
    approx(m1.logical.width, 1920.0, 1e-6);
    approx(m2.logical.x, 1920.0, 1e-6);
    approx(m2.logical.width, 1920.0, 1e-6);
    approx(m3.logical.max_x(), 0.0, 1e-6);

    for i in 0..layout.monitors.len() {
        for j in (i + 1)..layout.monitors.len() {
            assert!(
                !layout.monitors[i]
                    .logical
                    .intersects_strictly(layout.monitors[j].logical),
                "monitors {i} and {j} overlap: {:?} vs {:?}",
                layout.monitors[i].logical,
                layout.monitors[j].logical
            );
        }
    }

    // Round-trip physical <-> logical mapping on Monitor 2 (4K@2.0).
    let log_m2_center = layout.physical_to_logical(3840.0, 1080.0);
    approx(log_m2_center.x, 2880.0, 1e-6);
    approx(log_m2_center.y, 540.0, 1e-6);
    let phys_back = layout.logical_to_physical(log_m2_center.x, log_m2_center.y);
    approx(phys_back.x, 3840.0, 1e-6);
    approx(phys_back.y, 1080.0, 1e-6);

    // Buddy + Confirmation Pill on Monitor 2 renders pill ONLY on Monitor 2, never on Monitor 1.
    let mut model = BuddyModel::new(log_m2_center, 0.0);
    model.follow_pointer = false;
    model.pose.tip = log_m2_center;
    model.request_confirm("m2-confirm", "Press Search", 5.0, 0.0);

    let mut c1 = Canvas::with_physical_size(1920, 1080, 1.0);
    let mut c2 = Canvas::with_physical_size(1920, 1080, 1.0);
    let a11y = AccessibilitySettings::default();
    let p1 = render_overlay_frame(&mut c1, &model, m1.logical.origin(), ColorScheme::Light, a11y);
    let p2 = render_overlay_frame(&mut c2, &model, m2.logical.origin(), ColorScheme::Light, a11y);
    assert!(p1.is_none(), "pill on Monitor 2 must never duplicate onto Monitor 1");
    let pill = p2.expect("pill must render on Monitor 2");
    assert!(pill.frame().x >= 1920.0 && pill.frame().max_x() <= 3840.0);

    // Physical rect published to OwnWindows lands squarely inside Monitor 2 physical bounds [1920..5760].
    let phys_pill = layout.logical_rect_to_physical(pill.frame());
    assert!(phys_pill.x >= 1920.0 && phys_pill.max_x() <= 5760.0);
    assert!(phys_pill.y >= 0.0 && phys_pill.max_y() <= 2160.0);
}

#[test]
fn long_confirm_summary_and_ink_label_truncate_without_overlapping_controls() {
    let long_summary = "Click the permanently delete all archived production databases button immediately right now";
    let trunc_confirm = truncate_text_to_width(long_summary, typography::LABEL.size, 240.0);
    assert!(trunc_confirm.ends_with('…'));
    assert!(measure_text(&trunc_confirm, typography::LABEL.size) <= 240.0 + 1e-6);

    let trunc_label = truncate_text_to_width(long_summary, typography::HEADLINE.size, 280.0);
    assert!(trunc_label.ends_with('…'));
    assert!(measure_text(&trunc_label, typography::HEADLINE.size) <= 280.0 + 1e-6);

    // Render confirmation pill with long summary and verify pixels strictly between summary and "in N s" remain clean.
    let mut model = BuddyModel::new(Point::new(300.0, 100.0), 0.0);
    model.follow_pointer = false;
    model.pose.tip = Point::new(300.0, 100.0);
    model.request_confirm("long-1", long_summary, 5.0, 0.0);

    let mut canvas = Canvas::new(640, 220, 1.0);
    let layout = render_overlay_frame(
        &mut canvas,
        &model,
        Point::ZERO,
        ColorScheme::Light,
        AccessibilitySettings {
            force_solid: true,
            ..Default::default()
        },
    )
    .expect("confirm pill rendered");
    let PillLayout::Confirm {
        frame,
        divider_x,
        cancel_btn,
        now_btn,
        ..
    } = layout
    else {
        panic!("expected confirm pill");
    };
    assert!(divider_x > frame.x + 240.0 + 36.0);
    assert!(cancel_btn.x > divider_x);
    assert!(now_btn.x > cancel_btn.max_x());

    // Sample the vertical strip at x = frame.x + 6 + 22 + 8 + 244 (the 8pt gap between truncated summary and "in 5 s").
    // Because the summary was truncated <= 240 DIPs, that gap must remain solid surface white (no ink bleed).
    let gap_x = (frame.x + 6.0 + 22.0 + 8.0 + 244.0).round() as usize;
    let mid_y = frame.mid_y().round() as usize;
    let idx = (mid_y * canvas.width as usize + gap_x) * 4;
    assert!(
        canvas.pixels[idx] > 240 && canvas.pixels[idx + 1] > 240 && canvas.pixels[idx + 2] > 240,
        "summary text bled into the gap before 'in N s': rgba={:?}",
        &canvas.pixels[idx..idx + 4]
    );
}

#[test]
fn companion_and_drawing_capture_exclusion_follow_spec_3_7() {
    // Companion overlay defaults to WDA_EXCLUDEFROMCAPTURE even when drawings are visible in full-screen mode.
    assert!(exclude_from_capture_for_layer(
        OverlayLayerKind::Companion,
        false,
        true,
        false
    ));
    assert!(exclude_from_capture_for_layer(
        OverlayLayerKind::Companion,
        false,
        false,
        false
    ));
    assert!(exclude_from_capture_for_layer(
        OverlayLayerKind::Companion,
        false,
        true,
        true
    ));
    // Companion switches to WDA_NONE only when Settings > Privacy > "Let the model see Freefall" is on.
    assert!(!exclude_from_capture_for_layer(
        OverlayLayerKind::Companion,
        true,
        false,
        true
    ));

    // Drawing overlay is visible to capture ONLY when drawings_visible && !private_mode.
    assert!(!exclude_from_capture_for_layer(
        OverlayLayerKind::Drawing,
        false,
        true,
        false
    ));
    assert!(exclude_from_capture_for_layer(
        OverlayLayerKind::Drawing,
        true,
        false,
        false
    ));
    assert!(exclude_from_capture_for_layer(
        OverlayLayerKind::Drawing,
        true,
        true,
        true
    ));
}
