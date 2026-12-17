//! Parity test suite for Canopy theme tokens, 2D canvas + PNG encoder,
//! CommandBox Windows work-area clamping, 360px PopoverView, 480×250
//! DisclosureView, TextInputState, and Tray icon/tooltip parity.

use freefall_windows::ui::canvas::{Canvas, Point, Rect, Size};
use freefall_windows::ui::disclosure::{
    CaptureMode, DISCLOSURE_HEIGHT, DISCLOSURE_WIDTH, DisclosureAction, DisclosureConsent, DisclosureView,
    disclosure_body, format_recipient_list, new_recipients_line, render_disclosure_shot, sample_disclosure_state,
    sending_indicator, tray_disclosure_line, tray_tooltip,
};
use freefall_windows::ui::popover::{
    CommandBox, ConnectionStatus, InputMode, MenuBarActivity, ModelOffer, PopoverAction, PopoverState, PopoverView,
    Presentation, StepSummary, TaskSummary, TaskbarEdge, TrayStatus, render_popover_demo_shot, render_popover_shot,
    render_tray_icon_canvas, sample_popover_demo_state, sample_popover_state,
};
use freefall_windows::ui::theme::{
    Accessibility, BuddyGeometry, BuddySpeed, BuddyState, Color, DurationTokens, Motion, OnboardingPalette, Palette,
    Radius, Space, ThemeMode, TypeScale,
};
use freefall_windows::ui::widgets::{StepGlyphStatus, TextInputState, format_duration, format_elapsed};

// ============================================================================
// 1. Theme & Design Tokens Parity (§2)
// ============================================================================

#[test]
fn canopy_light_and_dark_palette_matches_spec_exactly() {
    let l = Palette::light();
    assert_eq!(l.canopy.hex_rgb(), 0xFF6233);
    assert_eq!(l.canopy_hi.hex_rgb(), 0xFF8F61);
    assert_eq!(l.canopy_deep.hex_rgb(), 0xE34A1C);
    assert_eq!(l.canopy_soft.hex_rgb(), 0xFF6233);
    assert_eq!(l.canopy_soft.a, (0.12_f32 * 255.0).round() as u8);
    assert_eq!(l.sky.hex_rgb(), 0x5E9BFF);
    assert_eq!(l.hold.hex_rgb(), 0xF2A600);
    assert_eq!(l.hold_deep.hex_rgb(), 0xD48A00);
    assert_eq!(l.cutaway.hex_rgb(), 0xE3365A);
    assert_eq!(l.landed.hex_rgb(), 0x1FA971);
    assert_eq!(l.ink.hex_rgb(), 0x15171C);
    assert_eq!(l.ink2.hex_rgb(), 0x5A606C);
    assert_eq!(l.ink3.hex_rgb(), 0x8C919C);
    assert_eq!(l.surface.hex_rgb(), 0xFFFFFF);
    assert_eq!(l.surface_sunken.hex_rgb(), 0xF2F3F5);
    assert_eq!(l.stratos.hex_rgb(), 0x0E1222);

    let d = Palette::dark();
    assert_eq!(d.canopy.hex_rgb(), 0xFF7246);
    assert_eq!(d.canopy_hi.hex_rgb(), 0xFF9C73);
    assert_eq!(d.canopy_deep.hex_rgb(), 0xF0582B);
    assert_eq!(d.canopy_soft.a, (0.16_f32 * 255.0).round() as u8);
    assert_eq!(d.sky.hex_rgb(), 0x7EAFFF);
    assert_eq!(d.hold.hex_rgb(), 0xFFBB2E);
    assert_eq!(d.hold_deep.hex_rgb(), 0xE8A010);
    assert_eq!(d.cutaway.hex_rgb(), 0xFF5577);
    assert_eq!(d.landed.hex_rgb(), 0x38C98B);
    assert_eq!(d.ink.hex_rgb(), 0xF3F4F7);
    assert_eq!(d.ink2.hex_rgb(), 0xA4A9B5);
    assert_eq!(d.ink3.hex_rgb(), 0x6D7380);
    assert_eq!(d.surface.hex_rgb(), 0x1D1F26);
    assert_eq!(d.surface_sunken.hex_rgb(), 0x15171C);
    assert_eq!(d.stratos.hex_rgb(), 0x0E1222);

    let ob_l = OnboardingPalette::light();
    assert_eq!(ob_l.action.hex_rgb(), 0xC93C12);
    assert_eq!(ob_l.card_on.hex_rgb(), 0xFFF3EE);
    assert_eq!(ob_l.ok.hex_rgb(), 0x137A50);
    let ob_d = OnboardingPalette::dark();
    assert_eq!(ob_d.surface.hex_rgb(), 0x17191F);
    assert_eq!(ob_d.accent_text.hex_rgb(), 0xFF9A78);
    assert_eq!(ob_d.ok.hex_rgb(), 0x4FD39A);
}

