//! 1:1 macOS-to-Windows parity test suite for 720x700 Onboarding,
//! `--render-onboarding` (30 Light/Dark PNGs), and `--self-test`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use freefall_client_core::protocol::Mode;
use freefall_windows::selftest::{
    BrainSource, SelfTestConfig, is_inherited_api_key_env, isolated_brain_env, run_self_test,
};
use freefall_windows::ui::onboarding::{
    AgentAccountStatus, AgentCli, BuddyVisualState, CHATGPT_PROVIDER_NAME, CaptureScopeChoice, ChatGptSignIn,
    DEMO_LINE, DemoRunState, ELEVATED_WINDOW_NOTE, GuidePhase, INSTANT_DEMO_TEXT, KeyCheckPlan, KeyCheckVerdict,
    LocalSpeechModel, MANUAL_PROVIDERS, MICROPHONE_SETTINGS_URI, MicPermissionStatus, ObPalette, OnboardingAction,
    OnboardingFacts, OnboardingFlow, OnboardingMode, OnboardingState, OnboardingStep, OnboardingTab, PRACTICE_HEIGHT,
    PROVIDERS, PermissionFocus, PracticeStage, SettingsChange, ShortcutBinding, SpeechInstall, SpeechModelState,
    ThemeMode, WINDOW_HEIGHT, WINDOW_WIDTH, WINDOWS_PERMISSIONS, all_onboarding_shots, brain_allows_base_url,
    dbfs_to_meter_level, disclosure_recipients, is_allowed_settings_uri, key_check_plan, key_check_verdict,
    layout_onboarding, open_windows_settings, pcm16_rms_dbfs, provider_by_name, render_named_shot,
    render_onboarding_dir, render_onboarding_rgba, settings_change,
};

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("freefall-win-{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

// ============================================================================
// 1. OnboardingFlow State Machine Parity (OnboardingFlowTests.swift)
// ============================================================================

#[test]
fn three_tabs_five_steps_and_gate_metadata() {
    assert_eq!(
        OnboardingStep::ALL,
        [
            OnboardingStep::Agent,
            OnboardingStep::Share,
            OnboardingStep::Permissions,
            OnboardingStep::Voice,
            OnboardingStep::Practice,
        ]
    );
    let gates: Vec<_> = OnboardingStep::ALL.into_iter().filter(|s| s.is_gate()).collect();
    assert_eq!(gates, [OnboardingStep::Share, OnboardingStep::Permissions]);
    assert_eq!(OnboardingTab::ALL.map(|t| t.name()), ["Agent", "Permissions", "Voice"]);
    assert_eq!(
        OnboardingStep::ALL.map(|s| s.tab()),
        [
            Some(OnboardingTab::Agent),
            Some(OnboardingTab::Agent),
            Some(OnboardingTab::Permissions),
            Some(OnboardingTab::Voice),
            None,
        ]
    );
    assert_eq!(OnboardingFlow::new(OnboardingStep::Share).position(), "Step 1 of 3");
    assert_eq!(OnboardingFlow::new(OnboardingStep::Voice).position(), "Step 3 of 3");
    assert_eq!(
        OnboardingFlow::new(OnboardingStep::Practice).position(),
        "Practice, optional"
    );
    for s in OnboardingStep::ALL {
        assert_eq!(OnboardingStep::from_key(s.key()), Some(s));
    }
    assert_eq!(OnboardingStep::from_key("welcome"), None);
    assert_eq!(OnboardingStep::Share.hero_height(), 160);
    assert_eq!(OnboardingStep::Permissions.hero_height(), 132);
    assert_eq!(OnboardingStep::Practice.hero_height(), PRACTICE_HEIGHT);
    assert_eq!(PRACTICE_HEIGHT, 168);
    assert_eq!((WINDOW_WIDTH, WINDOW_HEIGHT), (720, 700));
}

#[test]
fn continue_stops_at_disclosure_until_consent_and_bfs_proves_zero_bypass() {
    let no_consent = OnboardingFacts::new(false, false);
    let no_consent_all_perms = OnboardingFacts::new(false, true);
    let consent = OnboardingFacts::new(true, false);

    let mut f = OnboardingFlow::default();
    assert!(f.next(no_consent) && f.step() == OnboardingStep::Share);
    for _ in 0..5 {
        assert!(!f.next(no_consent));
    }
    assert_eq!(f.step(), OnboardingStep::Share);
    assert!(!f.may_send(no_consent));
    assert!(f.next(consent) && f.step() == OnboardingStep::Permissions);

    // Exhaustive BFS over every reachable state without consent.
    for facts in [no_consent, no_consent_all_perms] {
        let mut frontier = vec![OnboardingFlow::default()];
        let mut visited: Vec<OnboardingFlow> = Vec::new();
        while let Some(cur) = frontier.pop() {
            if visited.contains(&cur) {
                continue;
            }
            visited.push(cur.clone());
            assert!(!cur.may_send(facts));
            assert!(cur.step() <= OnboardingStep::Share);
            assert!(!cur.finished());
            for mv in 0..3 {
                let mut next = cur.clone();
                let ok = match mv {
                    0 => next.next(facts),
                    1 => next.back(),
                    _ => next.skip(facts),
                };
                if ok {
                    frontier.push(next);
                }
            }
        }
        assert!(visited.iter().any(|s| s.step() == OnboardingStep::Share));
    }
}

#[test]
fn skip_never_passes_consent_or_permissions_gate() {
    let no_consent = OnboardingFacts::new(false, false);
    let consent = OnboardingFacts::new(true, false);

    let mut agent = OnboardingFlow::default();
    assert_eq!(agent.skip_target(no_consent), Some(OnboardingStep::Share));
    assert!(agent.skip(no_consent) && agent.step() == OnboardingStep::Share);
    assert!(!OnboardingFlow::new(OnboardingStep::Share).can_skip());
    assert!(!OnboardingFlow::new(OnboardingStep::Permissions).can_skip());

    let mut f = OnboardingFlow::default();
    assert!(f.skip(no_consent) && f.step() == OnboardingStep::Share);
    assert!(!f.skip(consent) && f.step() == OnboardingStep::Share);
    assert!(f.next(consent) && f.step() == OnboardingStep::Permissions);
    assert!(!f.skip(consent) && f.step() == OnboardingStep::Permissions);
    assert!(f.next(consent) && f.step() == OnboardingStep::Voice);
    assert!(f.skip(consent) && f.step() == OnboardingStep::Practice);
    assert!(!f.can_skip());
    assert!(!f.skip(consent) && !f.finished());
    assert!(f.next(consent) && f.finished());

    // Consent withdrawn by model change blocks Skip from Voice.
    let mut voice = OnboardingFlow::walked(OnboardingStep::Voice);
    assert!(!voice.skip(no_consent) && voice.step() == OnboardingStep::Voice);
}

#[test]
fn allowed_permissions_auto_skip_and_resume_behaves_1_to_1() {
    let no_consent = OnboardingFacts::new(false, false);
    let consent = OnboardingFacts::new(true, false);
    let allowed = OnboardingFacts::new(true, true);

    let mut f = OnboardingFlow::new(OnboardingStep::Share);
    assert!(f.next(allowed) && f.step() == OnboardingStep::Voice);
    assert!(f.seen().contains(&OnboardingStep::Permissions));
    assert!(f.next(allowed) && f.step() == OnboardingStep::Practice);
    assert!(f.can_finish(consent));
    assert!(f.back() && f.back() && f.step() == OnboardingStep::Permissions);

    // Direct jump to Practice cannot finish (no gate was seen).
    let mut direct = OnboardingFlow::new(OnboardingStep::Practice);
    assert!(!direct.can_finish(consent));
    assert!(!direct.next(consent));
    assert!(!direct.finished());

    // Relaunch resume (`onboarding_resume_step`).
    let back = OnboardingFlow::resume(Some("permissions"), consent);
    assert_eq!(back.step(), OnboardingStep::Permissions);
    assert!(back.may_send(consent));
    assert_eq!(
        OnboardingFlow::resume(Some("permissions"), allowed).step(),
        OnboardingStep::Voice
    );
    assert_eq!(
        OnboardingFlow::resume(Some("voice"), consent).step(),
        OnboardingStep::Voice
    );
    assert!(OnboardingFlow::resume(Some("practice"), consent).can_finish(consent));
    assert_eq!(
        OnboardingFlow::resume(Some("voice"), no_consent).step(),
        OnboardingStep::Share
    );
    assert_eq!(OnboardingFlow::resume(None, consent).step(), OnboardingStep::Agent);
    assert_eq!(
        OnboardingFlow::resume(Some("legacyStep"), consent).step(),
        OnboardingStep::Agent
    );
}

#[test]
fn permission_focus_folds_allowed_and_opens_first_missing() {
    for mask in 0..8usize {
        let g = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
        let rows = PermissionFocus::rows(&g);
        let expected_current = usize::from(g.contains(&false));
        assert_eq!(
            rows.iter().filter(|&&r| r == PermissionFocus::Current).count(),
            expected_current
        );
        assert_eq!(
            rows.iter().position(|&r| r == PermissionFocus::Current),
            g.iter().position(|&v| !v)
        );
        for (granted, row) in g.into_iter().zip(rows) {
            assert_eq!(granted, row == PermissionFocus::Done);
        }
    }
}

// ============================================================================
// 2. First Look, Private Mode Gate, Rerun Consent & KeyCheck Parity
// ============================================================================

#[test]
fn first_look_runs_scroll_down_demo_before_disclosure_with_zero_keys() {
    assert!(OnboardingFlow::first_look_allowed(
        true,
        "ws://127.0.0.1:8765/v1/session",
        false
    ));
    assert!(OnboardingFlow::first_look_allowed(
        true,
        "ws://localhost:8765/v1/session",
        false
    ));
    assert!(!OnboardingFlow::first_look_allowed(
        false,
        "ws://127.0.0.1:8765/v1/session",
        false
    ));
    assert!(!OnboardingFlow::first_look_allowed(
        true,
        "wss://brain.example.com/v1/session",
        false
    ));
    assert!(!OnboardingFlow::first_look_allowed(
        true,
        "ws://127.0.0.1:8765/v1/session",
        true
    ));

    let mut s = OnboardingState::new_first_run();
    assert!(!s.disclosure_accepted());
    assert!(s.first_look_available());
    assert!(s.begin_first_look());
    assert_eq!(s.disclosure_requests, 0);
    assert!(!s.needs_disclosure);
    assert_eq!(s.brain_provider_spec(), "fake:demo");
    assert!(s.brain_key_accounts().is_empty());
    assert_eq!(s.effective_mode(), Mode::DryRun);
    assert_eq!(s.pending_text, [INSTANT_DEMO_TEXT]);
    assert_eq!(s.provider, "OpenAI", "user provider stays untouched");

    // Simulate demo brain started during first look, then finish.
    s.brain_running = true;
    s.finish_first_look(true, 84, None);
    assert_eq!(s.first_look_ms, Some(84));
    assert!(!s.first_look_active);
    assert!(!s.brain_running, "Demo brain stopped before consent");
    assert_eq!(s.brain_stops, 1);
    assert_eq!(s.demo_state, DemoRunState::Idle);
    assert_eq!(s.brain_provider_spec(), "openai:gpt-6-luna");
    assert!(s.first_look_line().unwrap().contains("84 ms"));

    // Picking a model after first look neither connects nor asks for disclosure.
    let connects_before = s.connect_attempts;
    s.choose_model("Anthropic");
    assert_eq!(s.provider, "Anthropic");
    assert!(!s.needs_disclosure);
    assert_eq!(s.disclosure_requests, 0);
    assert_eq!(s.connect_attempts, connects_before);
}

#[test]
fn private_mode_requires_selected_app_before_i_understand() {
    let mut s = OnboardingState::new_first_run();
    assert!(s.press_primary()); // Agent -> Share
    assert_eq!(s.flow.step(), OnboardingStep::Share);
    assert_eq!(s.primary_title(), "I understand");
    assert!(s.primary_enabled(), "Whole screen allows I understand");

    // Switch to Private mode without picking an app -> MUST disable "I understand".
    assert!(s.dispatch(OnboardingAction::SelectCaptureScope(CaptureScopeChoice::PrivateApp)));
    assert!(s.shared_app().is_none());
    assert!(!s.primary_enabled());
    assert!(!s.press_primary());
    assert_eq!(s.flow.step(), OnboardingStep::Share);
    assert!(!s.disclosure_accepted());

    // Select a running app -> enables "I understand" and advances past gate.
    assert!(s.dispatch(OnboardingAction::SelectPrivateApp("Notepad".into())));
    assert_eq!(s.shared_app(), Some("Notepad"));
    assert!(s.primary_enabled());
    assert!(s.press_primary());
    assert!(s.disclosure_accepted());
    assert_eq!(s.flow.step(), OnboardingStep::Permissions);
}

#[test]
fn run_onboarding_again_keeps_existing_consent_unless_provider_changes() {
    let mut s = OnboardingState::new_first_run();
    s.provider = "OpenAI".into();
    s.model = "gpt-6-luna".into();
    assert!(s.press_primary()); // Agent -> Share
    assert!(s.press_primary()); // Share -> Permissions (accepts OpenAI)
    assert!(s.press_primary()); // Permissions -> Voice
    assert!(s.press_primary()); // Voice -> Practice
    assert!(s.press_primary()); // Practice -> Done
    assert!(s.onboarded);
    assert_eq!(s.onboarding_resume_step, None);
    assert!(s.disclosure_accepted());

    // Run onboarding again: starts at Agent, consent for OpenAI is PRESERVED!
    s.rerun_onboarding();
    assert_eq!(s.flow.step(), OnboardingStep::Agent);
    assert!(s.disclosure_accepted());
    assert_eq!(s.disclosure_new_line(), None);

    // Staying on OpenAI -> moving to Share shows no new company and consent stays covered.
    assert!(s.press_primary()); // Agent -> Share
    assert!(s.facts().consent_covered);

    // Switching provider to Anthropic introduces a new recipient -> revokes coverage & shows warning!
    assert!(s.press_back()); // Share -> Agent
    s.choose_model("Anthropic");
    assert!(!s.disclosure_accepted());
    assert_eq!(
        s.disclosure_new_line().as_deref(),
        Some("New since you last agreed: Anthropic.")
    );
    assert!(s.press_primary()); // Agent -> Share
    assert!(!s.facts().consent_covered);
    assert!(!s.flow.can_continue(s.facts()));

    // Accepting on Share grows consent set to {OpenAI, Anthropic}.
    assert!(s.press_primary()); // accepts & advances
    assert!(s.disclosure_accepted());
    let stored = s.consent.stored().unwrap();
    assert!(stored.contains(&"OpenAI".to_string()) && stored.contains(&"Anthropic".to_string()));
}

#[test]
fn manual_providers_include_deepseek_and_key_check_parity() {
    let offered: Vec<&str> = MANUAL_PROVIDERS.iter().map(|(v, _)| *v).collect();
    for p in PROVIDERS.iter().filter(|p| p.key_account.is_some()) {
        assert!(offered.contains(&p.name), "{} missing from MANUAL_PROVIDERS", p.name);
    }
    assert!(offered.contains(&"DeepSeek"));
    for (v, _) in MANUAL_PROVIDERS {
        assert_eq!(provider_by_name(v).name, v);
    }

    assert!(DEMO_LINE.starts_with("Demo runs on this PC and never acts."));
    assert!(!DEMO_LINE.contains("Nothing leaves"));

    // KeyCheck plan & verdict parity
    assert!(brain_allows_base_url("https://gateway.example.com/v1", false));
    assert!(brain_allows_base_url("http://127.0.0.1:8080/v1", false));
    assert!(brain_allows_base_url("http://localhost:8080/v1", false));
    assert!(!brain_allows_base_url("http://gateway.example.com/v1", false));
    assert!(brain_allows_base_url("http://gateway.example.com/v1", true));
    let with_creds = format!("https://user:pass{}gateway.example.com/v1", '@');
    assert!(!brain_allows_base_url(&with_creds, true));

    match key_check_plan("OpenRouter", "sk-or-test", None, false) {
        KeyCheckPlan::Send(req) => {
            assert_eq!(req.url, "https://openrouter.ai/api/v1/key");
            assert_eq!(req.timeout_secs, 10);
            assert!(!req.custom);
        }
        other => panic!("unexpected plan: {other:?}"),
    }
    assert_eq!(
        key_check_plan("OpenAI", "sk-test", Some("http://insecure.example.com"), false),
        KeyCheckPlan::SaveUnchecked
    );
    assert_eq!(key_check_verdict(Some(200), false), KeyCheckVerdict::Valid);
    assert_eq!(key_check_verdict(Some(401), false), KeyCheckVerdict::Refused);
    assert_eq!(key_check_verdict(Some(429), false), KeyCheckVerdict::Limited);
    assert_eq!(key_check_verdict(Some(400), false), KeyCheckVerdict::Refused);
    assert_eq!(key_check_verdict(None, false), KeyCheckVerdict::Unreachable);
    assert_eq!(key_check_verdict(None, true), KeyCheckVerdict::NotVerified);

    assert_eq!(settings_change(true, true), SettingsChange::Restart);
    assert_eq!(settings_change(false, true), SettingsChange::Reconnect);
    assert_eq!(settings_change(false, false), SettingsChange::Nothing);

    // Claude CLI maps to manual Anthropic key, Codex maps to ChatGPT plan.
    let mut s = OnboardingState::new_first_run();
    s.agent_accounts = BTreeMap::from([
        (AgentCli::Codex, AgentAccountStatus::SignedIn),
        (AgentCli::Claude, AgentAccountStatus::SignedIn),
    ]);
    s.chatgpt_sign_in = ChatGptSignIn::ChatGpt;
    assert!(s.dispatch(OnboardingAction::UseAgentCli(AgentCli::Claude)));
    assert_eq!(s.provider, "Anthropic");
    assert_eq!(s.manual_open, Some(true));
    assert!(s.dispatch(OnboardingAction::UseAgentCli(AgentCli::Codex)));
    assert_eq!(s.provider, CHATGPT_PROVIDER_NAME);
    assert_eq!(
        disclosure_recipients(CHATGPT_PROVIDER_NAME, Some("default"), None, false, None, false),
        ["OpenAI"]
    );
}

// ============================================================================
// 3. Windows Permissions, Voice/Shortcuts, SpeechInstall & Practice Stage
// ============================================================================

#[test]
fn windows_permissions_uri_validation_and_elevated_explanation() {
    assert_eq!(WINDOWS_PERMISSIONS.len(), 3);
    assert_eq!(WINDOWS_PERMISSIONS[2].settings_uri, MICROPHONE_SETTINGS_URI);
    assert_eq!(MICROPHONE_SETTINGS_URI, "ms-settings:privacy-microphone");
    assert!(ELEVATED_WINDOW_NOTE.contains("Administrator"));
    assert!(is_allowed_settings_uri(MICROPHONE_SETTINGS_URI));
    assert!(!is_allowed_settings_uri("cmd.exe /c calc"));
    assert!(!is_allowed_settings_uri("ms-settings:privacy-microphone&calc"));
    assert!(!is_allowed_settings_uri("https://example.com"));
    assert!(open_windows_settings("javascript:alert(1)").is_err());

    let mut s = OnboardingState::new_first_run();
    s.permissions.microphone = MicPermissionStatus::Denied;
    assert!(s.permissions.mic_note().unwrap().contains("Microphone"));
}

#[test]
fn voice_shortcuts_recorder_meter_and_speech_installer() {
    let talk = ShortcutBinding::default_talk();
    let open = ShortcutBinding::default_open();
    assert_eq!(talk.display(), "Ctrl+Space");
    assert_eq!(open.display(), "Ctrl+Alt+Space");
    assert!(talk.validate(&[&open]).is_ok());

    // Rejects plain Esc, bare non-F keys, duplicates, and reserved OS combos.
    let esc = ShortcutBinding {
        ctrl: false,
        shift: false,
        alt: false,
        win: false,
        key: "Esc".into(),
    };
    assert!(esc.validate(&[]).is_err());
    let bare_k = ShortcutBinding {
        ctrl: false,
        shift: false,
        alt: false,
        win: false,
        key: "K".into(),
    };
    assert!(bare_k.validate(&[]).is_err());
    let alt_tab = ShortcutBinding {
        ctrl: false,
        shift: false,
        alt: true,
        win: false,
        key: "Tab".into(),
    };
    assert!(alt_tab.validate(&[]).is_err());
    let f13 = ShortcutBinding {
        ctrl: false,
        shift: false,
        alt: false,
        win: false,
        key: "F13".into(),
    };
    assert!(f13.validate(&[&open]).is_ok());
    assert!(open.validate(&[&open]).is_err());

    // Hold-to-talk RMS dBFS meter (-50..0 dBFS).
    let silent = [0i16; 960];
    assert_eq!(dbfs_to_meter_level(pcm16_rms_dbfs(&silent)), 0.0);
    let full_scale = [32767i16; 960];
    assert!(dbfs_to_meter_level(pcm16_rms_dbfs(&full_scale)) > 0.99);

    // 4 on-device STT models & SpeechInstall pure state machine.
    assert_eq!(
        LocalSpeechModel::ALL.map(|m| m.id),
        ["parakeet:v3", "canary:180m-flash", "whisper:small", "whisper:turbo"]
    );
    assert_eq!(LocalSpeechModel::DEFAULT_ID, "parakeet:v3");

    let mut inst = SpeechInstall::new();
    for m in LocalSpeechModel::ALL {
        inst.status_line(&format!("{} missing", m.id));
    }
    assert!(inst.begin("parakeet:v3"));
    assert!(!inst.begin("whisper:small"), "single download at a time");
    inst.install_line("progress 0.50");
    inst.install_line("progress 0.30"); // regression ignored
    assert_eq!(inst.progress("parakeet:v3"), Some(0.50));
    inst.install_line("ready");
    assert_eq!(inst.ended().as_deref(), Some("parakeet:v3"));
    assert_eq!(inst.installed(), ["parakeet:v3"]);

    assert!(inst.begin("whisper:small"));
    inst.cancel();
    assert_eq!(inst.state("whisper:small"), SpeechModelState::Missing);
    assert!(inst.working().is_none());
}

#[test]
fn practice_stage_6_phases_coordinates_and_interactive_hit_testing() {
    assert_eq!(GuidePhase::ALL.len(), 6);
    assert_eq!(GuidePhase::SCRIPT.len(), 5);
    assert_eq!(GuidePhase::phase_duration_ms(false), 1100);
    assert_eq!(GuidePhase::phase_duration_ms(true), 700);
    assert_eq!(PracticeStage::CARD.x, 150.0);
    assert_eq!(PracticeStage::CARD.y, 22.0);
    assert_eq!(PracticeStage::CARD.w, 380.0);
    assert_eq!(PracticeStage::CARD.h, 126.0);
    assert_eq!(PracticeStage::query(GuidePhase::ClickField), "");
    assert_eq!(PracticeStage::query(GuidePhase::Typing), "Jev");
    assert_eq!(
        PracticeStage::result(GuidePhase::Done),
        "Results for Jev: Jev Lindqvist"
    );
    assert_eq!(
        PracticeStage::buddy_state(GuidePhase::Asked),
        BuddyVisualState::Thinking
    );
    assert_eq!(
        PracticeStage::buddy_state(GuidePhase::Typing),
        BuddyVisualState::Working
    );
    assert_eq!(PracticeStage::buddy_state(GuidePhase::Done), BuddyVisualState::Done);

    // Interactive click-through across every step via layout_onboarding + hit_test + dispatch.
    let mut s = OnboardingState::new_first_run();
    s.agent_accounts = BTreeMap::from([(AgentCli::Codex, AgentAccountStatus::SignedIn)]);
    s.chatgpt_sign_in = ChatGptSignIn::ChatGpt;
    s.permissions.microphone = MicPermissionStatus::NotAsked;

    for step in OnboardingStep::ALL {
        assert_eq!(s.flow.step(), step);
        let scene = layout_onboarding(&s, ThemeMode::Light);
        assert_eq!((scene.width, scene.height), (WINDOW_WIDTH, WINDOW_HEIGHT));
        // Every control has non-empty label & hint; Skip never appears on Share or Permissions.
        for e in &scene.accessibility {
            assert!(!e.label.is_empty());
            if e.is_control {
                assert!(
                    !e.hint.as_deref().unwrap_or("").is_empty(),
                    "missing hint for {}",
                    e.label
                );
            }
        }
        let has_skip = scene.targets.iter().any(|t| t.action == OnboardingAction::Skip);
        assert_eq!(has_skip, s.flow.can_skip());
        if step == OnboardingStep::Share {
            assert!(scene.accessibility.iter().any(|e| e.label == s.disclosure_text()));
        }
        if step == OnboardingStep::Practice {
            let toggle = scene
                .targets
                .iter()
                .find(|t| t.action == OnboardingAction::ToggleLaunchAtSignIn)
                .unwrap();
            let hit = scene.hit_test(toggle.rect.x + 5.0, toggle.rect.y + 5.0);
            assert_eq!(hit, Some(OnboardingAction::ToggleLaunchAtSignIn));
            assert!(!s.launch_at_sign_in);
            assert!(s.dispatch(hit.unwrap()));
            assert!(s.launch_at_sign_in);

            let mode_btn = scene
                .targets
                .iter()
                .find(|t| t.action == OnboardingAction::SelectMode(OnboardingMode::Guide))
                .unwrap();
            assert!(s.dispatch(scene.hit_test(mode_btn.rect.x + 5.0, mode_btn.rect.y + 5.0).unwrap()));
            assert_eq!(s.mode, OnboardingMode::Guide);
        }

        let primary = scene
            .targets
            .iter()
            .find(|t| t.action == OnboardingAction::Primary)
            .unwrap();
        let hit = scene.hit_test(primary.rect.x + 10.0, primary.rect.y + 10.0);
        assert_eq!(hit, Some(OnboardingAction::Primary));
        assert!(s.dispatch(hit.unwrap()));
    }
    assert!(s.onboarded);
    assert!(s.flow.finished());
    assert_eq!(s.onboarding_resume_step, None);
}

// ============================================================================
// 4. `--render-onboarding DIR` (All 15 x 2 = 30 PNGs) & `--shot`
// ============================================================================

#[test]
fn render_onboarding_exports_all_30_light_and_dark_720x700_pngs() {
    let keep_dir = std::env::var_os("FREEFALL_TEST_RENDER_DIR").map(PathBuf::from);
    let dir = keep_dir.clone().unwrap_or_else(|| unique_temp_dir("render-onboarding"));
    let files = render_onboarding_dir(&dir).expect("render_onboarding_dir failed");
    let shots = all_onboarding_shots();
    assert_eq!(shots.len(), 15);
    assert_eq!(files.len(), 30);

    for shot in &shots {
        for theme in ThemeMode::ALL {
            let path = dir.join(format!("{}-{}.png", shot.name, theme.slug()));
            assert!(path.is_file(), "missing {}", path.display());
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
            assert_eq!(&bytes[12..16], b"IHDR");
            let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
            let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
            assert_eq!((w, h), (WINDOW_WIDTH, WINDOW_HEIGHT));
            assert!(bytes.len() > 2000, "PNG suspiciously small: {}", bytes.len());
        }
    }

    // Verify Light and Dark frames render distinct OB palettes & sky stops.
    let mut share_state = OnboardingState::new_first_run();
    share_state.flow = OnboardingFlow::walked(OnboardingStep::Share);
    let light_rgba = render_onboarding_rgba(&share_state, ThemeMode::Light);
    let dark_rgba = render_onboarding_rgba(&share_state, ThemeMode::Dark);
    assert_ne!(light_rgba[0..4], dark_rgba[0..4]);
    assert_eq!(&light_rgba[0..3], &ObPalette::SURFACE.rgba(ThemeMode::Light)[0..3]);
    assert_eq!(&dark_rgba[0..3], &ObPalette::SURFACE.rgba(ThemeMode::Dark)[0..3]);

    // Verify sky band pixel row (y=70, x=10) matches OB sky top stop.
    let sky_idx = (70 * WINDOW_WIDTH as usize + 10) * 4;
    let light_sky_top = ObPalette::SKY_LIGHT[0];
    let dark_sky_top = ObPalette::SKY_DARK[0];
    assert!((i32::from(light_rgba[sky_idx]) - ((light_sky_top >> 16) & 0xFF) as i32).abs() <= 4);
    assert!((i32::from(dark_rgba[sky_idx]) - ((dark_sky_top >> 16) & 0xFF) as i32).abs() <= 4);

    // Named shot (including legacy alias `onboarding-modes` -> Practice).
    let single = dir.join("single-dark.png");
    render_named_shot("onboarding-modes", ThemeMode::Dark, &single).unwrap();
    let single_bytes = std::fs::read(&single).unwrap();
    assert_eq!(&single_bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

    if keep_dir.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ============================================================================
// 5. `--self-test DIR` Isolation, Gate Verification & End-to-End Dry Run
// ============================================================================

#[test]
fn self_test_runs_isolated_end_to_end_and_fails_closed_when_brain_missing() {
    let dir = unique_temp_dir("selftest-pass");
    let report = run_self_test(&SelfTestConfig::with_embedded_fake(&dir));
    assert!(report.ok, "embedded fake self-test failed: {report:?}");
    assert!(!report.disclosure_accepted_at_start);
    assert!(report.disclosure_gate_held);
    assert_eq!(report.provider, "Demo");
    assert_eq!(report.provider_spec, "fake:demo");
    assert_eq!(report.command, "scroll down");
    assert_eq!(report.demo, "done");
    assert_eq!(report.planned_steps, 1);
    assert_eq!(report.posted_input_events, 0);
    assert!(report.brain_python_line.starts_with("brain python:"));

    for name in [
        "onboarding-model.png",
        "onboarding-disclosure.png",
        "onboarding-dry-run.png",
        "brain.log",
        "result.json",
    ] {
        let p = dir.join(name);
        assert!(p.is_file(), "missing self-test artifact {}", p.display());
    }
    let _ = std::fs::remove_dir_all(&dir);

    // Fail-closed when pointed at a non-existent brain command: MUST NOT silently succeed!
    let fail_dir = unique_temp_dir("selftest-fail");
    let mut cfg = SelfTestConfig::new(&fail_dir);
    cfg.brain_source = BrainSource::Command {
        executable: PathBuf::from("freefall-nonexistent-python-binary"),
        arguments: vec![],
        bundled: false,
    };
    let failed = run_self_test(&cfg);
    assert!(!failed.ok);
    assert!(failed.disclosure_gate_held);
    assert!(failed.demo.starts_with("failed:"));
    assert!(fail_dir.join("result.json").is_file());
    let _ = std::fs::remove_dir_all(&fail_dir);

    // Env hygiene sanity check.
    assert!(is_inherited_api_key_env("OPENAI_API_KEY"));
    assert!(is_inherited_api_key_env("ANTHROPIC_API_KEY"));
    assert!(!is_inherited_api_key_env("PATH"));
    let clean = isolated_brain_env(
        vec![("GEMINI_API_KEY".into(), "AIza-secret".into())],
        &"b".repeat(64),
        &unique_temp_dir("env-home"),
    );
    assert!(!clean.iter().any(|(k, _)| k == "GEMINI_API_KEY"));
}
