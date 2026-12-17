//! 1:1 macOS-to-Windows parity tests for the 700x520 7-Pane Settings Window
//! (`clients/windows/src/ui/settings.rs`) and 780x520 6-Clock History Window
//! (`clients/windows/src/ui/history.rs`).

use freefall_windows::ui::history::{
    self, CLOCK_NAMES, DateGroup, HISTORY_SIDEBAR_WIDTH, HISTORY_WINDOW_HEIGHT, HISTORY_WINDOW_WIDTH, HistoryAction,
    HistoryEffect, HistoryState, HistoryStep, TIMING_BAR_WIDTH, TaskRecord, clock_colors, detail_task, filter_tasks,
    format_duration, format_tsv_log, group_tasks, meta_line, render_history_rgba, render_history_shot,
    sample_history_state, step_bar_segments,
};
use freefall_windows::ui::settings::{
    self, AudioInputDevice, BuddySpeed, CLOUD_VOICES, CaptureMode, ChatGptSignIn, ConnectionStatus,
    DEFAULT_COUNTDOWN_S, GITHUB_ISSUES_URL, GITHUB_REPO_URL, GITHUB_SECURITY_URL, InputMode, KEY_ACCOUNTS,
    KeyCheckVerdict, KeychainDraft, LOCAL_SPEECH_MODELS, MAX_APP_NOTE_CHARS, ModSet, PROVIDERS, Palette,
    PointerTolerance, SETTINGS_SIDEBAR_WIDTH, SETTINGS_WINDOW_HEIGHT, SETTINGS_WINDOW_WIDTH, STT_LANGUAGES,
    SettingsAction, SettingsEffect, SettingsPane, SettingsState, Shortcut, ShortcutRules, ShortcutSlot, SpeechInstall,
    SpeechModelState, ThemeMode, TtsEngine, TtsMode, UpdateBannerStatus, brain_allows_base_url, microphone_label,
    openai_tts_speed, render_settings_rgba, render_settings_shot, resolve_microphone, sample_settings_state, vk,
};

