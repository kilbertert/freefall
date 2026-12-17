//! 1:1 macOS-to-Windows desktop execution, safety, masking, and CLI subcommand parity tests.

use std::cell::Cell;
use std::process::Command;

use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::Decision;
use freefall_windows::background::{
    AX_TYPE_SETTLE_TIMEOUT_MS, ClickWindowInput, OwnWindowRegistry, SelectAllTracker, TextFieldOps, TextRange,
    click_stack, is_select_all, off_target, off_target_report, replace_selection, verify_select_all,
};
use freefall_windows::frame::{
    Bgra, MAX_CLIPBOARD_PNG, MonitorInfo, PNG_MAGIC, bgra_to_dib, copy_picture, decode_base64_png, dpi_scale_at, fit,
    map_frame_to_screen, map_screen_to_frame, moved_display, select_display_for_point, select_display_for_windows,
    validate_clipboard_png,
};
use freefall_windows::hooks::{
    APP_ONLY_CHORD_REFUSED, MODIFIED_TYPE_REFUSED, PointerTolerance, SESSION_CHORD_REFUSED, ToleranceArbiter,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, modified_type_refused, mouse_at, refused_chord,
};
use freefall_windows::open_target::{
    AppEntry, AppSource, BoundTarget, KnownFolders, LinkError, OpenError, OpenPlan, OpenTarget, ShowWindow,
    extract_command_exe, is_bound_target_app, link_url, parse_lnk_target, plan_open, quote_win32_arg, resolve,
    resolve_app,
};
use freefall_windows::secure_mask::{
    FocusProbe, HoldReason, MaskScope, MaskVerdict, PageCheck, SCAN_MAX_NODES, SecureFieldMask, VisibleScan,
    anchor_intersects_secure_field, intersects_secure_field, scan_uia_password_rects,
};
use freefall_windows::subcommands::{self, ActArgs, DRAW_SHOT_NAMES, parse_subcommand, run_act_lines};
use freefall_windows::uia::{UiaElement, control};

fn sample_folders() -> KnownFolders {
    KnownFolders::from_profile(r"C:\Users\runneradmin", r"C:\Program Files", r"C:\Public")
}

fn sample_catalog() -> Vec<AppEntry> {
    vec![
        AppEntry {
            path: r"C:\Windows\System32\notepad.exe".into(),
            exe_stem: "notepad".into(),
            display_name: Some("Notepad".into()),
            app_id: None,
            reg_key: Some("notepad.exe".into()),
            source: AppSource::RunningProcess,
        },
        AppEntry {
            path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
            exe_stem: "chrome".into(),
            display_name: Some("Google Chrome".into()),
            app_id: Some("Chrome".into()),
            reg_key: Some("chrome.exe".into()),
            source: AppSource::RegistryAppPath,
        },
        AppEntry {
            path: r"C:\Program Files (x86)\Notepad++\notepad++.exe".into(),
            exe_stem: "notepad++".into(),
            display_name: Some("Notepad++".into()),
            app_id: None,
            reg_key: None,
            source: AppSource::ProgramFiles,
        },
        AppEntry {
            path: r"C:\Users\runneradmin\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            exe_stem: "Code".into(),
            display_name: Some("Visual Studio Code".into()),
            app_id: None,
            reg_key: None,
            source: AppSource::LocalAppDataPrograms,
        },
    ]
}