#[test]
fn typography_radii_spacing_motion_and_buddy_geometry_match_spec() {
    assert_eq!(TypeScale::DISPLAY.size, 26.0);
    assert_eq!(TypeScale::TITLE.size, 15.0);
    assert_eq!(TypeScale::HEADLINE.size, 13.0);
    assert_eq!(TypeScale::BODY.size, 13.0);
    assert_eq!(TypeScale::BUBBLE.size, 13.5);
    assert_eq!(TypeScale::LABEL.size, 12.0);
    assert_eq!(TypeScale::CALLOUT.size, 12.0);
    assert_eq!(TypeScale::CAPTION.size, 11.0);
    assert_eq!(TypeScale::MONO.size, 11.0);

    assert_eq!(Radius::POPOVER, 14.0);
    assert_eq!(Radius::WINDOW, 12.0);
    assert_eq!(Radius::CARD, 10.0);
    assert_eq!(Radius::FIELD, 8.0);
    assert_eq!(Radius::BUTTON, 7.0);
    assert_eq!(Radius::SEGMENT, 7.0);
    assert_eq!(Space::POPOVER_PADDING, 14.0);

    assert_eq!(DurationTokens::MICRO, 0.12);
    assert_eq!(DurationTokens::SLOW, 0.40);
    assert_eq!(Motion::SNAPPY.response, 0.28);
    assert_eq!(Motion::BUDDY.damping_fraction, 0.72);

    assert_eq!(BuddyGeometry::SIZE, 28.0);
    assert_eq!(BuddyGeometry::TIP, (3.0, 3.0));
    assert_eq!(BuddyGeometry::TIP_TO_CENTER, (13.0, 13.0));
    assert_eq!(BuddyGeometry::PILL_GAP, 22.0);
    assert_eq!(BuddySpeed::Slow.factor(), 0.65);
    assert_eq!(BuddySpeed::Normal.factor(), 1.0);
    assert_eq!(BuddySpeed::Fast.factor(), 1.6);
    assert!((BuddyGeometry::flight_duration(900.0, BuddySpeed::Normal) - 1.0).abs() < 1e-6);
    assert_eq!(BuddyGeometry::arc_lift(1000.0), 110.0);

    let a11y = Accessibility {
        reduce_transparency: true,
        increase_contrast: true,
        ..Accessibility::default()
    };
    let p = Palette::light();
    assert_eq!(a11y.floating_surface_fill(&p), p.surface);
    assert_eq!(a11y.floating_surface_border(&p).1, 1.0);
}

#[test]
fn buddy_states_and_duration_formatters_match_macos() {
    assert_eq!(BuddyState::ALL.len(), 8);
    assert_eq!(BuddyState::from_label("Waiting for you"), BuddyState::Waiting);
    assert_eq!(BuddyState::Waiting.word(), "Waiting for you");
    assert_eq!(BuddyState::Idle.word(), "");

    assert_eq!(format_duration(8.4), "8.4 s");
    assert_eq!(format_duration(14.0), "14 s");
    assert_eq!(format_duration(180.0), "3 min");
    assert_eq!(format_duration(7200.0), "2 h");
    assert_eq!(format_elapsed(6.0), "0:06");
    assert_eq!(format_elapsed(125.0), "2:05");
}

// ============================================================================
// 2. CommandBox Placement & Multi-Monitor Taskbar Clamping (§7.1)
// ============================================================================

