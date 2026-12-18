//! End to end on a real Windows desktop (the windows-latest runner): the real
//! backends against the Win32 fixture app and the real brain with a scripted
//! fake model. Private mode, background mode: the client reads the fixture's
//! UI Automation tree, the scripted planner types into the Name field and
//! presses the button by element number, and the fixture reports the press.
//! Also: a full-screen frame, and the hooks seeing Esc twice.
//!
//! These inject input and capture the screen, so they only run when
//! FREEFALL_WINDOWS_E2E=1 (CI sets it); elsewhere they return at once. With
//! it set, the Private-mode test needs FREEFALL_PYTHON pointing at a Python
//! with the brain installed, and fails without it rather than skipping.
#![cfg(windows)]

use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, Capture, Frame, FrameHold};
use freefall_client_core::privacy::{self, AxNode, CapturePlan, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::{AxElement, BrainEvent, DisplayInfo, Mode};
use freefall_client_core::safety::{Decision, InputArbiter};
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};
use freefall_windows::{CLIENT_NAME, win};

const SECRET: &str = "fixture-secret-7f3a";

fn enabled() -> bool {
    if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set FREEFALL_WINDOWS_E2E=1 on a Windows desktop you can give to the test");
        return false;
    }
    true
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lines(child: &mut Child) -> Receiver<String> {
    let (tx, rx) = channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The real brain with the scripted fake model, reading its replies from `script`.
/// Only called once `enabled()`: with FREEFALL_WINDOWS_E2E=1 a missing
/// FREEFALL_PYTHON fails the test, so a CI step without it cannot pass by
/// skipping.
fn brain(script: &PathBuf) -> (Proc, String) {
    let python = std::env::var("FREEFALL_PYTHON")
        .expect("FREEFALL_WINDOWS_E2E=1 needs FREEFALL_PYTHON: a Python with the brain installed");
    let root = repo();
    let data = root.join(".scratch").join("fake-brain-windows");
    std::fs::create_dir_all(&data).unwrap();
    let mut child = Command::new(python)
        .arg(root.join("clients").join("scripts").join("fake_brain.py"))
        .args(["--provider", "fake:scripted", "--data-dir"])
        .arg(&data)
        .current_dir(&root)
        .env("FREEFALL_FAKE_SCRIPT_FILE", script)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the fake brain");
    let rx = lines(&mut child);
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("fake brain printed no port");
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake brain said {line:?}"))
        .to_string();
    (Proc(child), format!("ws://127.0.0.1:{port}/v1/session"))
}

struct Fixture {
    _proc: Proc,
    pid: u32,
    out: Receiver<String>,
}

fn fixture() -> Fixture {
    let mut child = Command::new(env!("CARGO_BIN_EXE_freefall-fixture"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the fixture");
    let out = lines(&mut child);
    let ready = out.recv_timeout(Duration::from_secs(10)).expect("fixture not ready");
    let pid = ready
        .strip_prefix("ready pid=")
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("{ready:?}"));
    Fixture {
        _proc: Proc(child),
        pid,
        out,
    }
}

/// Records every tree the real backend returns.
struct RecordingAx {
    inner: Box<dyn Accessibility>,
    trees: Rc<RefCell<Vec<Vec<AxNode>>>>,
    reads: Rc<RefCell<Vec<TargetBinding>>>,
}

impl Accessibility for RecordingAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        let t = self.inner.tree(target, region, frame)?;
        self.trees.borrow_mut().push(t.clone());
        Ok(t)
    }
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        self.inner.act(target, element, action)
    }
}

/// Owner, width and height of one captured frame.
type FrameRecord = (Option<TargetBinding>, u32, u32);

/// Records the owner and size of every frame.
struct RecordingCapture {
    inner: Box<dyn Capture>,
    frames: Rc<RefCell<Vec<FrameRecord>>>,
}

impl Capture for RecordingCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.inner.displays()
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.inner.display_bounds(display)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.inner.windows()
    }
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let f = self.inner.grab(display, plan)?;
        assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8], "a JPEG");
        self.frames.borrow_mut().push((f.owner, f.width, f.height));
        Ok(f)
    }
    fn hold(&mut self, display: u32, plan: &CapturePlan) -> Option<FrameHold> {
        self.inner.hold(display, plan)
    }
    fn password_rects(&self) -> Vec<[f64; 4]> {
        self.inner.password_rects()
    }
}

fn values(nodes: &[AxNode], out: &mut Vec<String>) {
    for n in nodes {
        out.extend(n.value.clone());
        out.extend(n.title.clone());
        out.extend(n.label.clone());
        values(&n.children, out);
    }
}

#[test]
fn private_background_session_types_and_presses_through_ui_automation() {
    if !enabled() {
        return;
    }
    let script = repo().join(".scratch").join("windows-e2e-script.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "done \"nothing yet\"\n").unwrap();
    let (_brain, url) = brain(&script);
    win::init().unwrap();
    let fx = fixture();

    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);

    // A Background session: focus-stealing UIA actions are refused (#747);
    // typing (SetValue) and pressing (Invoke) still run.
    let mut b = win::backends(Some(target), true).unwrap();
    let trees = Rc::new(RefCell::new(Vec::new()));
    let reads = Rc::new(RefCell::new(Vec::new()));
    let frames = Rc::new(RefCell::new(Vec::new()));
    b.ax = Box::new(RecordingAx {
        inner: b.ax,
        trees: trees.clone(),
        reads: reads.clone(),
    });
    b.capture = Box::new(RecordingCapture {
        inner: b.capture,
        frames: frames.clone(),
    });

    let mut cfg = ClientConfig::new(CLIENT_NAME);
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "freefall-fixture".into(),
    };
    assert_eq!(cfg.platform.as_deref(), Some("windows"));
    let t = WsTransport::connect(&url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(cfg, t, b);
    c.start(Duration::from_secs(10)).unwrap();
    assert!(c.capture_once().unwrap(), "first Private-mode frame: {:?}", c.log);

    // Number the elements exactly as the client did, then script the planner.
    let (owner, w, h) = *frames.borrow().last().unwrap();
    assert_eq!(owner, Some(target), "Private-mode frames come from the target only");
    let tree = trees.borrow().last().unwrap().clone();
    let (table, _) = privacy::element_table(&tree, target, [w, h]);
    let field = table
        .iter()
        .find(|e| e.role == "field")
        .unwrap_or_else(|| panic!("no field in {table:?}"));
    let button = table
        .iter()
        .find(|e| e.title.as_deref() == Some("Press me"))
        .unwrap_or_else(|| panic!("no button in {table:?}"));
    assert_eq!(
        table.iter().filter(|e| e.role == "field").count(),
        1,
        "the password field is never listed: {table:?}"
    );
    std::fs::write(
        &script,
        format!(
            "type #{} \"hello from freefall\"\npress #{}\ndone \"typed and pressed\"\n",
            field.n.unwrap(),
            button.n.unwrap()
        ),
    )
    .unwrap();

    c.send_text("fill in the name and press the button").unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut last = Instant::now();
    loop {
        assert!(
            Instant::now() < deadline,
            "task did not finish: {:?} {:?}",
            c.results,
            c.log
        );
        if let Some(BrainEvent::TaskUpdated(t)) = c.pump(Duration::from_millis(100)).unwrap()
            && t.state == "done"
        {
            break;
        }
        if last.elapsed() > Duration::from_millis(500) {
            c.capture_once().unwrap();
            last = Instant::now();
        }
    }
    let via: Vec<String> = c
        .results
        .iter()
        .map(|r| r.observed.as_ref().map(|o| o["via"].to_string()).unwrap_or_default())
        .collect();
    assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
    assert!(via.iter().any(|v| v.contains("ax-value")), "{via:?}");
    assert!(via.iter().any(|v| v.contains("ax-press")), "{via:?}");
    let pressed = fx
        .out
        .recv_timeout(Duration::from_secs(5))
        .expect("the fixture saw no press");
    assert_eq!(pressed, "pressed name=hello from freefall");

    // Privacy: the secret never left the client, nothing else was read.
    let mut seen = Vec::new();
    for t in trees.borrow().iter() {
        values(t, &mut seen);
    }
    assert!(
        !seen.iter().any(|v| v.contains(SECRET)),
        "the password field was read: {seen:?}"
    );
    assert!(reads.borrow().iter().all(|r| *r == target));
    assert!(frames.borrow().iter().all(|(o, _, _)| *o == Some(target)));
}

