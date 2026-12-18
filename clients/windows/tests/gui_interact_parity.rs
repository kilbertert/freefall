//! Comprehensive regression tests for interactive desktop Windows UI surfaces:
//! - Onboarding: text-field focus, `Ctrl+V` API key paste (redacted `Debug`), custom model & base URL
//!   editing, hover-diff repaint suppression, and 60 Hz Practice & First-Look animations.
//! - Settings: keyboard/paste editing across Models, General, Voice, Shortcuts, and Privacy panes,
//!   `SaveCredential` (redacted `Debug`) + `KeyCheck` + `RestartBrain`, interactive Speed/Voice Rate
//!   sliders, live `ShortcutRecorder` validation & `Esc` cancel, Per-App Notes CRUD + confirm-remove,
//!   and hover-diff repaint suppression.
//! - History: independent sidebar & detail mouse-wheel scrolling, `Search tasks` paste/select-all/
//!   backspace/delete, and hover-diff repaint suppression.
//! - Popover: `PopoverState::update_hover` repaint suppression (>95% reduction) and `InsertAnswer`.

use freefall_windows::ui::canvas::Point;
use freefall_windows::ui::history::{
    self, HISTORY_SIDEBAR_WIDTH, HistoryState, HistoryStep, HistoryViewInteraction, StepStatus, TaskRecord,
    render_history_rgba_interactive, sample_history_state,
};
use freefall_windows::ui::onboarding::{
    self, DemoRunState, GuidePhase, KeyCheckPhase, OnboardingAction, OnboardingFlow, OnboardingState, OnboardingStep,
    OnboardingTextField, PracticeStage, layout_onboarding, render_onboarding_rgba,
};
use freefall_windows::ui::popover::{PopoverAction, PopoverView, sample_popover_demo_state, sample_popover_state};
use freefall_windows::ui::settings::{
    self, ModSet, SettingsAction, SettingsEffect, SettingsPane, SettingsState, SettingsTextField, Shortcut,
    ShortcutSlot, render_settings_rgba, sample_settings_state, vk,
};
use freefall_windows::ui::theme;

// ============================================================================
// 1. Onboarding Keyboard Editing, Ctrl+V Paste (Zero Secret Leak) & Focus
// ============================================================================