#[test]
fn command_box_max_height_clamping_and_floating_origin() {
    assert_eq!(CommandBox::WIDTH, 360.0);
    assert_eq!(CommandBox::RESERVE, 48.0);
    assert_eq!(CommandBox::GAP, 12.0);

    let work = Rect::new(0.0, 0.0, 1920.0, 1040.7);
    assert_eq!(CommandBox::max_height(work), 992.0);
    assert_eq!(CommandBox::max_height(Rect::new(0.0, 0.0, 800.0, 30.0)), 0.0);

    let origin = CommandBox::floating_origin(Size::new(360.0, 500.0), Rect::new(0.0, 0.0, 1920.0, 1040.0), 12.0);
    assert_eq!(origin, Point::new(780.0, 12.0));

    // Oversized height shrinks to work area while preserving top edge (`y = work.y`).
    let oversized = Rect::new(2000.0, -50.0, 360.0, 1400.0);
    let clamped = CommandBox::clamped(oversized, Rect::new(0.0, 0.0, 1920.0, 1040.0));
    assert_eq!(clamped, Rect::new(1560.0, 0.0, 360.0, 1040.0));
    assert!(CommandBox::fits(
        clamped,
        Rect::new(0.0, 0.0, 1920.0, 1040.0),
        CommandBox::FITS_TOLERANCE
    ));
}

#[test]
fn command_box_anchors_cleanly_on_all_four_windows_taskbar_edges_and_secondary_monitors() {
    let size = Size::new(CommandBox::WIDTH, 520.0);

    // 1. Bottom taskbar (standard Windows 11): tray near bottom-right corner.
    let mon_b = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let work_b = Rect::new(0.0, 0.0, 1920.0, 1040.0);
    assert_eq!(CommandBox::detect_taskbar_edge(mon_b, work_b), TaskbarEdge::Bottom);
    let icon_b = Rect::new(1810.0, 1048.0, 24.0, 24.0);
    let frame_b = CommandBox::anchored_frame(size, Some(icon_b), mon_b, work_b, CommandBox::GAP);
    assert!(CommandBox::fits(frame_b, work_b, 0.0));
    assert_eq!(frame_b.max_y(), work_b.max_y() - CommandBox::GAP);
    assert_eq!(frame_b.max_x(), work_b.max_x()); // clamped cleanly to right edge

    // 2. Top taskbar: sits GAP below work_area.y.
    let mon_t = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let work_t = Rect::new(0.0, 40.0, 1920.0, 1040.0);
    assert_eq!(CommandBox::detect_taskbar_edge(mon_t, work_t), TaskbarEdge::Top);
    let icon_t = Rect::new(1700.0, 8.0, 24.0, 24.0);
    let frame_t = CommandBox::anchored_frame(size, Some(icon_t), mon_t, work_t, CommandBox::GAP);
    assert!(CommandBox::fits(frame_t, work_t, 0.0));
    assert_eq!(frame_t.y, work_t.y + CommandBox::GAP);

    // 3. Left taskbar: sits GAP to the right of work_area.x.
    let mon_l = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let work_l = Rect::new(72.0, 0.0, 1848.0, 1080.0);
    assert_eq!(CommandBox::detect_taskbar_edge(mon_l, work_l), TaskbarEdge::Left);
    let icon_l = Rect::new(20.0, 960.0, 24.0, 24.0);
    let frame_l = CommandBox::anchored_frame(size, Some(icon_l), mon_l, work_l, CommandBox::GAP);
    assert!(CommandBox::fits(frame_l, work_l, 0.0));
    assert_eq!(frame_l.x, work_l.x + CommandBox::GAP);

    // 4. Right taskbar: sits GAP to the left of work_area.max_x().
    let mon_r = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let work_r = Rect::new(0.0, 0.0, 1848.0, 1080.0);
    assert_eq!(CommandBox::detect_taskbar_edge(mon_r, work_r), TaskbarEdge::Right);
    let icon_r = Rect::new(1868.0, 900.0, 24.0, 24.0);
    let frame_r = CommandBox::anchored_frame(size, Some(icon_r), mon_r, work_r, CommandBox::GAP);
    assert!(CommandBox::fits(frame_r, work_r, 0.0));
    assert_eq!(frame_r.max_x(), work_r.max_x() - CommandBox::GAP);

    // 5. Secondary monitor at negative X coordinates (left of primary).
    let mon_sec = Rect::new(-1920.0, 0.0, 1920.0, 1080.0);
    let work_sec = Rect::new(-1920.0, 0.0, 1920.0, 1040.0);
    let monitors = vec![(mon_b, work_b), (mon_sec, work_sec)];
    assert_eq!(
        CommandBox::work_area_at(Point::new(-500.0, 400.0), &monitors),
        Some(work_sec)
    );
    assert_eq!(
        CommandBox::work_area_at(Point::new(1920.0, 1080.0), &monitors),
        Some(work_b)
    );

    let icon_sec = Rect::new(-100.0, 1050.0, 24.0, 24.0);
    let frame_sec = CommandBox::anchored_frame(size, Some(icon_sec), mon_sec, work_sec, CommandBox::GAP);
    assert!(CommandBox::fits(frame_sec, work_sec, 0.0));
    assert!(frame_sec.x >= -1920.0 && frame_sec.max_x() <= 0.0);

    // 6. Hidden tray icon (overflow chevron) falls back to Floating top-center.
    assert_eq!(
        CommandBox::choose_presentation(None, false, Some(mon_b)),
        Presentation::Floating
    );
    let float_frame = CommandBox::anchored_frame(size, None, mon_b, work_b, CommandBox::GAP);
    assert_eq!(float_frame.x, 780.0);
    assert_eq!(float_frame.y, CommandBox::GAP);
}

