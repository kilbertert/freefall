//! Comprehensive macOS-to-Windows 1:1 parity tests for `state::*`:
//! - `TaskBook` 6-clock history, 200-record retention, stale-session eviction, legacy JSON
//! - 8 providers, 5-tier `ModelChoice::first_working`, `Offer`, `ChatGPTPlan`, `AgentAccounts`, `KeyCheck`
//! - `Shortcuts`, `ShortcutRules`, Windows `Ctrl+Space` IME clash one-time migration, hold-to-talk state machine
//! - `CredentialStore`, `MemoryCredentialStore`, `KeyPresence` 5 s TTL, `KeychainDraft`, `child_brain_env`
//! - `AppNotes` `--json` parser, `--` flag safety, `NotesBridge`
//! - `DiagnosticReport` 64 KiB cap, `BrainLogs` rotation, all 13 secret patterns + URL/email/path/title redaction
//! - `InputReadiness` & `readiness.json` schema v1
//! - `UpdateCheck`, `SHA256SUMS`, Authenticode trust policy, `update-state.json` 2-failure rollback
//! - `MemoryStore`, `AnswerText`, and central observable `AppState`

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use freefall_client_core::owner::{self, Role};
use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::EVENT_TAG;
use freefall_windows::state::app_state::{
    AppState, AskOutcome, BuddyState, CaptureMode, ConnectionStatus, Disclosure, DisclosureConsent, LaunchAtLogin,
    LoginItemService, MenuBarActivity, SessionCreatedOutcome,
};
use freefall_windows::state::creds::{
    APP_KEYS_ENV, CredentialStore, DEFAULT_SERVICE, KeyPresence, KeychainDraft, MemoryCredentialStore, OWNER_TOKEN_ENV,
    child_brain_env, scrub_secrets_from_error, target_name,
};
use freefall_windows::state::diagnostics::{
    BrainLogs, DiagnosticReport, LastTaskSummary, MAX_LOG_BYTES, ReportFacts, blank_quotes, redact,
    scrub_url_credentials,
};
use freefall_windows::state::json::{
    APPLE_EPOCH_OFFSET, JsonValue, format_iso8601_utc, parse_iso8601_utc, sha256_file, sha256_hex, uuid_v4,
};
use freefall_windows::state::memory::{
    AnswerText, MAX_MEMORY_CONTEXT_CHARS, MemoryPolicy, MemoryStore, WIRE_TYPE_CHARS,
};
use freefall_windows::state::models::{
    AgentAccount, AgentAccounts, AgentCli, ChatGPTPlan, ChatGptSignIn, CliProbeOutput, KeyCheck, KeyCheckPlan,
    KeyVerdict, ModelChoice, ModelPicks, PROVIDERS, SettingsChange, effective_mode, provider_named, provider_spec,
    settings_change,
};
use freefall_windows::state::notes::{AppNotes, MAX_NOTE_CHARS, NotesBridge, NotesRunner, RunningApp};
use freefall_windows::state::readiness::{
    InputKind, InputReadiness, MicrophoneGrant, Permissions, READINESS_SCHEMA_VERSION, ReadinessStatus, frames_seen,
};
use freefall_windows::state::shortcuts::{
    AudioInputDevice, CompanionSettings, HotkeyEvent, HotkeyStateMachine, MicrophoneChoice, Modifier, Shortcut,
    ShortcutRules, SystemShortcuts, VK_ESCAPE, VK_F4, VK_F8, VK_LCONTROL, VK_SPACE, VK_TAB, WindowsInputProbe,
};
use freefall_windows::state::task_book::{
    ClockReportInput, HistoryStore, MAX_FINISHED_RECORDS, Step, TaskBook, TaskRecord, TaskUpdateInput,
};
use freefall_windows::state::update::{
    AuthenticodeSignature, InstallGate, SemVer, SignatureTrust, UpdateCheck, UpdateHealth, UpdateNext, UpdateOutcome,
    UpdateState, UpdateStateStore, UpdateTrigger, parse_sha256_sums, trust_windows_installer, verify_file_sha256,
    verify_sha256_sums_bytes,
};

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("freefall-state-parity-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

// ------------------------------------------------------------------ 1. JSON, ISO-8601, SHA-256, UUID

#[test]
fn json_roundtrip_surrogates_timestamps_sha256_and_uuid() {
    let raw = r#"{"a":1,"b":-2.5,"c":[true,false,null,"hi \uD83D\uDE80 \"quote\""],"nested":{"k":"v"}}"#;
    let parsed = JsonValue::parse(raw).unwrap();
    assert_eq!(parsed.get("a").unwrap().as_i64(), Some(1));
    assert_eq!(parsed.get("b").unwrap().as_f64(), Some(-2.5));
    let arr = parsed.get("c").unwrap().as_array().unwrap();
    assert_eq!(arr[3].as_str(), Some("hi \u{1F680} \"quote\""));
    let reparsed = JsonValue::parse(&parsed.to_pretty_string()).unwrap();
    assert_eq!(parsed, reparsed);
    assert!(JsonValue::parse(r#"{"bad": }"#).is_err());
    assert!(JsonValue::parse("123 trailing").is_err());

    let ts = 1_765_963_824.0;
    let formatted = format_iso8601_utc(ts);
    assert!(formatted.ends_with('Z'), "{formatted}");
    assert_eq!(parse_iso8601_utc(&formatted), Some(ts));
    assert_eq!(
        parse_iso8601_utc("2026-01-02T03:04:05+01:00"),
        parse_iso8601_utc("2026-01-02T02:04:05Z")
    );

    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let u1 = uuid_v4();
    let u2 = uuid_v4();
    assert_eq!(u1.len(), 36);
    assert_ne!(u1, u2);
    assert_eq!(&u1[14..15], "4");
    assert!(matches!(&u1[19..20], "8" | "9" | "a" | "b"));
}

// ------------------------------------------------------------------ 2. TaskBook & HistoryStore

#[test]
fn task_book_six_clocks_session_isolation_and_200_cap_with_stale_retirement() {
    let mut tasks: Vec<TaskRecord> = Vec::new();

    // Session 1: task 1 starts and stays unfinished (stale after crash/restart).
    TaskBook::update(
        &TaskUpdateInput::new("1", "active", "Stale run from s1"),
        Some("s1"),
        "background",
        &mut tasks,
        1000.0,
    );
    TaskBook::record_step(Step::new("c1", "click 10 20", true, "ax-press"), Some("s1"), &mut tasks);
    let mut clock1 = ClockReportInput {
        cmd_id: "c1".into(),
        obs: Some(12.0),
        net: Some(8.0),
        inf: Some(250.0),
        line: Some(999.0), // line must NOT be included in 6-clock total
        disp: Some(40.0),
        app: Some(15.0),
        fb: Some(25.0),
    };
    assert!(TaskBook::apply_clock(&clock1, Some("s1"), &mut tasks));
    assert_eq!(tasks[0].steps[0].total_ms(), 12.0 + 8.0 + 250.0 + 40.0 + 15.0 + 25.0);
    assert_eq!(tasks[0].steps[0].text, "Clicked");

    // Session 2: same raw task_id "1" creates a brand new UUID record and clock does NOT collide with s1!
    TaskBook::update(
        &TaskUpdateInput::new("1", "active", "Fresh run in s2"),
        Some("s2"),
        "dry-run",
        &mut tasks,
        2000.0,
    );
    assert_eq!(tasks.len(), 2);
    assert_ne!(tasks[0].id, tasks[1].id);
    assert_eq!(tasks[0].run.as_deref(), Some("s2/1"));
    assert!(
        !TaskBook::apply_clock(&clock1, Some("s2"), &mut tasks),
        "s2 has no cmd c1 yet"
    );

    let mut step2 = Step::new("c1", "type \"Hello\"", true, "ax-insert");
    step2.waited_ms = Some(1200.0);
    TaskBook::record_step(step2, Some("s2"), &mut tasks);
    assert_eq!(tasks[0].steps[0].text, "Typed \"Hello\"");
    clock1.inf = Some(100.0);
    assert!(TaskBook::apply_clock(&clock1, Some("s2"), &mut tasks));
    assert_eq!(tasks[0].steps[0].think, Some(100.0));
    assert_eq!(tasks[0].steps[0].waited_ms, Some(1200.0));
    assert_eq!(tasks[1].steps[0].think, Some(250.0), "s1 record untouched");

    // Add 205 finished tasks in s2 + keep 1 active + 1 queued in s2.
    TaskBook::update(
        &TaskUpdateInput::new("2", "queued", "Queued in s2"),
        Some("s2"),
        "dry-run",
        &mut tasks,
        2001.0,
    );
    for i in 3..=207 {
        TaskBook::update(
            &TaskUpdateInput::new(i.to_string(), "done", format!("Finished {i}")),
            Some("s2"),
            "background",
            &mut tasks,
            2000.0 + i as f64,
        );
    }

    // Current session has 2 unfinished (active + queued) + exactly 200 finished/non-current kept.
    // The stale `s1/1` active record MUST have been retired once pushed past the 200 cap!
    assert_eq!(tasks.len(), MAX_FINISHED_RECORDS + 2);
    assert!(
        tasks
            .iter()
            .any(|t| t.run.as_deref() == Some("s2/1") && t.state == "active")
    );
    assert!(
        tasks
            .iter()
            .any(|t| t.run.as_deref() == Some("s2/2") && t.state == "queued")
    );
    assert!(
        !tasks.iter().any(|t| t.run.as_deref() == Some("s1/1")),
        "stale previous-session active run must count toward 200 cap and retire"
    );
}

#[test]
fn history_store_saves_and_gracefully_loads_legacy_and_corrupt_records() {
    let dir = temp_dir("history");
    let path = dir.join("history.json");

    // Legacy macOS record: raw id, no `run`, no `notes`, no `steps`, Apple reference Date.
    let apple_ts = 790_000_000.0;
    let legacy_json = format!(
        r#"[
            {{"id":"42","title":"Legacy task","state":"done","started":{apple_ts},"ended":{apple_end},"mode":"background"}},
            {{"broken": true}}
        ]"#,
        apple_end = apple_ts + 4.5
    );
    fs::write(&path, legacy_json).unwrap();
    let loaded = HistoryStore::load_from(&path);
    assert_eq!(loaded.len(), 1, "valid legacy record loads; malformed item skipped");
    assert_eq!(loaded[0].id, "42");
    assert_eq!(loaded[0].run, None);
    assert!((loaded[0].started - (apple_ts + APPLE_EPOCH_OFFSET)).abs() < 0.01);
    assert!((loaded[0].duration(0.0) - 4.5).abs() < 0.01);

    // Save round-trip.
    HistoryStore::save_to(&path, &loaded, Some("s9")).unwrap();
    let reloaded = HistoryStore::load_from(&path);
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].title, "Legacy task");

    // Corrupt JSON returns empty rather than panicking.
    fs::write(&path, b"{not valid json").unwrap();
    assert!(HistoryStore::load_from(&path).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ 3. Models, ModelChoice, ChatGPTPlan, AgentAccounts, KeyCheck

#[test]
fn all_eight_providers_and_five_tier_first_working_priority() {
    assert_eq!(PROVIDERS.len(), 8);
    let vendors: Vec<&str> = PROVIDERS.iter().map(|p| p.vendor).collect();
    assert_eq!(
        vendors,
        [
            "openrouter",
            "openai",
            "anthropic",
            "gemini",
            "deepseek",
            "ollama",
            "chatgpt",
            "fake"
        ]
    );
    assert_eq!(provider_spec("Local", "lmstudio:qwen3-vl"), "lmstudio:qwen3-vl");
    assert_eq!(provider_spec("Local", "vllm:llava"), "vllm:llava");
    assert_eq!(
        provider_spec("Local", "openai-compatible:my-model"),
        "openai-compatible:my-model"
    );
    assert_eq!(provider_spec("Demo", ""), "fake:demo");
    assert_eq!(effective_mode(Mode::Drive, "Demo", true), Mode::DryRun);
    assert_eq!(effective_mode(Mode::Guide, "Demo", false), Mode::Guide);
    assert_eq!(effective_mode(Mode::Drive, "OpenAI", false), Mode::Background);
    assert_eq!(effective_mode(Mode::Drive, "OpenAI", true), Mode::Drive);

    let picks = ModelPicks::builtin();
    assert!(picks.is_unsafe("gemini-3.1-flash-lite"));
    assert!(picks.is_unsafe("google/gemini-3.1-flash-lite"));
    assert!(!picks.is_unsafe("gpt-6-luna"));

    // Tier 1: both OpenAI ($0.00119) and OpenRouter ($0.00131) saved -> cheapest wins (OpenAI).
    let (prov, mdl) = ModelChoice::first_working(
        |a| matches!(a, "OPENROUTER_API_KEY" | "OPENAI_API_KEY"),
        ChatGptSignIn::ChatGpt,
        &["qwen3-vl:4b-instruct".into()],
        picks,
    );
    assert_eq!((prov.as_str(), mdl.as_str()), ("OpenAI", "gpt-6-luna"));

    // Tier 1 with only OpenRouter saved.
    let (prov, mdl) = ModelChoice::first_working(|a| a == "OPENROUTER_API_KEY", ChatGptSignIn::ChatGpt, &[], picks);
    assert_eq!(
        (prov.as_str(), mdl.as_str()),
        ("OpenRouter", "anthropic/claude-haiku-5.5")
    );

    // Tier 2: ChatGPT plan beats unmeasured Anthropic key.
    let (prov, mdl) = ModelChoice::first_working(
        |a| a == "ANTHROPIC_API_KEY",
        ChatGptSignIn::ChatGpt,
        &["llava:latest".into()],
        picks,
    );
    assert_eq!((prov.as_str(), mdl.as_str()), ("ChatGPT plan", "default"));

    // Tier 3: Anthropic saved, no ChatGPT -> Anthropic.
    let (prov, mdl) = ModelChoice::first_working(
        |a| a == "ANTHROPIC_API_KEY",
        ChatGptSignIn::SignedOut,
        &["llava:latest".into()],
        picks,
    );
    assert_eq!((prov.as_str(), mdl.as_str()), ("Anthropic", "claude-haiku-5-5"));

    // Tier 3 safety rule: Gemini key alone is skipped because gemini-3.1-flash-lite failed safety!
    let (prov, mdl) = ModelChoice::first_working(
        |a| a == "GEMINI_API_KEY",
        ChatGptSignIn::Missing,
        &["llama3:8b".into(), "qwen2.5vl:7b".into()],
        picks,
    );
    assert_eq!((prov.as_str(), mdl.as_str()), ("Local", "qwen2.5vl:7b"));

    // Tier 5: nothing works -> Demo.
    let (prov, mdl) = ModelChoice::first_working(|_| false, ChatGptSignIn::Missing, &["llama3:8b".into()], picks);
    assert_eq!((prov.as_str(), mdl.as_str()), ("Demo", "demo"));

    // ModelChoice::offer banner priority.
    let offer_cg = ModelChoice::offer("Demo", ChatGptSignIn::ChatGpt, |a| a == "OPENAI_API_KEY").unwrap();
    assert_eq!(offer_cg.provider.as_deref(), Some("ChatGPT plan"));
    let offer_key = ModelChoice::offer("Demo", ChatGptSignIn::Missing, |a| a == "OPENAI_API_KEY").unwrap();
    assert_eq!(offer_key.provider.as_deref(), Some("OpenAI"));
    let offer_none = ModelChoice::offer("OpenAI", ChatGptSignIn::Missing, |_| false).unwrap();
    assert_eq!(offer_none.provider, None);
    assert!(ModelChoice::offer("OpenAI", ChatGptSignIn::Missing, |a| a == "OPENAI_API_KEY").is_none());
}

#[test]
fn chatgpt_plan_agent_accounts_and_offline_key_check() {
    assert_eq!(
        ChatGPTPlan::classify(0, "Logged in using ChatGPT"),
        ChatGptSignIn::ChatGpt
    );
    assert_eq!(
        ChatGPTPlan::classify(0, "Logged in using an API key"),
        ChatGptSignIn::ApiKey
    );
    assert_eq!(
        ChatGPTPlan::classify(1, "Logged in using ChatGPT"),
        ChatGptSignIn::SignedOut
    );
    assert_eq!(ChatGPTPlan::classify(0, "Not logged in"), ChatGptSignIn::SignedOut);

    // Strictly allows only https://auth.openai.com without credentials or custom port.
    assert_eq!(
        ChatGPTPlan::sign_in_page("Open https://auth.openai.com/oauth/authorize?client_id=1."),
        Some("https://auth.openai.com/oauth/authorize?client_id=1".into())
    );
    assert_eq!(ChatGPTPlan::sign_in_page("http://auth.openai.com/login"), None);
    assert_eq!(
        ChatGPTPlan::sign_in_page("https://evil.example.com/auth.openai.com"),
        None
    );
    let userinfo_url = format!("https://{}@{}/x", "user", "auth.openai.com");
    assert_eq!(ChatGPTPlan::sign_in_page(&userinfo_url), None);
    assert_eq!(ChatGPTPlan::sign_in_page("https://auth.openai.com:8443/x"), None);

    // AgentAccounts classification & parallel detection.
    assert_eq!(
        AgentCli::Claude.classify(0, "noise\n{\"loggedIn\": true, \"email\": \"a@example.com\"}\n"),
        AgentAccount::SignedIn
    );
    assert_eq!(
        AgentCli::Claude.classify(0, "{\"loggedIn\": false}"),
        AgentAccount::SignedOut
    );
    assert_eq!(AgentCli::Antigravity.classify(0, "ok"), AgentAccount::SignedIn);
    assert_eq!(AgentCli::Antigravity.classify(1, "nope"), AgentAccount::SignedOut);

    let found = AgentAccounts::detect_parallel(&AgentCli::ALL, |cli| match cli {
        AgentCli::Codex => AgentAccount::SignedIn,
        AgentCli::Claude => AgentAccount::SignedOut,
        AgentCli::Antigravity => AgentAccount::SignedIn,
    });
    assert_eq!(
        AgentAccounts::signed_in(&found),
        vec![AgentCli::Codex, AgentCli::Antigravity]
    );

    // Trimmed env for CLI status probes strips API keys.
    let mut dirty_env = BTreeMap::new();
    dirty_env.insert("OPENAI_API_KEY".into(), format!("{}{}", "sk-", "z".repeat(20)));
    dirty_env.insert("LANG".into(), "en_US.UTF-8".into());
    let home = if cfg!(windows) {
        Path::new(r"C:\Temp")
    } else {
        Path::new("/tmp")
    };
    let exe = if cfg!(windows) {
        Path::new(r"C:\Tools\codex.exe")
    } else {
        Path::new("/usr/bin/codex")
    };
    let child_env = ChatGPTPlan::child_environment(&dirty_env, exe, home, None, None, &[], |_| true);
    assert!(!child_env.contains_key("OPENAI_API_KEY"));
    assert_eq!(child_env.get("LANG").map(String::as_str), Some("en_US.UTF-8"));

    // Offline AgentAccounts::check_with verifies trimmed env passed to subprocess.
    let checked = AgentAccounts::check_with(
        AgentCli::Codex,
        &dirty_env,
        home,
        None,
        None,
        &[],
        None,
        |p| p.file_stem().and_then(|s| s.to_str()) == Some("codex"),
        |_| true,
        |_exe, args, env, _dir| {
            assert_eq!(args, ["login", "status"]);
            assert!(!env.contains_key("OPENAI_API_KEY"));
            Some(CliProbeOutput {
                exit_code: 0,
                output: "Logged in using ChatGPT".into(),
            })
        },
    );
    assert_eq!(checked, AgentAccount::SignedIn);

    // KeyCheck offline routes, baseURL rules, and verdicts.
    let fake_key = format!("{}{}", "test-key-", "1234567890");
    let or_req = KeyCheck::request("OpenRouter", &fake_key).unwrap();
    assert_eq!(or_req.url, "https://openrouter.ai/api/v1/key");
    assert_eq!(
        or_req.headers.get("Authorization").unwrap(),
        &format!("Bearer {fake_key}")
    );

    let ant_req = KeyCheck::request("Anthropic", &fake_key).unwrap();
    assert_eq!(ant_req.headers.get("x-api-key").unwrap(), &fake_key);
    assert_eq!(ant_req.headers.get("anthropic-version").unwrap(), "2023-06-01");

    let gem_req = KeyCheck::request("Gemini", &fake_key).unwrap();
    assert_eq!(gem_req.headers.get("x-goog-api-key").unwrap(), &fake_key);

    assert!(KeyCheck::brain_allows("https://gateway.example.com/v1", false));
    assert!(KeyCheck::brain_allows("http://127.0.0.1:8080/v1", false));
    assert!(!KeyCheck::brain_allows("http://gateway.example.com/v1", false));
    assert!(KeyCheck::brain_allows("http://gateway.example.com/v1", true));
    assert!(!KeyCheck::brain_allows("https://user:pass@example.com/v1", false));
    assert_eq!(
        KeyCheck::plan("OpenAI", &fake_key, Some("http://remote.example.com/v1"), false),
        KeyCheckPlan::SaveUnchecked
    );
    assert_eq!(
        KeyCheck::check_with("OpenAI", &fake_key, None, false, |_| Some(200)),
        KeyVerdict::Valid
    );
    assert_eq!(
        KeyCheck::check_with("OpenAI", &fake_key, None, false, |_| Some(401)),
        KeyVerdict::Refused
    );
    assert_eq!(
        KeyCheck::check_with("OpenAI", &fake_key, None, false, |_| Some(429)),
        KeyVerdict::Limited
    );
    assert_eq!(
        KeyCheck::check_with("Gemini", &fake_key, None, false, |_| Some(400)),
        KeyVerdict::Refused
    );
    assert_eq!(
        KeyCheck::check_with("OpenAI", &fake_key, Some("https://gw.example.com/v1"), false, |_| Some(
            500
        )),
        KeyVerdict::NotVerified
    );
    assert_eq!(
        KeyCheck::check_with("OpenAI", &fake_key, None, false, |_| None),
        KeyVerdict::Unreachable
    );
}

// ------------------------------------------------------------------ 4. Shortcuts, IME Clash Migration & Hold-to-Talk

#[test]
fn shortcut_rules_ime_clash_one_time_migration_and_hotkey_state_machine() {
    let talk = Shortcut::default_talk();
    assert_eq!(talk.display(), "Ctrl+Space");
    assert_eq!(Shortcut::fallback_talk().display(), "Ctrl+Shift+Space");
    assert_eq!(Shortcut::default_open().display(), "Ctrl+Alt+Space");
    assert_eq!(Shortcut::parse("ctrl+shift+space"), Some(Shortcut::fallback_talk()));

    // Blocking rules.
    assert!(!ShortcutRules::allowed(&Shortcut::new(VK_ESCAPE, []), None));
    assert!(!ShortcutRules::allowed(&Shortcut::new(b'A' as u16, []), None));
    assert!(!ShortcutRules::allowed(
        &Shortcut::new(b'A' as u16, [Modifier::Shift]),
        None
    ));
    assert!(
        ShortcutRules::allowed(&Shortcut::new(VK_F8, []), None),
        "function keys allowed bare"
    );
    assert!(!ShortcutRules::allowed(&Shortcut::new(VK_TAB, [Modifier::Alt]), None));
    assert!(!ShortcutRules::allowed(&Shortcut::new(VK_F4, [Modifier::Alt]), None));
    assert!(!ShortcutRules::allowed(
        &Shortcut::new(b'L' as u16, [Modifier::Win]),
        None
    ));
    assert!(!ShortcutRules::allowed(&Shortcut::new(VK_SPACE, [Modifier::Win]), None));
    assert!(!ShortcutRules::allowed(
        &Shortcut::new(b'C' as u16, [Modifier::Control]),
        None
    ));
    assert!(!ShortcutRules::allowed_against(&talk, std::slice::from_ref(&talk)));
    // Ctrl+Space is a non-blocking warning (allowed to save if chosen).
    let warn = ShortcutRules::conflict(&talk, None).unwrap();
    assert!(!warn.blocking);
    assert!(ShortcutRules::allowed(&talk, None));

    // Windows CJK IME clash detection & ONE-TIME auto-migration.
    let ime_probe = WindowsInputProbe {
        keyboard_layouts: 2,
        has_cjk_ime: true,
        ctrl_space_registered_by_os: false,
    };
    assert!(SystemShortcuts::holds(&talk, ime_probe));
    assert!(WindowsInputProbe::is_cjk_primary_lang(0x0804)); // zh-CN
    assert!(WindowsInputProbe::is_cjk_primary_lang(0x0411)); // ja-JP
    assert!(WindowsInputProbe::is_cjk_primary_lang(0x0412)); // ko-KR
    assert!(!WindowsInputProbe::is_cjk_primary_lang(0x0409)); // en-US

    // Saved Ctrl+Space before migration -> auto-migrates ONCE to Ctrl+Shift+Space with moved=true.
    let saved_before = CompanionSettings::default().to_json();
    let (mut migrated, moved) = CompanionSettings::load_with_migration(Some(&saved_before), ime_probe);
    assert!(moved);
    assert_eq!(migrated.talk, Shortcut::fallback_talk());
    assert!(migrated.talk_moved_off_control_space);

    // User explicitly re-selects Ctrl+Space afterwards -> respected on subsequent loads!
    migrated.talk = Shortcut::default_talk();
    let reselected_json = migrated.to_json();
    let (reloaded, moved_again) = CompanionSettings::load_with_migration(Some(&reselected_json), ime_probe);
    assert!(!moved_again);
    assert_eq!(reloaded.talk, Shortcut::default_talk());
    assert!(reloaded.talk_moved_off_control_space);

    // Explicit `"open": null` stays `None` (not reset to default).
    let no_open = CompanionSettings {
        open: None,
        ..Default::default()
    };
    let reloaded_no_open = CompanionSettings::from_json(&no_open.to_json());
    assert_eq!(reloaded_no_open.open, None);

    // Microphone choice resolution.
    let devs = vec![AudioInputDevice {
        id: 7,
        uid: "mic-usb".into(),
        name: "USB Mic".into(),
    }];
    assert_eq!(MicrophoneChoice::label(None, &devs), "System default");
    assert_eq!(MicrophoneChoice::label(Some("mic-usb"), &devs), "USB Mic");
    assert_eq!(
        MicrophoneChoice::label(Some("gone"), &devs),
        "Not connected, using the system default"
    );

    // Hold-to-talk + Esc-twice + injected EVENT_TAG ignore state machine.
    let mut sm = HotkeyStateMachine::new(
        Shortcut::default_talk(),
        Some(Shortcut::new(VK_F8, [Modifier::Control])),
        Some(Shortcut::default_open()),
    );
    // Injected agent input is always ignored.
    assert!(sm.on_key(VK_ESCAPE, true, EVENT_TAG as usize, 0.1).is_empty());
    assert!(sm.on_key(VK_ESCAPE, true, EVENT_TAG as usize, 0.2).is_empty());

    // Hold Ctrl + Space -> TalkDown (no duplicate on key repeat), releasing Ctrl -> TalkUp.
    assert!(sm.on_key(VK_LCONTROL, true, 0, 1.0).is_empty());
    assert_eq!(sm.on_key(VK_SPACE, true, 0, 1.1), vec![HotkeyEvent::TalkDown]);
    assert!(sm.on_key(VK_SPACE, true, 0, 1.2).is_empty(), "key repeat suppressed");
    assert_eq!(sm.on_key(VK_LCONTROL, false, 0, 1.5), vec![HotkeyEvent::TalkUp]);
    assert!(!sm.is_talk_held());

    // Esc twice within 1.0s stops everything; > 1.0s apart does not.
    assert!(sm.on_key(VK_ESCAPE, true, 0, 2.0).is_empty());
    assert!(sm.on_key(VK_ESCAPE, true, 0, 3.5).is_empty());
    assert_eq!(sm.on_key(VK_ESCAPE, true, 0, 4.1), vec![HotkeyEvent::StopTriggered]);
}

// ------------------------------------------------------------------ 5. Credentials, KeyPresence, KeychainDraft & Child Env

#[test]
fn credential_store_presence_ttl_draft_and_child_env_isolation() {
    let store = MemoryCredentialStore::new();
    let secret_a = format!("{}{}", "sk-test-", "a".repeat(24));
    let secret_b = format!("{}{}", "sk-test-", "b".repeat(24));

    assert_eq!(
        target_name(DEFAULT_SERVICE, "OPENAI_API_KEY"),
        "ai.freefall.app:OPENAI_API_KEY"
    );
    store.save("OPENAI_API_KEY", &secret_a).unwrap();
    store.save("ANTHROPIC_API_KEY", &secret_b).unwrap();
    assert_eq!(
        store.stored_targets(),
        vec![
            "ai.freefall.app:ANTHROPIC_API_KEY".to_string(),
            "ai.freefall.app:OPENAI_API_KEY".to_string()
        ]
    );
    assert_eq!(store.accounts(), vec!["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);
    assert_eq!(store.read("OPENAI_API_KEY").unwrap(), Some(secret_a.clone()));
    assert!(store.has("OPENAI_API_KEY"));

    // KeyPresence 5s TTL cache.
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    let presence = KeyPresence::new(Duration::from_secs(5), move |acc: &str| {
        calls_c.fetch_add(1, Ordering::Relaxed);
        acc == "OPENAI_API_KEY"
    });
    let t0 = Instant::now();
    assert!(presence.has_at("OPENAI_API_KEY", t0));
    assert!(presence.has_at("OPENAI_API_KEY", t0 + Duration::from_secs(2)));
    assert_eq!(calls.load(Ordering::Relaxed), 1, "cached within 5s TTL");
    assert!(presence.has_at("OPENAI_API_KEY", t0 + Duration::from_secs(6)));
    assert_eq!(calls.load(Ordering::Relaxed), 2, "expired after 5s TTL");
    presence.clear();
    assert!(presence.has_at("OPENAI_API_KEY", t0 + Duration::from_secs(6)));
    assert_eq!(calls.load(Ordering::Relaxed), 3, "cleared cache re-queries");

    // KeychainDraft retains text on failed save and resets on success.
    let mut draft = KeychainDraft::new();
    draft.begin_replacement();
    draft.value = format!("  {secret_a}  ");
    assert!(draft.can_save());
    store.set_fail_writes(true);
    assert!(!draft.save(|k| store.save("OPENAI_API_KEY", k).is_ok()));
    assert!(draft.save_failed());
    assert!(draft.value.contains(&secret_a), "retained on failure");
    store.set_fail_writes(false);
    assert!(draft.save(|k| store.save("OPENAI_API_KEY", k).is_ok()));
    assert!(draft.value.is_empty() && !draft.save_failed() && !draft.replacing());

    // child_brain_env strips inherited *_API_KEY and FREEFALL_OWNER_TOKEN, passes only requested keys.
    let mut base = BTreeMap::new();
    base.insert("PATH".into(), "/usr/bin".into());
    base.insert("OPENAI_API_KEY".into(), "leaked-shell-key".into());
    base.insert("custom_api_key".into(), "leaked-custom".into());
    base.insert(OWNER_TOKEN_ENV.into(), "stale-token".into());

    let selected = store.keys_for(&["OPENAI_API_KEY"]);
    let env = child_brain_env(&base, &selected, Some("fresh-owner-token"));
    assert_eq!(env.get("OPENAI_API_KEY").map(String::as_str), Some(secret_a.as_str()));
    assert!(!env.contains_key("custom_api_key"));
    assert!(!env.contains_key("ANTHROPIC_API_KEY"));
    assert_eq!(env.get(APP_KEYS_ENV).map(String::as_str), Some("OPENAI_API_KEY"));
    assert_eq!(env.get(OWNER_TOKEN_ENV).map(String::as_str), Some("fresh-owner-token"));
    assert_eq!(env.get("FREEFALL_EXIT_WITH_APP").map(String::as_str), Some("1"));
    assert!(
        !env[APP_KEYS_ENV].contains(&secret_a),
        "APP_KEYS never contains secret values"
    );

    let err = format!("failed writing {secret_a} to cred store");
    assert!(!scrub_secrets_from_error(&err, &[&secret_a]).contains(&secret_a));
}

// ------------------------------------------------------------------ 6. AppNotes

struct FakeNotesRunner {
    responses: std::sync::Mutex<Vec<Vec<u8>>>,
    seen_args: std::sync::Mutex<Vec<Vec<String>>>,
}

impl NotesRunner for FakeNotesRunner {
    fn run(&self, args: &[String], _timeout: Duration) -> Option<Vec<u8>> {
        self.seen_args.lock().unwrap().push(args.to_vec());
        let mut guard = self.responses.lock().unwrap();
        if guard.is_empty() { None } else { Some(guard.remove(0)) }
    }
}

#[test]
fn app_notes_parsing_flag_safety_and_bridge() {
    let add_args = AppNotes::add_arguments("-weird-app", &"x".repeat(MAX_NOTE_CHARS + 50));
    let sep_pos = add_args.iter().position(|a| a == "--").unwrap();
    assert_eq!(add_args[sep_pos + 1], "-weird-app");
    assert_eq!(add_args[sep_pos + 2].chars().count(), MAX_NOTE_CHARS);

    let noisy = b"warning: startup\n{\"ok\":true,\"apps\":{\"Notepad\":[\"Use plain text\"],\"Edge\":[\"Keep tabs\"]},\"enabled\":true}\n";
    let parsed = AppNotes::parse(noisy).unwrap();
    assert!(parsed.ok);
    assert_eq!(parsed.app_names(), vec!["Edge", "Notepad"]);

    let choices = AppNotes::choices(
        &[
            RunningApp {
                name: Some("Freefall".into()),
                regular: true,
            },
            RunningApp {
                name: Some("notepad".into()),
                regular: true,
            },
            RunningApp {
                name: Some("Notepad".into()),
                regular: true,
            },
            RunningApp {
                name: Some("helper".into()),
                regular: false,
            },
            RunningApp {
                name: Some("Edge".into()),
                regular: true,
            },
        ],
        Some("Freefall"),
    );
    assert_eq!(choices, vec!["Edge", "notepad"]);

    let runner = FakeNotesRunner {
        responses: std::sync::Mutex::new(vec![
            b"{\"ok\":true,\"apps\":{},\"enabled\":true}".to_vec(),
            b"{\"ok\":true,\"app\":\"Notepad\",\"apps\":{\"Notepad\":[\"Always save\"]},\"enabled\":true}".to_vec(),
        ]),
        seen_args: std::sync::Mutex::new(Vec::new()),
    };
    let mut bridge = NotesBridge::new(runner);
    assert!(bridge.edit("Notepad", &["Always save"]));
    assert_eq!(
        bridge.answer.apps.get("Notepad").unwrap(),
        &vec!["Always save".to_string()]
    );
}

// ------------------------------------------------------------------ 7. DiagnosticReport & 13-Pattern Redaction

#[test]
fn diagnostic_report_64kb_cap_rotation_and_all_13_redaction_patterns() {
    // Verify all 13 token/header/query patterns + URL creds + longest-first secrets + emails + quotes.
    let sk_tok = format!("{}{}", "sk-", "AbCdEfGh12345678");
    let gsk_tok = format!("{}{}", "gsk_", "A1B2C3D4E5F6G7H8I9");
    let xai_tok = format!("{}{}", "xai-", "A1B2C3D4E5F6G7H8I9");
    let xox_tok = format!("{}{}", "xoxb-", "1234567890-abcdef");
    let vck_tok = format!("{}{}", "vck_", "AbCdEfGh1234567890");
    let aiza_tok = format!("{}{}", "AIza", "0123456789abcdefghij0123456789AB");
    let jwt_tok = format!(
        "{}.{}.{}",
        "eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxIn0", "SflKxwRJSMeKKF2QT4"
    );
    let short_secret = "mysecret123";
    let long_secret = "mysecret123_extended_tail";

    let samples = [
        ("Bearer AbCdEfGh123456", "Bearer [redacted]"),
        (
            "Authorization: Bearer AbCdEfGh123456",
            "Authorization: Bearer [redacted]",
        ),
        ("Basic dXNlcjpwYXNzMTIz", "Basic [redacted]"),
        ("Authorization: Token abcdef123456", "Authorization: Token [redacted]"),
        ("Authorization: raw-secret-header-value", "Authorization: [redacted]"),
        (
            "https://api.example.com/v1?api_key=secret999&ok=1",
            "https://api.example.com/v1?api_key=[redacted]&ok=1",
        ),
        ("x-api-key: supersecret123", "x-api-key: [redacted]"),
        ("AccountKey=deadbeef123456;", "AccountKey=[redacted];"),
    ];
    for (input, expected) in samples {
        assert_eq!(redact(input, &[]), expected, "pattern failed for {input}");
    }
    for tok in [&sk_tok, &gsk_tok, &xai_tok, &xox_tok, &vck_tok, &aiza_tok, &jwt_tok] {
        let out = redact(&format!("error: token {tok} failed"), &[]);
        assert!(!out.contains(tok), "token leaked: {out}");
        assert!(out.contains("[redacted]"), "{out}");
    }
    // Longest-first exact secret scrubbing.
    let overlap = redact(&format!("err {long_secret}"), &[short_secret, long_secret]);
    assert_eq!(overlap, "err [redacted]");
    assert!(!overlap.contains("extended_tail"));

    // URL credentials keep host and drop user:pass@.
    assert_eq!(
        scrub_url_credentials("proxy http://alice:p@ss/w@example.com:8080 failed"),
        "proxy http://[redacted]@example.com:8080 failed"
    );

    // Quoted strings blanked (including unclosed quote), traceback File "..." preserved.
    assert_eq!(
        blank_quotes("typed \"top secret\" and 'pin 1234"),
        "typed \"…\" and '…'"
    );
    let fake_home = format!("C:\\Users\\{}", "runneradmin");
    let frame = format!("  File \"{fake_home}\\freefall\\cli.py\", line 42, in main");
    let scrubbed_frame = DiagnosticReport::scrub(&frame, &[], &fake_home);
    assert!(
        scrubbed_frame.contains("File \"~\\freefall\\cli.py\""),
        "{scrubbed_frame}"
    );

    // Email & task title redaction + 64 KiB cap.
    let dir = temp_dir("diag");
    let log_path = dir.join("brain.log");
    fs::write(&log_path, "old log line\n").unwrap();
    BrainLogs::rotate(&log_path, BrainLogs::KEPT);
    assert!(dir.join("brain.1.log").exists());

    // Write > 64 KiB log: head secret line falls outside 64 KiB tail cap.
    let mut big = String::from("error: early-before-64k-cutoff\n");
    big.push_str(&"noise line ignored\n".repeat(4000));
    big.push_str(&format!(
        "task 5 done: Secret user screen summary\nerror: contact alice@example.com with {sk_tok}\n"
    ));
    assert!(big.len() > MAX_LOG_BYTES);
    fs::write(&log_path, &big).unwrap();

    let logs = BrainLogs::collect_for_report(&log_path, MAX_LOG_BYTES);
    let facts = ReportFacts {
        app_version: "0.3.0".into(),
        os_version: "Windows 11".into(),
        machine_model: "x86_64".into(),
        mode: "background".into(),
        capture_mode: "screen".into(),
        provider: "OpenRouter".into(),
        model: "anthropic/claude-haiku-5.5".into(),
        model_key: "saved".into(),
        brain: "connected at ws://127.0.0.1:8765/v1/session".into(),
        permissions: Permissions::new(true, true, MicrophoneGrant::Allowed).with_frames_seen(true),
        last_task: Some(LastTaskSummary {
            state: "done".into(),
            mode: "background".into(),
            steps: 3,
            seconds: 2.4,
        }),
        last_problem: None,
    };
    let report = DiagnosticReport::text(&facts, &logs, &[&sk_tok], &fake_home);
    assert!(!report.contains("early-before-64k-cutoff"), "64 KiB tail cap enforced");
    assert!(
        !report.contains("Secret user screen summary"),
        "done task summary stripped"
    );
    assert!(report.contains("task 5 done"), "{report}");
    assert!(!report.contains("alice@example.com"), "email scrubbed");
    assert!(!report.contains(&sk_tok), "key scrubbed");
    let _ = fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ 8. InputReadiness & readiness.json v1

#[test]
fn readiness_v1_schema_and_blocking_rules() {
    assert!(frames_seen(Some(100.0), 104.5));
    assert!(!frames_seen(Some(100.0), 106.0));
    assert!(!frames_seen(None, 100.0));

    let p_frames_override = Permissions::new(false, true, MicrophoneGrant::NotAsked).with_frames_seen(true);
    assert!(p_frames_override.screen_recording_works());
    assert!(InputReadiness::blocking(&p_frames_override, InputKind::Typed).is_none());

    let p_mic_denied = Permissions::new(true, true, MicrophoneGrant::Denied);
    assert!(InputReadiness::blocking(&p_mic_denied, InputKind::Typed).is_none());
    assert_eq!(
        InputReadiness::blocking(&p_mic_denied, InputKind::Spoken).unwrap().id,
        "microphone"
    );

    let dir = temp_dir("readiness");
    let path = dir.join("readiness.json");
    let status = ReadinessStatus::new(
        1_765_963_824.0,
        r"C:\Program Files\Freefall\bin\Freefall.exe",
        p_mic_denied,
        "OpenAI",
        "missing",
        Some("Ctrl+Space is held by Windows".into()),
    );
    assert_eq!(status.version, READINESS_SCHEMA_VERSION);
    assert_eq!(status.problems, vec!["microphone", "model-key", "talk-shortcut"]);
    status.write_to(&path).unwrap();

    // Verify exact snake_case JSON schema required by `src/freefall/app_status.py`.
    let raw = fs::read_to_string(&path).unwrap();
    let v = JsonValue::parse(&raw).unwrap();
    assert_eq!(v.get("version").unwrap().as_i64(), Some(1));
    assert!(v.get("checked_at").unwrap().as_str().unwrap().ends_with('Z'));
    assert_eq!(v.get("screen_recording").unwrap().as_bool(), Some(true));
    assert_eq!(v.get("accessibility").unwrap().as_bool(), Some(true));
    assert_eq!(v.get("microphone").unwrap().as_str(), Some("denied"));
    assert_eq!(
        v.get("talk_shortcut_problem").unwrap().as_str(),
        Some("Ctrl+Space is held by Windows")
    );
    assert_eq!(
        v.get("app_path").unwrap().as_str(),
        Some(r"C:\Program Files\Freefall\bin\Freefall.exe")
    );
    assert_eq!(ReadinessStatus::read_from(&path), Some(status));
    let _ = fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ 9. UpdateCheck, SHA256SUMS, Authenticode & Rollback

#[test]
fn updater_semver_sha256sums_authenticode_and_two_failure_rollback() {
    assert!(SemVer::is_newer("0.3.1", "0.3.0"));
    assert!(SemVer::is_newer("1.0.0", "0.9.9"));
    assert!(!SemVer::is_newer("0.3.0", "0.3.0"));
    assert!(!SemVer::is_newer("0.2.9", "0.3.0"));
    assert!(!SemVer::is_newer("v0.4.0", "0.3.0"));
    assert!(!SemVer::is_newer("0.04.0", "0.3.0"));

    // Daily check is opt-in (off by default); 24h cadence when enabled.
    assert!(!UpdateCheck::should_check(UpdateTrigger::Daily, false, None, 100_000.0));
    assert!(UpdateCheck::should_check(UpdateTrigger::Daily, true, None, 100_000.0));
    assert!(!UpdateCheck::should_check(
        UpdateTrigger::Daily,
        true,
        Some(100_000.0),
        100_000.0 + 3600.0
    ));
    assert!(UpdateCheck::should_check(
        UpdateTrigger::Daily,
        true,
        Some(100_000.0),
        100_000.0 + 86_400.0
    ));
    assert!(UpdateCheck::should_check(
        UpdateTrigger::User,
        false,
        Some(100_000.0),
        100_001.0
    ));
    assert_eq!(UpdateCheck::install_gate(false), InstallGate::Ready);
    assert!(matches!(UpdateCheck::install_gate(true), InstallGate::WaitForTask(_)));

    // Parse update check/download JSON.
    let digest = sha256_hex(b"installer-payload");
    let avail_json = format!(
        r#"{{"status":"available","current":"0.3.0","version":"0.4.0","tag":"v0.4.0","asset":{{"name":"Freefall-0.4.0-x64.msi","size":17,"sha256":"{digest}","publisher":"CN=Freefall Inc"}}}}"#
    );
    let outcome = UpdateCheck::parse(avail_json.as_bytes(), "0.3.0");
    assert!(matches!(outcome, UpdateOutcome::Available(ref o) if o.version == "0.4.0"));
    assert_eq!(
        UpdateCheck::next_action(&outcome, UpdateTrigger::User),
        UpdateNext::AskToDownload
    );
    assert_eq!(
        UpdateCheck::next_action(&outcome, UpdateTrigger::Daily),
        UpdateNext::NotifyOnly
    );
    // Downgrade refused!
    assert!(matches!(
        UpdateCheck::parse(avail_json.as_bytes(), "0.5.0"),
        UpdateOutcome::Failed { .. }
    ));
    assert_eq!(
        UpdateCheck::parse_progress(r#"{"progress":50,"total":100}"#),
        Some((50, 100))
    );

    // Strict SHA256SUMS verification.
    let sums = format!("{digest}  Freefall-0.4.0-x64.msi\n");
    assert!(parse_sha256_sums(&sums).is_ok());
    assert!(verify_sha256_sums_bytes(&sums, "Freefall-0.4.0-x64.msi", b"installer-payload").is_ok());
    assert!(verify_sha256_sums_bytes(&sums, "Freefall-0.4.0-x64.msi", b"tampered").is_err());
    assert!(parse_sha256_sums(&format!("{digest}  ../evil.msi\n")).is_err());

    let dir = temp_dir("update");
    let msi_path = dir.join("Freefall-0.4.0-x64.msi");
    fs::write(&msi_path, b"installer-payload").unwrap();
    assert_eq!(sha256_file(&msi_path).unwrap(), digest);
    assert!(verify_file_sha256(&msi_path, &digest).is_ok());

    // Authenticode publisher trust rules.
    let signed_ok = AuthenticodeSignature {
        valid: true,
        publisher: Some("CN=Freefall Inc".into()),
        self_signed: false,
    };
    let signed_other = AuthenticodeSignature {
        valid: true,
        publisher: Some("CN=Other Corp".into()),
        self_signed: false,
    };
    assert_eq!(
        trust_windows_installer(&signed_ok, &signed_ok, Some("CN=Freefall Inc")),
        SignatureTrust::Accept { note: None }
    );
    assert!(matches!(
        trust_windows_installer(&signed_ok, &signed_other, Some("CN=Freefall Inc")),
        SignatureTrust::Refuse(_)
    ));
    assert!(matches!(
        trust_windows_installer(&signed_ok, &AuthenticodeSignature::unsigned(), None),
        SignatureTrust::Refuse(_)
    ));
    assert!(matches!(
        trust_windows_installer(
            &AuthenticodeSignature::unsigned(),
            &AuthenticodeSignature::unsigned(),
            None
        ),
        SignatureTrust::Accept { note: Some(_) }
    ));

    // update-state.json 2-failure rollback state machine.
    let prev_marker = dir.join("Freefall-previous.msi");
    fs::write(&prev_marker, b"prev").unwrap();
    let store = UpdateStateStore::new(dir.clone());
    let st = UpdateState::new(
        "0.3.0",
        "0.4.0",
        r"C:\Freefall\Freefall.exe",
        prev_marker.to_string_lossy(),
    );
    store.save(&st).unwrap();

    store.record_launch("0.4.0");
    assert_eq!(store.load().unwrap().launches, 1);
    assert_eq!(
        store.record_brain(false, "0.4.0"),
        UpdateHealth::Watching { failures: 1 }
    );
    assert_eq!(store.rollback_version(), None);
    assert_eq!(
        store.record_brain(false, "0.4.0"),
        UpdateHealth::OfferRollback { to: "0.3.0".into() }
    );
    assert_eq!(store.rollback_version().as_deref(), Some("0.3.0"));

    // Once healthy, resets failures and never triggers rollback.
    assert_eq!(store.record_brain(true, "0.4.0"), UpdateHealth::Confirmed);
    assert_eq!(store.load().unwrap().brain_failures, 0);
    assert_eq!(store.rollback_version(), None);
    assert_eq!(store.record_brain(false, "0.4.0"), UpdateHealth::Confirmed);
    let _ = fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ 10. MemoryStore & AnswerText

#[test]
fn memory_store_preference_filtering_and_answer_sanitization() {
    let dir = temp_dir("memory");
    let mut mem = MemoryStore::new(dir.clone());
    mem.record("Remember that I prefer dark mode", 100.0);
    mem.record("Open Notepad", 101.0);
    mem.record("My password is hunter2", 102.0); // dropped
    mem.record("Use key A1B2C3D4E5F6G7H8I9J0K1", 103.0); // long token word dropped

    assert_eq!(mem.contents.preferences.len(), 1);
    assert_eq!(mem.contents.preferences[0].text, "I prefer dark mode");
    assert!(!mem.context().contains("hunter2"));
    assert!(!mem.context().contains("A1B2C3D4E5F6G7H8I9J0K1"));
    assert!(mem.context().chars().count() <= MAX_MEMORY_CONTEXT_CHARS);

    let mut model_task = TaskUpdateInput::new("1", "active", "Always do X");
    model_task.origin = Some("model".into());
    assert!(!MemoryPolicy::remembers(&model_task, true, false));
    assert!(MemoryPolicy::remembers(
        &TaskUpdateInput::new("2", "active", "Hi"),
        true,
        false
    ));
    assert!(!MemoryPolicy::remembers(
        &TaskUpdateInput::new("3", "active", "Hi"),
        true,
        true
    ));

    let dirty = "Line 1\n\u{202E}Line\t2\u{200B}  \"quoted\"";
    assert_eq!(
        AnswerText::for_insert(dirty).as_deref(),
        Some("Line 1 Line 2 \"quoted\"")
    );
    assert_eq!(
        AnswerText::type_line(dirty).as_deref(),
        Some("type \"Line 1 Line 2 \\\"quoted\\\"\"")
    );
    assert_eq!(
        AnswerText::for_insert(&"a".repeat(WIRE_TYPE_CHARS + 100))
            .unwrap()
            .chars()
            .count(),
        WIRE_TYPE_CHARS
    );
    let _ = fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ 11. Central Observable AppState

struct FakeLoginService {
    on: std::sync::Mutex<bool>,
}

impl LoginItemService for FakeLoginService {
    fn is_enabled(&self) -> bool {
        *self.on.lock().unwrap()
    }
    fn enable(&self) -> Result<(), String> {
        *self.on.lock().unwrap() = true;
        Ok(())
    }
    fn disable(&self) -> Result<(), String> {
        *self.on.lock().unwrap() = false;
        Ok(())
    }
}

#[test]
fn app_state_persistence_disclosure_owner_proof_pending_requests_and_onboarding_resume() {
    let dir = temp_dir("appstate");
    let mut state = AppState::isolated(&dir);

    let notifications = Arc::new(AtomicUsize::new(0));
    let n_clone = notifications.clone();
    state.subscribe(move |_| {
        n_clone.fetch_add(1, Ordering::Relaxed);
    });

    // Fresh state starts on Demo (no keys saved) and persists onboarding resume step.
    assert_eq!(state.settings.provider, "Demo");
    state.set_onboarding_resume_step(Some("permissions".into()));
    state.set_countdown(99);
    assert_eq!(state.settings.countdown, 10, "countdown clamped to 1..=10");
    assert!(state.revision() >= 2 && notifications.load(Ordering::Relaxed) >= 2);

    // Save OpenRouter key -> switches off Demo, never writes secret into settings.json!
    let secret = format!("{}{}", "sk-or-v1-", "x".repeat(24));
    assert_eq!(
        state.save_api_key("OPENROUTER_API_KEY", &secret).unwrap(),
        SettingsChange::Nothing
    );
    assert_eq!(state.settings.provider, "OpenRouter");
    let settings_disk = fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(
        !settings_disk.contains(&secret),
        "API key must NEVER touch settings.json"
    );
    assert!(settings_disk.contains("permissions"), "onboarding resume persisted");

    // Live disclosure strings match macOS 1:1 ("OpenRouter (Google model)", "Shared with ... when you ask", "Screen → ...").
    state.choose_model("OpenRouter", Some("google/gemini-3.1-flash-lite"));
    assert_eq!(state.recipients(false), vec!["OpenRouter (Google model)"]);
    assert_eq!(
        state.menu_bar_title(),
        "Shared with OpenRouter (Google model) when you ask"
    );
    state.status = ConnectionStatus::Connected;
    state.label = BuddyState::Working;
    assert_eq!(state.menu_bar_title(), "Screen → OpenRouter (Google model)");
    assert_eq!(
        MenuBarActivity {
            label: BuddyState::Listening,
            microphone_open: false
        }
        .display_label(),
        BuddyState::Idle
    );

    // Owner token launch + HMAC handshake + disclosure gate + pending requests.
    state.status = ConnectionStatus::Off;
    state.label = BuddyState::Idle;
    let base_env = BTreeMap::from([
        ("OPENAI_API_KEY".into(), "leaked-env".into()),
        ("PATH".into(), "/usr/bin".into()),
    ]);
    let launch = state.prepare_brain_launch(&base_env).unwrap();
    assert!(state.has_owner_token());
    assert!(!launch.child_env.contains_key("OPENAI_API_KEY"));
    assert_eq!(
        launch.child_env.get("OPENROUTER_API_KEY").map(String::as_str),
        Some(secret.as_str())
    );
    assert_eq!(
        launch.child_env.get(APP_KEYS_ENV).map(String::as_str),
        Some("OPENROUTER_API_KEY")
    );
    assert_eq!(settings_change(true, false), SettingsChange::Restart);

    // Queue a request before disclosure is accepted.
    let ok_perms = Permissions::new(true, true, MicrophoneGrant::Allowed);
    assert_eq!(
        state.ask("Open settings", false, &ok_perms),
        AskOutcome::QueuedAndConnect
    );
    assert_eq!(state.pending_text.len(), 1);

    // Bad owner proof MUST fail closed.
    let (nonce, _app_proof) = state.client_owner_handshake().unwrap().unwrap();
    assert!(matches!(
        state.on_session_created(
            "sess1".into(),
            Some("openrouter:google/gemini-3.1-flash-lite".into()),
            Some("local".into()),
            Some("off".into()),
            Some(true),
            Some(&nonce),
            Some("0000badproof"),
        ),
        SessionCreatedOutcome::OwnerProofFailed(_)
    ));

    // Valid owner proof, but disclosure not yet accepted -> NeedsDisclosure (pending stays queued!).
    let good_brain_proof = owner::proof(&launch.owner_token, Role::Brain, &nonce);
    assert!(matches!(
        state.on_session_created(
            "sess1".into(),
            Some("openrouter:google/gemini-3.1-flash-lite".into()),
            Some("local".into()),
            Some("off".into()),
            Some(true),
            Some(&nonce),
            Some(&good_brain_proof),
        ),
        SessionCreatedOutcome::NeedsDisclosure(_)
    ));
    assert!(state.needs_disclosure);
    assert_eq!(
        state.pending_text.len(),
        1,
        "pending request kept while waiting for disclosure"
    );

    // Accept disclosure -> handshake succeeds and flushes pending request!
    state.accept_disclosure();
    assert!(state.disclosure_accepted());
    match state.on_session_created(
        "sess1".into(),
        Some("openrouter:google/gemini-3.1-flash-lite".into()),
        Some("local".into()),
        Some("off".into()),
        Some(true),
        Some(&nonce),
        Some(&good_brain_proof),
    ) {
        SessionCreatedOutcome::Ready { queued_requests, .. } => {
            assert_eq!(queued_requests.len(), 1);
            assert_eq!(queued_requests[0].text, "Open settings");
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // TaskBook + 6-clock updates persist cleanly via AppState.
    state.on_task_updated(&TaskUpdateInput::new("1", "active", "Open settings"), 5000.0);
    state.on_command_done("cmd_1", "click 50 60", true, "ax-press", Some(400.0));
    assert!(state.on_clock_report(&ClockReportInput {
        cmd_id: "cmd_1".into(),
        obs: Some(10.0),
        net: Some(5.0),
        inf: Some(200.0),
        line: Some(1.0),
        disp: Some(30.0),
        app: Some(10.0),
        fb: Some(20.0),
    }));
    assert_eq!(state.tasks[0].steps[0].total_ms(), 275.0);

    // Readiness & DiagnosticReport integration.
    let rs = state
        .record_readiness(r"C:\Program Files\Freefall\bin\Freefall.exe", ok_perms, 5001.0)
        .unwrap();
    assert_eq!(rs.model_key, "saved");
    let report = state.diagnostic_report("0.3.0", "Windows 11", "x64", ok_perms, None, "C:\\Users\\runneradmin");
    assert!(!report.contains(&secret));
    assert!(report.contains("Model: OpenRouter / google/gemini-3.1-flash-lite, key: saved"));

    // LaunchAtLogin wrapper.
    let mut login = LaunchAtLogin::new(Box::new(FakeLoginService {
        on: std::sync::Mutex::new(false),
    }));
    assert!(!login.is_on());
    assert!(login.set(true));
    assert!(login.is_on());
    assert!(login.set(false));
    assert!(!login.is_on());

    // DisclosureConsent unit invariants + reload check.
    let mut c = DisclosureConsent::default();
    assert!(!c.covers(&[]), "even local-only needs first acceptance");
    c.accept(&[]);
    assert!(c.covers(&[]));
    assert_eq!(
        Disclosure::menu_bar_title(CaptureMode::App, None, &["OpenAI".into()], true),
        "Private: no app picked"
    );
    assert_eq!(provider_named("unknown-vendor").name, "OpenRouter");

    // Reload from disk verifies settings + onboarding resume + history persisted!
    let reloaded = AppState::load(
        dir.join("settings.json"),
        dir.join("history.json"),
        dir.join("readiness.json"),
        dir.join(".freefall"),
        dir.clone(),
        state.creds.clone(),
        WindowsInputProbe::default(),
    );
    assert_eq!(reloaded.settings.provider, "OpenRouter");
    assert_eq!(reloaded.settings.onboarding_resume_step.as_deref(), Some("permissions"));
    assert_eq!(reloaded.tasks.len(), 1);
    assert_eq!(reloaded.tasks[0].steps[0].total_ms(), 275.0);
    let _ = fs::remove_dir_all(&dir);
}