fn parse_png_header(png: &[u8]) -> (u32, u32, u8, u8) {
    assert!(png.len() > 33, "PNG too small: {}", png.len());
    assert_eq!(&png[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    assert_eq!(&png[12..16], b"IHDR");
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    let bit_depth = png[24];
    let color_type = png[25];
    assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    (width, height, bit_depth, color_type)
}

#[test]
fn canopy_palette_tokens_match_macos_spec_exactly() {
    let light = Palette::for_theme(ThemeMode::Light);
    assert_eq!((light.canopy.r, light.canopy.g, light.canopy.b), (0xFF, 0x62, 0x33));
    assert_eq!((light.sky.r, light.sky.g, light.sky.b), (0x5E, 0x9B, 0xFF));
    assert_eq!((light.hold.r, light.hold.g, light.hold.b), (0xF2, 0xA6, 0x00));
    assert_eq!((light.cutaway.r, light.cutaway.g, light.cutaway.b), (0xE3, 0x36, 0x5A));
    assert_eq!((light.landed.r, light.landed.g, light.landed.b), (0x1F, 0xA9, 0x71));
    assert_eq!((light.ink.r, light.ink.g, light.ink.b), (0x15, 0x17, 0x1C));
    assert_eq!((light.surface.r, light.surface.g, light.surface.b), (0xFF, 0xFF, 0xFF));
    assert_eq!(
        (light.surface_sunken.r, light.surface_sunken.g, light.surface_sunken.b),
        (0xF2, 0xF3, 0xF5)
    );

    let dark = Palette::for_theme(ThemeMode::Dark);
    assert_eq!((dark.canopy.r, dark.canopy.g, dark.canopy.b), (0xFF, 0x72, 0x46));
    assert_eq!((dark.sky.r, dark.sky.g, dark.sky.b), (0x7E, 0xAF, 0xFF));
    assert_eq!((dark.hold.r, dark.hold.g, dark.hold.b), (0xFF, 0xBB, 0x2E));
    assert_eq!((dark.cutaway.r, dark.cutaway.g, dark.cutaway.b), (0xFF, 0x55, 0x77));
    assert_eq!((dark.landed.r, dark.landed.g, dark.landed.b), (0x38, 0xC9, 0x8B));
    assert_eq!((dark.ink.r, dark.ink.g, dark.ink.b), (0xF3, 0xF4, 0xF7));
    assert_eq!((dark.surface.r, dark.surface.g, dark.surface.b), (0x1D, 0x1F, 0x26));
    assert_eq!(
        (dark.surface_sunken.r, dark.surface_sunken.g, dark.surface_sunken.b),
        (0x15, 0x17, 0x1C)
    );
}

#[test]
fn settings_panes_and_general_controls_match_macos_parity() {
    assert_eq!(SETTINGS_WINDOW_WIDTH, 700);
    assert_eq!(SETTINGS_WINDOW_HEIGHT, 520);
    assert_eq!(SETTINGS_SIDEBAR_WIDTH, 170);
    assert_eq!(SettingsPane::ALL.len(), 7);
    let titles: Vec<_> = SettingsPane::ALL.iter().map(|p| p.title()).collect();
    assert_eq!(
        titles,
        vec!["General", "Voice", "Models", "Safety", "Shortcuts", "Privacy", "About"]
    );

    let mut s = SettingsState::default();
    assert_eq!(s.mode, InputMode::Background);
    assert!(!s.drive_consent);

    // Drive mode is gated by drive_consent.
    s.apply(SettingsAction::SetInputMode(InputMode::Drive));
    assert_eq!(s.mode, InputMode::Background);

    // Enabling drive_consent unlocks Drive; disabling it reverts Drive -> Background.
    s.apply(SettingsAction::SetDriveConsent(true));
    s.apply(SettingsAction::SetInputMode(InputMode::Drive));
    assert_eq!(s.mode, InputMode::Drive);
    s.apply(SettingsAction::SetDriveConsent(false));
    assert_eq!(s.mode, InputMode::Background);

    // Effective mode for Demo stays Dry-run (or Guide).
    assert_eq!(InputMode::Background.effective("Demo", true), InputMode::DryRun);
    assert_eq!(InputMode::Guide.effective("Demo", true), InputMode::Guide);

    // Speed slider snaps to 0.0 / 0.5 / 1.0 and clamps.
    s.apply(SettingsAction::SetSpeed(-0.4));
    assert_eq!(s.speed, 0.0);
    s.apply(SettingsAction::SetSpeed(0.42));
    assert_eq!(s.speed, 0.5);
    s.apply(SettingsAction::SetSpeed(1.9));
    assert_eq!(s.speed, 1.0);

    // Buddy pointer speeds match §2.4 factors.
    assert_eq!(BuddySpeed::Slow.factor(), 0.65);
    assert_eq!(BuddySpeed::Normal.factor(), 1.0);
    assert_eq!(BuddySpeed::Fast.factor(), 1.6);

    // Startup HKCU\...\Run + Brain log + Onboarding actions emit expected effects.
    let eff = s.apply(SettingsAction::SetLaunchAtSignIn(true));
    assert_eq!(eff, vec![SettingsEffect::UpdateWindowsRunRegistry { enabled: true }]);
    assert!(s.launch_at_sign_in);
    assert_eq!(
        s.apply(SettingsAction::OpenBrainLog),
        vec![SettingsEffect::OpenBrainLog(settings::WINDOWS_BRAIN_LOG_PATH.into())]
    );
    assert_eq!(
        s.apply(SettingsAction::RunOnboardingAgain),
        vec![SettingsEffect::RunOnboardingAgain]
    );
    s.brain_status = ConnectionStatus::Unreachable("refused".into());
    assert_eq!(
        s.apply(SettingsAction::RetryBrain),
        vec![SettingsEffect::ReconnectBrain]
    );
    assert_eq!(s.brain_status, ConnectionStatus::Connecting);
}

#[test]
fn voice_pane_microphones_local_speech_models_and_tts_parity() {
    let devices = vec![
        AudioInputDevice {
            id: 1,
            uid: "mic-a".into(),
            name: "USB Mic".into(),
        },
        AudioInputDevice {
            id: 2,
            uid: "mic-b".into(),
            name: "Headset".into(),
        },
    ];
    assert_eq!(microphone_label(None, &devices), "System default");
    assert_eq!(resolve_microphone(Some("mic-a"), &devices).unwrap().name, "USB Mic");
    assert_eq!(
        microphone_label(Some("unplugged"), &devices),
        "Not connected (system default)"
    );

    // All 4 local speech models & 12 languages + 9 OpenAI cloud voices.
    let model_ids: Vec<_> = LOCAL_SPEECH_MODELS.iter().map(|m| m.id).collect();
    assert_eq!(
        model_ids,
        vec!["parakeet:v3", "canary:180m-flash", "whisper:small", "whisper:turbo"]
    );
    assert!(LOCAL_SPEECH_MODELS[0].is_default);
    assert_eq!(STT_LANGUAGES.len(), 12);
    assert_eq!(CLOUD_VOICES.len(), 9);
    assert_eq!(openai_tts_speed(0.0), 0.5);
    assert_eq!(openai_tts_speed(0.5), 1.0);
    assert_eq!(openai_tts_speed(1.0), 2.0);

    // SpeechInstall state machine: download -> monotonic progress -> ready -> remove.
    let mut inst = SpeechInstall::default();
    assert!(inst.begin_download("parakeet:v3"));
    assert!(!inst.begin_download("whisper:small"), "only one download at a time");
    inst.apply_install_line("progress 0.5");
    inst.apply_install_line("progress 0.2"); // non-monotonic ignored
    assert_eq!(inst.state("parakeet:v3"), SpeechModelState::Downloading(0.5));
    inst.apply_install_line("ready");
    assert_eq!(inst.finish_download().as_deref(), Some("parakeet:v3"));
    assert_eq!(inst.installed(), vec!["parakeet:v3"]);

    // Voice state interactions: local STT blocks Live; TTS 3-way switch & test reply guard.
    let mut s = SettingsState::default();
    assert!(!s.voice_on);
    assert!(s.apply(SettingsAction::PlayTestReply).is_empty());
    s.apply(SettingsAction::SetTtsMode(TtsMode::OpenAi));
    assert!(s.voice_on);
    assert_eq!(s.voice_engine, TtsEngine::OpenAi);
    assert_eq!(s.tts_mode(), TtsMode::OpenAi);
    assert_eq!(
        s.apply(SettingsAction::PlayTestReply),
        vec![SettingsEffect::PlayTestReply]
    );
    s.apply(SettingsAction::SetVoiceName("coral".into()));
    s.apply(SettingsAction::SetTtsEngine(TtsEngine::System));
    assert!(s.voice_name.is_empty(), "changing TTS engine resets voice_name");

    s.apply(SettingsAction::SetSttLanguage("ja".into()));
    assert_eq!(s.stt_language, "ja");
    s.apply(SettingsAction::SetSttLanguage("--inject".into()));
    assert_eq!(s.stt_language, "ja", "unknown language codes are rejected");

    s.apply(SettingsAction::SetVoiceLocal(true));
    assert!(s.live_blocked_by_local_voice());

    // Mic test opens & resets level on stop.
    assert_eq!(
        s.apply(SettingsAction::ToggleMicTest),
        vec![SettingsEffect::StartMicTest]
    );
    s.apply(SettingsAction::SetMicLevel(0.75));
    assert_eq!(s.mic_level, 0.75);
    assert_eq!(
        s.apply(SettingsAction::ToggleMicTest),
        vec![SettingsEffect::StopMicTest]
    );
    assert_eq!(s.mic_level, 0.0);
}

#[test]
fn models_pane_keychain_draft_keycheck_and_chatgpt_plan_parity() {
    assert_eq!(PROVIDERS.len(), 8);
    assert_eq!(KEY_ACCOUNTS.len(), 5);

    // Base URL safety check (`KeyCheck.brainAllows`).
    assert!(brain_allows_base_url("https://api.example.com/v1", false));
    assert!(brain_allows_base_url("http://127.0.0.1:11434/v1", false));
    assert!(brain_allows_base_url("http://localhost:11434/v1", false));
    assert!(brain_allows_base_url("http://[::1]:11434/v1", false));
    assert!(!brain_allows_base_url("http://gpu-box.lan:11434/v1", false));
    assert!(brain_allows_base_url("http://gpu-box.lan:11434/v1", true));
    assert!(!brain_allows_base_url("https://user:pass@example.com/v1", false));
    assert!(!brain_allows_base_url("https://user%40example.com/v1", false));

    // KeyCheck HTTP status mapping.
    assert_eq!(
        KeyCheckVerdict::from_http_status(Some(200), false),
        KeyCheckVerdict::Valid
    );
    assert_eq!(
        KeyCheckVerdict::from_http_status(Some(401), false),
        KeyCheckVerdict::Refused
    );
    assert_eq!(
        KeyCheckVerdict::from_http_status(Some(429), false),
        KeyCheckVerdict::Limited
    );
    assert_eq!(
        KeyCheckVerdict::from_http_status(None, false),
        KeyCheckVerdict::Unreachable
    );
    assert_eq!(
        KeyCheckVerdict::from_http_status(None, true),
        KeyCheckVerdict::NotVerified
    );

    // KeychainDraft NEVER leaks raw secret in Debug or UI masking.
    let mut draft = KeychainDraft::default();
    let secret = "sk-test-never-echo-this-secret-9999";
    draft.set_value(secret);
    assert!(draft.can_save());
    let dbg = format!("{draft:?}");
    assert!(!dbg.contains(secret), "Debug must never contain raw secret: {dbg}");
    assert!(!draft.masked_display().contains("sk-"));

    // Saving a refused key refuses persistence; saving a valid key on Demo switches provider!
    let mut s = SettingsState::default();
    s.apply(SettingsAction::SetProvider("Demo".into()));
    assert_eq!(s.provider, "Demo");
    s.apply(SettingsAction::SelectKeyAccount("ANTHROPIC_API_KEY".into()));
    s.apply(SettingsAction::EditKeyDraft(secret.into()));
    s.apply(SettingsAction::SaveKeyDraft {
        verdict: Some(KeyCheckVerdict::Refused),
        persisted: true,
    });
    assert!(!s.has_saved_key("ANTHROPIC_API_KEY"));

    s.apply(SettingsAction::SaveKeyDraft {
        verdict: Some(KeyCheckVerdict::Valid),
        persisted: true,
    });
    assert!(s.has_saved_key("ANTHROPIC_API_KEY"));
    assert_eq!(s.provider, "Anthropic");
    assert_eq!(s.model, "claude-haiku-5-5");

    // ChatGPT plan toggle gated by Codex sign-in and never reverts back to Demo.
    s.apply(SettingsAction::SetProvider("Demo".into()));
    s.chatgpt_sign_in = ChatGptSignIn::SignedOut;
    s.apply(SettingsAction::SetUseChatGptPlan(true));
    assert!(!s.use_chatgpt_plan(), "cannot enable without ChatGPT sign-in");

    s.chatgpt_sign_in = ChatGptSignIn::Chatgpt;
    s.apply(SettingsAction::SetUseChatGptPlan(true));
    assert!(s.use_chatgpt_plan());
    s.apply(SettingsAction::SetUseChatGptPlan(false));
    assert_ne!(
        s.provider, "Demo",
        "disabling ChatGPT plan must never fall back to Demo"
    );
}

#[test]
fn safety_pane_countdown_and_pointer_tolerance_parity() {
    let mut s = SettingsState::default();
    assert!(s.confirm_risky);
    assert_eq!(s.countdown_s, DEFAULT_COUNTDOWN_S);
    assert_eq!(s.pointer_tolerance, PointerTolerance::NORMAL);

    // Stepper clamps strictly to 1..=10 s.
    s.apply(SettingsAction::SetCountdown(0));
    assert_eq!(s.countdown_s, 1);
    s.apply(SettingsAction::DecrementCountdown);
    assert_eq!(s.countdown_s, 1);
    s.apply(SettingsAction::SetCountdown(99));
    assert_eq!(s.countdown_s, 10);
    s.apply(SettingsAction::IncrementCountdown);
    assert_eq!(s.countdown_s, 10);

    // Pointer tolerance parameters match §8.4 / Safety.swift.
    assert_eq!(PointerTolerance::Sensitive.move_threshold(), 2);
    assert_eq!(PointerTolerance::Standard.move_threshold(), 3);
    assert_eq!(PointerTolerance::Standard.move_window_s(), 0.25);
    assert_eq!(PointerTolerance::Standard.min_travel_pt(), 0.0);
    assert_eq!(PointerTolerance::Assistive.move_threshold(), 3);
    assert_eq!(PointerTolerance::Assistive.move_window_s(), 0.50);
    assert_eq!(PointerTolerance::Assistive.min_travel_pt(), 48.0);
    assert_eq!(
        PointerTolerance::Assistive.effective(InputMode::Background),
        PointerTolerance::Standard
    );
    assert_eq!(
        PointerTolerance::Assistive.effective(InputMode::Drive),
        PointerTolerance::Assistive
    );
}

#[test]
fn shortcuts_recorder_and_windows_conflict_rules_parity() {
    let mut s = SettingsState::default();
    assert_eq!(s.talk_shortcut, Shortcut::DEFAULT_TALK);
    assert_eq!(s.open_shortcut, Some(Shortcut::DEFAULT_OPEN));
    assert_eq!(s.stop_shortcut, None);

    // Ctrl+Space carries soft (non-blocking) Windows IME warning.
    let ime = ShortcutRules::conflict(Shortcut::DEFAULT_TALK, &[]).expect("Ctrl+Space IME note");
    assert!(!ime.blocking);
    assert!(ime.message.contains("IME"));

    // Plain Esc, plain letter, Shift+A, reserved Windows OS combos, and duplicates are blocking!
    assert!(
        ShortcutRules::conflict(Shortcut::new(vk::ESCAPE, ModSet::EMPTY), &[])
            .unwrap()
            .blocking
    );
    assert!(
        ShortcutRules::conflict(Shortcut::new(u16::from(b'K'), ModSet::SHIFT), &[])
            .unwrap()
            .blocking
    );
    assert!(
        ShortcutRules::conflict(Shortcut::new(vk::TAB, ModSet::ALT), &[])
            .unwrap()
            .blocking
    );
    assert!(
        ShortcutRules::conflict(Shortcut::new(vk::F4, ModSet::ALT), &[])
            .unwrap()
            .blocking
    );
    assert!(
        ShortcutRules::conflict(Shortcut::new(vk::SPACE, ModSet::WIN), &[])
            .unwrap()
            .blocking
    );
    assert!(
        ShortcutRules::conflict(Shortcut::new(u16::from(b'C'), ModSet::CTRL), &[])
            .unwrap()
            .blocking
    );
    // Function key without modifier is allowed!
    assert!(ShortcutRules::allowed(Shortcut::new(vk::F12, ModSet::EMPTY), &[]));

    // Interactive ShortcutRecorder: Esc cancels; blocking conflict rejected; valid shortcut saved.
    s.apply(SettingsAction::StartRecordingShortcut(ShortcutSlot::Stop));
    assert!(s.recorder.is_recording(ShortcutSlot::Stop));
    s.apply(SettingsAction::RecordShortcutKey(Shortcut::new(
        vk::ESCAPE,
        ModSet::EMPTY,
    )));
    assert!(!s.recorder.is_recording(ShortcutSlot::Stop));
    assert_eq!(s.stop_shortcut, None);

    // Duplicate of Talk shortcut is refused.
    s.apply(SettingsAction::StartRecordingShortcut(ShortcutSlot::Stop));
    s.apply(SettingsAction::RecordShortcutKey(Shortcut::DEFAULT_TALK));
    assert_eq!(s.stop_shortcut, None);
    assert!(s.recorder.problem(ShortcutSlot::Stop).unwrap().blocking);

    // Valid custom shortcut (`Ctrl+Alt+K`) is accepted.
    let valid = Shortcut::new(u16::from(b'K'), ModSet::CTRL.union(ModSet::ALT));
    s.apply(SettingsAction::StartRecordingShortcut(ShortcutSlot::Stop));
    let eff = s.apply(SettingsAction::RecordShortcutKey(valid));
    assert_eq!(eff, vec![SettingsEffect::ShortcutsChanged]);
    assert_eq!(s.stop_shortcut, Some(valid));

    // Talk cannot be cleared; Stop & Open can be cleared.
    s.apply(SettingsAction::ClearShortcut(ShortcutSlot::Talk));
    assert_eq!(s.talk_shortcut, Shortcut::DEFAULT_TALK);
    s.apply(SettingsAction::ClearShortcut(ShortcutSlot::Stop));
    assert_eq!(s.stop_shortcut, None);

    // Restore defaults honors IME Ctrl+Space migration when ime_holds_ctrl_space is true.
    s.ime_holds_ctrl_space = true;
    s.apply(SettingsAction::RestoreDefaultShortcuts);
    assert_eq!(s.talk_shortcut, Shortcut::FALLBACK_TALK);
    assert_eq!(s.open_shortcut, Some(Shortcut::DEFAULT_OPEN));
    assert_eq!(s.stop_shortcut, None);
}

#[test]
fn privacy_per_app_notes_confirm_before_remove_and_about_updates_parity() {
    let mut s = SettingsState::default();
    // Private mode keeps saved app even if not currently running.
    s.apply(SettingsAction::SetCaptureMode(CaptureMode::App));
    s.apply(SettingsAction::SetPrivateApp("OldApp".into()));
    assert!(s.private_app_choices().contains(&"OldApp".to_string()));
    assert!(s.sending_summary().contains("OldApp"));

    // Per-app notes: 200-scalar cap, add, edit, and confirm-before-remove!
    s.apply(SettingsAction::SetNoteDraftApp("Outlook".into()));
    let long_note = "a".repeat(250);
    s.apply(SettingsAction::SetNoteDraftText(long_note));
    assert_eq!(s.app_notes.draft_note.chars().count(), MAX_APP_NOTE_CHARS);
    s.apply(SettingsAction::SetNoteDraftText("Sign with Best, Alex".into()));
    assert_eq!(
        s.apply(SettingsAction::SubmitAppNote),
        vec![SettingsEffect::AppNotesChanged]
    );
    assert_eq!(s.app_notes.apps["Outlook"], vec!["Sign with Best, Alex"]);

    // Edit note in place.
    s.apply(SettingsAction::EditAppNote {
        app: "Outlook".into(),
        index: 0,
    });
    s.apply(SettingsAction::SetNoteDraftText("Sign with Regards, Alex".into()));
    s.apply(SettingsAction::SubmitAppNote);
    assert_eq!(s.app_notes.apps["Outlook"], vec!["Sign with Regards, Alex"]);

    // Request remove opens confirmation dialog without deleting!
    s.apply(SettingsAction::RequestRemoveAppNotes("Outlook".into()));
    assert_eq!(s.app_notes.remove_notes_app.as_deref(), Some("Outlook"));
    assert!(s.app_notes.apps.contains_key("Outlook"));

    // Cancel preserves notes.
    s.apply(SettingsAction::CancelRemoveAppNotes);
    assert_eq!(s.app_notes.remove_notes_app, None);
    assert!(s.app_notes.apps.contains_key("Outlook"));

    // Confirm deletes notes and closes dialog.
    s.apply(SettingsAction::RequestRemoveAppNotes("Outlook".into()));
    let eff = s.apply(SettingsAction::ConfirmRemoveAppNotes);
    assert_eq!(eff, vec![SettingsEffect::AppNotesChanged]);
    assert!(!s.app_notes.apps.contains_key("Outlook"));
    assert_eq!(s.app_notes.remove_notes_app, None);

    // Diagnostic report feedback & About links + update installGate.
    s.apply(SettingsAction::CopyDiagnosticReport { clipboard_ok: true });
    assert_eq!(s.report_note.as_deref(), Some("Copied"));
    assert_eq!(
        s.apply(SettingsAction::OpenExternalLink(GITHUB_REPO_URL)),
        vec![SettingsEffect::OpenUrl(GITHUB_REPO_URL.into())]
    );
    assert_eq!(
        s.apply(SettingsAction::OpenExternalLink(GITHUB_ISSUES_URL)),
        vec![SettingsEffect::OpenUrl(GITHUB_ISSUES_URL.into())]
    );
    assert_eq!(
        s.apply(SettingsAction::OpenExternalLink(GITHUB_SECURITY_URL)),
        vec![SettingsEffect::OpenUrl(GITHUB_SECURITY_URL.into())]
    );
    s.update_status = UpdateBannerStatus::Downloaded {
        version: "0.4.0".into(),
    };
    s.task_running = true;
    assert!(!s.can_install_update(), "installGate must refuse while a task runs");
    assert!(s.apply(SettingsAction::InstallUpdate).is_empty());
    s.task_running = false;
    assert!(s.can_install_update());
    assert_eq!(
        s.apply(SettingsAction::InstallUpdate),
        vec![SettingsEffect::InstallUpdate]
    );
}

#[test]
fn history_filtering_grouping_fallback_6_clocks_and_replay_parity() {
    assert_eq!(HISTORY_WINDOW_WIDTH, 780);
    assert_eq!(HISTORY_WINDOW_HEIGHT, 520);
    assert_eq!(HISTORY_SIDEBAR_WIDTH, 230);
    assert_eq!(CLOCK_NAMES, ["See", "Send", "Think", "Act", "App", "Check"]);

    let mut state = sample_history_state();
    // All 3 date groups populated (`Today`, `Yesterday`, `Earlier`).
    let groups = group_tasks(&state.tasks, "", state.now_ms, state.tz_offset_s);
    let group_kinds: Vec<_> = groups.iter().map(|(g, _)| *g).collect();
    assert_eq!(
        group_kinds,
        vec![DateGroup::Today, DateGroup::Yesterday, DateGroup::Earlier]
    );

    // `detail_task` fallback: when selection is None, skips active task "9" -> picks first non-active "8"!
    let picked = detail_task(&state.tasks, "", None).unwrap();
    assert_eq!(picked.id, "8");
    assert_eq!(picked.state, "done");

    // When only active tasks match search, falls back to first visible!
    let only_active = vec![state.tasks[0].clone()];
    assert_eq!(detail_task(&only_active, "", None).unwrap().id, "9");

    // Case-insensitive search with whitespace trimming.
    let matches = filter_tasks(&state.tasks, "  KITEHOUSE  ");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].id, "6");
    assert_eq!(detail_task(&state.tasks, "  KITEHOUSE  ", Some("8")).unwrap().id, "6");

    // Empty search states match exact macOS wording.
    state.apply(HistoryAction::SetQuery("no-such-task".into()));
    assert!(state.active_detail().is_none());
    assert_eq!(state.empty_state_message(), "No tasks match your search");
    let empty = HistoryState::default();
    assert_eq!(empty.empty_state_message(), "No tasks yet");

    // Metadata line includes confirmation wait when `waited_ms > 0`.
    state.apply(HistoryAction::SetQuery(String::new()));
    let t = state.active_detail().unwrap();
    let meta = meta_line(t, state.now_ms, state.tz_offset_s);
    assert!(meta.contains("Today"));
    assert!(meta.contains("Background"));
    assert!(meta.contains("4 actions"));
    assert!(meta.contains("8.4 s"));
    assert!(meta.contains("3.0 s of it waiting for you"), "{meta}");

    // `format_duration` parity.
    assert_eq!(format_duration(8.4), "8.4 s");
    assert_eq!(format_duration(14.2), "14 s");
    assert_eq!(format_duration(125.0), "2 min");
    assert_eq!(format_duration(7200.0), "2 h");

    // 6-clock stacked bar proportional geometry + amber hatch split inside Act!
    let max_ms = t.steps.iter().map(HistoryStep::total_ms).fold(1.0_f64, f64::max);
    let step_with_wait = &t.steps[2]; // 3260 ms Act with 3000 ms confirmation wait
    let segs = step_bar_segments(step_with_wait, max_ms);
    let wait_segs: Vec<_> = segs.iter().filter(|s| s.is_waited_hatch).collect();
    assert_eq!(wait_segs.len(), 1, "expected 1 amber hatch segment inside Act");
    assert_eq!(wait_segs[0].clock_index, 3);
    assert!(wait_segs[0].width > 100.0, "3000 ms wait should dominate the 230px bar");
    let total_span = segs.last().map(|s| s.x_offset + s.width).unwrap_or(0.0);
    assert!(
        total_span <= TIMING_BAR_WIDTH + 10.0,
        "bar segments exceeded track: {total_span}"
    );
    let expected_tsv = format_tsv_log(t);
    assert!(step_with_wait.tooltip().contains("Think 410 ms"));
    assert!(
        step_with_wait
            .accessibility_label(3)
            .contains("Action 3, Pressed Search")
    );

    // Replay in Dry-run & Copy log TSV.
    let replay_eff = state.apply(HistoryAction::ReplaySelectedInDryRun);
    assert_eq!(
        replay_eff,
        vec![HistoryEffect::ReplayInDryRun {
            title: "Search for Jev".into(),
            replay: true,
        }]
    );
    let copy_eff = state.apply(HistoryAction::CopySelectedLog);
    assert_eq!(copy_eff, vec![HistoryEffect::CopyLog(expected_tsv.clone())]);
    assert!(expected_tsv.contains("click 852 116\t4.02 s"));
    assert!(state.copied_feedback);

    // 6-clock palette colors sanity.
    let light = Palette::for_theme(ThemeMode::Light);
    let cols = clock_colors(&light);
    assert_eq!(cols[2], light.canopy);
    assert_eq!(cols[4], light.sky);
}