#[test]
fn open_shortcut_problem_reports_all_conflict_cases() {
    assert!(
        CommandBox::open_shortcut_problem(Some("Ctrl+Space"), "Ctrl+Space", None, false, true)
            .unwrap()
            .contains("talk shortcut")
    );
    assert!(
        CommandBox::open_shortcut_problem(Some("Ctrl+Alt+S"), "Ctrl+Space", Some("Ctrl+Alt+S"), false, true)
            .unwrap()
            .contains("stop shortcut")
    );
    assert!(
        CommandBox::open_shortcut_problem(Some("Win+Space"), "Ctrl+Space", None, true, true)
            .unwrap()
            .contains("keyboard input source")
    );
    assert!(
        CommandBox::open_shortcut_problem(Some("Ctrl+Alt+Space"), "Ctrl+Space", None, false, false)
            .unwrap()
            .contains("already used by another app")
    );
    assert_eq!(
        CommandBox::open_shortcut_problem(Some("Ctrl+Alt+Space"), "Ctrl+Space", None, false, true),
        None
    );
}

// ============================================================================
// 3. PopoverView Parity, Gating, Scrolling & Hit-Testing (§7.1)
// ============================================================================

#[test]
fn resting_listening_label_renders_as_ready_when_mic_is_closed() {
    let p = Palette::light();
    let mut state = PopoverState {
        status: ConnectionStatus::Connected,
        label: BuddyState::Listening,
        microphone_open: false,
        listening: false,
        ..PopoverState::default()
    };
    assert_eq!(
        MenuBarActivity {
            label: BuddyState::Listening,
            microphone_open: false
        }
        .display_label(),
        BuddyState::Idle
    );
    assert_eq!(state.status_badge(&p), ("Ready", p.landed));

    state.microphone_open = true;
    assert_eq!(state.status_badge(&p), ("Listening", p.canopy));
}

#[test]
fn popover_drive_mode_is_gated_by_drive_consent_and_all_controls_hit_test() {
    let mut state = sample_popover_state();
    state.drive_consent = false;
    assert!(!state.select_mode(InputMode::Drive));
    assert_eq!(state.mode, InputMode::Background);

    let (_canvas, layout) = PopoverView::render(&state, ThemeMode::Light, 1.0, None);
    assert_eq!(layout.width, 360.0);
    // Drive segment must NOT be clickable while drive_consent is false.
    assert!(
        layout
            .hits
            .rect_of(&PopoverAction::SelectMode(InputMode::Drive))
            .is_none()
    );
    assert!(
        layout
            .hits
            .rect_of(&PopoverAction::SelectMode(InputMode::DryRun))
            .is_some()
    );
    assert!(
        layout
            .hits
            .rect_of(&PopoverAction::SelectMode(InputMode::Guide))
            .is_some()
    );
    assert!(layout.hits.rect_of(&PopoverAction::StopTask).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::ToggleMic).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::ToggleLive).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::OpenHistory).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::OpenSettings).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::Quit).is_some());

    // Once drive_consent is enabled, Drive becomes selectable & hit-testable.
    state.drive_consent = true;
    let (_canvas2, layout2) = PopoverView::render(&state, ThemeMode::Dark, 1.0, None);
    let drive_rect = layout2
        .hits
        .rect_of(&PopoverAction::SelectMode(InputMode::Drive))
        .unwrap();
    assert_eq!(
        layout2.hit_test(Point::new(drive_rect.mid_x(), drive_rect.mid_y())),
        Some(PopoverAction::SelectMode(InputMode::Drive))
    );
    assert!(state.select_mode(InputMode::Drive));
    assert_eq!(state.mode, InputMode::Drive);
}