#[test]
fn onboarding_ctrl_v_api_key_paste_redacts_debug_and_edits_model_and_base_url() {
    let mut state = OnboardingState::new_first_run();
    state.manual_open = Some(true);
    state.choose_model("OpenAI");

    let scene = layout_onboarding(&state, onboarding::ThemeMode::Light);
    let api_target = scene
        .targets
        .iter()
        .find(|t| t.action == OnboardingAction::FocusField(OnboardingTextField::ApiKey))
        .expect("API key field must be a focusable hit target");

    // Clicking the API key field focuses it.
    let hit = scene
        .hit_test(api_target.rect.x + 10.0, api_target.rect.y + 10.0)
        .expect("hit API key field");
    assert_eq!(hit, OnboardingAction::FocusField(OnboardingTextField::ApiKey));
    assert!(state.dispatch(hit));
    assert_eq!(state.focused_field, Some(OnboardingTextField::ApiKey));

    // Ctrl+V paste with trailing newline sanitizes control chars and stores the draft.
    let secret = "sk-proj-super-secret-onboarding-key-987654321";
    assert!(state.on_paste(&format!("  {secret}\r\n")));
    assert!(state.key_draft.can_save());

    // ZERO secret leak in Debug formatting of KeyDraft or OnboardingState!
    let draft_dbg = format!("{:?}", state.key_draft);
    let state_dbg = format!("{state:?}");
    assert!(!draft_dbg.contains(secret), "KeyDraft Debug leaked secret: {draft_dbg}");
    assert!(
        !state_dbg.contains(secret),
        "OnboardingState Debug leaked secret: {state_dbg}"
    );
    assert!(draft_dbg.contains("has_value: true"));

    // Select-all + Delete clears the draft; Backspace edits character-by-character.
    assert!(state.on_select_all());
    assert!(state.field_selected_all);
    assert!(state.on_delete());
    assert!(!state.key_draft.can_save());

    assert!(state.on_char('s'));
    assert!(state.on_char('k'));
    assert!(state.on_char('-'));
    assert!(state.on_backspace());
    assert!(state.on_paste("-live-key-abc"));
    assert!(state.key_draft.can_save());

    // Return while ApiKey is focused starts CheckAndSaveKey; Tab cycles ApiKey -> Model -> None.
    assert!(state.on_return());
    assert_eq!(state.key_check, KeyCheckPhase::Checking);
    assert_eq!(state.focused_field, Some(OnboardingTextField::ApiKey));
    assert!(state.on_tab(false));
    assert_eq!(state.focused_field, Some(OnboardingTextField::Model));
    assert!(state.on_select_all());
    assert!(state.on_paste("gpt-6-custom"));
    assert_eq!(state.model, "gpt-6-custom");
    assert!(state.on_return());
    assert_eq!(state.focused_field, None);

    // Switch to Local (Ollama): Base URL field becomes visible and editable via Tab + paste.
    state.choose_model("Local");
    state.manual_open = Some(true);
    let local_scene = layout_onboarding(&state, onboarding::ThemeMode::Light);
    assert!(
        local_scene
            .targets
            .iter()
            .any(|t| t.action == OnboardingAction::FocusField(OnboardingTextField::LocalBaseUrl)),
        "Local provider must expose LocalBaseUrl text field"
    );
    assert!(state.on_tab(false));
    assert_eq!(state.focused_field, Some(OnboardingTextField::Model));
    assert!(state.on_tab(false));
    assert_eq!(state.focused_field, Some(OnboardingTextField::LocalBaseUrl));
    assert!(state.on_paste("http://127.0.0.1:11434"));
    assert_eq!(state.local_base_url.as_deref(), Some("http://127.0.0.1:11434"));
    assert!(state.on_tab(true));
    assert_eq!(state.focused_field, Some(OnboardingTextField::Model));
}

// ============================================================================
// 2. Onboarding 60 Hz Practice & First-Look Animation Progression
// ============================================================================

#[test]
fn onboarding_practice_and_first_look_tick_animation_at_60hz() {
    let mut state = OnboardingState::new_first_run();
    // Idle: zero wasted animation ticks.
    assert!(!state.tick_animation(0));
    assert!(!state.tick_animation(16));

    // "See it work first" dry-run preview animates smoothly at 60 Hz while active.
    assert!(state.begin_first_look());
    assert_eq!(state.first_look_state, DemoRunState::Running);
    assert!(state.tick_animation(1000));
    let p0 = state.first_look_progress;
    assert!(state.tick_animation(1240));
    let p1 = state.first_look_progress;
    assert!(p1 > p0, "first_look_progress should advance: {p0} -> {p1}");
    state.finish_first_look(true, 42, None);
    assert!(!state.tick_animation(1300));

    // PracticeStage 6-phase companion flight at 60 Hz.
    state.flow = OnboardingFlow::walked(OnboardingStep::Practice);
    assert!(state.dispatch(OnboardingAction::RunPracticeGuide));
    assert_eq!(state.guide_phase, GuidePhase::Asked);

    let mut now_ms: u64 = 0;
    let mut seen_phases = vec![state.guide_phase];
    let mut saw_mid_flight = false;
    let mut saw_partial_typing = false;

    for _ in 0..420 {
        let active = state.tick_animation(now_ms);
        if !seen_phases.contains(&state.guide_phase) {
            seen_phases.push(state.guide_phase);
        }
        if state.guide_phase == GuidePhase::ClickField
            && state.guide_phase_progress > 0.1
            && state.guide_phase_progress < 0.9
        {
            let pos = state.practice_buddy_pos();
            let rest = PracticeStage::REST_TARGET;
            let field = PracticeStage::FIELD_TARGET;
            if (pos.0 - rest.0).abs() > 1.0 && (pos.0 - field.0).abs() > 1.0 {
                saw_mid_flight = true;
            }
        }
        if state.guide_phase == GuidePhase::Typing {
            let typed = PracticeStage::typed_query(state.guide_phase, state.guide_phase_progress);
            if typed == "J" || typed == "Je" {
                saw_partial_typing = true;
            }
        }
        if !active {
            break;
        }
        now_ms += 16; // ~60 Hz
    }

    assert_eq!(
        seen_phases,
        vec![
            GuidePhase::Asked,
            GuidePhase::ClickField,
            GuidePhase::Typing,
            GuidePhase::PressSearch,
            GuidePhase::Done,
        ]
    );
    assert!(saw_mid_flight, "Buddy must interpolate smoothly mid-flight at 60 Hz");
    assert!(saw_partial_typing, "Typing phase must progressively type 'Jev'");
    assert_eq!(state.guide_phase, GuidePhase::Done);
    assert!(!state.tick_animation(now_ms + 16), "Done animation must stop ticking");
}