#[test]
fn open_target_enforces_url_scheme_bare_domain_folder_ranking_and_private_rules() {
    let folders = sample_folders();
    let catalog = sample_catalog();
    let dirs = [
        r"C:\Users\runneradmin",
        r"C:\Users\runneradmin\Desktop",
        r"C:\Users\runneradmin\Documents",
        r"C:\Users\runneradmin\Downloads",
        r"C:\Users\runneradmin\Pictures",
        r"C:\Users\runneradmin\Music",
        r"C:\Users\runneradmin\Videos",
        r"C:\Public",
        r"C:\Program Files",
    ];
    let is_dir = |p: &str| dirs.iter().any(|d| d.eq_ignore_ascii_case(p));

    // Spoken bare-domain promotion & trailing full-stop stripping.
    assert_eq!(
        resolve("Open Amazon.com.", &folders, &is_dir, &catalog).unwrap(),
        OpenTarget::Link {
            url: "https://Amazon.com".into(),
            browser: None,
        }
    );
    assert_eq!(
        resolve("Open Notepad.", &folders, &is_dir, &catalog).unwrap(),
        OpenTarget::App {
            path: r"C:\Windows\System32\notepad.exe".into(),
            display_name: Some("Notepad".into()),
        }
    );
    assert_eq!(
        resolve("Visual Studio Code", &folders, &is_dir, &catalog).unwrap(),
        OpenTarget::App {
            path: r"C:\Users\runneradmin\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            display_name: Some("Visual Studio Code".into()),
        }
    );

    // Win32 CommandLineToArgvW quoting must double trailing backslashes on root drive paths.
    assert_eq!(quote_win32_arg(r"C:\"), r#""C:\\""#);
    assert_eq!(quote_win32_arg(r"C:\Program Files\Demo"), r#""C:\Program Files\Demo""#);
    assert_eq!(quote_win32_arg(r#"a\"b"#), r#""a\\\"b""#);

    // Refused schemes NEVER fall through to app lookup, even if an app shares a name.
    let mut custom_catalog = catalog.clone();
    custom_catalog.push(AppEntry {
        path: r"C:\Tools\cmd.exe".into(),
        exe_stem: "cmd".into(),
        display_name: Some("cmd:calc".into()),
        app_id: None,
        reg_key: None,
        source: AppSource::ProgramFiles,
    });
    assert_eq!(
        resolve("cmd:calc", &folders, &is_dir, &custom_catalog),
        Err(OpenError::Link(LinkError::SchemeRefused))
    );
    assert_eq!(
        link_url("mailto:support@example.org?subject=Hi&body=Details")
            .unwrap()
            .as_deref(),
        Some("mailto:support@example.org?subject=Hi&body=Details")
    );
    assert_eq!(
        link_url("mailto:support@example.org?bcc=leak@example.org"),
        Err(LinkError::InvalidUrl)
    );
    assert_eq!(
        link_url("https://user:secret@example.com/private"),
        Err(LinkError::InvalidUrl)
    );
    assert_eq!(
        link_url(&format!("https://example.com/{}", "x".repeat(185))),
        Err(LinkError::InvalidUrl)
    );

    // Known folders and tilde/absolute plain folders resolve; arbitrary files/exes do not.
    assert_eq!(
        resolve("Downloads", &folders, &is_dir, &catalog).unwrap(),
        OpenTarget::Folder {
            path: r"C:\Users\runneradmin\Downloads".into(),
        }
    );
    assert_eq!(
        resolve("~/Videos", &folders, &is_dir, &catalog).unwrap(),
        OpenTarget::Folder {
            path: r"C:\Users\runneradmin\Videos".into(),
        }
    );
    assert_eq!(
        resolve(r"C:\Windows\System32\notepad.exe", &folders, &is_dir, &catalog),
        Err(OpenError::NotFound)
    );

    // Ambiguous app lookup at the same rank is refused; identity beats display name.
    let ambig = vec![
        AppEntry {
            path: r"C:\Program Files\One\one.exe".into(),
            exe_stem: "one".into(),
            display_name: Some("Editor".into()),
            app_id: None,
            reg_key: None,
            source: AppSource::StartMenuShortcut,
        },
        AppEntry {
            path: r"C:\Program Files\Two\two.exe".into(),
            exe_stem: "two".into(),
            display_name: Some("Editor".into()),
            app_id: None,
            reg_key: None,
            source: AppSource::ProgramFiles,
        },
    ];
    assert!(matches!(
        resolve_app("Editor", &ambig),
        Err(OpenError::Ambiguous { .. })
    ));

    // Private mode policy + Background SW_SHOWNOACTIVATE vs Drive SW_SHOWNORMAL vs DryRun.
    let bound_browser = BoundTarget {
        name: "chrome".into(),
        exe_path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
        app_id: Some("Chrome".into()),
        is_registered_browser: true,
    };
    let bound_editor = BoundTarget {
        name: "notepad".into(),
        exe_path: r"C:\Windows\System32\notepad.exe".into(),
        app_id: None,
        is_registered_browser: false,
    };
    assert_eq!(
        plan_open(
            "mailto:alice@example.com",
            Mode::Drive,
            Some(&bound_browser),
            &folders,
            &is_dir,
            &catalog
        ),
        Err(OpenError::OffTargetApp)
    );
    assert_eq!(
        plan_open(
            "Notepad",
            Mode::Drive,
            Some(&bound_browser),
            &folders,
            &is_dir,
            &catalog
        ),
        Err(OpenError::OffTargetApp)
    );
    assert_eq!(
        plan_open(
            "https://example.com",
            Mode::Drive,
            Some(&bound_editor),
            &folders,
            &is_dir,
            &catalog
        ),
        Err(OpenError::OffTargetApp)
    );
    assert_eq!(
        plan_open(
            "Amazon.com.",
            Mode::Background,
            Some(&bound_browser),
            &folders,
            &is_dir,
            &catalog
        )
        .unwrap(),
        OpenPlan::Launch {
            target: OpenTarget::Link {
                url: "https://Amazon.com".into(),
                browser: Some(bound_browser.exe_path.clone()),
            },
            kind: "url",
            show: ShowWindow::NoActivate,
        }
    );
    assert_eq!(
        plan_open("chrome", Mode::Drive, Some(&bound_browser), &folders, &is_dir, &catalog).unwrap(),
        OpenPlan::Launch {
            target: OpenTarget::App {
                path: bound_browser.exe_path.clone(),
                display_name: Some("Google Chrome".into()),
            },
            kind: "app",
            show: ShowWindow::Normal,
        }
    );
    assert_eq!(
        plan_open(
            "chrome",
            Mode::DryRun,
            Some(&bound_browser),
            &folders,
            &is_dir,
            &catalog
        )
        .unwrap(),
        OpenPlan::DryRun {
            target: OpenTarget::App {
                path: bound_browser.exe_path,
                display_name: Some("Google Chrome".into()),
            },
            kind: "app",
        }
    );
}

#[test]
fn secure_field_mask_blacks_out_passwords_before_downscale_and_holds_on_focus() {
    // 1. Visible password field in UIA tree -> painted black BEFORE downscale so zero secret
    //    pixels can bleed into the downscaled frame.
    let pw_node = UiaElement {
        control_type: control::EDIT,
        name: "Password".into(),
        is_password: true,
        is_enabled: true,
        rect: [40, 40, 40, 20],
        ..Default::default()
    };
    let root = UiaElement {
        control_type: control::WINDOW,
        rect: [0, 0, 200, 100],
        children: vec![pw_node],
        ..Default::default()
    };
    let scan = scan_uia_password_rects(&[root], SCAN_MAX_NODES);
    assert_eq!(scan.rects, vec![[40.0, 40.0, 40.0, 20.0]]);

    let mut mask = SecureFieldMask::new();
    let verdict = mask.evaluate(
        MaskScope::App { pid: 10 },
        1.0,
        FocusProbe::Safe,
        &mut |_| scan.clone(),
        &mut |_| PageCheck::Clean,
    );
    let MaskVerdict::Mask(rects) = verdict else {
        panic!("expected Mask verdict");
    };
    // Bright white pixels inside the password box on a 200x100 BGRA frame.
    let mut img = Bgra::black(200, 100);
    for y in 40..60 {
        for x in 40..80 {
            let i = (y * 200 + x) * 4;
            img.data[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    assert_eq!(
        SecureFieldMask::mask_bgra(&mut img, [0.0, 0.0, 200.0, 100.0], &rects),
        1
    );
    let fitted = fit(img, 100);
    assert_eq!((fitted.width, fitted.height), (100, 50));
    assert!(
        fitted
            .data
            .chunks_exact(4)
            .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0),
        "no password pixel may survive blackout + downscale"
    );

    // DrawBoard overlap check blocks drawings touching password rect (+4pt margin / 28x28 anchor).
    assert!(intersects_secure_field(
        mask.known_password_rects(),
        [37.0, 37.0, 4.0, 4.0]
    ));
    assert!(anchor_intersects_secure_field(mask.known_password_rects(), 30.0, 50.0));
    assert!(!intersects_secure_field(
        mask.known_password_rects(),
        [0.0, 0.0, 10.0, 10.0]
    ));

    // 2. Focus inside password field fails closed (holds frame completely).
    let hold = mask.evaluate(
        MaskScope::App { pid: 10 },
        2.0,
        FocusProbe::Password {
            rect: Some([40.0, 40.0, 40.0, 20.0]),
        },
        &mut |_| VisibleScan::default(),
        &mut |_| PageCheck::Clean,
    );
    assert_eq!(
        hold,
        MaskVerdict::Hold {
            reason: HoldReason::PasswordField,
            since: 2.0,
        }
    );
    assert_eq!(
        HoldReason::PasswordField.overlay_message(),
        "Paused: password field focused"
    );
}

#[test]
fn multi_monitor_mixed_dpi_and_clipboard_png_parity() {
    let monitors = [
        MonitorInfo {
            id: 1,
            primary: true,
            rect: [0.0, 0.0, 1920.0, 1080.0],
            dpi_x: 96,
            dpi_y: 96,
        },
        MonitorInfo {
            id: 2,
            primary: false,
            rect: [1920.0, 0.0, 3840.0, 2160.0],
            dpi_x: 192,
            dpi_y: 192,
        },
    ];
    // Window lives on monitor 2 (4K @ 200% DPI), never hardcoded to display 1.
    assert_eq!(
        select_display_for_windows(&monitors, &[[2200.0, 100.0, 1000.0, 800.0]]),
        Some(2)
    );
    assert_eq!(select_display_for_point(&monitors, 2500.0, 500.0), Some(2));
    assert_eq!(dpi_scale_at(&monitors, 2500.0, 500.0), 2.0);
    assert_eq!(moved_display(1, &monitors, &[[2100.0, 100.0, 900.0, 700.0]]), Some(2));
    let (gx, gy) = map_frame_to_screen(monitors[1].rect, [1920, 1080], 500, 250).unwrap();
    assert_eq!(
        map_screen_to_frame(monitors[1].rect, [1920, 1080], gx, gy),
        Some((500, 250))
    );

    // Clipboard PNG <= 12 MiB check, base64 decode, and CF_DIB conversion.
    let valid_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let png = decode_base64_png(valid_b64).unwrap();
    let hdr = validate_clipboard_png(&png).unwrap();
    assert_eq!((hdr.width, hdr.height), (1, 1));
    assert_eq!(copy_picture(Mode::Background, Some(&png), |_| Ok(())).via, "clipboard");
    assert_eq!(
        copy_picture(Mode::DryRun, Some(&png), |_| panic!("no write")).via,
        "dry-run"
    );
    assert!(!copy_picture(Mode::Guide, Some(&png), |_| Ok(())).ok);
    let mut too_big = vec![0u8; MAX_CLIPBOARD_PNG + 1];
    too_big[..8].copy_from_slice(&PNG_MAGIC);
    assert!(validate_clipboard_png(&too_big).is_err());
    // Trailing garbage after base64 padding is rejected strictly.
    assert!(decode_base64_png("iVBORw0KGgo=XXXX").is_err());
    let dib = bgra_to_dib(&Bgra::black(4, 3));
    assert_eq!(dib.len(), 40 + 4 * 3 * 4);
}

struct MockField {
    pid: u32,
    start: u64,
    hwnd: isize,
    value: String,
    pending_value: Option<String>,
    settle_polls: usize,
    poll_count: Cell<usize>,
    sel: Option<TextRange>,
    secure: bool,
}

impl TextFieldOps for MockField {
    fn is_secure(&self) -> bool {
        self.secure
    }
    fn is_editable(&self) -> bool {
        true
    }
    fn matches_focus(&self, pid: u32, start_time: u64, hwnd: isize) -> bool {
        self.pid == pid && self.start == start_time && self.hwnd == hwnd
    }
    fn read_value(&self) -> Option<String> {
        if let Some(pending) = &self.pending_value {
            let n = self.poll_count.get();
            self.poll_count.set(n + 1);
            if n < self.settle_polls {
                return Some(self.value.clone());
            }
            return Some(pending.clone());
        }
        Some(self.value.clone())
    }
    fn read_selection(&self) -> Option<TextRange> {
        self.sel
    }
    fn select_all(&mut self, len_utf16: usize) -> bool {
        self.sel = Some(TextRange {
            start: 0,
            len: len_utf16,
        });
        true
    }
    fn set_selected_text(&mut self, _text: &str) -> bool {
        false
    }
    fn set_value(&mut self, text: &str) -> bool {
        if self.settle_polls > 0 {
            self.pending_value = Some(text.to_string());
            self.poll_count.set(0);
        } else {
            self.value = text.to_string();
        }
        true
    }
}

#[test]
fn verified_select_all_token_click_stack_pointer_tolerance_and_chords() {
    let target = TargetBinding {
        pid: 77,
        start_time: 555,
    };
    assert!(is_select_all(&["ctrl".into(), "a".into()], true));
    let mut field = MockField {
        pid: 77,
        start: 555,
        hwnd: 900,
        value: "initial value".into(),
        pending_value: None,
        settle_polls: 2,
        poll_count: Cell::new(0),
        sel: None,
        secure: false,
    };
    let mut tracker = SelectAllTracker::new();
    let tok = verify_select_all(target, 900, &mut field).unwrap();
    tracker.arm(tok);
    // An intervening command consumes the one-shot token so a later type cannot reuse it.
    let consumed = tracker.take_for_next_command().unwrap();
    assert!(tracker.take_for_next_command().is_none());
    // Immediate replacement succeeds with ax-value and waits across async readback settle polls.
    let mut slept_ms = 0u64;
    let via = replace_selection(
        &consumed,
        "replaced",
        target,
        true,
        &mut field,
        AX_TYPE_SETTLE_TIMEOUT_MS,
        &mut |ms| slept_ms += ms,
    )
    .unwrap();
    assert_eq!(via, "ax-value");
    assert_eq!(slept_ms, 20);
    assert_eq!(field.pending_value.as_deref(), Some("replaced"));

    // Drive + Private z-order click_stack with OwnWindows & zero third-party leak.
    let mut reg = OwnWindowRegistry::new();
    reg.set_click_through(100, true);
    reg.set_taking_clicks("drawings", vec![[50.0, 50.0, 80.0, 30.0]]);
    let snap = reg.snapshot();
    let stack = click_stack(
        &[
            ClickWindowInput {
                hwnd: 100,
                pid: 9999,
                start_time: Some(1),
                rect: [0.0, 0.0, 1920.0, 1080.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("Freefall".into()),
            },
            ClickWindowInput {
                hwnd: 200,
                pid: 88,
                start_time: Some(888),
                rect: [200.0, 200.0, 150.0, 150.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("PrivateMessenger".into()),
            },
            ClickWindowInput {
                hwnd: 300,
                pid: 77,
                start_time: Some(555),
                rect: [10.0, 10.0, 500.0, 400.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("Notepad".into()),
            },
        ],
        target,
        9999,
        &snap,
    );
    let blocked = off_target(
        &[
            PlannedEvent::MouseMove { x: 250.0, y: 250.0 },
            PlannedEvent::MouseDown { button: Button::Left },
        ],
        &stack,
        (0.0, 0.0),
    )
    .unwrap();
    let report = off_target_report("Notepad", blocked.blocker.as_ref());
    assert_eq!(report.wire_error, "off_target_window: blocked by another app's window");
    assert!(!report.wire_error.contains("PrivateMessenger"));
    assert_eq!(report.local_note.as_deref(), Some("Blocked by PrivateMessenger"));

    // PointerTolerance Assistive ignores drift, interrupts on deliberate travel or click.
    let mut arb = ToleranceArbiter::new(PointerTolerance::Assistive, 1.0);
    assert_eq!(
        arb.observe(mouse_at(WM_MOUSEMOVE, 100.0, 100.0, 0, 1.0).unwrap(), true),
        Decision::Ignore
    );
    assert_eq!(
        arb.observe(mouse_at(WM_MOUSEMOVE, 105.0, 102.0, 0, 1.1).unwrap(), true),
        Decision::Ignore
    );
    assert_eq!(
        arb.observe(mouse_at(WM_MOUSEMOVE, 110.0, 104.0, 0, 1.2).unwrap(), true),
        Decision::Ignore
    );
    assert_eq!(
        arb.observe(mouse_at(WM_MOUSEMOVE, 160.0, 100.0, 0, 1.3).unwrap(), true),
        Decision::Interrupt
    );
    assert_eq!(
        arb.observe(mouse_at(WM_LBUTTONDOWN, 160.0, 100.0, 0, 1.4).unwrap(), true),
        Decision::Interrupt
    );

    // Chords & modified typing refusals.
    assert_eq!(
        refused_chord(&["ctrl", "alt", "del"], false),
        Some(SESSION_CHORD_REFUSED)
    );
    assert_eq!(refused_chord(&["win", "l"], false), Some(SESSION_CHORD_REFUSED));
    assert_eq!(refused_chord(&["alt", "tab"], true), Some(APP_ONLY_CHORD_REFUSED));
    assert_eq!(modified_type_refused(&["control"]), Some(MODIFIED_TYPE_REFUSED));
}

#[test]
fn freefall_windows_binary_runs_subcommands_and_keeps_legacy_flags() {
    let bin = env!("CARGO_BIN_EXE_freefall-windows");

    // 1. doctor --json
    let doc = Command::new(bin).args(["doctor", "--json"]).output().unwrap();
    assert_eq!(doc.status.code(), Some(0));
    let doc_out = String::from_utf8(doc.stdout).unwrap();
    assert!(doc_out.contains("\"screen_capture\""), "{doc_out}");
    assert!(doc_out.contains("\"displays\""), "{doc_out}");

    // 2. overlay-demo
    let demo = Command::new(bin)
        .args(["overlay-demo", "--state", "all", "--seconds", "1"])
        .output()
        .unwrap();
    assert_eq!(demo.status.code(), Some(0));
    let demo_out = String::from_utf8(demo.stdout).unwrap();
    assert!(demo_out.contains("label=Listening"), "{demo_out}");
    assert!(demo_out.contains("confirm id=demo"), "{demo_out}");

    // 3. draw-shots
    let tmp = std::env::temp_dir().join(format!("freefall-exec-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let shots = Command::new(bin)
        .args(["draw-shots", "--out", &tmp.to_string_lossy()])
        .output()
        .unwrap();
    assert_eq!(shots.status.code(), Some(0));
    let shot_lines: Vec<String> = String::from_utf8(shots.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(shot_lines.len(), DRAW_SHOT_NAMES.len());

    // 4. act --mode dry-run
    let act = Command::new(bin)
        .args([
            "act",
            "--mode",
            "dry-run",
            "click 100 200",
            "open \"https://example.com\"",
        ])
        .output()
        .unwrap();
    assert_eq!(act.status.code(), Some(0));
    let act_out = String::from_utf8(act.stdout).unwrap();
    assert!(act_out.contains("via=dry-run"), "{act_out}");
    assert!(act_out.contains("open=url"), "{act_out}");

    // 5. act refuses drive mode
    let act_drive = Command::new(bin)
        .args(["act", "--mode", "drive", "click 10 10"])
        .output()
        .unwrap();
    assert_eq!(act_drive.status.code(), Some(2));

    // 6. hit --json
    let hit = Command::new(bin)
        .args(["hit", "100", "200", "--json"])
        .output()
        .unwrap();
    assert_eq!(hit.status.code(), Some(0));
    assert!(String::from_utf8(hit.stdout).unwrap().contains("\"on_target\""));

    // 7. update check
    let upd = Command::new(bin).args(["update", "check"]).output().unwrap();
    assert_eq!(upd.status.code(), Some(0));
    assert!(String::from_utf8(upd.stdout).unwrap().contains("\"step\":\"check\""));

    // 8. Legacy flag backward compatibility: `--help` still prints legacy runner usage (exit 2)
    let legacy_help = Command::new(bin).args(["--help"]).output().unwrap();
    assert_eq!(legacy_help.status.code(), Some(2));
    let legacy_err = String::from_utf8(legacy_help.stderr).unwrap();
    assert!(legacy_err.contains("--fake"), "{legacy_err}");
    assert!(subcommands::KNOWN_SUBCOMMANDS.len() >= 11);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn review_44_extract_command_exe_bound_spoofing_authority_and_lnk_bounds() {
    // 1. Unquoted Program Files command lines (with and without args) never truncate at spaces.
    assert_eq!(
        extract_command_exe(r"C:\Program Files\Mozilla Firefox\firefox.exe").as_deref(),
        Some(r"C:\Program Files\Mozilla Firefox\firefox.exe")
    );
    assert_eq!(
        extract_command_exe(r#"C:\Program Files (x86)\App\app.exe -- "%1""#).as_deref(),
        Some(r"C:\Program Files (x86)\App\app.exe")
    );
    assert_eq!(
        extract_command_exe(r"C:\Program Files\My.Exe.Tools\real.EXE /open").as_deref(),
        Some(r"C:\Program Files\My.Exe.Tools\real.EXE")
    );
    assert_eq!(
        extract_command_exe(r#""C:\Program Files\Google\Chrome\Application\chrome.exe" -- "%1""#).as_deref(),
        Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe")
    );

    // 2. Private-mode exe-path spoofing is refused when bound.exe_path is known.
    let bound_notepad = BoundTarget {
        name: "Notepad".into(),
        exe_path: r"C:\Windows\System32\notepad.exe".into(),
        app_id: None,
        is_registered_browser: false,
    };
    assert!(is_bound_target_app(r"c:/windows/system32/NOTEPAD.EXE", &bound_notepad));
    assert!(!is_bound_target_app(r"C:\Temp\notepad.exe", &bound_notepad));
    let spoof_catalog = vec![AppEntry {
        path: r"C:\Temp\notepad.exe".into(),
        exe_stem: "notepad".into(),
        display_name: Some("Notepad".into()),
        app_id: None,
        reg_key: None,
        source: AppSource::LocalAppDataPrograms,
    }];
    let folders = sample_folders();
    assert_eq!(
        plan_open(
            "Notepad",
            Mode::Background,
            Some(&bound_notepad),
            &folders,
            &|_| false,
            &spoof_catalog,
        ),
        Err(OpenError::OffTargetApp)
    );
    // Stem fallback applies ONLY when bound.exe_path is empty.
    let bound_name_only = BoundTarget {
        name: "Notepad".into(),
        exe_path: String::new(),
        app_id: None,
        is_registered_browser: false,
    };
    assert!(is_bound_target_app(
        r"C:\Windows\System32\notepad.exe",
        &bound_name_only
    ));

    // 3. Non-bracketed `:` and dot-only hosts are rejected by link_url; bracketed IPv6 works.
    for bad in [
        "https://example.com:80:443",
        "https://a:b:8080/x",
        "https://.",
        "https://..",
        "https://...",
        "https://.example.com",
        "https://example..com",
    ] {
        assert!(
            matches!(link_url(bad), Err(LinkError::InvalidUrl)),
            "should reject {bad}"
        );
    }
    assert_eq!(
        link_url("https://[::1]:8080/ok").unwrap().as_deref(),
        Some("https://[::1]:8080/ok")
    );

    // 4. LNK parser rejects info_size < 28 and handles ExtraData u32::MAX without overflow.
    let mut bad_info = vec![0u8; 76 + 32];
    bad_info[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
    bad_info[4..20].copy_from_slice(&[
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ]);
    bad_info[20..24].copy_from_slice(&0x02u32.to_le_bytes()); // HasLinkInfo
    bad_info[76..80].copy_from_slice(&12u32.to_le_bytes()); // info_size = 12 < 28
    assert_eq!(parse_lnk_target(&bad_info), None);

    let mut overflow_extra = vec![0u8; 76 + 8];
    overflow_extra[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
    overflow_extra[4..20].copy_from_slice(&[
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ]);
    overflow_extra[76..80].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(parse_lnk_target(&overflow_extra), None);
}

#[test]
fn review_44_act_private_open_confinement_hold_chords_and_finite_cli_floats() {
    let folders = sample_folders();
    let catalog = sample_catalog();
    let is_dir = |p: &str| p.eq_ignore_ascii_case(r"C:\Users\runneradmin\Downloads");

    // 1. Private-mode `act --mode background --app Notepad` confines `open` to Notepad only.
    let mut launched: Vec<String> = Vec::new();
    let act_args = ActArgs {
        mode: Mode::Background,
        app: Some("Notepad".into()),
        prefer_ax: true,
        width: 1920,
        height: 1080,
        lines: vec![
            r#"open "Chrome""#.into(),
            r#"open "Downloads""#.into(),
            r#"open "mailto:user@example.com""#.into(),
            r#"open "https://example.com""#.into(),
            r#"open "Notepad""#.into(),
        ],
    };
    let (lines, ok) = run_act_lines(&act_args, &folders, &is_dir, &catalog, |a| {
        launched.push(format!("{:?}", a.target));
        Ok(Some("Notepad".into()))
    });
    assert!(!ok);
    let joined = lines.join("\n");
    assert!(lines[1].contains("off_target_app"), "{joined}");
    assert!(lines[2].contains("off_target_app"), "{joined}");
    assert!(lines[3].contains("off_target_app"), "{joined}");
    assert!(lines[4].contains("off_target_app"), "{joined}");
    assert!(lines[5].contains("ok"), "{joined}");
    assert_eq!(launched.len(), 1);

    // 2. `Line::Hold` checks refused_chord for both incremental session chords and bare app-only keys.
    let hold_session = ActArgs {
        mode: Mode::Background,
        app: Some("Notepad".into()),
        prefer_ax: true,
        width: 1920,
        height: 1080,
        lines: vec!["hold ctrl".into(), "hold alt".into(), "hold delete".into()],
    };
    let (h_lines, h_ok) = run_act_lines(&hold_session, &folders, &is_dir, &catalog, |_| Ok(None));
    assert!(!h_ok);
    assert!(h_lines.iter().any(|l| l.contains(SESSION_CHORD_REFUSED)), "{h_lines:?}");

    let hold_win = ActArgs {
        mode: Mode::Background,
        app: Some("Notepad".into()),
        prefer_ax: true,
        width: 1920,
        height: 1080,
        lines: vec!["hold win".into()],
    };
    let (w_lines, w_ok) = run_act_lines(&hold_win, &folders, &is_dir, &catalog, |_| Ok(None));
    assert!(!w_ok);
    assert!(
        w_lines.iter().any(|l| l.contains(APP_ONLY_CHORD_REFUSED)),
        "{w_lines:?}"
    );

    // 3. Non-finite / out-of-range float CLI options are rejected across all subcommands.
    let sv = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    for bad_argv in [
        sv(&["connect", "--fps", "NaN"]),
        sv(&["connect", "--fps", "inf"]),
        sv(&["connect", "--fps", "0"]),
        sv(&["connect", "--fps", "-2"]),
        sv(&["connect", "--seconds", "NaN"]),
        sv(&["connect", "--seconds", "inf"]),
        sv(&["connect", "--seconds", "-1"]),
        sv(&["ax", "--at", "NaN 10"]),
        sv(&["ax", "--at", "10 inf"]),
        sv(&["hit", "NaN", "10"]),
        sv(&["hit", "10", "-inf"]),
        sv(&["overlay-demo", "--seconds", "NaN"]),
        sv(&["overlay-demo", "--seconds", "inf"]),
        sv(&["overlay-demo", "--seconds", "-0.5"]),
    ] {
        assert!(
            parse_subcommand(&bad_argv).is_err(),
            "expected parse error for {bad_argv:?}"
        );
    }
}