#[test]
fn popover_banners_answer_problem_vs_normal_and_scrollable_clamping() {
    // 1. Demo state with ModelOffer, dismissable talk_moved_note, update_note, and normal Answer.
    let mut demo = sample_popover_demo_state();
    let (_c, layout) = PopoverView::render(&demo, ThemeMode::Light, 1.0, None);
    assert!(layout.hits.rect_of(&PopoverAction::AcceptModelOffer).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::OpenOtherModels).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::DismissShortcutNotice).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::DownloadUpdate).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::DismissUpdate).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::CopyAnswer).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::InsertAnswer).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::CopyReport).is_none());

    demo.apply_local(&PopoverAction::DismissShortcutNotice);
    assert!(demo.talk_moved_note.is_none());

    // 2. Problem answer replaces Insert with Copy a report, and Unreachable brain shows Retry.
    demo.status = ConnectionStatus::Unreachable("Brain did not answer on port 8765.".into());
    demo.brain_note = Some("Brain did not answer on port 8765.".into());
    demo.answer_is_problem = true;
    demo.shortcut_note = Some("Ctrl+Space is held by another app.".into());
    let (_c2, layout2) = PopoverView::render(&demo, ThemeMode::Dark, 1.0, None);
    assert!(layout2.hits.rect_of(&PopoverAction::RetryBrain).is_some());
    assert!(layout2.hits.rect_of(&PopoverAction::ChangeShortcut).is_some());
    assert!(layout2.hits.rect_of(&PopoverAction::CopyReport).is_some());
    assert!(layout2.hits.rect_of(&PopoverAction::InsertAnswer).is_none());

    // 3. Constrained screen height clamps total height while keeping footer & scrolling activity.
    let mut tall = sample_popover_state();
    tall.answer = Some("Long answer body with details so the activity section exceeds the small screen height.".into());
    tall.maximum_height = Some(460.0);
    let (_c3, layout3) = PopoverView::render(&tall, ThemeMode::Light, 1.0, None);
    assert_eq!(layout3.height, 460.0);
    assert!(layout3.natural_height > 460.0);
    assert!(layout3.activity_content_height > layout3.activity_viewport.h);
    assert!(layout3.hits.rect_of(&PopoverAction::Quit).unwrap().max_y() <= 460.0);

    tall.scroll_by(80.0, &layout3);
    assert!(tall.scroll_offset > 0.0);
    tall.scroll_by(10_000.0, &layout3);
    let max_scroll = (layout3.activity_content_height - layout3.activity_viewport.h).max(0.0);
    assert!((tall.scroll_offset - max_scroll).abs() < 0.01);
}

// ============================================================================
// 4. TextInputState Clipboard, Undo/Redo, Selection & IME
// ============================================================================

#[test]
fn text_input_supports_editing_selection_clipboard_undo_and_ime() {
    let mut input = TextInputState::new();
    input.insert_str("scroll");
    input.insert_char(' ');
    input.insert_str("down");
    assert_eq!(input.text(), "scroll down");

    input.select_all();
    assert_eq!(input.copy_selection().as_deref(), Some("scroll down"));

    // Paste replaces selection and flattens multi-line clipboard content.
    input.paste("open\nnotepad");
    assert_eq!(input.text(), "open notepad");

    // Undo restores previous text; redo reapplies paste.
    assert!(input.undo());
    assert_eq!(input.text(), "scroll down");
    assert!(input.redo());
    assert_eq!(input.text(), "open notepad");

    // Cut removes selected substring.
    input.move_home(false);
    for _ in 0..4 {
        input.move_right(true);
    }
    assert_eq!(input.cut_selection().as_deref(), Some("open"));
    assert_eq!(input.text(), " notepad");

    // IME preedit displays inline and commits cleanly.
    input.set_ime_preedit(Some("ni".into()));
    assert_eq!(input.display_text(), "ni notepad");
    input.commit_ime("hello");
    assert_eq!(input.text(), "hello notepad");
    assert_eq!(input.ime_preedit(), None);
}