// ============================================================================
// 3. Settings Keyboard, Ctrl+V Paste, SaveCredential Redaction, Sliders & Notes
// ============================================================================

#[test]
fn settings_models_ctrl_v_paste_emits_redacted_save_credential_keycheck_and_restart() {
    let mut s = SettingsState {
        pane: SettingsPane::Models,
        provider: "Demo".into(),
        key_account: "OPENAI_API_KEY".into(),
        ..SettingsState::default()
    };

    let (_, layout) = render_settings_rgba(&s, settings::ThemeMode::Light);
    let key_rect = layout.rect_of("models:api_key").expect("models:api_key hit region");
    let _ = s.on_mouse_down(key_rect.x + 8.0, key_rect.y + 8.0, &layout);
    assert_eq!(s.focused_field, Some(SettingsTextField::ApiKey));

    let secret = "sk-ant-ultra-secret-settings-value-000111";
    assert!(s.on_paste(&format!("{secret}\n")));
    assert!(s.key_draft.can_save());

    // ZERO secret leak in SettingsState / KeychainDraft Debug!
    assert!(!format!("{s:?}").contains(secret));
    assert!(!format!("{:?}", s.key_draft).contains(secret));

    // Clicking Save emits SaveCredential (with redacted Debug!) + KeyCheck + RestartBrain.
    let save_rect = layout.rect_of("models:save_key").expect("models:save_key hit region");
    let effects = s.on_mouse_down(save_rect.x + 8.0, save_rect.y + 8.0, &layout);

    let eff_dbg = format!("{effects:?}");
    assert!(
        !eff_dbg.contains(secret),
        "SettingsEffect Debug leaked secret: {eff_dbg}"
    );
    assert!(eff_dbg.contains("<redacted>"));

    assert!(effects.iter().any(|e| matches!(
        e,
        SettingsEffect::SaveCredential { provider, account, secret: sec }
        if provider == "OpenAI" && account == "OPENAI_API_KEY" && sec == secret
    )));
    assert!(effects.iter().any(|e| matches!(
        e,
        SettingsEffect::KeyCheck { provider, account, .. }
        if provider == "OpenAI" && account == "OPENAI_API_KEY"
    )));
    assert!(effects.contains(&SettingsEffect::RestartBrain));
    assert!(s.has_saved_key("OPENAI_API_KEY"));
    assert!(!s.key_draft.can_save(), "Draft buffer must be scrubbed after save");
    assert_eq!(s.provider, "OpenAI", "Saving key while on Demo selects that provider");

    // Custom model & local_base_url keyboard editing + Tab traversal.
    let (_, layout2) = render_settings_rgba(&s, settings::ThemeMode::Dark);
    let model_rect = layout2.rect_of("models:model").expect("models:model");
    let _ = s.on_mouse_down(model_rect.x + 6.0, model_rect.y + 6.0, &layout2);
    assert_eq!(s.focused_field, Some(SettingsTextField::Model));
    assert!(s.on_select_all());
    assert!(s.on_paste("gpt-6-turbo"));
    let eff = s.on_return();
    assert_eq!(s.model, "gpt-6-turbo");
    assert!(eff.contains(&SettingsEffect::BrainSettingsChanged));

    let local_rect = layout2.rect_of("models:local_base_url").expect("models:local_base_url");
    let _ = s.on_mouse_down(local_rect.x + 6.0, local_rect.y + 6.0, &layout2);
    assert_eq!(s.focused_field, Some(SettingsTextField::LocalBaseUrl));
    assert!(s.on_select_all());
    assert!(s.on_paste("http://127.0.0.1:11435"));
    let _ = s.on_return();
    assert_eq!(s.local_base_url, "http://127.0.0.1:11435");
}

