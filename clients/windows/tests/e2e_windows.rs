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