// ============================================================================
// 5. DisclosureView (480×250), Consent & Tray Tooltip Parity (§7.5)
// ============================================================================

#[test]
fn disclosure_consent_tracks_new_recipients_and_private_mode_gates_accept() {
    let mut consent = DisclosureConsent::new();
    assert!(!consent.covers(&[]));
    consent.accept(&["OpenAI".to_string()]);
    assert!(consent.covers(&["OpenAI".to_string()]));
    assert!(!consent.covers(&["OpenAI".to_string(), "Google".to_string()]));
    assert_eq!(
        consent.unaccepted(&["OpenAI".to_string(), "Google".to_string()]),
        vec!["Google".to_string()]
    );
    assert_eq!(
        new_recipients_line(&["Google".to_string()]).as_deref(),
        Some("New since you last agreed: Google.")
    );
    assert_eq!(
        format_recipient_list(&["OpenRouter".into(), "Google".into(), "OpenAI".into()]),
        "OpenRouter, Google and OpenAI"
    );

    let mut state = sample_disclosure_state();
    assert!(state.can_accept());
    let (_c, layout) = DisclosureView::render(&state, ThemeMode::Light, 1.0, None);
    assert_eq!(layout.width, DISCLOSURE_WIDTH);
    assert_eq!(layout.height, DISCLOSURE_HEIGHT);
    assert!(layout.hits.rect_of(&DisclosureAction::Accept).is_some());
    assert!(layout.hits.rect_of(&DisclosureAction::Cancel).is_some());

    // Switch to Private mode with no app picked: Accept must be disabled!
    state.apply(&DisclosureAction::ToggleCaptureMode);
    assert_eq!(state.capture_mode, CaptureMode::App);
    assert!(!state.can_accept());
    assert!(!state.accept());
    let (_c_priv, layout_priv) = DisclosureView::render(&state, ThemeMode::Dark, 1.0, None);
    assert!(layout_priv.hits.rect_of(&DisclosureAction::Accept).is_none());
    assert!(layout_priv.hits.rect_of(&DisclosureAction::ToggleAppPicker).is_some());

    // Open dropdown, pick Notepad, then Accept works and records consent.
    state.apply(&DisclosureAction::ToggleAppPicker);
    let (_c_open, layout_open) = DisclosureView::render(&state, ThemeMode::Dark, 1.0, None);
    assert!(
        layout_open
            .hits
            .rect_of(&DisclosureAction::SelectApp("Notepad".into()))
            .is_some()
    );
    state.apply(&DisclosureAction::SelectApp("Notepad".into()));
    assert!(state.can_accept());
    assert!(state.apply(&DisclosureAction::Accept));
    assert!(state.consent.covers(&["OpenAI".to_string(), "Google".to_string()]));
}

#[test]
fn disclosure_wording_and_live_tray_tooltips_match_spec() {
    let openai = vec!["OpenAI".to_string()];
    let both = vec!["OpenAI".to_string(), "Google".to_string()];

    assert_eq!(
        tray_disclosure_line(CaptureMode::Screen, None, &openai, true),
        "Screen -> OpenAI"
    );
    assert_eq!(
        tray_disclosure_line(CaptureMode::Screen, None, &openai, false),
        "Shared with OpenAI when you ask"
    );
    assert_eq!(
        tray_disclosure_line(CaptureMode::App, Some("Notepad"), &both, true),
        "Notepad -> OpenAI, Google"
    );
    assert_eq!(
        tray_disclosure_line(CaptureMode::App, None, &openai, true),
        "Private: no app picked"
    );
    assert_eq!(
        tray_disclosure_line(CaptureMode::Screen, None, &[], true),
        "Stays on this PC"
    );

    let tip = tray_tooltip(true, CaptureMode::Screen, None, &openai, true, "Ctrl+Space");
    assert!(tip.starts_with("Screen -> OpenAI"));
    assert!(tip.len() < 128);

    let idle_tip = tray_tooltip(true, CaptureMode::Screen, None, &openai, false, "Ctrl+Space");
    assert!(idle_tip.starts_with("Shared with OpenAI when you ask"));

    let body = disclosure_body(&openai, true, true);
    assert!(body.contains("OpenAI"));
    assert!(body.contains("Your voice stays on this PC"));
    assert!(body.contains("Memory is on"));
    assert!(!body.contains("this Mac"));

    let ind = sending_indicator(CaptureMode::App, Some("Edge"), &openai, true, false);
    assert_eq!(ind, "Private: sending only Edge to OpenAI");
}