#[test]
fn settings_general_voice_sliders_and_privacy_per_app_notes_editing() {
    // 1. General pane: brain_url editing + interactive Speed slider click/drag (0.0 / 0.5 / 1.0).
    let mut s = sample_settings_state(SettingsPane::General);
    let (_, gen_layout) = render_settings_rgba(&s, settings::ThemeMode::Light);

    let url_rect = gen_layout.rect_of("general:brain_url").expect("general:brain_url");
    let _ = s.on_mouse_down(url_rect.x + 8.0, url_rect.y + 8.0, &gen_layout);
    assert_eq!(s.focused_field, Some(SettingsTextField::BrainUrl));
    assert!(s.on_select_all());
    assert!(s.on_paste("ws://127.0.0.1:9001/v1/session"));
    let eff = s.on_return();
    assert_eq!(s.brain_url, "ws://127.0.0.1:9001/v1/session");
    assert!(eff.contains(&SettingsEffect::BrainSettingsChanged));

    let speed_rect = gen_layout.rect_of("general:speed").expect("general:speed");
    let _ = s.on_mouse_down(speed_rect.x + 2.0, speed_rect.y + 5.0, &gen_layout);
    assert!((s.speed - 0.0).abs() < f64::EPSILON);
    assert!(s.on_mouse_move(speed_rect.x + speed_rect.w * 0.5, speed_rect.y + 5.0, &gen_layout));
    assert!((s.speed - 0.5).abs() < f64::EPSILON);
    assert!(s.on_mouse_move(speed_rect.right() - 1.0, speed_rect.y + 5.0, &gen_layout));
    assert!((s.speed - 1.0).abs() < f64::EPSILON);
    s.on_mouse_up();

    // 2. Voice pane: stt_language input + interactive Voice Rate slider click/drag.
    let _ = s.apply(SettingsAction::SelectPane(SettingsPane::Voice));
    let (_, voice_layout) = render_settings_rgba(&s, settings::ThemeMode::Light);
    let lang_rect = voice_layout.rect_of("voice:stt_language").expect("voice:stt_language");
    let _ = s.on_mouse_down(lang_rect.x + 8.0, lang_rect.y + 8.0, &voice_layout);
    assert_eq!(s.focused_field, Some(SettingsTextField::SttLanguage));
    assert!(s.on_select_all());
    assert!(s.on_paste("zh"));
    let _ = s.on_return();
    assert_eq!(s.stt_language, "zh");

    let rate_rect = voice_layout.rect_of("voice:voice_rate").expect("voice:voice_rate");
    let _ = s.on_mouse_down(rate_rect.x + rate_rect.w * 0.25, rate_rect.y + 5.0, &voice_layout);
    assert!((s.voice_rate - 0.25).abs() < 0.03);
    assert!(s.on_mouse_move(rate_rect.x + rate_rect.w * 0.80, rate_rect.y + 5.0, &voice_layout));
    assert!((s.voice_rate - 0.80).abs() < 0.03);
    s.on_mouse_up();

    // 3. Privacy pane: Per-App Notes app name & note body editing + Add / Edit / Confirm-Remove.
    let _ = s.apply(SettingsAction::SelectPane(SettingsPane::Privacy));
    let (_, priv_layout) = render_settings_rgba(&s, settings::ThemeMode::Light);
    let app_rect = priv_layout.rect_of("privacy:note_app").expect("privacy:note_app");
    let _ = s.on_mouse_down(app_rect.x + 6.0, app_rect.y + 6.0, &priv_layout);
    assert_eq!(s.focused_field, Some(SettingsTextField::NoteApp));
    assert!(s.on_select_all());
    assert!(s.on_paste("Notion"));
    // Tab advances NoteApp -> NoteBody.
    assert!(s.on_tab(false));
    assert_eq!(s.focused_field, Some(SettingsTextField::NoteBody));
    assert!(s.on_paste("Use slash commands for headings"));
    let add_eff = s.on_return();
    assert!(add_eff.contains(&SettingsEffect::AppNotesChanged));
    assert_eq!(
        s.app_notes.apps.get("Notion"),
        Some(&vec!["Use slash commands for headings".to_string()])
    );

    // Edit existing note, then Request Remove -> Confirm Remove.
    let (_, priv_layout2) = render_settings_rgba(&s, settings::ThemeMode::Light);
    let edit_rect = priv_layout2.rect_of("privacy:edit_note:Notion").expect("edit button");
    let _ = s.on_mouse_down(edit_rect.x + 5.0, edit_rect.y + 5.0, &priv_layout2);
    assert_eq!(s.focused_field, Some(SettingsTextField::NoteBody));
    assert!(s.on_select_all());
    assert!(s.on_paste("Always export as Markdown"));
    let _ = s.on_return();
    assert_eq!(
        s.app_notes.apps.get("Notion"),
        Some(&vec!["Always export as Markdown".to_string()])
    );

    let rem_rect = priv_layout2
        .rect_of("privacy:remove_notes:Notion")
        .expect("remove button");
    let _ = s.on_mouse_down(rem_rect.x + 5.0, rem_rect.y + 5.0, &priv_layout2);
    assert_eq!(s.app_notes.remove_notes_app.as_deref(), Some("Notion"));
    assert!(s.app_notes.apps.contains_key("Notion"), "Must ask confirmation first");

    let (_, dlg_layout) = render_settings_rgba(&s, settings::ThemeMode::Light);
    let confirm_rect = dlg_layout
        .rect_of("privacy:confirm_remove_notes")
        .expect("confirm dialog button");
    let del_eff = s.on_mouse_down(confirm_rect.x + 5.0, confirm_rect.y + 5.0, &dlg_layout);
    assert!(del_eff.contains(&SettingsEffect::AppNotesChanged));
    assert!(!s.app_notes.apps.contains_key("Notion"));
}