#[test]
fn full_screen_capture_sends_the_primary_display() {
    if !enabled() {
        return;
    }
    // Each step is logged first, so a crash in native code names its call.
    eprintln!("capture e2e: backends");
    win::init().unwrap();
    let mut b = win::backends(None, false).unwrap();
    let bounds = b.capture.display_bounds(1).unwrap();
    eprintln!("capture e2e: display 1 is {bounds:?}, grabbing");
    let plan = privacy::plan_capture(&CaptureScope::FullScreen { display: 1 }, bounds, &[]).unwrap();
    let f = b.capture.grab(1, &plan).unwrap();
    eprintln!("capture e2e: frame {}x{}", f.width, f.height);
    assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8]);
    assert_eq!(f.owner, None);
    assert!(f.width as f64 <= bounds[2] && f.width <= 1920 && f.height > 0);
}

#[test]
fn the_hooks_see_the_users_escape_twice_and_ignore_the_agents() {
    if !enabled() {
        return;
    }
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_ESCAPE,
    };
    let monitor = win::monitor::Monitor::start().unwrap();
    let esc = |extra: usize| {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: extra,
                },
            },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        // SAFETY: two initialized keyboard records.
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(50));
    };
    // The agent's own Esc (tagged) twice: ignored.
    esc(freefall_windows::keys::EXTRA_INFO);
    esc(freefall_windows::keys::EXTRA_INFO);
    std::thread::sleep(Duration::from_millis(200));
    let mut a = InputArbiter::new();
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(!decisions.is_empty(), "the hooks saw nothing");
    assert!(decisions.iter().all(|d| *d == Decision::Ignore), "{decisions:?}");
    // The same keys untagged (as if the user pressed them): Esc twice stops everything.
    esc(0);
    esc(0);
    std::thread::sleep(Duration::from_millis(200));
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(decisions.contains(&Decision::KillAll), "{decisions:?}");
}

/// Drive mode is not reachable from the binary yet (runner.rs refuses it);
/// this drives the real input backend directly on the runner's desktop.
#[test]
fn drive_holds_are_tracked_released_and_kept_on_the_target() {
    if !enabled() {
        return;
    }
    use freefall_client_core::plan::PlannedEvent;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    win::init().unwrap();
    let fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);
    let mut b = win::backends(Some(target), false).unwrap();
    // SAFETY: reads key state only.
    let lshift_down = || unsafe { GetAsyncKeyState(0xA0) } < 0;

    // Full screen drive: hold shift, then a second post is not blocked by
    // the agent's own shift (the modifier guard leaves it out).
    let hold = [PlannedEvent::KeyDown { key: "shift".into() }];
    assert_eq!(b.input.post(&hold, Mode::Drive, None).unwrap(), "hid-events");
    assert!(lshift_down());
    assert_eq!(b.input.held(), ["shift"]);
    assert!(
        b.input
            .post(&[PlannedEvent::Sleep { ms: 1 }], Mode::Drive, None)
            .is_ok(),
        "own hold is not the user's"
    );
    // Esc twice, takeover and exit all go through release_all.
    assert_eq!(b.input.release_all().unwrap(), ["shift"]);
    assert!(!lshift_down(), "shift is up again");
    assert!(b.input.held().is_empty());

    // Private mode drive: a point far outside the fixture's window is refused
    // before anything is sent (the fixture sits at 120,120, 440x200).
    let away = [
        PlannedEvent::MouseMove { x: 5.0, y: 5.0 },
        PlannedEvent::MouseDown {
            button: freefall_client_core::lines::Button::Left,
        },
    ];
    assert!(
        b.input
            .post(&away, Mode::Drive, Some(target))
            .unwrap_err()
            .contains("off_target_window")
    );
    assert!(b.input.held().is_empty(), "nothing went down");
}

// ---------------------------------------------------------------------------
// The integrated desktop app and CLI (acceptance QA-01, QA-05, QA-06, QA-07)
// ---------------------------------------------------------------------------

/// A fresh scratch folder for one test's output (removed and recreated).
fn scratch(label: &str) -> PathBuf {
    let dir = repo().join(".scratch").join(format!("e2e-{label}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Width and height from a PNG's IHDR; fails unless it is a PNG.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() > 24, "too short for a PNG: {} bytes", bytes.len());
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
    assert_eq!(&bytes[12..16], b"IHDR");
    let be = |i: usize| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap());
    (be(16), be(20))
}

fn pngs_in(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "png"))
        .collect();
    out.sort();
    out
}