#[test]
fn tray_status_icons_render_distinct_non_empty_bitmaps_for_all_states() {
    let mut non_zero_counts = Vec::new();
    for status in TrayStatus::ALL {
        let light = render_tray_icon_canvas(status, false, 32);
        let dark = render_tray_icon_canvas(status, true, 32);
        assert_eq!((light.width(), light.height()), (32, 32));
        assert_eq!((dark.width(), dark.height()), (32, 32));
        let lit_pixels = light.pixels().chunks_exact(4).filter(|px| px[3] > 20).count();
        assert!(
            lit_pixels > 40,
            "status {status:?} rendered too few pixels: {lit_pixels}"
        );
        non_zero_counts.push(lit_pixels);
    }
    // Active states (with status badge dot) have strictly more opaque pixels than Ready.
    let ready_px = non_zero_counts[1];
    let working_px = non_zero_counts[4];
    assert!(working_px > ready_px);
}

// ============================================================================
// 6. Pure-Rust PNG Encoder & Light/Dark Visual Screenshot Integrity
// ============================================================================

fn assert_valid_png(bytes: &[u8], expected_w: u32, expected_h: Option<u32>) -> (u32, u32) {
    assert!(bytes.len() > 64, "PNG too small: {}", bytes.len());
    assert_eq!(&bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut pos = 8usize;
    let mut ihdr_dims = None;
    let mut saw_idat = false;
    let mut saw_iend = false;

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = bytes[pos + 4..pos + 8].try_into().unwrap();
        let data_start = pos + 8;
        let data_end = data_start + len;
        assert!(data_end + 4 <= bytes.len(), "truncated PNG chunk");
        let data = &bytes[data_start..data_end];
        let stored_crc = u32::from_be_bytes(bytes[data_end..data_end + 4].try_into().unwrap());
        let computed_crc = crc32_verify(&kind, data);
        assert_eq!(
            stored_crc,
            computed_crc,
            "CRC mismatch on chunk {:?}",
            std::str::from_utf8(&kind)
        );

        match &kind {
            b"IHDR" => {
                assert_eq!(len, 13);
                let w = u32::from_be_bytes(data[0..4].try_into().unwrap());
                let h = u32::from_be_bytes(data[4..8].try_into().unwrap());
                assert_eq!(data[8], 8); // 8-bit depth
                assert_eq!(data[9], 6); // RGBA
                ihdr_dims = Some((w, h));
            }
            b"IDAT" => {
                assert!(!data.is_empty());
                assert_eq!(data[0], 0x78); // zlib CMF
                saw_idat = true;
            }
            b"IEND" => {
                assert_eq!(len, 0);
                saw_iend = true;
            }
            _ => {}
        }
        pos = data_end + 4;
    }

    assert_eq!(pos, bytes.len());
    assert!(saw_idat && saw_iend);
    let (w, h) = ihdr_dims.expect("missing IHDR");
    assert_eq!(w, expected_w);
    if let Some(eh) = expected_h {
        assert_eq!(h, eh);
    }
    (w, h)
}