#[test]
fn settings_and_history_render_crisp_light_and_dark_pngs() {
    // 1. All 7 Settings panes x Light & Dark = 14 PNGs.
    let mut light_renders = Vec::new();
    for pane in SettingsPane::ALL {
        let light_png = render_settings_shot(pane, ThemeMode::Light);
        let dark_png = render_settings_shot(pane, ThemeMode::Dark);
        assert_eq!(parse_png_header(&light_png), (700, 520, 8, 6));
        assert_eq!(parse_png_header(&dark_png), (700, 520, 8, 6));
        assert_ne!(light_png, dark_png, "{pane:?} Light and Dark renders must differ");
        light_renders.push((pane, light_png));
    }
    // Every pane must render distinct visual content.
    for i in 0..light_renders.len() {
        for j in (i + 1)..light_renders.len() {
            assert_ne!(
                light_renders[i].1, light_renders[j].1,
                "{:?} and {:?} rendered identically",
                light_renders[i].0, light_renders[j].0
            );
        }
    }

    // Settings sidebar hit-testing works across all 7 panes and confirmation dialog renders overlay.
    let mut priv_state = sample_settings_state(SettingsPane::Privacy);
    let (before_dlg, layout_before) = render_settings_rgba(&priv_state, ThemeMode::Light);
    assert_eq!(layout_before.hit_test(60.0, 62.0), Some("pane:general"));
    assert_eq!(layout_before.hit_test(60.0, 266.0), Some("pane:about"));
    priv_state.apply(SettingsAction::RequestRemoveAppNotes("Outlook".into()));
    let (with_dlg, layout_dlg) = render_settings_rgba(&priv_state, ThemeMode::Light);
    assert_ne!(before_dlg.pixels, with_dlg.pixels, "confirmation dialog must render");
    assert!(
        layout_dlg
            .hit_regions
            .iter()
            .any(|h| h.id == "privacy:confirm_remove_notes")
    );

    // 2. History window Light & Dark PNGs (`780x520`).
    let hist_light = render_history_shot(ThemeMode::Light);
    let hist_dark = render_history_shot(ThemeMode::Dark);
    assert_eq!(parse_png_header(&hist_light), (780, 520, 8, 6));
    assert_eq!(parse_png_header(&hist_dark), (780, 520, 8, 6));
    assert_ne!(hist_light, hist_dark);

    let sample = sample_history_state();
    let (img_l, layout_l) = render_history_rgba(&sample, ThemeMode::Light);
    let (img_d, _) = render_history_rgba(&sample, ThemeMode::Dark);
    // Detail backdrop luminance check: Light surface is bright, Dark surface is dark.
    let px_l = img_l.pixel(750, 480);
    let px_d = img_d.pixel(750, 480);
    assert!(px_l.r > 240 && px_l.g > 240 && px_l.b > 240, "Light surface: {px_l:?}");
    assert!(px_d.r < 45 && px_d.g < 45 && px_d.b < 55, "Dark surface: {px_d:?}");
    assert!(layout_l.hit_regions.iter().any(|h| h.id == "history:replay_dry_run"));
    assert!(layout_l.hit_regions.iter().any(|h| h.id == "history:copy_log"));

    // Verify empty history renders cleanly without panicking.
    let empty_hist = HistoryState {
        tasks: Vec::<TaskRecord>::new(),
        ..HistoryState::default()
    };
    let (empty_img, _) = render_history_rgba(&empty_hist, ThemeMode::Light);
    assert_eq!(parse_png_header(&empty_img.to_png()), (780, 520, 8, 6));

    // Also validate `history::render_history_shot` re-export matches.
    assert_eq!(history::render_history_shot(ThemeMode::Light), hist_light);

    // Optional visual inspection export when `FREEFALL_DUMP_SHOTS_DIR` is set.
    if let Ok(dir) = std::env::var("FREEFALL_DUMP_SHOTS_DIR") {
        let out_dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(out_dir).expect("create shot dump directory");
        for pane in SettingsPane::ALL {
            for theme in ThemeMode::ALL {
                let png = render_settings_shot(pane, theme);
                let path = out_dir.join(format!("settings-{}-{}.png", pane.slug(), theme.as_str()));
                std::fs::write(path, png).expect("write settings shot");
            }
        }
        std::fs::write(out_dir.join("history-light.png"), &hist_light).expect("write history light");
        std::fs::write(out_dir.join("history-dark.png"), &hist_dark).expect("write history dark");
        std::fs::write(out_dir.join("settings-privacy-confirm-light.png"), with_dlg.to_png())
            .expect("write privacy confirm dialog shot");
    }
}