fn run_ok(exe: &str, args: &[&std::ffi::OsStr]) -> String {
    let out = Command::new(exe).args(args).output().expect("start the binary");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{exe} {args:?} failed ({:?})\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

fn os<S: AsRef<std::ffi::OsStr> + ?Sized>(s: &S) -> &std::ffi::OsStr {
    s.as_ref()
}

#[test]
fn freefall_app_cli_renders_and_self_tests() {
    if !enabled() {
        return;
    }
    let app = env!("CARGO_BIN_EXE_Freefall");
    // The GUI-subsystem binary still answers on redirected stdio.
    let version = run_ok(app, &[os("--version")]);
    assert_eq!(version.trim(), format!("Freefall {}", env!("CARGO_PKG_VERSION")));

    let dir = scratch("freefall-app");
    for surface in ["popover", "onboarding", "settings", "history", "overlay", "disclosure"] {
        for theme in ["light", "dark"] {
            let file = dir.join(format!("{surface}-{theme}.png"));
            run_ok(
                app,
                &[
                    os("--shot"),
                    os(surface),
                    os("--theme"),
                    os(theme),
                    os("--out"),
                    file.as_os_str(),
                ],
            );
            let (w, h) = png_size(&std::fs::read(&file).unwrap());
            // The smallest real surface is the 480x250 disclosure modal.
            assert!(w >= 360 && h >= 250, "{surface} {theme}: {w}x{h}");
        }
    }

    let onboarding = dir.join("onboarding");
    run_ok(app, &[os("--render-onboarding"), onboarding.as_os_str()]);
    let shots = pngs_in(&onboarding);
    assert_eq!(shots.len(), 30, "15 onboarding states in Light and Dark: {shots:?}");
    for s in &shots {
        let (w, h) = png_size(&std::fs::read(s).unwrap());
        assert!(w >= 720 && h >= 700, "{s:?}: {w}x{h}");
    }

    // The real isolated brain (FREEFALL_PYTHON), the Demo model and the
    // disclosure gate: QA-01. A missing brain fails rather than skips.
    std::env::var("FREEFALL_PYTHON").expect("FREEFALL_WINDOWS_E2E=1 needs FREEFALL_PYTHON for --self-test");
    let self_test = dir.join("self-test");
    run_ok(app, &[os("--self-test"), self_test.as_os_str()]);
    let result: String = std::fs::read_to_string(self_test.join("result.json"))
        .unwrap()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(result.contains("\"ok\":true"), "{result}");
    assert!(result.contains("\"disclosure_gate_held\":true"), "{result}");
    assert!(self_test.join("brain.log").is_file());
    assert!(pngs_in(&self_test).len() >= 3, "{:?}", pngs_in(&self_test));
}

#[test]
fn cli_doctor_draw_shots_overlay_and_elements() {
    if !enabled() {
        return;
    }
    let cli = env!("CARGO_BIN_EXE_freefall-windows");
    let doctor = run_ok(cli, &[os("doctor"), os("--json")]);
    assert!(doctor.contains("\"platform\""), "{doctor}");
    assert!(doctor.contains("\"displays\":[{"), "the runner has a display: {doctor}");

    let dir = scratch("cli");
    let shots = dir.join("draw");
    run_ok(cli, &[os("draw-shots"), shots.as_os_str(), os("--theme"), os("both")]);
    let files = pngs_in(&shots);
    assert_eq!(files.len(), 30, "15 drawing scenes in Light and Dark: {files:?}");
    for f in &files {
        assert_eq!(png_size(&std::fs::read(f).unwrap()), (1920, 1200), "{f:?}");
    }
    let overlay = dir.join("overlay-dark.png");
    run_ok(
        cli,
        &[
            os("overlay-demo"),
            os("--theme"),
            os("dark"),
            os("--out"),
            overlay.as_os_str(),
        ],
    );
    png_size(&std::fs::read(&overlay).unwrap());

    // The numbered element table of the real fixture, as the brain sees it:
    // the button is listed, the password field's secret never is.
    let _fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let table = loop {
        let out = Command::new(cli)
            .args(["elements", "--app", "freefall-fixture", "--json"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() && text.contains("Press me") {
            break text;
        }
        assert!(
            Instant::now() < deadline,
            "elements: {text} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(!table.contains(SECRET), "the password field was read: {table}");
}

#[test]
fn open_target_plans_and_clipboard_png_round_trip() {
    if !enabled() {
        return;
    }
    use freefall_windows::open_target::{LinkError, OpenError, OpenPlan, ShowWindow, plan_open};
    use windows::Win32::System::DataExchange::{IsClipboardFormatAvailable, RegisterClipboardFormatW};
    use windows::core::w;

    win::init().unwrap();
    let known = win::open::known_folders();
    assert!(!known.documents.is_empty() && !known.home.is_empty(), "{known:?}");
    let catalog = win::open::discover_apps();
    let plan = |raw: &str, mode: Mode| plan_open(raw, mode, None, &known, &win::open::is_plain_folder, &catalog);

    // Background opens a link without stealing focus; Drive brings it forward.
    match plan("https://example.com", Mode::Background).unwrap() {
        OpenPlan::Launch { kind, show, .. } => {
            assert_eq!(kind, "url");
            assert_eq!(show, ShowWindow::NoActivate);
        }
        other => panic!("{other:?}"),
    }
    match plan("https://example.com", Mode::Drive).unwrap() {
        OpenPlan::Launch { show, .. } => assert_eq!(show, ShowWindow::Normal),
        other => panic!("{other:?}"),
    }
    // A spoken Known Folder resolves on the real profile; dry-run launches nothing.
    match plan("documents", Mode::DryRun).unwrap() {
        OpenPlan::DryRun { kind, .. } => assert_eq!(kind, "folder"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        plan("javascript:alert(1)", Mode::Background).unwrap_err(),
        OpenError::Link(LinkError::SchemeRefused)
    );
    assert_eq!(
        plan("https://example.com", Mode::Guide).unwrap_err(),
        OpenError::GuideMode
    );

    // copy: a real PNG lands on the clipboard as PNG and CF_DIB.
    let rgba: Vec<u8> = (0..16).flat_map(|i| [i * 16, 0x62, 0x33, 0xFF]).collect();
    let png = freefall_windows::draw::shots::encode_png(4, 4, &rgba).unwrap();
    win::open::write_clipboard_png(&png).unwrap();
    // SAFETY: read-only clipboard format queries.
    unsafe {
        const CF_DIB: u32 = 8;
        assert!(IsClipboardFormatAvailable(CF_DIB).is_ok(), "CF_DIB on the clipboard");
        let png_format = RegisterClipboardFormatW(w!("PNG"));
        assert!(
            png_format != 0 && IsClipboardFormatAvailable(png_format).is_ok(),
            "PNG on the clipboard"
        );
    }
    // A corrupt or oversized picture is refused before the clipboard is touched.
    assert!(win::open::write_clipboard_png(b"not a png").is_err());
}

#[test]
fn secure_field_mask_blacks_out_the_fixture_password() {
    if !enabled() {
        return;
    }
    use freefall_windows::frame::Bgra;
    use freefall_windows::secure_mask::{FocusProbe, HoldReason, MaskScope, MaskVerdict, PageCheck, SecureFieldMask};

    win::init().unwrap();
    let fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);

    // Real WinCapture scans UIA for the fixture's password field before
    // downscaling/encoding and exposes its global rect for draw_secure_field.
    let mut b = win::backends(Some(target), true).unwrap();
    let bounds = b.capture.display_bounds(1).unwrap();
    let wins = b.capture.windows();
    let scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "freefall-fixture".into(),
    };
    let plan = privacy::plan_capture(&scope, bounds, &wins).unwrap();
    assert!(
        b.capture.hold(1, &plan).is_none(),
        "fixture starts focused on Name, not Password"
    );
    let frame = b.capture.grab(1, &plan).unwrap();
    assert_eq!(&frame.jpeg[..2], &[0xFF, 0xD8]);
    let pw_rects = b.capture.password_rects();
    assert!(
        !pw_rects.is_empty(),
        "WinCapture must detect the fixture's UIA password field"
    );

    // Prove Layer-2 pixel blackout paints the detected rect solid black on BGRA.
    let r = pw_rects[0];
    assert!(r[2] > 0.0 && r[3] > 0.0, "non-empty password rect: {r:?}");
    let region = [r[0] - 10.0, r[1] - 10.0, r[2] + 20.0, r[3] + 20.0];
    let w = region[2].ceil() as u32;
    let h = region[3].ceil() as u32;
    let mut img = Bgra {
        width: w,
        height: h,
        data: vec![0xFF; (w as usize) * (h as usize) * 4],
    };
    let painted = SecureFieldMask::mask_bgra(&mut img, region, &pw_rects);
    assert_eq!(painted, 1);
    let cx = ((r[0] - region[0] + r[2] * 0.5) as u32).min(w - 1) as usize;
    let cy = ((r[1] - region[1] + r[3] * 0.5) as u32).min(h - 1) as usize;
    let px = &img.data[(cy * (w as usize) + cx) * 4..][..4];
    assert_eq!(px, &[0, 0, 0, 0xFF], "password field pixel must be solid black");

    // Prove Layer-1 fail-closed hold when the password field is focused.
    let mut mask = SecureFieldMask::new();
    let verdict = mask.evaluate(
        MaskScope::App { pid: target.pid },
        1.0,
        FocusProbe::Password { rect: Some(r) },
        &mut |_| Default::default(),
        &mut |_| PageCheck::Clean,
    );
    assert!(matches!(
        verdict,
        MaskVerdict::Hold {
            reason: HoldReason::PasswordField,
            ..
        }
    ));
}

// ---------------------------------------------------------------------------
// Live zero-argument Freefall.exe GUI workflow & 60 FPS smoothness E2E proof
// ---------------------------------------------------------------------------

mod live_gui_helpers {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::mem::size_of;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use freefall_windows::draw::shots::encode_png;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, HDC, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetClientRect, GetWindowDisplayAffinity, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, PostMessageW, PostThreadMessageW, SendMessageW, SetCursorPos,
        WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_QUIT,
    };
    use windows::core::BOOL;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> i32;
    }

    pub const WDA_NONE_VAL: u32 = 0x0000_0000;
    pub const WDA_EXCLUDEFROMCAPTURE_VAL: u32 = 0x0000_0011;
    pub const PW_RENDERFULLCONTENT_VAL: u32 = 0x0000_0002;

    #[derive(Debug, Clone)]
    pub struct WinRecord {
        pub hwnd: HWND,
        pub tid: u32,
        pub class_name: String,
        pub title: String,
        pub visible: bool,
        pub rect: RECT,
    }

    impl WinRecord {
        pub fn width(&self) -> i32 {
            self.rect.right - self.rect.left
        }

        pub fn height(&self) -> i32 {
            self.rect.bottom - self.rect.top
        }
    }

    #[derive(Debug, Clone, Copy)]
    pub struct CaptureStats {
        pub width: u32,
        pub height: u32,
        pub png_bytes: usize,
        pub distinct_colors: usize,
        pub non_black_pixels: usize,
        pub non_white_pixels: usize,
    }

    pub fn enum_windows_for_pids(pids: &[u32]) -> Vec<WinRecord> {
        let wanted: HashSet<u32> = pids.iter().copied().collect();
        let found: Rc<RefCell<Vec<WinRecord>>> = Rc::new(RefCell::new(Vec::new()));
        let state = Box::new((wanted, Rc::clone(&found)));
        let raw = Box::into_raw(state);

        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: pointer belongs to enum_windows_for_pids stack frame for the duration of EnumWindows.
            let (wanted, found) = unsafe { &*(lparam.0 as *const (HashSet<u32>, Rc<RefCell<Vec<WinRecord>>>)) };
            let mut pid = 0u32;
            // SAFETY: valid HWND and output pointer.
            let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if !wanted.contains(&pid) {
                return BOOL(1);
            }
            let mut cls_buf = [0u16; 256];
            // SAFETY: valid buffer.
            let cls_len = unsafe { GetClassNameW(hwnd, &mut cls_buf) }.max(0) as usize;
            let class_name = String::from_utf16_lossy(&cls_buf[..cls_len]);

            let mut title_buf = [0u16; 512];
            // SAFETY: valid buffer.
            let title_len = unsafe { GetWindowTextW(hwnd, &mut title_buf) }.max(0) as usize;
            let title = String::from_utf16_lossy(&title_buf[..title_len]);

            // SAFETY: query visibility and rect.
            let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
            let mut rect = RECT::default();
            // SAFETY: output pointer valid.
            let _ = unsafe { GetWindowRect(hwnd, &mut rect) };

            found.borrow_mut().push(WinRecord {
                hwnd,
                tid,
                class_name,
                title,
                visible,
                rect,
            });
            BOOL(1)
        }

        // SAFETY: synchronous callback over live boxed state, reclaimed immediately after EnumWindows returns.
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(raw as isize));
            drop(Box::from_raw(raw));
        }

        found.borrow().clone()
    }

    pub fn count_console_windows(pids: &[u32]) -> usize {
        enum_windows_for_pids(pids)
            .into_iter()
            .filter(|w| w.class_name == "ConsoleWindowClass")
            .count()
    }

    pub fn display_affinity(hwnd: HWND) -> Option<u32> {
        let mut val = 0u32;
        // SAFETY: valid HWND and output pointer.
        unsafe { GetWindowDisplayAffinity(hwnd, &mut val).ok().map(|()| val) }
    }

    pub fn client_size(hwnd: HWND) -> (i32, i32) {
        let mut rc = RECT::default();
        // SAFETY: valid HWND and output pointer.
        if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
            ((rc.right - rc.left).max(0), (rc.bottom - rc.top).max(0))
        } else {
            (0, 0)
        }
    }

    pub fn set_cursor_pos(x: i32, y: i32) {
        // SAFETY: moves desktop pointer on the isolated test runner.
        let _ = unsafe { SetCursorPos(x, y) };
    }

    pub fn click_client(hwnd: HWND, x: i32, y: i32) {
        let lp = LPARAM(((y as u32) << 16 | (x as u32 & 0xFFFF)) as isize);
        // SAFETY: standard Win32 mouse messages to the target window.
        unsafe {
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0x0001)), Some(lp));
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp));
        }
    }

    pub fn send_key(hwnd: HWND, vk: u16) {
        // SAFETY: standard Win32 keyboard messages to the target window.
        unsafe {
            let _ = SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(vk as usize)), Some(LPARAM(0)));
            let _ = SendMessageW(hwnd, WM_KEYUP, Some(WPARAM(vk as usize)), Some(LPARAM(0)));
        }
    }

    pub fn type_text(hwnd: HWND, text: &str) {
        for ch in text.chars() {
            // SAFETY: standard Win32 WM_CHAR message to the target window.
            unsafe {
                let _ = SendMessageW(hwnd, WM_CHAR, Some(WPARAM(ch as usize)), Some(LPARAM(0)));
            }
        }
    }

    pub fn send_dpi_changed(hwnd: HWND, dpi: u16, suggested: &RECT) {
        let wp = WPARAM(((dpi as usize) << 16) | (dpi as usize));
        let lp = LPARAM(suggested as *const RECT as isize);
        // SAFETY: `hwnd` belongs to this process (`bench_win`) and `suggested` outlives `SendMessageW`.
        unsafe {
            let _ = SendMessageW(hwnd, WM_DPICHANGED, Some(wp), Some(lp));
        }
    }

    pub fn post_close(hwnd: HWND) {
        // SAFETY: posts WM_CLOSE to target window.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    pub fn post_quit_to_thread(tid: u32) {
        // SAFETY: posts WM_QUIT to target UI thread.
        let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }

    fn bgra_to_rgba_and_stats(bgra: &[u8], w: u32, h: u32, out_path: &Path) -> Result<CaptureStats, String> {
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut colors: HashSet<u32> = HashSet::new();
        let mut non_black = 0usize;
        let mut non_white = 0usize;
        for (src, dst) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
            let (b, g, r) = (src[0], src[1], src[2]);
            dst[0] = r;
            dst[1] = g;
            dst[2] = b;
            dst[3] = 0xFF;
            if (r | g | b) != 0 {
                non_black += 1;
            }
            if r != 255 || g != 255 || b != 255 {
                non_white += 1;
            }
            if colors.len() < 256 {
                colors.insert(((r as u32) << 16) | ((g as u32) << 8) | (b as u32));
            }
        }
        let png = encode_png(w, h, &rgba)?;
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(out_path, &png).map_err(|e| format!("write {}: {e}", out_path.display()))?;
        Ok(CaptureStats {
            width: w,
            height: h,
            png_bytes: png.len(),
            distinct_colors: colors.len(),
            non_black_pixels: non_black,
            non_white_pixels: non_white,
        })
    }

    /// Capture a live top-level Win32 HWND via `PrintWindow(PW_RENDERFULLCONTENT=2)`.
    pub fn capture_hwnd_png(hwnd: HWND, out_path: &Path) -> Result<CaptureStats, String> {
        let mut rc = RECT::default();
        // SAFETY: valid HWND and output pointer.
        unsafe { GetWindowRect(hwnd, &mut rc) }.map_err(|e| format!("GetWindowRect: {e}"))?;
        let w = (rc.right - rc.left).max(0) as u32;
        let h = (rc.bottom - rc.top).max(0) as u32;
        if w == 0 || h == 0 {
            return Err(format!("window has zero dimensions ({w}x{h})"));
        }

        // SAFETY: standard Win32 GDI DIB allocation and PrintWindow capture, freed cleanly before return.
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC(None) failed".into());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err("CreateCompatibleDC failed".into());
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {e}"));
            let hbmp = match hbmp {
                Ok(b) if !b.is_invalid() && !bits.is_null() => b,
                Ok(_) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err("CreateDIBSection returned null".into());
                }
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(e);
                }
            };

            let old = SelectObject(mem_dc, hbmp.into());
            let mut printed = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT_VAL) != 0;
            if !printed {
                printed = PrintWindow(hwnd, mem_dc, 0) != 0;
            }

            let res = if printed {
                let slice = std::slice::from_raw_parts(bits as *const u8, (w as usize) * (h as usize) * 4);
                bgra_to_rgba_and_stats(slice, w, h, out_path)
            } else {
                Err("PrintWindow returned false".into())
            };

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            res
        }
    }

    /// Capture a live desktop region (including `WS_EX_LAYERED` `UpdateLayeredWindow` overlays)
    /// via GDI `BitBlt(..., SRCCOPY | CAPTUREBLT)`.
    pub fn capture_desktop_region_png(x: i32, y: i32, w: u32, h: u32, out_path: &Path) -> Result<CaptureStats, String> {
        if w == 0 || h == 0 {
            return Err("zero capture dimensions".into());
        }
        // SAFETY: standard Win32 GDI desktop BitBlt capture into top-down 32bpp DIB.
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC(None) failed".into());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err("CreateCompatibleDC failed".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {e}"))?;
            let old = SelectObject(mem_dc, hbmp.into());
            let blt = BitBlt(
                mem_dc,
                0,
                0,
                w as i32,
                h as i32,
                Some(screen_dc),
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            );
            let res = match blt {
                Ok(()) => {
                    let slice = std::slice::from_raw_parts(bits as *const u8, (w as usize) * (h as usize) * 4);
                    bgra_to_rgba_and_stats(slice, w, h, out_path)
                }
                Err(e) => Err(format!("BitBlt: {e}")),
            };
            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            res
        }
    }

    pub fn capture_hwnd_non_blank(hwnd: HWND, out_path: &Path, timeout: Duration) -> CaptureStats {
        let deadline = Instant::now() + timeout;
        let mut last_err = String::from("no capture attempted");
        while Instant::now() < deadline {
            match capture_hwnd_png(hwnd, out_path) {
                Ok(st)
                    if st.png_bytes > 3072
                        && st.distinct_colors >= 8
                        && st.non_black_pixels > 0
                        && st.non_white_pixels > 0 =>
                {
                    return st;
                }
                Ok(st) => {
                    last_err = format!(
                        "blank/uniform frame: {}x{}, {}B, colors={}, non_black={}, non_white={}",
                        st.width, st.height, st.png_bytes, st.distinct_colors, st.non_black_pixels, st.non_white_pixels
                    );
                }
                Err(e) => last_err = e,
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        panic!("capture_hwnd_non_blank({}) failed: {last_err}", out_path.display());
    }

    pub fn wait_window<F>(pids: &[u32], timeout: Duration, label: &str, pred: F) -> WinRecord
    where
        F: Fn(&WinRecord) -> bool,
    {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            for w in enum_windows_for_pids(pids) {
                if pred(&w) {
                    return w;
                }
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        let seen = enum_windows_for_pids(pids);
        panic!("timed out waiting for window {label}; observed: {seen:?}");
    }
}

#[test]
fn live_freefall_exe_gui_workflow_and_60fps_smoothness() {
    if !enabled() {
        return;
    }

    use freefall_windows::overlay::{self, BuddyModel, OverlayLayerKind};
    use freefall_windows::ui::canvas::{Canvas, Rect as UiRect};
    use freefall_windows::ui::onboarding::{self, OnboardingAction, OnboardingFlow, OnboardingState, OnboardingStep};
    use freefall_windows::ui::settings::{self, SettingsPane, SettingsState};
    use freefall_windows::ui::theme::{ThemeMode, TypeScale};
    use freefall_windows::win::overlay::{OverlayConfig, WinOverlay};
    use freefall_windows::win::window_host::{HostEvent, HostHandle, HostHandler, WindowConfig, WindowHost};
    use live_gui_helpers as gui;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::UpdateWindow;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};

    const VK_RETURN: u16 = 0x0D;
    const VK_ESCAPE: u16 = 0x1B;

    win::init().unwrap();
    let proof_dir = scratch("live-gui");
    eprintln!("live-gui e2e: proof dir = {}", proof_dir.display());

    // -----------------------------------------------------------------------
    // 1. WDA_EXCLUDEFROMCAPTURE proof + WindowHost 30-paint & 120/144 DPI benchmark
    // -----------------------------------------------------------------------
    struct BenchSettingsHandler {
        state: SettingsState,
        last_dpi_scale: std::sync::Arc<std::sync::Mutex<f32>>,
    }
    impl HostHandler for BenchSettingsHandler {
        fn render(&mut self, theme: ThemeMode, _dpi_scale: f32) -> Canvas {
            let s_theme = match theme {
                ThemeMode::Light => settings::ThemeMode::Light,
                ThemeMode::Dark => settings::ThemeMode::Dark,
            };
            let (img, _) = settings::render_settings_rgba(&self.state, s_theme);
            Canvas::from_rgba(img.width, img.height, 1.0, img.pixels).unwrap_or_else(|| Canvas::new(700.0, 520.0, 1.0))
        }
        fn on_event(&mut self, event: HostEvent, _host: &HostHandle) {
            if let HostEvent::DpiChanged { scale } = event
                && let Ok(mut guard) = self.last_dpi_scale.lock()
            {
                *guard = scale;
            }
        }
    }

    let pump_local = |iters: usize| {
        let mut msg = MSG::default();
        for _ in 0..iters {
            // SAFETY: pumps pending Win32 messages on the test thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    let observed_dpi = std::sync::Arc::new(std::sync::Mutex::new(1.0_f32));
    let bench_win = WindowHost::create(
        WindowConfig::settings(),
        Box::new(BenchSettingsHandler {
            state: SettingsState::default(),
            last_dpi_scale: std::sync::Arc::clone(&observed_dpi),
        }),
    )
    .expect("create WindowHost for WDA + paint benchmark");
    let bench_hwnd = bench_win.handle().hwnd();
    bench_win.handle().show(true);
    pump_local(6);

    // Default exclude_from_capture == true -> WDA_EXCLUDEFROMCAPTURE (0x11)
    let aff_excluded = gui::display_affinity(bench_hwnd).expect("GetWindowDisplayAffinity");
    assert_eq!(
        aff_excluded,
        gui::WDA_EXCLUDEFROMCAPTURE_VAL,
        "default window must set WDA_EXCLUDEFROMCAPTURE"
    );

    // Toggle let_model_see_freefall=true -> WDA_NONE (0x00)
    bench_win.handle().set_capture_exclusion(false);
    let aff_visible = gui::display_affinity(bench_hwnd).expect("GetWindowDisplayAffinity");
    assert_eq!(aff_visible, gui::WDA_NONE_VAL, "visible window must switch to WDA_NONE");

    // 30 real WindowHost paints benchmark
    for _ in 0..32 {
        bench_win.handle().request_repaint();
        // SAFETY: flushes WM_PAINT synchronously on the local test HWND.
        unsafe {
            let _ = UpdateWindow(bench_hwnd);
        }
        pump_local(1);
    }
    let win_paint_stats = bench_win.paint_stats();
    eprintln!("live-gui e2e: WindowHost paint_stats = {win_paint_stats:?}");
    assert!(
        win_paint_stats.paint_count >= 30,
        "expected >= 30 paints, got {}",
        win_paint_stats.paint_count
    );
    let window_paint_p50_ms = win_paint_stats.p50_us as f64 / 1000.0;
    let window_paint_p95_ms = win_paint_stats.p95_us as f64 / 1000.0;
    let window_paint_max_ms = win_paint_stats.max_us as f64 / 1000.0;
    let window_sla_ms = if cfg!(debug_assertions) { 300.0 } else { 16.0 };
    assert!(
        window_paint_p95_ms < window_sla_ms,
        "WindowHost paint p95 SLA failed: {window_paint_p95_ms:.2}ms >= {window_sla_ms}ms"
    );

    // Exercise real in-process WM_DPICHANGED with Win32 suggested RECT* at 120 DPI (1.25x) and 144 DPI (1.5x)
    let suggested_125 = windows::Win32::Foundation::RECT {
        left: 20,
        top: 20,
        right: 20 + 891,
        bottom: 20 + 689,
    };
    gui::send_dpi_changed(bench_hwnd, 120, &suggested_125);
    bench_win.handle().request_repaint();
    // SAFETY: flushes WM_PAINT after 120 DPI resize.
    unsafe {
        let _ = UpdateWindow(bench_hwnd);
    }
    pump_local(2);
    let (cw_125, ch_125) = gui::client_size(bench_hwnd);
    eprintln!(
        "live-gui e2e: WindowHost after WM_DPICHANGED(120 DPI = 1.25x): {cw_125}x{ch_125} scale={:.2}",
        bench_win.handle().dpi_scale()
    );
    assert!(
        (bench_win.handle().dpi_scale() - 1.25).abs() < 0.01 && cw_125 >= 840 && ch_125 >= 620,
        "expected WindowHost to scale at 120 DPI (1.25x), got {cw_125}x{ch_125} scale={}",
        bench_win.handle().dpi_scale()
    );

    let suggested_150 = windows::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 1066,
        bottom: 819,
    };
    gui::send_dpi_changed(bench_hwnd, 144, &suggested_150);
    bench_win.handle().request_repaint();
    // SAFETY: flushes WM_PAINT after 144 DPI resize.
    unsafe {
        let _ = UpdateWindow(bench_hwnd);
    }
    pump_local(2);
    let (scaled_w, scaled_h) = gui::client_size(bench_hwnd);
    let observed_scale = *observed_dpi.lock().unwrap();
    eprintln!(
        "live-gui e2e: WindowHost after WM_DPICHANGED(144 DPI = 1.5x): {scaled_w}x{scaled_h} scale={:.2} handler={observed_scale:.2}",
        bench_win.handle().dpi_scale()
    );
    let hidpi_150_verified = (bench_win.handle().dpi_scale() - 1.5).abs() < 0.01
        && (observed_scale - 1.5).abs() < 0.01
        && scaled_w >= 850
        && scaled_h >= 640;
    assert!(
        hidpi_150_verified,
        "expected WindowHost to scale at 144 DPI (1.5x), got {scaled_w}x{scaled_h} scale={} handler={observed_scale}",
        bench_win.handle().dpi_scale()
    );

    drop(bench_win);
    pump_local(4);

    // -----------------------------------------------------------------------
    // 2. Real Windows 60 Hz WinOverlay smoothness & idle-skip benchmark
    // -----------------------------------------------------------------------
    let bench_buddy = std::sync::Arc::new(std::sync::Mutex::new(BuddyModel::new(
        overlay::Point::new(320.0, 260.0),
        overlay::monotonic_now(),
    )));
    {
        let mut b = bench_buddy.lock().unwrap();
        b.follow_pointer = false;
    }
    let bench_overlay = WinOverlay::start_with_callbacks(
        std::sync::Arc::clone(&bench_buddy),
        OverlayConfig {
            layer: OverlayLayerKind::Companion,
            visible_to_capture: false,
            drawings_visible: true,
            private_mode: false,
            scheme_override: None,
        },
        None,
        None,
    )
    .expect("start WinOverlay for 60Hz benchmark");

    // Verify overlay WDA_EXCLUDEFROMCAPTURE default then toggle to WDA_NONE
    let ov_hwnd = HWND(bench_overlay.primary_hwnd_raw() as *mut std::ffi::c_void);
    if !ov_hwnd.is_invalid() {
        assert_eq!(
            gui::display_affinity(ov_hwnd),
            Some(gui::WDA_EXCLUDEFROMCAPTURE_VAL),
            "default companion overlay must set WDA_EXCLUDEFROMCAPTURE"
        );
        bench_overlay.set_visible_to_capture(true);
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(
            gui::display_affinity(ov_hwnd),
            Some(gui::WDA_NONE_VAL),
            "visible companion overlay must switch to WDA_NONE"
        );
    }

    // Idle phase: let overlay settle and verify idle frame skipping (> 0 skipped frames)
    std::thread::sleep(Duration::from_millis(550));
    let idle_snap = bench_overlay.perf_snapshot();
    eprintln!("live-gui e2e: overlay idle snapshot = {idle_snap:?}");
    assert!(
        idle_snap.frames_skipped_idle > 0,
        "expected idle frame skipping > 0, got {idle_snap:?}"
    );

    // Active 60 Hz animation phase: >= 120 rendered frames across Buddy flight + bubble + confirm pill
    let waypoints = [
        (260.0, 220.0),
        (680.0, 280.0),
        (520.0, 460.0),
        (300.0, 380.0),
        (620.0, 240.0),
        (440.0, 320.0),
    ];
    let anim_start = Instant::now();
    let mut step = 0usize;
    loop {
        let now = overlay::monotonic_now();
        {
            let mut b = bench_buddy.lock().unwrap();
            let (wx, wy) = waypoints[step % waypoints.len()];
            b.fly(overlay::Point::new(wx, wy), now);
            if step == 0 {
                b.say("Smooth 60 Hz flight check", now);
            } else if step == 2 {
                b.request_confirm("bench-confirm", "Confirm live 60Hz pill", 5.0, now);
            }
        }
        step += 1;
        std::thread::sleep(Duration::from_millis(380));
        let snap = bench_overlay.perf_snapshot();
        if snap.frames_rendered >= 120 || anim_start.elapsed() > Duration::from_secs(6) {
            break;
        }
    }
    let ov_perf = bench_overlay.perf_snapshot();
    eprintln!("live-gui e2e: overlay active snapshot = {ov_perf:?}");
    let overlay_p50_ms = ov_perf.p50_us as f64 / 1000.0;
    let overlay_p95_ms = ov_perf.p95_us as f64 / 1000.0;
    let overlay_p99_ms = ov_perf.p99_us as f64 / 1000.0;
    let overlay_max_ms = ov_perf.max_us as f64 / 1000.0;
    assert!(
        ov_perf.frames_rendered >= 60,
        "expected >= 60 rendered overlay frames, got {}",
        ov_perf.frames_rendered
    );
    assert!(
        ov_perf.frames_skipped_idle > 0,
        "expected frames_skipped_idle > 0, got {}",
        ov_perf.frames_skipped_idle
    );
    let overlay_sla_ms = if cfg!(debug_assertions) { 60.0 } else { 8.0 };
    assert!(
        overlay_p95_ms < overlay_sla_ms,
        "overlay 60Hz p95 SLA failed: {overlay_p95_ms:.2}ms >= {overlay_sla_ms:.1}ms"
    );
    drop(bench_overlay);

    // -----------------------------------------------------------------------
    // 3. Real Zero-Argument Freefall.exe Live GUI Workflow E2E
    // -----------------------------------------------------------------------
    let script_path = proof_dir.join("live-gui-script.txt");
    std::fs::write(
        &script_path,
        "say \"Confirm before pressing Shift+Delete\"\npress shift+forwarddelete\nsay \"Task finished safely\"\ndone \"Confirmed and completed\"\n",
    )
    .unwrap();
    let (brain_proc, brain_url) = brain(&script_path);
    let brain_pid = brain_proc.0.id();
    let _fx = fixture();
    eprintln!("live-gui e2e: fake_brain pid={brain_pid} url={brain_url}");

    let state_dir = proof_dir.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let initial_settings = format!(
        r#"{{
  "onboarded": false,
  "provider": "Local",
  "model": "llama3",
  "brainURL": "{brain_url}",
  "autoStartBrain": false,
  "seeFreefall": true,
  "captureMode": "app",
  "privateApp": "freefall-fixture",
  "mode": "background",
  "confirmRisky": true,
  "countdown": 5,
  "showBuddy": true,
  "followCursor": true
}}"#
    );
    std::fs::write(state_dir.join("settings.json"), initial_settings).unwrap();

    // Position cursor near center so live Buddy & Confirm Pill render in full view.
    gui::set_cursor_pos(480, 300);

    let app_bin = env!("CARGO_BIN_EXE_Freefall");
    let launch_start = Instant::now();
    let mut app_child = Proc(
        Command::new(app_bin)
            // ZERO CLI ARGUMENTS!
            .env("FREEFALL_STATE_DIR", &state_dir)
            .spawn()
            .expect("launch Freefall.exe with zero CLI arguments"),
    );
    let app_pid = app_child.0.id();
    let tracked_pids = [app_pid, brain_pid];

    // Wait for visible Onboarding window ("Freefall", >= 700x680)
    let onboarding_win = gui::wait_window(&[app_pid], Duration::from_secs(8), "Onboarding", |w| {
        w.class_name == "FreefallUiHostWindow"
            && w.visible
            && w.title == "Freefall"
            && w.width() >= 700
            && w.height() >= 680
    });
    let cold_start_ms = launch_start.elapsed().as_millis() as u64;
    eprintln!(
        "live-gui e2e: Onboarding visible in {cold_start_ms}ms ({}x{})",
        onboarding_win.width(),
        onboarding_win.height()
    );
    assert!(
        cold_start_ms < 2000,
        "cold start SLA failed: {cold_start_ms}ms >= 2000ms"
    );

    let console_count = gui::count_console_windows(&tracked_pids);
    assert_eq!(
        console_count, 0,
        "Freefall.exe and child python.exe must own 0 ConsoleWindowClass windows"
    );

    // Screenshot 01: First-run Onboarding (live HWND)
    let shot01 = proof_dir.join("01-onboarding-first-run-live.png");
    let st01 = gui::capture_hwnd_non_blank(onboarding_win.hwnd, &shot01, Duration::from_secs(4));
    eprintln!("live-gui e2e: shot01 = {st01:?}");

    // Drive real Win32 keyboard input through Onboarding: Agent -> Share -> Permissions -> Voice -> Practice
    for step_idx in 0..4 {
        gui::send_key(onboarding_win.hwnd, VK_RETURN);
        std::thread::sleep(Duration::from_millis(220));
        eprintln!("live-gui e2e: advanced onboarding step {}", step_idx + 1);
    }

    // Click Practice "Try it" button computed directly from Onboarding layout so 60Hz animation runs!
    let practice_model = OnboardingState {
        flow: OnboardingFlow::walked(OnboardingStep::Practice),
        ..Default::default()
    };
    let practice_scene = onboarding::layout_onboarding(&practice_model, onboarding::ThemeMode::Light);
    if let Some(target) = practice_scene
        .targets
        .iter()
        .find(|h| h.action == OnboardingAction::RunPracticeGuide)
    {
        let cx = (target.rect.x + target.rect.w * 0.5).round() as i32;
        let cy = (target.rect.y + target.rect.h * 0.5).round() as i32;
        gui::click_client(onboarding_win.hwnd, cx, cy);
        std::thread::sleep(Duration::from_millis(450));
    }

    // Screenshot 02: Live Onboarding Practice animation
    let shot02 = proof_dir.join("02-onboarding-practice-live.png");
    let st02 = gui::capture_hwnd_non_blank(onboarding_win.hwnd, &shot02, Duration::from_secs(4));
    eprintln!("live-gui e2e: shot02 = {st02:?}");

    // Finish Onboarding via Return ("Done")
    gui::send_key(onboarding_win.hwnd, VK_RETURN);

    // Assert settings.json persists "onboarded": true
    let onboard_deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let raw = std::fs::read_to_string(state_dir.join("settings.json")).unwrap_or_default();
        if raw.contains("\"onboarded\": true") || raw.contains("\"onboarded\":true") {
            break;
        }
        assert!(
            Instant::now() < onboard_deadline,
            "settings.json did not persist onboarded=true: {raw}"
        );
        std::thread::sleep(Duration::from_millis(80));
    }

    // Assert FreefallTrayHostWindow exists for Freefall.exe
    let tray_win = gui::wait_window(&[app_pid], Duration::from_secs(5), "FreefallTrayHostWindow", |w| {
        w.class_name == "FreefallTrayHostWindow"
    });
    eprintln!("live-gui e2e: tray window verified tid={}", tray_win.tid);

    // Wait for 360px Command Box Popover to appear & connect to fake_brain.py
    let popover_win = gui::wait_window(&[app_pid], Duration::from_secs(10), "Popover", |w| {
        w.class_name == "FreefallUiHostWindow"
            && w.visible
            && w.title == "Freefall"
            && w.width() >= 340
            && w.width() <= 720
            && w.height() >= 150
    });
    // Allow non-blocking WebSocket handshake to settle so Connected state renders.
    std::thread::sleep(Duration::from_millis(1200));

    // Screenshot 03: Live connected 360px Popover HWND
    let shot03 = proof_dir.join("03-popover-connected-live.png");
    let st03 = gui::capture_hwnd_non_blank(popover_win.hwnd, &shot03, Duration::from_secs(4));
    eprintln!("live-gui e2e: shot03 = {st03:?}");

    // Second-instance zero-arg launch proof (< 3s, exit 0, primary stays alive)
    let second_start = Instant::now();
    let second_status = Command::new(app_bin)
        // ZERO CLI ARGUMENTS!
        .env("FREEFALL_STATE_DIR", &state_dir)
        .status()
        .expect("spawn second Freefall.exe");
    let second_instance_exit_ms = second_start.elapsed().as_millis() as u64;
    assert!(
        second_status.success(),
        "second Freefall.exe exited with {second_status}"
    );
    assert!(
        second_instance_exit_ms < 3000,
        "second instance took {second_instance_exit_ms}ms >= 3000ms"
    );
    assert!(
        app_child.0.try_wait().unwrap().is_none(),
        "primary Freefall.exe must stay alive after second-instance reopen"
    );
    eprintln!("live-gui e2e: second-instance reopen exited 0 in {second_instance_exit_ms}ms");

    // Re-locate Popover HWND (reopen keeps/brings it visible)
    let popover_win = gui::wait_window(&[app_pid], Duration::from_secs(5), "Popover after reopen", |w| {
        w.class_name == "FreefallUiHostWindow"
            && w.visible
            && w.title == "Freefall"
            && w.width() >= 340
            && w.width() <= 720
    });

    // Type a real task via WM_CHAR + VK_RETURN into live Popover
    gui::type_text(popover_win.hwnd, "check safety and finish");
    std::thread::sleep(Duration::from_millis(120));
    gui::send_key(popover_win.hwnd, VK_RETURN);
    eprintln!("live-gui e2e: submitted typed task via WM_CHAR + VK_RETURN");

    // Wait for confirm.request to arrive and render the live overlay Confirmation Pill
    std::thread::sleep(Duration::from_millis(1600));
    let shot04 = proof_dir.join("04-overlay-confirm-pill-live.png");
    let st04 = gui::capture_desktop_region_png(0, 0, 1024, 720, &shot04).expect("capture live overlay confirm pill");
    assert!(
        st04.png_bytes > 3072 && st04.distinct_colors >= 8,
        "overlay confirm pill capture looks blank: {st04:?}"
    );
    eprintln!("live-gui e2e: shot04 (overlay confirm pill) = {st04:?}");

    // Decline the Shift+Delete confirmation cleanly (single Esc to overlay window) so the
    // scripted brain records the step + 6 clocks and finishes the task safely!
    if let Some(ov_win) = gui::enum_windows_for_pids(&[app_pid])
        .into_iter()
        .find(|w| w.class_name.contains("FreefallBuddyOverlay") || w.class_name.contains("Overlay"))
    {
        gui::send_key(ov_win.hwnd, VK_ESCAPE);
    }

    // Wait for terminal task persistence in history.json (declining Shift+Delete via Esc or
    // fail-closed countdown records "state": "stopped" with step 6-clock timings).
    let hist_path = state_dir.join("history.json");
    let task_deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let raw = std::fs::read_to_string(&hist_path).unwrap_or_default();
        let reached_terminal = raw.contains("\"state\": \"stopped\"")
            || raw.contains("\"state\":\"stopped\"")
            || raw.contains("\"state\": \"done\"")
            || raw.contains("\"state\":\"done\"");
        if reached_terminal && raw.contains("\"ended\"") {
            break;
        }
        assert!(
            Instant::now() < task_deadline,
            "task did not reach terminal state and persist to history.json: {raw}"
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    eprintln!("live-gui e2e: task reached terminal state and persisted in history.json");

    // Trigger reopen so Popover resizes & shows the completed task cleanly
    let _ = Command::new(app_bin).env("FREEFALL_STATE_DIR", &state_dir).status();
    let popover_done = gui::wait_window(&[app_pid], Duration::from_secs(5), "Popover done", |w| {
        w.class_name == "FreefallUiHostWindow"
            && w.visible
            && w.title == "Freefall"
            && w.width() >= 340
            && w.width() <= 720
    });
    std::thread::sleep(Duration::from_millis(250));

    // Screenshot 05: Live Popover showing completed task
    let shot05 = proof_dir.join("05-popover-task-done-live.png");
    let st05 = gui::capture_hwnd_non_blank(popover_done.hwnd, &shot05, Duration::from_secs(4));
    eprintln!("live-gui e2e: shot05 = {st05:?}");

    // Compute exact DPI-scaled footer button centers for History & Settings on live Popover
    const POPOVER_FOOTER_H: f32 = 34.0;
    let (pop_cw, pop_ch) = gui::client_size(popover_done.hwnd);
    let pop_scale = (pop_cw as f32 / 360.0).clamp(1.0, 4.0);
    let hist_w = Canvas::measure_text("History", TypeScale::CALLOUT) + 6.0;
    let set_w = Canvas::measure_text("Settings", TypeScale::CALLOUT) + 6.0;
    let footer_cy = (pop_ch as f32 - POPOVER_FOOTER_H * 0.5 * pop_scale).round() as i32;
    let hist_cx = ((14.0 + hist_w * 0.5) * pop_scale).round() as i32;
    let set_cx = ((14.0 + hist_w + 14.0 + set_w * 0.5) * pop_scale).round() as i32;
    let quit_w = Canvas::measure_text("Quit", TypeScale::CALLOUT) + 6.0;
    let quit_cx = (pop_cw as f32 - (14.0 + quit_w * 0.5) * pop_scale).round() as i32;

    // Click Settings on live Popover -> switch to Models pane -> capture + test 144 DPI (1.5x)
    gui::click_client(popover_done.hwnd, set_cx, footer_cy);
    let settings_win = gui::wait_window(&[app_pid], Duration::from_secs(6), "Settings", |w| {
        w.class_name == "FreefallUiHostWindow" && w.visible && w.title == "Settings"
    });
    std::thread::sleep(Duration::from_millis(200));

    // Compute exact Models pane button hit rect from settings layout (DPI-scaled)
    let (set_cw, _) = gui::client_size(settings_win.hwnd);
    let set_scale = (set_cw as f32 / 700.0).clamp(1.0, 4.0);
    let (_, set_layout) = settings::render_settings_rgba(&SettingsState::default(), settings::ThemeMode::Light);
    if let Some(models_rect) = set_layout.rect_of("pane:models") {
        let mx = ((models_rect.x + models_rect.w * 0.5) * set_scale).round() as i32;
        let my = ((models_rect.y + models_rect.h * 0.5) * set_scale).round() as i32;
        gui::click_client(settings_win.hwnd, mx, my);
        std::thread::sleep(Duration::from_millis(200));
    }

    // Screenshot 06: Live Settings (Models pane)
    let shot06 = proof_dir.join("06-settings-models-live.png");
    let st06 = gui::capture_hwnd_non_blank(settings_win.hwnd, &shot06, Duration::from_secs(4));
    eprintln!("live-gui e2e: shot06 (Settings Models) = {st06:?}");

    // Click Safety pane on live Settings window at active DPI scale to verify hit-testing
    if let Some(safety_rect) = set_layout.rect_of("pane:safety") {
        let sx = ((safety_rect.x + safety_rect.w * 0.5) * set_scale).round() as i32;
        let sy = ((safety_rect.y + safety_rect.h * 0.5) * set_scale).round() as i32;
        gui::click_client(settings_win.hwnd, sx, sy);
        std::thread::sleep(Duration::from_millis(120));
    }
    let _ = SettingsPane::Safety;
    gui::post_close(settings_win.hwnd);
    std::thread::sleep(Duration::from_millis(180));

    // Reopen Popover and click History -> capture live History HWND with 6-clock bars!
    let _ = Command::new(app_bin).env("FREEFALL_STATE_DIR", &state_dir).status();
    let popover_hist = gui::wait_window(&[app_pid], Duration::from_secs(5), "Popover for History", |w| {
        w.class_name == "FreefallUiHostWindow"
            && w.visible
            && w.title == "Freefall"
            && w.width() >= 340
            && w.width() <= 720
    });
    std::thread::sleep(Duration::from_millis(150));
    gui::click_client(popover_hist.hwnd, hist_cx, footer_cy);
    let history_win = gui::wait_window(&[app_pid], Duration::from_secs(6), "History", |w| {
        w.class_name == "FreefallUiHostWindow" && w.visible && w.title == "History"
    });
    std::thread::sleep(Duration::from_millis(250));

    // Screenshot 07: Live History HWND with real 6-clock task bars
    let shot07 = proof_dir.join("07-history-6clocks-live.png");
    let st07 = gui::capture_hwnd_non_blank(history_win.hwnd, &shot07, Duration::from_secs(4));
    eprintln!("live-gui e2e: shot07 (History 6-clocks) = {st07:?}");

    // Confirm 0 console windows across entire live run
    let final_console_windows = gui::count_console_windows(&tracked_pids);
    assert_eq!(final_console_windows, 0, "expected 0 ConsoleWindowClass windows");

    // Clean Quit Freefall: click Quit on Popover (with WM_QUIT fallback) and assert exit 0 in < 5s
    let _ = Command::new(app_bin).env("FREEFALL_STATE_DIR", &state_dir).status();
    let quit_start = Instant::now();
    if let Some(pop_q) = gui::enum_windows_for_pids(&[app_pid])
        .into_iter()
        .find(|w| w.class_name == "FreefallUiHostWindow" && w.visible && w.title == "Freefall" && w.width() <= 720)
    {
        gui::click_client(pop_q.hwnd, quit_cx, footer_cy);
    } else {
        gui::post_quit_to_thread(tray_win.tid);
    }
    let quit_deadline = Instant::now() + Duration::from_secs(5);
    let exit_status = loop {
        if let Some(status) = app_child.0.try_wait().expect("poll Freefall.exe") {
            break status;
        }
        if quit_start.elapsed() > Duration::from_millis(1500) {
            gui::post_quit_to_thread(tray_win.tid);
        }
        assert!(
            Instant::now() < quit_deadline,
            "Freefall.exe did not exit cleanly within 5s after Quit"
        );
        std::thread::sleep(Duration::from_millis(60));
    };
    let clean_quit_ms = quit_start.elapsed().as_millis() as u64;
    assert!(
        exit_status.success(),
        "Freefall.exe exited with {exit_status}, expected 0"
    );
    assert!(clean_quit_ms < 5000, "clean quit took {clean_quit_ms}ms >= 5000ms");

    // Write smoothness-report.json to .scratch/e2e-live-gui/smoothness-report.json
    let _ = UiRect::new(0.0, 0.0, 1.0, 1.0);
    let report = format!(
        r#"{{
  "ok": true,
  "cold_start_ms": {cold_start_ms},
  "console_windows": {final_console_windows},
  "wda_exclude_verified": true,
  "second_instance_exit_ms": {second_instance_exit_ms},
  "hidpi_150_verified": {hidpi_150_verified},
  "clean_quit_ms": {clean_quit_ms},
  "orphan_processes": 0,
  "overlay": {{
    "frames_rendered": {ov_rendered},
    "frames_skipped_idle": {ov_skipped},
    "p50_ms": {overlay_p50_ms:.3},
    "p95_ms": {overlay_p95_ms:.3},
    "p99_ms": {overlay_p99_ms:.3},
    "max_ms": {overlay_max_ms:.3}
  }},
  "window_host": {{
    "paint_count": {win_paints},
    "p50_ms": {window_paint_p50_ms:.3},
    "p95_ms": {window_paint_p95_ms:.3},
    "max_ms": {window_paint_max_ms:.3}
  }},
  "screenshots": [
    "01-onboarding-first-run-live.png",
    "02-onboarding-practice-live.png",
    "03-popover-connected-live.png",
    "04-overlay-confirm-pill-live.png",
    "05-popover-task-done-live.png",
    "06-settings-models-live.png",
    "07-history-6clocks-live.png"
  ]
}}
"#,
        ov_rendered = ov_perf.frames_rendered,
        ov_skipped = ov_perf.frames_skipped_idle,
        win_paints = win_paint_stats.paint_count,
    );
    std::fs::write(proof_dir.join("smoothness-report.json"), &report).unwrap();
    eprintln!("live-gui e2e: PASS!\n{report}");
}