fn crc32_verify(kind: &[u8; 4], data: &[u8]) -> u32 {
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

#[test]
fn popover_and_disclosure_shots_render_valid_crisp_light_and_dark_pngs() {
    let pop_light = render_popover_shot(ThemeMode::Light);
    let pop_dark = render_popover_shot(ThemeMode::Dark);
    let (lw, lh) = assert_valid_png(&pop_light, 720, None);
    let (dw, dh) = assert_valid_png(&pop_dark, 720, None);
    assert_eq!((lw, lh), (dw, dh));
    assert!(lh >= 800, "expected full popover height at 2x scale, got {lh}");
    assert_ne!(pop_light, pop_dark);

    let demo_light = render_popover_demo_shot(ThemeMode::Light);
    let demo_dark = render_popover_demo_shot(ThemeMode::Dark);
    assert_valid_png(&demo_light, 720, None);
    assert_valid_png(&demo_dark, 720, None);

    let disc_light = render_disclosure_shot(ThemeMode::Light);
    let disc_dark = render_disclosure_shot(ThemeMode::Dark);
    assert_valid_png(&disc_light, 960, Some(500));
    assert_valid_png(&disc_dark, 960, Some(500));
    assert_ne!(disc_light, disc_dark);

    if let Ok(dir) = std::env::var("FREEFALL_DUMP_SHOTS_DIR") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).expect("create shots dir");
        std::fs::write(dir.join("popover-light.png"), &pop_light).unwrap();
        std::fs::write(dir.join("popover-dark.png"), &pop_dark).unwrap();
        std::fs::write(dir.join("popover-demo-light.png"), &demo_light).unwrap();
        std::fs::write(dir.join("popover-demo-dark.png"), &demo_dark).unwrap();
        std::fs::write(dir.join("disclosure-light.png"), &disc_light).unwrap();
        std::fs::write(dir.join("disclosure-dark.png"), &disc_dark).unwrap();
    }

    // Verify rendered canvas pixels have exact Light/Dark surface tones & Canopy orange accents.
    let (canvas_l, _) = PopoverView::render(&sample_popover_state(), ThemeMode::Light, 2.0, None);
    let (canvas_d, _) = PopoverView::render(&sample_popover_state(), ThemeMode::Dark, 2.0, None);
    assert_eq!(canvas_l.pixel_logical(180.0, 20.0), Palette::light().surface);
    assert_eq!(canvas_d.pixel_logical(180.0, 20.0), Palette::dark().surface);

    // DropMark at (14, 16, size=16) must contain Canopy orange pixels.
    let drop_center = canvas_l.pixel_logical(22.0, 24.0);
    assert!(
        drop_center.r > 200 && drop_center.g > 70 && drop_center.b < 120,
        "unexpected DropMark pixel: {drop_center:?}"
    );

    // Ensure bgra premultiplied conversion has exact byte length.
    let bgra = canvas_l.to_bgra_premultiplied();
    assert_eq!(bgra.len(), canvas_l.pixels().len());

    // Sanity check Canvas wrapping & truncation helpers.
    let empty_canvas = Canvas::new(100.0, 40.0, 1.0);
    assert_eq!(empty_canvas.pixel(0, 0), Color::TRANSPARENT);
    let clipped = Canvas::truncate_middle("Rename the Q4 deck in Explorer", TypeScale::BODY, 110.0);
    assert!(clipped.contains('…'));
    assert!(Canvas::measure_text(&clipped, TypeScale::BODY) <= 112.0);
}

#[test]
fn tray_status_maps_all_popover_states() {
    let mut s = PopoverState::default();
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Disconnected);

    s.status = ConnectionStatus::Unreachable("down".into());
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Error);

    s.status = ConnectionStatus::Connected;
    s.label = BuddyState::Idle;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Ready);

    s.label = BuddyState::Listening;
    s.microphone_open = false;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Ready);

    s.microphone_open = true;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Listening);

    s.label = BuddyState::Thinking;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Thinking);

    s.label = BuddyState::Working;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Working);

    s.label = BuddyState::Waiting;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Paused);

    s.label = BuddyState::Error;
    assert_eq!(TrayStatus::from_popover(&s), TrayStatus::Error);

    // Ensure ModelOffer and TaskSummary helpers compile cleanly in custom fixtures.
    let offer = ModelOffer {
        provider: None,
        title: "Pick a real model".into(),
        note: "OpenRouter needs a key.".into(),
    };
    s.model_offer = Some(offer);
    s.current = Some(TaskSummary {
        id: "1".into(),
        title: "Test".into(),
        landed: false,
        duration_s: 1.5,
        age_label: "now".into(),
        steps: vec![StepSummary {
            id: "s1".into(),
            text: "Working".into(),
            status: StepGlyphStatus::Active,
            total_ms: 500.0,
        }],
    });
    let (_, layout) = PopoverView::render(&s, ThemeMode::Light, 1.0, None);
    assert!(layout.hits.rect_of(&PopoverAction::AcceptModelOffer).is_some());
    assert!(layout.hits.rect_of(&PopoverAction::OpenOtherModels).is_none());
}