// ============================================================================
// 4. Settings Live ShortcutRecorder: Valid, Invalid Chords & Esc Cancel
// ============================================================================

#[test]
fn settings_shortcut_recorder_validates_chords_and_cancels_on_esc() {
    let mut s = sample_settings_state(SettingsPane::Shortcuts);
    let orig_talk = s.talk_shortcut;
    let (_, layout) = render_settings_rgba(&s, settings::ThemeMode::Light);

    // Clicking Record on Talk enters recording state.
    let rec_talk = layout.rect_of("shortcuts:record:Talk").expect("Talk Record button");
    let _ = s.on_mouse_down(rec_talk.x + 6.0, rec_talk.y + 6.0, &layout);
    assert!(s.recorder.is_recording(ShortcutSlot::Talk));

    // Bare modifier press (VK_CONTROL = 0x11) must stay in recording state without error.
    assert!(s.on_record_key(0x11, true, false, false, false).is_empty());
    assert!(s.recorder.is_recording(ShortcutSlot::Talk));

    // Unsafe reserved chord Ctrl+C must be rejected with plain error and zero ShortcutsChanged.
    let eff_bad = s.on_record_key(u16::from(b'C'), true, false, false, false);
    assert!(eff_bad.is_empty());
    assert_eq!(s.talk_shortcut, orig_talk);
    let problem = s
        .recorder
        .problem(ShortcutSlot::Talk)
        .expect("Ctrl+C must record blocking problem");
    assert!(problem.blocking);
    assert!(problem.message.contains("Copy"));

    // Plain Esc cancels recording cleanly without touching saved shortcut.
    let _ = s.on_mouse_down(rec_talk.x + 6.0, rec_talk.y + 6.0, &layout);
    assert!(s.recorder.is_recording(ShortcutSlot::Talk));
    let eff_esc = s.on_record_key(vk::ESCAPE, false, false, false, false);
    assert!(eff_esc.is_empty());
    assert!(!s.recorder.is_recording(ShortcutSlot::Talk));
    assert_eq!(s.talk_shortcut, orig_talk);

    // Valid chord Ctrl+Shift+Space saves on Talk and emits ShortcutsChanged.
    let _ = s.on_mouse_down(rec_talk.x + 6.0, rec_talk.y + 6.0, &layout);
    let eff_ok = s.on_record_key(vk::SPACE, true, true, false, false);
    assert!(eff_ok.contains(&SettingsEffect::ShortcutsChanged));
    assert_eq!(s.talk_shortcut, Shortcut::FALLBACK_TALK);
    assert!(!s.recorder.is_recording(ShortcutSlot::Talk));

    // Record Extra Stop (`Stop` slot) with duplicate of Talk -> rejected; then valid F13 -> saved.
    let (_, layout2) = render_settings_rgba(&s, settings::ThemeMode::Light);
    let rec_stop = layout2.rect_of("shortcuts:record:Stop").expect("Stop Record button");
    let _ = s.on_mouse_down(rec_stop.x + 6.0, rec_stop.y + 6.0, &layout2);
    assert!(s.on_record_key(vk::SPACE, true, true, false, false).is_empty());
    assert!(s.stop_shortcut.is_none());
    assert!(s.recorder.problem(ShortcutSlot::Stop).is_some_and(|c| c.blocking));

    let _ = s.on_mouse_down(rec_stop.x + 6.0, rec_stop.y + 6.0, &layout2);
    let f13 = vk::F1 + 12;
    let eff_stop = s.on_record_key(f13, false, false, false, false);
    assert!(eff_stop.contains(&SettingsEffect::ShortcutsChanged));
    assert_eq!(s.stop_shortcut, Some(Shortcut::new(f13, ModSet::EMPTY)));

    // Record Open Freefall (`Open` slot) with Ctrl+Alt+K -> saved!
    let rec_open = layout2.rect_of("shortcuts:record:Open").expect("Open Record button");
    let _ = s.on_mouse_down(rec_open.x + 6.0, rec_open.y + 6.0, &layout2);
    let eff_open = s.on_record_key(u16::from(b'K'), true, false, true, false);
    assert!(eff_open.contains(&SettingsEffect::ShortcutsChanged));
    assert_eq!(
        s.open_shortcut,
        Some(Shortcut::new(u16::from(b'K'), ModSet::CTRL.union(ModSet::ALT)))
    );
}