#[test]
fn security_and_privacy_hygiene_for_ollama_host_debug_and_settings_uris() {
    // 1. Ollama loopback vs remote disclosure host parsing (no substring bypass or loopback false negative).
    let mut s = SettingsState::default();
    s.apply(SettingsAction::SetProvider("Local".into()));

    for local_url in [
        "",
        "http://127.0.0.1:11434/v1",
        "http://localhost:11434/v1",
        "http://[::1]:11434/v1",
        "https://localhost:11434/v1",
    ] {
        s.apply(SettingsAction::SetLocalBaseUrl(local_url.into()));
        let summary = s.sending_summary();
        assert!(
            summary.contains("stay on this computer"),
            "loopback Ollama URL {local_url:?} must report local, got: {summary}"
        );
    }

    // Substring-spoofed remote host containing "127.0.0.1" MUST NOT claim local!
    s.apply(SettingsAction::SetLocalBaseUrl(
        "https://127.0.0.1.evil.example/v1".into(),
    ));
    let spoofed = s.sending_summary();
    assert!(
        !spoofed.contains("stay on this computer") && spoofed.contains("127.0.0.1.evil.example"),
        "remote spoofed URL must disclose remote host, got: {spoofed}"
    );

    // Remote LAN Ollama host discloses the remote host.
    s.apply(SettingsAction::SetLocalBaseUrl("https://gpu-box.lan/v1".into()));
    let remote = s.sending_summary();
    assert!(
        !remote.contains("stay on this computer") && remote.contains("gpu-box.lan"),
        "remote LAN Ollama must disclose host, got: {remote}"
    );

    // Credential-bearing URL is rejected as untrusted and never echoed in the summary.
    s.apply(SettingsAction::SetLocalBaseUrl(
        "http://alice:supersecret@127.0.0.1:11434/v1".into(),
    ));
    let with_creds = s.sending_summary();
    assert!(
        !with_creds.contains("stay on this computer") && !with_creds.contains("supersecret"),
        "credential-bearing URL must neither claim local nor echo credentials, got: {with_creds}"
    );

    // 2. SettingsAction::EditKeyDraft redacts raw API keys in Debug formatting.
    let secret = "sk-live-super-secret-do-not-log-12345";
    let dbg = format!("{:?}", SettingsAction::EditKeyDraft(secret.into()));
    assert_eq!(dbg, "EditKeyDraft(<redacted>)");
    assert!(!dbg.contains(secret));

    // 3. OpenWindowsPermission enforces strict `ms-settings:` URI allowlist.
    assert_eq!(
        s.apply(SettingsAction::OpenWindowsPermission("ms-settings:privacy-microphone")),
        vec![SettingsEffect::OpenSystemSettings(
            "ms-settings:privacy-microphone".into()
        )]
    );
    for bad_uri in [
        "",
        "ms-settings:",
        "ms-settings:privacy-microphone --bad",
        "ms-settings:privacy\nfoo",
        "cmd.exe",
        "file:///Windows/System32/calc.exe",
        "https://example.com",
    ] {
        assert!(
            s.apply(SettingsAction::OpenWindowsPermission(bad_uri)).is_empty(),
            "unsafe permission URI {bad_uri:?} must be refused"
        );
    }

    // OpenExternalLink rejects cleartext and whitespace/control URLs.
    assert!(
        s.apply(SettingsAction::OpenExternalLink("http://example.com"))
            .is_empty()
    );
    assert!(
        s.apply(SettingsAction::OpenExternalLink("https://example.com/a b"))
            .is_empty()
    );
}
