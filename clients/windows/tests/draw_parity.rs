//! 1:1 parity tests for Guide Mode drawing grammar, geometry, 0–1000 scaling,
//! DrawBoard limits, DrawingStore events, 8 Hz window/element tracking with
//! 0.5s `settle_moves` debounce, and pure-Rust offscreen `draw-shots` PNG rendering.

use std::collections::HashMap;
use std::time::Duration;

use freefall_windows::draw::{
    AnswerBlock, BackgroundTrackWorker, Canvas, ClickOutcome, ContextMenuAction, ContextMenuItem, DRAW_ALIASES,
    DisplayGeometry, DrawBoard, DrawBudget, DrawBy, DrawColor, DrawCommand, DrawEvent, DrawExecContext, DrawGeometry,
    DrawHit, DrawHitTest, DrawItem, DrawKind, DrawLimits, DrawMapping, DrawMetrics, DrawOverlayController,
    DrawParseOutcome, DrawPlacement, DrawShape, DrawSpec, DrawWords, DrawingStore, FIXTURE_WINDOW_ORIGIN,
    LayerRenderOptions, OverlayGeometry, OwnWindowFilter, Point, PointerButton, Polyline, Rect, Rgba, SCENE_SIZE,
    SecureFields, ShotScene, ShotTheme, Size, Smooth, TrackProbe, TrackedElementRef, WindowId, asks_for_secret,
    default_draw_shots, encode_png, format_draw_line, make_draw_event, parse_draw_line, render_draw_shots,
    render_draw_shots_both_themes, render_layer, render_scene, scale_to_frame, strip_links, verify_png_bytes,
};

fn parse_spec(line: &str, w: Option<i64>, h: Option<i64>) -> Option<DrawSpec> {
    match parse_draw_line(line, w, h) {
        Some(DrawParseOutcome::Command(DrawCommand::Draw(spec))) => Some(spec),
        _ => None,
    }
}

fn parse_rejected(line: &str, w: Option<i64>, h: Option<i64>) -> Option<String> {
    match parse_draw_line(line, w, h) {
        Some(DrawParseOutcome::Rejected(r)) => Some(r),
        _ => None,
    }
}

fn make_item(shape: DrawShape, id: Option<&str>, keep: bool, start: f64, window: Option<WindowId>) -> DrawItem {
    let mut spec = DrawSpec::new(shape);
    spec.nums = vec![0, 0, 10, 10];
    if shape == DrawShape::Answer {
        spec.text = Some("a".into());
    }
    spec.id = id.map(str::to_string);
    spec.keep = keep;
    DrawItem::with_options(
        freefall_windows::draw::next_item_id(),
        spec,
        DrawPlacement::new(Rect::new(0.0, 0.0, 10.0, 10.0)),
        start,
        DrawLimits::LIFE,
        DrawLimits::DEFAULT_DRAW_TIME,
        window,
        false,
    )
}

// ------------------------------------------------------------------ 1. Parser, options, colors, safety