// ============================================================================
// 5. History Wheel Scrolling (Sidebar & Detail) + Search Paste/SelectAll/Backspace
// ============================================================================

#[test]
fn history_scrolls_sidebar_and_detail_independently_and_supports_search_paste() {
    let base = sample_history_state();
    let mut many_tasks = Vec::new();
    for i in 0..20 {
        let mut steps = Vec::new();
        if i == 0 {
            for k in 0..16 {
                steps.push(HistoryStep::new(
                    format!("s{k}"),
                    format!("click {} {}", 100 + k * 10, 200),
                    format!("Step {k} action"),
                    StepStatus::Done,
                    [Some(60.0), Some(30.0), Some(240.0), Some(80.0), Some(90.0), Some(50.0)],
                    None,
                ));
            }
        }
        many_tasks.push(TaskRecord {
            id: format!("t{i}"),
            run: None,
            title: format!("Task #{i} benchmark workflow"),
            state: "done".into(),
            started_ms: base.now_ms - i * 120_000,
            ended_ms: Some(base.now_ms - i * 120_000 + 3_000),
            mode: "background".into(),
            notes: vec!["Overflowing detail test".into()],
            steps,
        });
    }
    let mut state = HistoryState {
        tasks: many_tasks,
        selection: Some("t0".into()),
        query: String::new(),
        now_ms: base.now_ms,
        tz_offset_s: 0,
        copied_feedback: false,
    };
    let mut interaction = HistoryViewInteraction::default();
    let (_, layout) = render_history_rgba_interactive(&state, &interaction, history::ThemeMode::Light);
    assert!(layout.sidebar_content_height > layout.sidebar_viewport.h);
    assert!(layout.detail_content_height > layout.detail_viewport.h);

    // Wheel inside sidebar scrolls ONLY sidebar_scroll.
    assert!(interaction.on_mouse_wheel(40.0, 200.0, 120.0, &layout));
    assert!((interaction.sidebar_scroll - 120.0).abs() < 0.01);
    assert!((interaction.detail_scroll - 0.0).abs() < 0.01);

    // Wheel inside detail pane scrolls ONLY detail_scroll.
    let detail_x = HISTORY_SIDEBAR_WIDTH as f32 + 100.0;
    assert!(interaction.on_mouse_wheel(detail_x, 200.0, 160.0, &layout));
    assert!((interaction.detail_scroll - 160.0).abs() < 0.01);
    assert!((interaction.sidebar_scroll - 120.0).abs() < 0.01);

    // Clamping at bottom returns false on repeated over-scroll (zero wasted repaints).
    let _ = interaction.on_mouse_wheel(detail_x, 200.0, 10_000.0, &layout);
    assert!(!interaction.on_mouse_wheel(detail_x, 200.0, 120.0, &layout));

    // Search tasks: paste (with newline stripped), select-all + backspace, char + backspace.
    assert!(interaction.on_paste(&mut state, "Task #12\r\n"));
    assert_eq!(state.query, "Task #12");
    assert_eq!(state.visible_groups()[0].1.len(), 1);
    assert_eq!(interaction.sidebar_scroll, 0.0, "Query edit resets sidebar scroll");

    assert!(interaction.on_select_all(&state));
    assert!(interaction.search_selected_all);
    assert!(interaction.on_backspace(&mut state));
    assert!(state.query.is_empty());

    assert!(interaction.on_char(&mut state, 't'));
    assert!(interaction.on_char(&mut state, 'a'));
    assert!(interaction.on_backspace(&mut state));
    assert_eq!(state.query, "t");
}

// ============================================================================
// 6. Popover InsertAnswer Surfacing & Hover-Diff Repaint Suppression (All 4 Windows)
// ============================================================================

#[test]
fn popover_surfaces_insert_answer_and_suppresses_redundant_hover_repaints() {
    let mut demo = sample_popover_demo_state();
    demo.answer_note = None;
    let (_, layout) = PopoverView::render(&demo, theme::ThemeMode::Light, 1.0, None);

    // Answer card (non-problem) MUST surface PopoverAction::InsertAnswer cleanly.
    let insert_rect = layout
        .hits
        .rect_of(&PopoverAction::InsertAnswer)
        .expect("InsertAnswer button must be hit-testable when answer is present");
    assert_eq!(
        demo.answer_to_insert(),
        Some("Found 1 match for Jev Lindqvist in Directory.")
    );
    demo.apply_local(&PopoverAction::InsertAnswer);
    assert_eq!(demo.answer_note.as_deref(), Some("Inserted"));

    // Problem card must NOT surface InsertAnswer.
    let mut prob = sample_popover_demo_state();
    prob.answer_is_problem = true;
    let (_, prob_layout) = PopoverView::render(&prob, theme::ThemeMode::Light, 1.0, None);
    assert!(prob_layout.hits.rect_of(&PopoverAction::InsertAnswer).is_none());
    assert!(prob.answer_to_insert().is_none());

    // Simulate 100 mouse-move events inside the same Insert button: ONLY 1 repaint!
    let mut repaints = 0usize;
    for i in 0..100 {
        let pt = Point::new(insert_rect.x + 4.0 + (i as f32 % 10.0), insert_rect.y + 6.0);
        if demo.update_hover(pt, &layout) {
            repaints += 1;
        }
    }
    assert_eq!(repaints, 1, "100 moves within same Popover button must repaint once");
    assert_eq!(demo.hovered_action, Some(PopoverAction::InsertAnswer));

    // Moving to blank area triggers 1 repaint, then 50 moves in blank area trigger 0.
    assert!(demo.update_hover(Point::new(1.0, 1.0), &layout));
    assert_eq!(demo.hovered_action, None);
    for i in 0..50 {
        assert!(!demo.update_hover(Point::new(1.0 + i as f32 * 0.05, 1.0), &layout));
    }
}