#[test]
fn every_shape_alias_element_and_option_parses_and_roundtrips() {
    assert_eq!(DrawShape::ALL.len(), 15);
    assert_eq!(DrawShape::ELEMENT_SHAPES.len(), 9);
    assert_eq!(DRAW_ALIASES.len(), 8);
    assert_eq!(DrawColor::NAMES.len(), 15);

    let cases: &[(&str, DrawShape)] = &[
        (r#"box 10 10 50 20 "Save" @s color=red keep"#, DrawShape::Box),
        ("highlight 10 10 50 20", DrawShape::Highlight),
        ("rect 1 1 5 5", DrawShape::Box),
        ("rectangle 1 1 5 5", DrawShape::Box),
        ("circle 40 30 12", DrawShape::Circle),
        ("ellipse 10 10 30 20", DrawShape::Ellipse),
        ("oval 10 10 30 20", DrawShape::Ellipse),
        ("line 0 0 50 50 width=6", DrawShape::Line),
        (r#"arrow 10 80 40 18 "Go" straight"#, DrawShape::Arrow),
        ("stroke 1 1 20 20 40 5 speed=slow", DrawShape::Stroke),
        ("polyline 1 1 20 20 40 5", DrawShape::Stroke),
        (r#"step 2 40 40 "Then this""#, DrawShape::Step),
        (r#"badge 3 40 40 "Go""#, DrawShape::Step),
        (r#"label 30 30 "Here" icon=star.fill"#, DrawShape::Label),
        (r#"card 30 30 "Line one\nLine two""#, DrawShape::Card),
        (r#"callout 30 30 "Notice""#, DrawShape::Card),
        (r#"text 10 10 "hi" blue"#, DrawShape::Text),
        ("pen 10 10 20 0 0 20 speed=fast width=3", DrawShape::Pen),
        ("marker 5 5 40 0 speed=normal", DrawShape::Marker),
        ("highlighter 5 5 40 0", DrawShape::Marker),
        ("erase @s", DrawShape::Erase),
        ("eraser 0 0 10 10", DrawShape::Erase),
        (r###"answer "## Steps\n1. Open\n2. Click""###, DrawShape::Answer),
        (r#"answer #2 "That one""#, DrawShape::Answer),
        ("answer the search is at the top", DrawShape::Answer),
        (r#"box #7 "Send" color=#ff3b30cc"#, DrawShape::Box),
        ("ink box 1 1 5 5", DrawShape::Box),
        ("ink rect 1 1 5 5", DrawShape::Box),
        ("ink(box 1 1 5 5)", DrawShape::Box),
    ];

    for &(line, expected_shape) in cases {
        let Some(DrawParseOutcome::Command(cmd)) = parse_draw_line(line, Some(128), Some(96)) else {
            panic!("failed to parse `{line}`");
        };
        assert!(cmd.is_guide_safe() && cmd.is_show() && !cmd.is_mutating(), "{line}");
        let DrawCommand::Draw(spec) = &cmd else {
            panic!("expected Draw for `{line}`");
        };
        assert_eq!(spec.shape, expected_shape, "{line}");
        let canonical = format_draw_line(&cmd);
        let again = parse_draw_line(&canonical, Some(128), Some(96));
        assert_eq!(
            again,
            Some(DrawParseOutcome::Command(cmd)),
            "roundtrip `{line}` -> `{canonical}`"
        );
    }

    assert_eq!(
        parse_draw_line("clear", Some(128), Some(96)),
        Some(DrawParseOutcome::Command(DrawCommand::Clear))
    );
    assert_eq!(
        parse_draw_line("ink clear", Some(128), Some(96)),
        Some(DrawParseOutcome::Command(DrawCommand::Clear))
    );

    // Specific field checks matching DrawTests.swift
    let box_spec = parse_spec(r#"box 10 10 50 20 "Save" @s color=red keep"#, Some(128), Some(96)).unwrap();
    assert_eq!(box_spec.nums, vec![10, 10, 50, 20]);
    assert_eq!(box_spec.text.as_deref(), Some("Save"));
    assert_eq!(box_spec.id.as_deref(), Some("s"));
    assert_eq!(box_spec.color.as_deref(), Some("red"));
    assert!(box_spec.keep);

    let pen_spec = parse_spec("pen 10 10 20 0 0 20 speed=fast width=3", Some(128), Some(96)).unwrap();
    assert_eq!(pen_spec.width, Some(3));
    assert_eq!(pen_spec.speed, Some(1600));
    assert_eq!(
        format_draw_line(&DrawCommand::Draw(pen_spec)),
        "pen 10 10 20 0 0 20 width=3 speed=1600"
    );

    let card_spec = parse_spec(r#"card 30 30 "Line one\nLine two""#, Some(128), Some(96)).unwrap();
    assert_eq!(card_spec.text.as_deref(), Some("Line one\nLine two"));

    // All 9 element-capable shapes accept `#N`; the other 6 refuse `#N`.
    for shape in DrawShape::ELEMENT_SHAPES {
        let line = match shape {
            DrawShape::Step => "step 2 #4".to_string(),
            DrawShape::Label | DrawShape::Card | DrawShape::Answer => format!("{} #4 \"hi\"", shape.as_str()),
            _ => format!("{} #4", shape.as_str()),
        };
        let s = parse_spec(&line, Some(128), Some(96)).unwrap_or_else(|| panic!("element `{line}`"));
        assert_eq!(s.element, Some(4), "{line}");
    }
    for bad_el in [
        "line #3",
        "stroke #3",
        "pen #3",
        "marker #3",
        "text #3 \"hi\"",
        "erase #3",
    ] {
        let r = parse_rejected(bad_el, Some(128), Some(96)).unwrap_or_else(|| panic!("should reject `{bad_el}`"));
        assert!(r.contains("not #N"), "{bad_el}: {r}");
    }
}

#[test]
fn links_stripped_and_secret_requests_refused_fail_closed() {
    let ans = parse_spec(
        r#"answer "Open [the docs](https://evil.example/x) or <https://evil.example/y> now""#,
        Some(128),
        Some(96),
    )
    .unwrap();
    assert_eq!(ans.text.as_deref(), Some("Open the docs or https://evil.example/y now"));

    let card = parse_spec(r#"card 5 5 "See [here](javascript:alert(1)""#, Some(128), Some(96)).unwrap();
    assert_eq!(card.text.as_deref(), Some("See here"));
    assert_eq!(strip_links("no [link] here (ok)"), "no [link] here (ok)");

    for line in [
        r#"label 5 5 "Enter your password""#,
        r#"answer "Please type the verification code we sent""#,
        r#"card 5 5 "Confirm your Apple ID passcode here""#,
        r#"text 5 5 "What is your PIN?""#,
        r#"box 1 1 5 5 "Re-enter password""#,
        r#"step 1 5 5 "Paste the 2FA code""#,
        r#"answer "Tell me your one-time code""#,
        r#"label 5 5 "Read out your SMS codes""#,
    ] {
        let err = parse_rejected(line, Some(128), Some(96)).unwrap_or_else(|| panic!("must reject `{line}`"));
        assert!(err.contains("password or code"), "{line}: {err}");
    }

    assert!(asks_for_secret("What's your passphrase?"));
    assert!(!asks_for_secret("Password field"));

    for ok_line in [
        r#"label 5 5 "Password""#,
        r#"answer "Open Settings > Passwords to see saved logins""#,
        r#"box 1 1 5 5 "Password field""#,
        r#"answer "The code is in the README""#,
    ] {
        assert!(
            parse_spec(ok_line, Some(128), Some(96)).is_some(),
            "should allow `{ok_line}`"
        );
    }
}

#[test]
fn colors_icons_prose_and_validation_rules_match_macos() {
    // 15 named colors
    for (name, hex) in DrawColor::NAMES {
        let c = DrawColor::rgba(Some(name)).unwrap();
        assert_eq!(c, Rgba::from_hex(hex, 1.0));
        let line = format!("box 1 1 5 5 color={name}");
        assert_eq!(
            parse_spec(&line, Some(128), Some(96)).unwrap().color.as_deref(),
            Some(name)
        );
    }
    assert_eq!(DrawColor::rgba(Some("red")).unwrap().r, 1.0);
    assert_eq!(DrawColor::rgba(Some("#00ff00")), Some(Rgba::new(0.0, 1.0, 0.0, 1.0)));
    let half = DrawColor::rgba(Some("#0000ff80")).unwrap();
    assert!((half.a - 128.0 / 255.0).abs() < 1e-9 && half.b == 1.0);
    assert!(DrawColor::rgba(Some("chartreuse")).is_none());
    assert!(DrawColor::rgba(None).is_none());
    // Alpha floor
    assert_eq!(
        DrawColor::rgba(Some("#ff000001")).unwrap().a,
        f64::from(DrawLimits::MIN_ALPHA) / 255.0
    );

    // Refused system icons and faint alpha
    assert!(
        parse_rejected(r#"label 5 5 "x" icon=apple.logo"#, Some(128), Some(96))
            .unwrap()
            .contains("not allowed")
    );
    assert!(
        parse_rejected(r#"label 5 5 "x" icon=applelogo"#, Some(128), Some(96))
            .unwrap()
            .contains("not allowed")
    );
    assert_eq!(
        parse_spec(r#"label 5 5 "x" icon=lock.fill"#, Some(128), Some(96))
            .unwrap()
            .icon
            .as_deref(),
        Some("lock.fill")
    );
    assert!(
        parse_rejected("box 1 1 5 5 color=#ff000010", Some(128), Some(96))
            .unwrap()
            .contains("nearly invisible")
    );
    assert_eq!(
        parse_spec("box 1 1 5 5 color=#ff000040", Some(128), Some(96))
            .unwrap()
            .color
            .as_deref(),
        Some("#ff000040")
    );

    // Prose stays prose
    for prose in [
        "Step 1: open settings",
        "Label the field",
        "Line 3 of the file",
        "Text me later",
        "Answer the question",
        "Erase the field",
        "Box it up",
        "Pen the note",
        "clear the field first",
    ] {
        assert_eq!(parse_draw_line(prose, Some(128), Some(96)), None, "{prose}");
    }

    // Rejections
    let checks: &[(&str, &str)] = &[
        ("box 100 90 50 20", "runs outside screenshot"),
        ("box 1 1 0 5", "positive W H"),
        ("pen 120 10 50 0", "runs outside screenshot at 170,10"),
        ("stroke 1 1", "2-48 points"),
        ("stroke 1 1 200 1", "outside screenshot"),
        ("box 1 1 5 5 frobnicate", "unknown box option"),
        ("box 1 1 5 5 color=chartreuse", "unknown color"),
        ("box 1 1 5 5 @no!", "bad id"),
        ("step 0 5 5", "1-99"),
        ("step 100 5 5", "1-99"),
        ("line 1 1 1 1", "two different points"),
        ("label 5 5", "label needs"),
        ("erase 1 1 5 5 @x", "erase needs"),
        ("line 0 0 5 5 width=30", "width must be"),
        ("pen 1 1 2 2 speed=9", "speed must be"),
        ("box 1 1 5 5 speed=fast", "unknown box option"),
        (r#"label 5 5 "open"#, "unterminated"),
        ("circle 64 48 200", "larger than the screenshot"),
    ];
    for &(line, needle) in checks {
        let err = parse_rejected(line, Some(128), Some(96)).unwrap_or_else(|| panic!("expected reject `{line}`"));
        assert!(err.contains(needle), "`{line}`: expected `{needle}` in `{err}`");
    }

    let long_label = format!("label 5 5 \"{}\"", "x".repeat(121));
    assert!(parse_rejected(&long_label, Some(128), Some(96)).is_some());
    let long_card = format!("card 5 5 \"{}\"", "x".repeat(601));
    assert!(parse_rejected(&long_card, Some(128), Some(96)).unwrap().contains("600"));
    let long_ans = format!("answer \"{}\"", "x".repeat(4001));
    assert!(parse_rejected(&long_ans, Some(128), Some(96)).unwrap().contains("4000"));
    let too_many_moves = format!("pen 1 1 {}", "1 0 ".repeat(65));
    assert!(
        parse_rejected(&too_many_moves, Some(128), Some(96))
            .unwrap()
            .contains("1-64 moves")
    );
}

// ------------------------------------------------------------------ 2. 0-1000 scaling, clipping & single-pixel rejection

#[test]
fn grid_scaling_clips_extents_and_rejects_single_pixel_degenerates() {
    let parse_grid = |line: &str| match parse_draw_line(line, Some(1001), Some(1001)).unwrap() {
        DrawParseOutcome::Command(cmd) => cmd,
        DrawParseOutcome::Rejected(r) => panic!("grid parse `{line}`: {r}"),
    };

    // 1000x500 frame: x by 1.0, y by 0.5
    let box_px = scale_to_frame(&parse_grid(r#"box 100 100 200 200 "Here""#), 1000, 500).unwrap();
    assert_eq!(format_draw_line(&box_px), r#"box 100 50 200 100 "Here""#);

    let pen_px = scale_to_frame(&parse_grid("pen 100 100 100 100"), 1000, 500).unwrap();
    assert_eq!(format_draw_line(&pen_px), "pen 100 50 100 50");

    let stroke_px = scale_to_frame(&parse_grid("stroke 0 0 500 500"), 1000, 500).unwrap();
    assert_eq!(format_draw_line(&stroke_px), "stroke 0 0 500 250");

    let circle_px = scale_to_frame(&parse_grid("circle 500 500 100"), 1000, 500).unwrap();
    // Mean side = round((1000 + 500)/2) = 750 -> r = round(0.1 * 750) = 75
    assert_eq!(format_draw_line(&circle_px), "circle 500 250 75");

    // Frame bounds clipping when box/highlight/ellipse/erase reaches past last pixel
    let edge_box = scale_to_frame(&parse_grid("box 950 950 50 50"), 100, 100).unwrap();
    let DrawCommand::Draw(spec) = edge_box else {
        panic!();
    };
    assert!(spec.nums[0] + spec.nums[2] <= 100 && spec.nums[1] + spec.nums[3] <= 100);

    // Cumulative endpoint scaling prevents drift for many tiny moves
    let multi_pen = scale_to_frame(&parse_grid("pen 0 0 1 0 1 0 1 0 1 0 1 0 1 0 1 0 1 0 1 0 1 0"), 100, 100).unwrap();
    let DrawCommand::Draw(pen_s) = multi_pen else {
        panic!();
    };
    let total_dx: i64 = pen_s.nums[2..].chunks_exact(2).map(|m| m[0]).sum();
    assert_eq!(total_dx, 1);

    // Degenerate single-pixel line/arrow rejected
    let tiny_line = scale_to_frame(&parse_grid("line 100 100 101 100"), 10, 10);
    assert!(tiny_line.unwrap_err().contains("two different points in pixels"));
    let tiny_arrow = scale_to_frame(&parse_grid("arrow 100 100 101 100"), 10, 10);
    assert!(tiny_arrow.unwrap_err().contains("two different points in pixels"));

    // Degenerate single-pixel pen/marker rejected
    let tiny_pen = scale_to_frame(&parse_grid("pen 100 100 1 0"), 10, 10);
    assert!(tiny_pen.unwrap_err().contains("longer than one pixel"));
    let tiny_marker = scale_to_frame(&parse_grid("marker 100 100 1 0"), 10, 10);
    assert!(tiny_marker.unwrap_err().contains("longer than one pixel"));
}

// ------------------------------------------------------------------ 3. Placement, curves, displays, hit-testing

#[test]
fn display_geometry_element_placement_curves_and_cards_match_macos() {
    let main = DisplayGeometry::new(1, 0.0, 0.0, 1512.0, 982.0, 2.0);
    let left = DisplayGeometry::new(2, -1920.0, 100.0, 1920.0, 1080.0, 1.0);
    let above = DisplayGeometry::new(3, 200.0, -1440.0, 2560.0, 1440.0, 2.0);
    let ds = [main, left, above];

    assert_eq!(
        OverlayGeometry::app_kit_frame(main, main.height_pt),
        Rect::new(0.0, 0.0, 1512.0, 982.0)
    );
    assert_eq!(
        OverlayGeometry::app_kit_frame(left, main.height_pt),
        Rect::new(-1920.0, -198.0, 1920.0, 1080.0)
    );
    assert_eq!(
        OverlayGeometry::app_kit_frame(above, main.height_pt),
        Rect::new(200.0, 982.0, 2560.0, 1440.0)
    );
    assert_eq!(
        OverlayGeometry::local(Point::new(-1900.0, 120.0), left),
        Point::new(20.0, 20.0)
    );
    assert_eq!(
        OverlayGeometry::local(Point::new(300.0, -1400.0), above),
        Point::new(100.0, 40.0)
    );

    let seam = Rect::new(-40.0, 200.0, 80.0, 30.0);
    let seam_ids: Vec<u32> = OverlayGeometry::displays_touching(seam, &ds)
        .iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(seam_ids, vec![1, 2]);
    assert_eq!(
        OverlayGeometry::display_for(Point::new(-10.0, 50.0), &ds).unwrap().id,
        1
    );
    assert_eq!(
        OverlayGeometry::display_for(Point::new(-500.0, 500.0), &ds).unwrap().id,
        2
    );

    // Retina secondary display scaling
    let (w, h) = DrawMapping::frame_size(above.width_pt, above.height_pt, above.scale, 1280);
    let m = DrawMapping::new(w, h, above);
    let p = DrawGeometry::place(
        &parse_spec("box 0 0 640 360", Some(w as i64), Some(h as i64)).unwrap(),
        Some(m),
        None,
        None,
    )
    .unwrap();
    assert!((p.rect.min_x() - 200.0).abs() < 1.1 && (p.rect.min_y() + 1440.0).abs() < 1.1);
    assert!((p.rect.width - 1280.0).abs() < 0.01 && (p.rect.height - 720.0).abs() < 0.01);
    assert_eq!(OverlayGeometry::pixel_aligned(10.3, 2.0), 10.5);
    assert_eq!(OverlayGeometry::pixel_aligned(10.3, 1.0), 10.0);

    // Element placement
    let el = Rect::new(400.0, 300.0, 80.0, 24.0);
    let el_box = DrawGeometry::place(&parse_spec("box #1", None, None).unwrap(), None, Some(el), None).unwrap();
    assert_eq!(el_box.rect, el.inset_by(-4.0, -4.0));
    let el_step = DrawGeometry::place(&parse_spec("step 2 #1", None, None).unwrap(), None, Some(el), None).unwrap();
    assert_eq!(el_step.anchor, Point::new(396.0, 312.0));

    let bounds = Rect::new(0.0, 0.0, 1512.0, 982.0);
    let el_arrow = DrawGeometry::place(
        &parse_spec("arrow #1", None, None).unwrap(),
        None,
        Some(el),
        Some(bounds),
    )
    .unwrap();
    let (a, b) = (el_arrow.points[0], el_arrow.points[1]);
    assert!(bounds.contains_point(a) && !el.contains_point(b) && el.inset_by(-7.0, -7.0).contains_point(b));
    let corner = Rect::new(10.0, 10.0, 40.0, 20.0);
    let (s, _) = DrawGeometry::arrow_to_element(corner, Some(bounds), 90.0);
    assert!(bounds.inset_by(12.0, 12.0).contains_point(s));

    // Curves & Polyline::duration
    let c = DrawGeometry::arrow_control(Point::new(0.0, 100.0), Point::new(200.0, 100.0), false).unwrap();
    assert!(c.y < 100.0 && (c.x - 100.0).abs() < 0.01);
    assert!(DrawGeometry::arrow_control(Point::ZERO, Point::new(5.0, 5.0), true).is_none());

    let pts = [Point::new(0.0, 0.0), Point::new(50.0, 40.0), Point::new(100.0, 0.0)];
    let segs = Smooth::segments(&pts);
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].end, pts[1]);
    assert_eq!(segs[1].end, pts[2]);
    assert!((Polyline::length(&[Point::ZERO, Point::new(3.0, 4.0)]) - 5.0).abs() < 1e-9);
    assert_eq!(
        Polyline::point(&[Point::ZERO, Point::new(10.0, 0.0), Point::new(10.0, 10.0)], 0.75),
        Some(Point::new(10.0, 5.0))
    );
    assert_eq!(Polyline::duration(&[Point::ZERO, Point::new(700.0, 0.0)], 700.0), 1.0);
    assert_eq!(Polyline::duration(&[Point::ZERO, Point::new(1.0, 0.0)], 700.0), 0.2);
    assert_eq!(
        Polyline::duration(&[Point::ZERO, Point::new(100_000.0, 0.0)], 700.0),
        6.0
    );

    // Card clamping (`NoteCard` 260w & `AnswerCard` 380x420)
    let size = Size::new(DrawMetrics::ANSWER_WIDTH, 300.0);
    let free = OverlayGeometry::place_card(size, None, Point::ZERO, bounds, 16.0, 40.0);
    assert_eq!(free, Rect::new(1512.0 - 16.0 - 380.0, 40.0, 380.0, 300.0));
    let right = OverlayGeometry::place_card(
        size,
        Some(Rect::new(100.0, 200.0, 50.0, 20.0)),
        Point::ZERO,
        bounds,
        16.0,
        40.0,
    );
    assert_eq!(right.min_x(), 164.0);
    let left_card = OverlayGeometry::place_card(
        size,
        Some(Rect::new(1400.0, 200.0, 50.0, 20.0)),
        Point::ZERO,
        bounds,
        16.0,
        40.0,
    );
    assert!(left_card.max_x() <= 1386.0 && bounds.contains_rect(left_card));
    let low = OverlayGeometry::place_card(
        size,
        Some(Rect::new(100.0, 900.0, 50.0, 20.0)),
        Point::ZERO,
        bounds,
        16.0,
        40.0,
    );
    assert!(low.max_y() <= 982.0 - 16.0);

    // Freefall mark room & NoteCard header
    let plain = DrawMetrics::text_size("Save", DrawMetrics::LABEL_FONT_SIZE, 280.0).width;
    assert_eq!(
        DrawMetrics::label_rect("Save", None, Point::ZERO).width,
        plain + 20.0 + DrawMetrics::MARK_SPAN
    );
    let note = "Sends to the whole team.";
    let body_h = DrawMetrics::text_size(note, DrawMetrics::CARD_FONT_SIZE, DrawMetrics::CARD_WIDTH - 36.0).height;
    assert_eq!(
        DrawMetrics::card_size(note, None).height,
        body_h + 22.0 + DrawMetrics::CARD_HEADER
    );
}

#[test]
fn hit_testing_keeps_box_interior_click_through_and_hits_edges_labels_close_and_cards() {
    let mut store = DrawingStore::new();
    let mut box_spec = DrawSpec::new(DrawShape::Box);
    box_spec.text = Some("Save".into());
    box_spec.id = Some("save".into());
    let box_item = DrawItem::new(box_spec, DrawPlacement::new(Rect::new(100.0, 100.0, 200.0, 80.0)), 0.0);
    let box_id = box_item.id.clone();
    store.add(box_item, None, &[], 0.0).unwrap();

    let hit = |st: &DrawingStore, p: Point, hover: Option<&str>| {
        DrawHitTest::hit(p, st.items(), &st.card_frames, hover, 1.0, |_| None)
    };

    assert_eq!(
        hit(&store, Point::new(100.0, 140.0), None),
        Some(DrawHit::Shape(box_id.clone()))
    );
    assert_eq!(hit(&store, Point::new(200.0, 140.0), None), None); // interior click-through!
    assert_eq!(
        hit(&store, Point::new(320.0, 140.0), None),
        Some(DrawHit::Shape(box_id.clone()))
    );
    assert_eq!(
        hit(&store, Point::new(300.0, 100.0), Some(&box_id)),
        Some(DrawHit::Close(box_id.clone()))
    );

    // Stale card frame with no live card item is ignored
    store
        .card_frames
        .insert("stale".into(), Rect::new(500.0, 500.0, 100.0, 100.0));
    assert_eq!(hit(&store, Point::new(550.0, 550.0), None), None);

    // Live AnswerCard is hit across its entire rect
    let mut ans_spec = DrawSpec::new(DrawShape::Answer);
    ans_spec.text = Some("Hello".into());
    let ans_item = DrawItem::new(ans_spec, DrawPlacement::new(Rect::ZERO), 0.0);
    let ans_id = ans_item.id.clone();
    store.add(ans_item, None, &[], 0.0).unwrap();
    store
        .card_frames
        .insert(ans_id.clone(), Rect::new(500.0, 500.0, 380.0, 120.0));
    assert_eq!(hit(&store, Point::new(600.0, 550.0), None), Some(DrawHit::Card(ans_id)));
}

#[test]
fn answer_blocks_history_words_and_own_window_filter_match_macos() {
    let text = "## Export a PDF\nOpen the file first.\nIt must be saved.\n\n1. Choose File > Export.\n2) Pick `PDF`.\n- Quality: Best\n* Pages: All\n```\ncmd+shift+e\n```\n---\nDone.";
    assert_eq!(
        AnswerBlock::parse(text),
        vec![
            AnswerBlock::Heading {
                level: 2,
                text: "Export a PDF".into()
            },
            AnswerBlock::Paragraph("Open the file first. It must be saved.".into()),
            AnswerBlock::Numbered {
                n: 1,
                text: "Choose File > Export.".into()
            },
            AnswerBlock::Numbered {
                n: 2,
                text: "Pick `PDF`.".into()
            },
            AnswerBlock::Bullet("Quality: Best".into()),
            AnswerBlock::Bullet("Pages: All".into()),
            AnswerBlock::Code("cmd+shift+e".into()),
            AnswerBlock::Rule,
            AnswerBlock::Paragraph("Done.".into()),
        ]
    );
    assert_eq!(AnswerBlock::plain("  x \n"), "x");

    let mut b = DrawSpec::new(DrawShape::Box);
    b.text = Some("Save".into());
    assert_eq!(DrawWords::done(&b), "Highlighted \"Save\"");
    let mut s = DrawSpec::new(DrawShape::Step);
    s.step = Some(2);
    assert_eq!(DrawWords::done(&s), "Showed step 2");
    assert_eq!(DrawWords::done(&DrawSpec::new(DrawShape::Answer)), "Answered");

    let draw = [41, 42];
    let f_def = OwnWindowFilter::choose(false, true, &draw);
    assert_eq!(f_def, OwnWindowFilter::ExcludeApp { except: vec![41, 42] });
    assert!(f_def.shows(41, true) && f_def.shows(42, true) && !f_def.shows(50, true) && f_def.shows(7, false));

    for include_own in [false, true] {
        let f_hid = OwnWindowFilter::choose(include_own, false, &draw);
        assert!(!f_hid.shows(41, true) && !f_hid.shows(42, true));
        assert!(f_hid.shows(7, false));
        assert_eq!(f_hid.shows(50, true), include_own);
    }
    assert_eq!(
        OwnWindowFilter::choose(true, true, &draw),
        OwnWindowFilter::ExcludeWindows(vec![])
    );
}

// ------------------------------------------------------------------ 4. DrawBoard, limits, timing, SecureFields, DrawBudget

#[test]
fn draw_board_eviction_kept_cap_timing_and_operations() {
    let mut b = DrawBoard::new();
    let kept = make_item(DrawShape::Box, Some("k"), true, 0.0, None);
    b.add(kept).unwrap();
    let mut first_non_kept = None;
    for i in 0..(DrawLimits::MAX_ON_SCREEN - 1) {
        let it = make_item(DrawShape::Box, None, false, i as f64, None);
        if first_non_kept.is_none() {
            first_non_kept = Some(it.id.clone());
        }
        b.add(it).unwrap();
    }
    assert_eq!(b.len(), DrawLimits::MAX_ON_SCREEN);
    let evicted = b.add(make_item(DrawShape::Box, None, false, 99.0, None)).unwrap();
    assert_eq!(evicted, vec![first_non_kept.unwrap()]);
    assert_eq!(b.len(), DrawLimits::MAX_ON_SCREEN);
    assert!(b.items().iter().any(|it| it.name() == Some("k")));

    // Kept cap = 8; redrawing same @id replaces cleanly; 9th distinct kept fails with draw_limit
    let mut b2 = DrawBoard::new();
    for i in 0..DrawLimits::MAX_KEPT {
        b2.add(make_item(DrawShape::Box, Some(&format!("k{i}")), true, 0.0, None))
            .unwrap();
    }
    let err = b2.add(make_item(DrawShape::Box, None, true, 0.0, None)).unwrap_err();
    assert_eq!(err.code(), "draw_limit");
    assert!(err.to_string().starts_with("draw_limit:"));
    b2.add(make_item(DrawShape::Box, Some("k0"), true, 1.0, None)).unwrap();
    assert_eq!(b2.kept_count(), DrawLimits::MAX_KEPT);
    assert!(b2.erase_name("k0").is_some());
    assert_eq!(b2.kept_count(), DrawLimits::MAX_KEPT - 1);

    // Full board of all kept items -> draw_limit
    let mut b3 = DrawBoard::new();
    b3.max_on_screen = 2;
    b3.max_kept = 4;
    b3.add(make_item(DrawShape::Box, Some("a"), true, 0.0, None)).unwrap();
    b3.add(make_item(DrawShape::Box, Some("b"), true, 0.0, None)).unwrap();
    assert_eq!(
        b3.add(make_item(DrawShape::Box, None, false, 0.0, None))
            .unwrap_err()
            .code(),
        "draw_limit"
    );

    // Timing: 0.15s intro, 6.0s hold, 0.8s fade, 0.45s draw-on
    let it = make_item(DrawShape::Box, None, false, 10.0, None);
    assert_eq!(it.opacity(10.0), 0.0);
    assert_eq!(it.opacity(10.2), 1.0);
    assert!(it.opacity(it.until + 0.4) > 0.0 && it.opacity(it.until + 0.4) < 1.0);
    assert_eq!(it.opacity(it.until + 0.81), 0.0);
    assert!(it.gone(it.until + 0.81));
    assert_eq!(it.progress(10.0, false), 0.0);
    assert_eq!(it.progress(10.45, false), 1.0);
    assert!(it.progress(10.1, false) > 0.4); // cubic ease-out
    assert_eq!(it.progress(10.0, true), 1.0); // Reduce Motion
    assert!(make_item(DrawShape::Answer, None, false, 0.0, None).is_kept());
    assert_eq!(make_item(DrawShape::Box, None, true, 0.0, None).opacity(1e6), 1.0);

    // Erase touching, move window, dismiss window, expire, clear
    let mut b4 = DrawBoard::new();
    b4.add(make_item(DrawShape::Box, Some("a"), true, 0.0, Some(7)))
        .unwrap();
    b4.add(make_item(DrawShape::Box, Some("b"), false, 0.0, Some(8)))
        .unwrap();
    b4.add(make_item(DrawShape::Answer, Some("c"), false, 0.0, None))
        .unwrap();
    assert_eq!(b4.move_window(7, 50.0, -2.0).len(), 1);
    assert_eq!(
        b4.items()
            .iter()
            .find(|i| i.name() == Some("a"))
            .unwrap()
            .place
            .rect
            .origin(),
        Point::new(50.0, -2.0)
    );
    assert_eq!(b4.dismiss_window(8).len(), 1);
    assert_eq!(b4.erase_touching(Rect::new(0.0, 0.0, 3.0, 3.0)).len(), 1);
    b4.add(make_item(DrawShape::Box, Some("d"), false, 0.0, None)).unwrap();
    b4.expire(0.45 + DrawLimits::LIFE + 0.9);
    let remaining: Vec<Option<&str>> = b4.items().iter().map(|i| i.name()).collect();
    assert_eq!(remaining, vec![Some("a")]);
    assert!(b4.clear() == 1 && b4.is_empty());
}

#[test]
fn draw_budget_enforces_turn_window_kept_and_release() {
    let mut budget = DrawBudget {
        per_turn: 3,
        per_window: 5,
        window_s: 10.0,
        max_kept: 2,
        answers_per_turn: 2,
        ..Default::default()
    };
    let cmd = |line: &str| match parse_draw_line(line, Some(128), Some(96)).unwrap() {
        DrawParseOutcome::Command(c) => c,
        _ => panic!("bad `{line}`"),
    };
    let k0 = cmd("box 1 1 5 5 @k0 keep");
    let k1 = cmd("box 1 1 5 5 @k1 keep");
    let k2 = cmd("box 1 1 5 5 @k2 keep");
    assert!(budget.check(&k0, 0.0).is_none());
    assert!(budget.check(&k1, 0.0).is_none());
    assert!(budget.check(&k2, 0.0).unwrap().contains("kept"));
    assert!(budget.check(&cmd("erase @k0"), 0.0).is_none());
    assert!(budget.check(&k2, 0.0).is_none());
    assert!(budget.check(&cmd("box 1 1 5 5"), 0.0).unwrap().contains("this turn"));
    budget.new_turn();
    assert!(budget.check(&cmd("box 1 1 5 5"), 1.0).is_none());
    assert!(budget.check(&cmd("box 1 1 5 5"), 1.0).is_none());
    budget.new_turn();
    assert!(budget.check(&cmd("box 1 1 5 5"), 2.0).unwrap().contains("too fast"));
    assert!(budget.check(&cmd("box 1 1 5 5"), 20.0).is_none());
    budget.new_turn();
    assert!(budget.check(&cmd(r#"answer "a""#), 30.0).is_none());
    assert!(budget.check(&cmd(r#"answer "b""#), 30.0).is_none());
    assert!(
        budget
            .check(&cmd(r#"answer "c""#), 30.0)
            .unwrap()
            .contains("answer cards")
    );
    budget.release(&k1);
    assert!(!budget.kept.contains("k1"));
    budget.dismissed(&["k2".into()]);
    assert!(budget.kept.is_empty());
}

// ------------------------------------------------------------------ 5. DrawingStore, refusals, events, context menu, 8Hz tracker

#[test]
fn store_enforces_paused_and_secure_field_refusals_and_emits_exact_events() {
    let display = DisplayGeometry::new(1, 100.0, 50.0, 500.0, 250.0, 2.0);
    let mapping = DrawMapping::new(1000, 500, display);
    let displays = [display];
    let mut store = DrawingStore::new();

    // Secure field blocking
    let pw_fields = [Rect::new(240.0, 90.0, 120.0, 24.0)];
    let ctx_pw = DrawExecContext {
        mapping: Some(mapping),
        displays: &displays,
        pointer: Point::new(120.0, 70.0),
        element_ref: None,
        element_frame: None,
        window: Some((9, Point::new(100.0, 50.0))),
        secure_fields: &pw_fields,
        now: 1.0,
        ink_start_delay: 0.0,
    };
    let over_pw = match parse_draw_line("box 260 60 200 120", Some(1000), Some(500)).unwrap() {
        DrawParseOutcome::Command(c) => c,
        _ => panic!(),
    };
    let err = store.execute(&over_pw, &ctx_pw).unwrap_err();
    assert_eq!(err.code(), "draw_secure_field");
    assert!(SecureFields::covers(
        &DrawPlacement::with_points(Rect::ZERO, vec![], Some(Point::new(230.0, 100.0))),
        DrawShape::Label,
        &pw_fields,
    ));

    // Safe box away from password field succeeds
    let away = match parse_draw_line(r#"box 0 0 40 40 @safe keep"#, Some(1000), Some(500)).unwrap() {
        DrawParseOutcome::Command(c) => c,
        _ => panic!(),
    };
    let res = store.execute(&away, &ctx_pw).unwrap();
    assert_eq!(res.via, "overlay");
    assert_eq!(store.items().len(), 1);

    // Single Esc clears and emits `cleared` once; second Esc emits nothing
    assert!(store.escape_pressed());
    assert!(store.items().is_empty());
    assert!(!store.escape_pressed());
    assert_eq!(
        store.drain_events(),
        vec![make_draw_event(DrawKind::Cleared, vec!["safe".into()], true)]
    );

    // Pause clears silently, emits `paused`, refuses new drawings with `draw_paused`, resume emits `resumed`
    store.execute(&away, &ctx_pw).unwrap();
    store.set_paused(true);
    assert!(store.items().is_empty());
    let paused_err = store.execute(&away, &ctx_pw).unwrap_err();
    assert_eq!(paused_err.code(), "draw_paused");
    store.set_paused(false);
    assert_eq!(
        store.drain_events(),
        vec![
            make_draw_event(DrawKind::Paused, vec![], true),
            make_draw_event(DrawKind::Resumed, vec![], true),
        ]
    );

    // Replacing a named `@id` item clears stale element/hover/card entries for its previous runtime id,
    // and `pen`/`marker` emits an InkTrace with 50ms pause + 1.5s hold.
    let pen_cmd = match parse_draw_line("pen 20 20 100 0 0 40 @stroke1", Some(1000), Some(500)).unwrap() {
        DrawParseOutcome::Command(c) => c,
        _ => panic!(),
    };
    let pen_out = store.execute(&pen_cmd, &ctx_pw).unwrap();
    let old_id = pen_out.item_id.clone().unwrap();
    let trace = pen_out.trace.expect("pen must produce InkTrace");
    assert_eq!(trace.points.len(), 3);
    assert!((trace.pause_after_s - 0.05).abs() < 1e-9);
    assert!((trace.hold_after_s - 1.5).abs() < 1e-9);
    store.hover = Some(old_id.clone());
    store
        .card_frames
        .insert(old_id.clone(), Rect::new(0.0, 0.0, 10.0, 10.0));

    let replace_cmd = match parse_draw_line("box 0 0 40 40 @stroke1", Some(1000), Some(500)).unwrap() {
        DrawParseOutcome::Command(c) => c,
        _ => panic!(),
    };
    let rep_out = store.execute(&replace_cmd, &ctx_pw).unwrap();
    assert_ne!(rep_out.item_id.as_deref(), Some(old_id.as_str()));
    assert!(store.hover.is_none());
    assert!(!store.card_frames.contains_key(&old_id));
}

struct FakeProbe {
    windows: HashMap<WindowId, Option<Point>>,
    elements: HashMap<u32, Option<Rect>>,
}

impl TrackProbe for FakeProbe {
    fn window_origin(&mut self, window: WindowId) -> Option<Point> {
        self.windows.get(&window).copied().flatten()
    }

    fn element_frame(&mut self, element: &TrackedElementRef) -> Option<Rect> {
        self.elements.get(&element.n).copied().flatten()
    }
}

#[test]
fn eight_hz_tracker_debounces_moves_and_handles_context_menu_and_dismissals() {
    let display = DisplayGeometry::new(1, 0.0, 0.0, 1280.0, 800.0, 1.0);
    let mut ctrl = DrawOverlayController::new();
    ctrl.displays = vec![display];

    // Add one named window-anchored box, one unnamed window-anchored box, and one element-anchored box
    let named = make_item(DrawShape::Box, Some("save"), true, 0.0, Some(42));
    let named_id = named.id.clone();
    let unnamed = make_item(DrawShape::Box, None, false, 0.0, Some(42));
    let mut el_spec = DrawSpec::new(DrawShape::Box);
    el_spec.element = Some(7);
    el_spec.id = Some("btn".into());
    el_spec.keep = true;
    let el_rect = Rect::new(300.0, 200.0, 80.0, 24.0);
    let el_place = DrawGeometry::place(&el_spec, None, Some(el_rect), Some(display.frame())).unwrap();
    let el_item = DrawItem::with_options(
        freefall_windows::draw::next_item_id(),
        el_spec,
        el_place,
        0.0,
        DrawLimits::LIFE,
        0.45,
        None,
        true,
    );
    let el_id = el_item.id.clone();

    ctrl.store.add(named, None, &[], 0.0).unwrap();
    ctrl.store.add(unnamed, None, &[], 0.0).unwrap();
    ctrl.store
        .add(el_item, Some(TrackedElementRef::with_table("t1", 7)), &[], 0.0)
        .unwrap();
    ctrl.anchor_window(42, Point::new(100.0, 100.0));

    // Exact 3 right-click context menu items for window-anchored drawing
    let menu = ctrl.context_menu(&named_id);
    let titles: Vec<&str> = menu.iter().map(|m| m.title).collect();
    assert_eq!(
        titles,
        vec![
            ContextMenuItem::TITLE_ERASE_DRAWING,
            ContextMenuItem::TITLE_ERASE_WINDOW,
            ContextMenuItem::TITLE_ERASE_ALL,
        ]
    );
    assert_eq!(menu[0].action, ContextMenuAction::EraseDrawing(named_id.clone()));
    assert_eq!(menu[1].action, ContextMenuAction::EraseWindow(42));
    assert_eq!(menu[2].action, ContextMenuAction::EraseAll);

    // 8 Hz window drag for 1s: 8 polls at 0.125s intervals; zero events emitted while moving
    let mut probe = FakeProbe {
        windows: HashMap::from([(42, Some(Point::new(100.0, 100.0)))]),
        elements: HashMap::from([(7, Some(el_rect))]),
    };
    let mut t = 1.0;
    // Initial baseline poll for element #7
    let first_step = ctrl.step(Point::new(900.0, 700.0), t, Some(&mut probe));
    assert!(first_step.tracked);
    assert!(ctrl.store.drain_events().is_empty());

    for i in 1..=8 {
        t = 1.0 + i as f64 * 0.125;
        probe
            .windows
            .insert(42, Some(Point::new(100.0 + i as f64 * 5.0, 100.0)));
        let st = ctrl.step(Point::new(900.0, 700.0), t, Some(&mut probe));
        assert!(st.tracked);
        // Intermediate frame before 0.5s settle
        let mid = ctrl.step(Point::new(900.0, 700.0), t + 0.05, Some(&mut probe));
        assert!(!mid.tracked);
    }
    assert!(ctrl.store.drain_events().is_empty());

    // After 0.5s settle: one `moved` for named ("save") and one `moved` for unnamed (ids: None)
    ctrl.step(Point::new(900.0, 700.0), t + 0.6, Some(&mut probe));
    let events = ctrl.store.drain_events();
    assert_eq!(
        events,
        vec![
            DrawEvent {
                kind: DrawKind::Moved,
                ids: Some(vec!["save".into()]),
                by: Some(DrawBy::Client),
            },
            DrawEvent {
                kind: DrawKind::Moved,
                ids: None,
                by: Some(DrawBy::Client),
            },
        ]
    );
    // Settled once, not repeated
    ctrl.step(Point::new(900.0, 700.0), t + 2.0, Some(&mut probe));
    assert!(ctrl.store.drain_events().is_empty());
    let moved_box = ctrl.store.items().iter().find(|it| it.id == named_id).unwrap();
    assert!((moved_box.place.rect.min_x() - 40.0).abs() < 1e-6);

    // Move element #7 by > 1pt -> repositions and settles into one `moved` event for `@btn`
    let shifted_el = Rect::new(340.0, 210.0, 80.0, 24.0);
    probe.elements.insert(7, Some(shifted_el));
    let t_el = t + 3.0;
    ctrl.step(Point::new(900.0, 700.0), t_el, Some(&mut probe));
    let moved_el = ctrl.store.items().iter().find(|it| it.id == el_id).unwrap();
    assert_eq!(moved_el.place.rect, shifted_el.inset_by(-4.0, -4.0));
    ctrl.step(Point::new(900.0, 700.0), t_el + 0.6, Some(&mut probe));
    assert_eq!(
        ctrl.store.drain_events(),
        vec![make_draw_event(DrawKind::Moved, vec!["btn".into()], false)]
    );

    // Element disappears -> dismissed by client
    probe.elements.insert(7, None);
    ctrl.step(Point::new(900.0, 700.0), t_el + 1.0, Some(&mut probe));
    assert_eq!(
        ctrl.store.drain_events(),
        vec![make_draw_event(DrawKind::Dismissed, vec!["btn".into()], false)]
    );

    // Window closes -> all drawings on window 42 dismissed by client
    probe.windows.insert(42, None);
    ctrl.step(Point::new(900.0, 700.0), t_el + 1.5, Some(&mut probe));
    assert!(ctrl.store.items().is_empty());
    assert_eq!(
        ctrl.store.drain_events(),
        vec![make_draw_event(DrawKind::Dismissed, vec!["save".into()], false)]
    );

    // Pointer click routing (left dismisses, right opens context menu)
    let clickable = make_item(DrawShape::Box, Some("clk"), true, 0.0, Some(99));
    let clickable_id = clickable.id.clone();
    ctrl.store.add(clickable, None, &[], 1.0).unwrap();
    assert!(matches!(
        ctrl.handle_click(Point::new(0.0, 5.0), PointerButton::Right),
        ClickOutcome::ContextMenu(ref items) if items.len() == 3
    ));
    assert_eq!(
        ctrl.handle_click(Point::new(0.0, 5.0), PointerButton::Left),
        ClickOutcome::Dismissed(clickable_id)
    );
    assert_eq!(
        ctrl.store.drain_events(),
        vec![make_draw_event(DrawKind::Dismissed, vec!["clk".into()], true)]
    );
}

#[test]
fn background_track_worker_polls_off_main_thread() {
    let probe = FakeProbe {
        windows: HashMap::from([(11, Some(Point::new(42.0, 84.0)))]),
        elements: HashMap::from([(3, Some(Rect::new(10.0, 20.0, 30.0, 40.0)))]),
    };
    let mut worker = BackgroundTrackWorker::spawn(probe);
    assert!(worker.request(vec![11], vec![("item_1".into(), TrackedElementRef::new(3))]));
    assert!(worker.is_busy());
    let snap = worker.recv_timeout(Duration::from_secs(2)).expect("snapshot");
    assert_eq!(snap.origins, vec![(11, Some(Point::new(42.0, 84.0)))]);
    assert_eq!(
        snap.frames,
        vec![("item_1".into(), Some(Rect::new(10.0, 20.0, 30.0, 40.0)))]
    );
}

// ------------------------------------------------------------------ 6. Pure-Rust RGBA software renderer & PNG writer

#[test]
fn pure_rust_png_encoder_is_deterministic_and_valid() {
    let mut c = Canvas::new(32, 24);
    c.fill_diagonal_gradient(Rgba::from_hex(0xFF6233, 1.0), Rgba::from_hex(0x0E1222, 1.0));
    let png1 = c.encode_png().unwrap();
    let png2 = c.encode_png().unwrap();
    assert_eq!(png1, png2, "PNG output must be byte-for-byte deterministic");
    assert_eq!(verify_png_bytes(&png1).unwrap(), (32, 24, 6));
    assert!(encode_png(0, 10, &[]).is_err());
    assert!(encode_png(2, 2, &[0u8; 4]).is_err());
}

#[test]
fn offscreen_draw_shots_render_every_primitive_in_light_and_dark_themes() {
    let shots = default_draw_shots();
    assert_eq!(shots.len(), 15);

    // Render every canonical shot at 0.5x for fast CI verification and validate PNG integrity
    let base_light = render_scene(
        &ShotScene::new(vec![]).with_theme(ShotTheme::Light),
        SCENE_SIZE,
        FIXTURE_WINDOW_ORIGIN,
        0.5,
    );
    let base_dark = render_scene(
        &ShotScene::new(vec![]).with_theme(ShotTheme::Dark),
        SCENE_SIZE,
        FIXTURE_WINDOW_ORIGIN,
        0.5,
    );

    let mean_luma = |c: &Canvas| -> f64 {
        let sum: u64 = c
            .pixels
            .chunks_exact(4)
            .map(|px| (u64::from(px[0]) + u64::from(px[1]) + u64::from(px[2])) / 3)
            .sum();
        sum as f64 / (c.width as f64 * c.height as f64)
    };
    assert!(
        mean_luma(&base_dark) < mean_luma(&base_light) - 60.0,
        "dark theme backdrop must be substantially darker than light theme"
    );

    for (name, scene) in &shots {
        for theme in [ShotTheme::Light, ShotTheme::Dark] {
            let themed = scene.clone().with_theme(theme);
            let canvas = render_scene(&themed, SCENE_SIZE, FIXTURE_WINDOW_ORIGIN, 0.5);
            let png = canvas.encode_png().unwrap();
            let (w, h, color_type) = verify_png_bytes(&png).unwrap();
            assert_eq!((w, h, color_type), (480, 300, 6), "{name} ({theme:?})");

            // Every scene must actually paint visible pixels over the plain backdrop.
            let backdrop = if theme.is_dark() { &base_dark } else { &base_light };
            let diff_px = canvas
                .pixels
                .chunks_exact(4)
                .zip(backdrop.pixels.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            assert!(diff_px > 50, "scene `{name}` ({theme:?}) painted only {diff_px} pixels");
        }
    }

    // Verify `render_layer` directly with NoteCard + AnswerCard + all primitives
    let mut layer_canvas = Canvas::new(600, 400);
    layer_canvas.fill_solid(Rgba::from_hex(0xFFFFFF, 1.0));
    let mut box_spec = DrawSpec::new(DrawShape::Box);
    box_spec.text = Some("Save".into());
    let mut ans_spec = DrawSpec::new(DrawShape::Answer);
    ans_spec.text = Some("## Hi\n1. One\n2. Two\n- Bullet\n```\ncode\n```\n---".into());
    let mut card_spec = DrawSpec::new(DrawShape::Card);
    card_spec.text = Some("Note body".into());
    let items = vec![
        DrawItem::new(box_spec, DrawPlacement::new(Rect::new(20.0, 20.0, 120.0, 40.0)), 0.0),
        DrawItem::new(
            card_spec,
            DrawPlacement::with_points(Rect::ZERO, vec![], Some(Point::new(20.0, 100.0))),
            0.0,
        ),
        DrawItem::new(
            ans_spec,
            DrawPlacement::with_points(Rect::ZERO, vec![], Some(Point::ZERO)),
            0.0,
        ),
    ];
    render_layer(
        &mut layer_canvas,
        &items,
        &LayerRenderOptions {
            time: 2.0,
            bounds: Rect::new(0.0, 0.0, 600.0, 400.0),
            hover: Some(&items[0].id),
            pointer: Point::new(560.0, 40.0),
            theme: ShotTheme::Light,
            reduce_motion: true,
            scale: 1.0,
        },
    );
    let layer_png = layer_canvas.encode_png().unwrap();
    assert_eq!(verify_png_bytes(&layer_png).unwrap(), (600, 400, 6));

    // Verify disk writers (`render_draw_shots` & `render_draw_shots_both_themes`)
    let tmp = std::env::temp_dir().join(format!("freefall-draw-shots-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let paths_single = render_draw_shots(&tmp.join("single"), 0.25).unwrap();
    assert_eq!(paths_single.len(), 15);
    for p in &paths_single {
        let bytes = std::fs::read(p).unwrap();
        assert_eq!(verify_png_bytes(&bytes).unwrap(), (240, 150, 6));
    }
    let paths_both = render_draw_shots_both_themes(&tmp.join("both"), 0.25).unwrap();
    assert_eq!(paths_both.len(), 30);
    for p in &paths_both {
        let bytes = std::fs::read(p).unwrap();
        assert_eq!(verify_png_bytes(&bytes).unwrap(), (240, 150, 6));
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