#[test]
fn hover_diff_suppresses_redundant_repaints_across_all_four_windows() {
    // 1. Onboarding hover-diff + pixel highlight check.
    let mut ob = OnboardingState::new_first_run();
    let ob_scene = layout_onboarding(&ob, onboarding::ThemeMode::Light);
    let primary = ob_scene
        .targets
        .iter()
        .find(|t| t.action == OnboardingAction::Primary)
        .expect("Primary button");
    let before_px = render_onboarding_rgba(&ob, onboarding::ThemeMode::Light);
    let mut ob_repaints = 0usize;
    for i in 0..40 {
        if ob.on_mouse_move(
            primary.rect.x + 10.0 + (i as f32 % 8.0),
            primary.rect.y + 10.0,
            &ob_scene,
        ) {
            ob_repaints += 1;
        }
    }
    assert_eq!(ob_repaints, 1, "Onboarding must repaint only on hover-id change");
    let hovered_px = render_onboarding_rgba(&ob, onboarding::ThemeMode::Light);
    assert_ne!(
        before_px, hovered_px,
        "Hovered Onboarding control must render subtle highlight"
    );
    assert!(ob.on_mouse_move(2.0, 2.0, &ob_scene));
    assert_eq!(ob.hover_id, None);
    assert!(!ob.on_mouse_move(3.0, 3.0, &ob_scene));

    // 2. Settings hover-diff.
    let mut st = sample_settings_state(SettingsPane::General);
    let (_, st_layout) = render_settings_rgba(&st, settings::ThemeMode::Light);
    let pane_btn = st_layout.rect_of("pane:models").expect("pane:models");
    let mut st_repaints = 0usize;
    for i in 0..40 {
        if st.on_mouse_move(pane_btn.x + 8.0 + (i as f32 % 8.0), pane_btn.y + 8.0, &st_layout) {
            st_repaints += 1;
        }
    }
    assert_eq!(st_repaints, 1, "Settings must repaint only on hover-id change");
    assert!(st.on_mouse_move(1.0, 1.0, &st_layout));
    assert!(!st.on_mouse_move(2.0, 2.0, &st_layout));

    // 3. History hover-diff.
    let hist = sample_history_state();
    let mut hist_ix = HistoryViewInteraction::default();
    let (_, hist_layout) = render_history_rgba_interactive(&hist, &hist_ix, history::ThemeMode::Light);
    let copy_btn = hist_layout.rect_of("history:copy_log").expect("history:copy_log");
    let mut hist_repaints = 0usize;
    for i in 0..40 {
        if hist_ix.on_mouse_move(copy_btn.x + 6.0 + (i as f32 % 8.0), copy_btn.y + 6.0, &hist_layout) {
            hist_repaints += 1;
        }
    }
    assert_eq!(hist_repaints, 1, "History must repaint only on hover-id change");
    assert!(hist_ix.on_mouse_move(2.0, 2.0, &hist_layout));
    assert!(!hist_ix.on_mouse_move(3.0, 3.0, &hist_layout));

    // 4. Popover hover-diff.
    let mut pop = sample_popover_state();
    let (_, pop_layout) = PopoverView::render(&pop, theme::ThemeMode::Light, 1.0, None);
    let quit_rect = pop_layout.hits.rect_of(&PopoverAction::Quit).expect("Quit button");
    let mut pop_repaints = 0usize;
    for i in 0..40 {
        if pop.update_hover(
            Point::new(quit_rect.x + 4.0 + (i as f32 % 5.0), quit_rect.y + 6.0),
            &pop_layout,
        ) {
            pop_repaints += 1;
        }
    }
    assert_eq!(pop_repaints, 1, "Popover must repaint only on hovered action change");
    assert!(pop.update_hover(None, &pop_layout));
    assert!(!pop.update_hover(None, &pop_layout));
}
