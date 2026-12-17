//! `Freefall --self-test DIR`: 1:1 Rust port of macOS `SelfTest.swift`.
//!
//! Proves this copy of Freefall works end-to-end the way a first launch would,
//! without touching real user settings, history, or Windows Credential Manager:
//! 1. Walks isolated onboarding to the Agent step and picks `Demo` (`fake:demo`).
//! 2. Renders `DIR/onboarding-model.png` (`720x700`).
//! 3. Advances to the Disclosure (`Share`) step and attempts a dry run BEFORE
//!    accepting disclosure: verifies the disclosure gate holds (no brain
//!    started, no session opened, no frame captured, `disclosure_gate_held == true`).
//! 4. Renders `DIR/onboarding-disclosure.png` (`720x700`).
//! 5. Accepts disclosure (`"I understand"`), launches/connects to the brain on
//!    an ephemeral free loopback port with `fake:demo` and trimmed env (zero API
//!    keys), proves HMAC `owner_proof`, and executes `"scroll down"` dry-run
//!    end-to-end using blank/fixture frames and zero OS input posting.
//! 6. Renders `DIR/onboarding-dry-run.png`, writes `DIR/brain.log` and sorted
//!    pretty-printed `DIR/result.json`.

use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::owner::{self, Role};
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::session::{Client, ClientConfig};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, WsTransport, mem_pair};

use crate::brain;
use crate::ui::onboarding::{
    DemoRunState, INSTANT_DEMO_TEXT, OnboardingFlow, OnboardingState, OnboardingStep, PROVIDERS, ThemeMode,
    render_onboarding_png,
};

/// Default timeout matching macOS `SelfTest.run(timeout: 90)`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(90);

/// Refused request error codes that terminate the wait loop immediately.
const REFUSED_REQUEST: [&str; 2] = ["missing_key", "dry_run_only"];

/// How `--self-test` obtains the Demo brain it connects to.
#[derive(Debug, Clone)]
pub enum BrainSource {
    /// Production `--self-test DIR` behavior: find bundled Python (or `FREEFALL_PYTHON` / repo `.venv`),
    /// start `freefall.cli serve --app-provider fake:demo --only-named-hosted` on a free loopback port
    /// with a fresh owner token and stripped API keys. Fails closed if no brain Python is installed.
    Auto,
    /// Run an explicit command as the brain on the allocated loopback port.
    Command {
        executable: PathBuf,
        arguments: Vec<String>,
        bundled: bool,
    },
    /// Connect to an already-running loopback brain URL (for integration tests).
    ExistingUrl { url: String, owner_token: Option<String> },
    /// Deterministic in-process fake Demo brain over `MemTransport` speaking the full
    /// `session.create` + HMAC `owner_proof` + `input.text.append("scroll down")` + `computer.commands`
    /// + `computer.command.results` + `say` + `task.updated("done")` wire protocol (test harness only).
    EmbeddedFake,
}

/// Configuration for a self-test run.
#[derive(Debug, Clone)]
pub struct SelfTestConfig {
    pub out_dir: PathBuf,
    pub timeout: Duration,
    pub command: String,
    pub theme: ThemeMode,
    pub brain_source: BrainSource,
}

impl SelfTestConfig {
    pub fn new(out_dir: impl Into<PathBuf>) -> Self {
        Self {
            out_dir: out_dir.into(),
            timeout: DEFAULT_TIMEOUT,
            command: INSTANT_DEMO_TEXT.into(),
            theme: ThemeMode::Light,
            brain_source: BrainSource::Auto,
        }
    }

    pub fn with_embedded_fake(out_dir: impl Into<PathBuf>) -> Self {
        Self {
            brain_source: BrainSource::EmbeddedFake,
            ..Self::new(out_dir)
        }
    }
}

/// Recorded launch command details (matching `result.json` fields in `SelfTest.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrainCommandRecord {
    pub executable: String,
    pub arguments: Vec<String>,
    pub bundled: bool,
}

/// Verification receipt produced by `--self-test DIR` (`DIR/result.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct SelfTestReport {
    pub ok: bool,
    pub bundle: String,
    pub port: u16,
    pub provider: String,
    pub provider_spec: String,
    pub command: String,
    pub disclosure_accepted_at_start: bool,
    pub disclosure_gate_held: bool,
    pub demo: String,
    pub planned_steps: usize,
    pub posted_input_events: usize,
    pub said: String,
    pub seconds: f64,
    pub brain_executable: Option<String>,
    pub brain_arguments: Vec<String>,
    pub brain_bundled: Option<bool>,
    pub brain_python_line: String,
    pub artifacts: Vec<PathBuf>,
}

impl SelfTestReport {
    /// Sorted-key pretty-printed JSON matching `JSONSerialization(.prettyPrinted, .sortedKeys)`.
    pub fn to_json_pretty(&self) -> String {
        let mut entries: Vec<(&'static str, String)> = Vec::new();
        if !self.brain_arguments.is_empty() {
            let arr = self
                .brain_arguments
                .iter()
                .map(|s| json_string(s))
                .collect::<Vec<_>>()
                .join(", ");
            entries.push(("brain_arguments", format!("[{arr}]")));
        }
        if let Some(bundled) = self.brain_bundled {
            entries.push(("brain_bundled", bundled.to_string()));
        }
        if let Some(exe) = &self.brain_executable {
            entries.push(("brain_executable", json_string(exe)));
        }
        entries.push(("brain_python_line", json_string(&self.brain_python_line)));
        entries.push(("bundle", json_string(&self.bundle)));
        entries.push(("command", json_string(&self.command)));
        entries.push(("demo", json_string(&self.demo)));
        entries.push((
            "disclosure_accepted_at_start",
            self.disclosure_accepted_at_start.to_string(),
        ));
        entries.push(("disclosure_gate_held", self.disclosure_gate_held.to_string()));
        entries.push(("ok", self.ok.to_string()));
        entries.push(("planned_steps", self.planned_steps.to_string()));
        entries.push(("port", self.port.to_string()));
        entries.push(("posted_input_events", self.posted_input_events.to_string()));
        entries.push(("provider", json_string(&self.provider)));
        entries.push(("provider_spec", json_string(&self.provider_spec)));
        entries.push(("said", json_string(&self.said)));
        entries.push(("seconds", format!("{:.1}", self.seconds)));
        entries.sort_by_key(|(k, _)| *k);

        let mut out = String::from("{\n");
        for (i, (k, v)) in entries.iter().enumerate() {
            out.push_str("  ");
            out.push_str(&json_string(k));
            out.push_str(": ");
            out.push_str(v);
            if i + 1 < entries.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push('}');
        out
    }
}

/// CLI entrypoint for `Freefall --self-test DIR`: prints `result.json` to stdout and returns 0/1.
pub fn run_self_test_cli(out_dir: &Path) -> i32 {
    let report = run_self_test(&SelfTestConfig::new(out_dir));
    println!("{}", report.to_json_pretty());
    if report.ok { 0 } else { 1 }
}

/// Allocates a free ephemeral loopback TCP port (1:1 `SelfTest.freePort`).
pub fn free_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("cannot allocate free loopback port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot inspect bound port: {e}"))?
        .port();
    Ok(port)
}

/// Choose the isolated HOME/FREEFALL_DATA_DIR for the self-test brain.
/// On Unix, the brain's control socket (`<home>/.freefall/control-<port>.sock`)
/// must stay within `sun_path`'s 108-byte limit, so when `out_dir/home` would
/// overflow it we fall back to a short temporary folder and delete it on exit.
fn isolated_home_dir(out_dir: &Path, port: u16) -> (PathBuf, bool) {
    let local = out_dir.join("home");
    #[cfg(not(windows))]
    {
        // `/.freefall/control-65535.sock` is 30 bytes; keep headroom below 104.
        if local.as_os_str().len() > 70 {
            let short = std::env::temp_dir().join(format!("ff-st-{}-{port}", std::process::id()));
            return (short, true);
        }
    }
    let _ = port;
    (local, false)
}

/// Returns true if an environment variable name is an inherited model API key (`BrainLaunch.isInheritedAPIKeyEnv`).
pub fn is_inherited_api_key_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY")
        || PROVIDERS
            .iter()
            .filter_map(|p| p.key_account)
            .any(|acc| acc.eq_ignore_ascii_case(&upper))
}

/// Builds the isolated environment for the self-test child brain: strips every `*_API_KEY`
/// and provider key account, pins `FREEFALL_APP_KEYS=""`, `FREEFALL_EXIT_WITH_APP=1`,
/// fresh `FREEFALL_OWNER_TOKEN`, and redirects home/data paths inside `isolated_home`.
pub fn isolated_brain_env(
    base: impl IntoIterator<Item = (String, String)>,
    owner_token: &str,
    isolated_home: &Path,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = base
        .into_iter()
        .filter(|(k, _)| {
            !is_inherited_api_key_env(k)
                && !k.eq_ignore_ascii_case(owner::TOKEN_ENV)
                && !k.eq_ignore_ascii_case("FREEFALL_APP_KEYS")
                && !k.eq_ignore_ascii_case("HOME")
                && !k.eq_ignore_ascii_case("USERPROFILE")
                && !k.eq_ignore_ascii_case("LOCALAPPDATA")
                && !k.eq_ignore_ascii_case("FREEFALL_HOME")
                && !k.eq_ignore_ascii_case("FREEFALL_DATA_DIR")
        })
        .collect();
    let home_str = isolated_home.to_string_lossy().into_owned();
    env.push((owner::TOKEN_ENV.into(), owner_token.into()));
    env.push(("FREEFALL_APP_KEYS".into(), String::new()));
    env.push(("FREEFALL_EXIT_WITH_APP".into(), "1".into()));
    env.push(("PYTHONUNBUFFERED".into(), "1".into()));
    env.push(("HOME".into(), home_str.clone()));
    env.push(("USERPROFILE".into(), home_str.clone()));
    env.push(("LOCALAPPDATA".into(), home_str.clone()));
    env.push(("FREEFALL_HOME".into(), home_str.clone()));
    env.push(("FREEFALL_DATA_DIR".into(), home_str));
    env
}

/// Locates Python for `--self-test` (`bundled` install first, then `FREEFALL_PYTHON`, then repo `.venv`).
pub fn discover_brain_python(exe: &Path, cwd: &Path) -> Option<(PathBuf, bool)> {
    if let Some(bundled) = brain::bundled_python(exe) {
        return Some((bundled, true));
    }
    if let Some(env_py) = std::env::var_os("FREEFALL_PYTHON").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(env_py);
        if p.is_file() {
            return Some((p, false));
        }
    }
    for root in [Some(cwd), exe.parent(), exe.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
    {
        for ancestor in root.ancestors().take(6) {
            if !ancestor.join("pyproject.toml").is_file() {
                continue;
            }
            for rel in [".venv/Scripts/python.exe", ".venv/bin/python", ".venv/bin/python3"] {
                let candidate = ancestor.join(rel);
                if candidate.is_file() {
                    return Some((candidate, false));
                }
            }
        }
    }
    None
}

/// Runs the isolated end-to-end self-test and writes all artifacts into `config.out_dir`.
pub fn run_self_test(config: &SelfTestConfig) -> SelfTestReport {
    let out = &config.out_dir;
    let _ = std::fs::create_dir_all(out);
    let isolated_memory = out.join("memory");
    let _ = std::fs::create_dir_all(&isolated_memory);
    let port = match &config.brain_source {
        BrainSource::ExistingUrl { url, .. } => freefall_client_core::transport::loopback_addr(url)
            .map(|a| a.port())
            .unwrap_or(0),
        _ => free_loopback_port().unwrap_or(0),
    };
    let (isolated_home, cleanup_home) = isolated_home_dir(out, port);
    let _ = std::fs::create_dir_all(&isolated_home);

    let exe = std::env::current_exe().unwrap_or_default();
    let bundle = exe.to_string_lossy().into_owned();

    // 1. Fresh isolated onboarding state (zero real settings, zero Credential Manager reads).
    let mut state = OnboardingState::new_first_run();
    state.brain_url = format!("ws://127.0.0.1:{port}/v1/session");
    state.use_demo_model();
    state.flow = OnboardingFlow::walked(OnboardingStep::Agent);
    // Walked sets consent on helper only; reset to a real first-run empty consent!
    state.consent = Default::default();
    state.saved_keys.clear();

    let provider = state.provider.clone();
    let provider_spec = state.brain_provider_spec();

    // Write 1/3: onboarding-model.png
    let mut artifacts = Vec::new();
    let model_png = out.join("onboarding-model.png");
    if std::fs::write(&model_png, render_onboarding_png(&state, config.theme)).is_ok() {
        artifacts.push(model_png);
    }

    // 2. Move to Share (Disclosure) page & test that the gate blocks before acceptance.
    assert!(state.flow.next(state.facts()));
    assert_eq!(state.flow.step(), OnboardingStep::Share);
    let disclosure_accepted_at_start = state.disclosure_accepted();
    let mut last_command: Option<BrainCommandRecord> = None;

    // Ask for the dry run BEFORE accepting disclosure: must refuse and start nothing!
    let connected_before_consent = state.request_dry_run(true);
    let disclosure_gate_held = !connected_before_consent
        && !state.disclosure_accepted()
        && !state.session_open
        && !state.brain_running
        && last_command.is_none()
        && state.needs_disclosure
        && state.disclosure_requests > 0
        && state.connect_attempts == 0;

    // Write 2/3: onboarding-disclosure.png
    let disclosure_png = out.join("onboarding-disclosure.png");
    if std::fs::write(&disclosure_png, render_onboarding_png(&state, config.theme)).is_ok() {
        artifacts.push(disclosure_png);
    }

    // 3. Accept disclosure ("I understand") and advance to Practice.
    let started = Instant::now();
    state.accept_disclosure();
    state.flow = OnboardingFlow::walked(OnboardingStep::Practice);

    // 4. Launch/connect to Demo brain and execute `"scroll down"` dry-run end-to-end.
    let brain_log_path = out.join("brain.log");
    let run_outcome = if !disclosure_gate_held {
        Err("disclosure gate failed to hold before acceptance".into())
    } else {
        execute_dry_run(config, port, &exe, &isolated_home, &brain_log_path, &mut last_command)
    };
    if cleanup_home {
        let _ = std::fs::remove_dir_all(&isolated_home);
    }

    let elapsed_secs = ((started.elapsed().as_secs_f64() * 10.0).round()) / 10.0;
    let (ok, demo, planned_steps, posted_input_events, said) = match run_outcome {
        Ok(res) => {
            state.demo_state = DemoRunState::Done {
                planned: res.planned_steps,
                said: res.said.clone(),
            };
            let passed = disclosure_gate_held && res.posted_input_events == 0;
            (
                passed,
                if passed {
                    "done".into()
                } else {
                    format!("failed: dry run posted {} input events", res.posted_input_events)
                },
                res.planned_steps,
                res.posted_input_events,
                res.said,
            )
        }
        Err(why) => {
            state.demo_state = DemoRunState::Failed(why.clone());
            let demo_msg = if why == "timed out" {
                "timed out".into()
            } else {
                format!("failed: {why}")
            };
            (false, demo_msg, 0, 0, String::new())
        }
    };

    if !brain_log_path.exists() {
        let _ = std::fs::write(&brain_log_path, "");
    }
    artifacts.push(brain_log_path.clone());
    let brain_log = std::fs::read_to_string(&brain_log_path).unwrap_or_default();
    let brain_python_line = brain_log
        .lines()
        .find(|l| l.starts_with("brain python:"))
        .unwrap_or("")
        .to_string();

    // Write 3/3: onboarding-dry-run.png
    let dry_run_png = out.join("onboarding-dry-run.png");
    if std::fs::write(&dry_run_png, render_onboarding_png(&state, config.theme)).is_ok() {
        artifacts.push(dry_run_png);
    }

    let result_path = out.join("result.json");
    artifacts.push(result_path.clone());

    let report = SelfTestReport {
        ok,
        bundle,
        port,
        provider,
        provider_spec,
        command: config.command.clone(),
        disclosure_accepted_at_start,
        disclosure_gate_held,
        demo,
        planned_steps,
        posted_input_events,
        said,
        seconds: elapsed_secs,
        brain_executable: last_command.as_ref().map(|c| c.executable.clone()),
        brain_arguments: last_command.as_ref().map(|c| c.arguments.clone()).unwrap_or_default(),
        brain_bundled: last_command.as_ref().map(|c| c.bundled),
        brain_python_line,
        artifacts,
    };

    let json = format!("{}\n", report.to_json_pretty());
    let _ = std::fs::write(&result_path, json);
    report
}

struct DryRunOutcome {
    planned_steps: usize,
    posted_input_events: usize,
    said: String,
}

fn execute_dry_run(
    config: &SelfTestConfig,
    port: u16,
    exe: &Path,
    isolated_home: &Path,
    brain_log_path: &Path,
    last_command: &mut Option<BrainCommandRecord>,
) -> Result<DryRunOutcome, String> {
    match &config.brain_source {
        BrainSource::EmbeddedFake => {
            let token = owner::random_hex()?;
            *last_command = Some(BrainCommandRecord {
                executable: "embedded-fake-demo-brain".into(),
                arguments: vec!["--app-provider".into(), "fake:demo".into()],
                bundled: false,
            });
            let (client_t, brain_t) = mem_pair();
            let token_for_brain = token.clone();
            let expected_cmd = config.command.clone();
            let log_buf = Arc::new(Mutex::new(Vec::<String>::new()));
            let log_for_brain = log_buf.clone();
            let handle = std::thread::spawn(move || {
                run_embedded_fake_brain(brain_t, &token_for_brain, &expected_cmd, log_for_brain);
            });
            let res = run_client_dry_run(client_t, Some(token), &config.command, config.timeout);
            let _ = handle.join();
            let log_lines = log_buf.lock().unwrap_or_else(|e| e.into_inner());
            let _ = std::fs::write(brain_log_path, format!("{}\n", log_lines.join("\n")));
            res
        }
        BrainSource::ExistingUrl { url, owner_token } => {
            let transport = WsTransport::connect(url, config.timeout.min(Duration::from_secs(10)))?;
            run_client_dry_run(transport, owner_token.clone(), &config.command, config.timeout)
        }
        BrainSource::Command {
            executable,
            arguments,
            bundled,
        } => {
            let token = owner::random_hex()?;
            let addr: SocketAddr = format!("127.0.0.1:{port}")
                .parse()
                .map_err(|e| format!("bad loopback address: {e}"))?;
            *last_command = Some(BrainCommandRecord {
                executable: executable.to_string_lossy().into_owned(),
                arguments: arguments.clone(),
                bundled: *bundled,
            });
            let mut cmd = Command::new(executable);
            cmd.args(arguments);
            cmd.env_clear();
            for (k, v) in isolated_brain_env(std::env::vars(), &token, isolated_home) {
                cmd.env(k, v);
            }
            let mut child = ManagedBrain::start(cmd, addr, config.timeout.min(brain::START_WAIT), brain_log_path)?;
            let url = owner::url(addr);
            let connect_res = WsTransport::connect(&url, Duration::from_secs(5))
                .and_then(|t| run_client_dry_run(t, Some(token), &config.command, config.timeout));
            child.stop_and_write_log(brain_log_path);
            connect_res
        }
        BrainSource::Auto => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let (python, bundled) = discover_brain_python(exe, &cwd)
                .ok_or_else(|| "Freefall could not find its bundled brain Python for --self-test.".to_string())?;
            let token = owner::random_hex()?;
            let addr: SocketAddr = format!("127.0.0.1:{port}")
                .parse()
                .map_err(|e| format!("bad loopback address: {e}"))?;
            let mut arguments: Vec<String> = Vec::new();
            if bundled {
                arguments.extend(["-I".into(), "-B".into(), "-u".into()]);
            } else {
                arguments.push("-u".into());
            }
            arguments.extend([
                "-m".into(),
                "freefall.cli".into(),
                "serve".into(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                port.to_string(),
                "--app-provider".into(),
                "fake:demo".into(),
                "--only-named-hosted".into(),
            ]);
            *last_command = Some(BrainCommandRecord {
                executable: python.to_string_lossy().into_owned(),
                arguments: arguments.clone(),
                bundled,
            });
            let mut cmd = Command::new(&python);
            cmd.args(&arguments);
            cmd.env_clear();
            for (k, v) in isolated_brain_env(std::env::vars(), &token, isolated_home) {
                cmd.env(k, v);
            }
            let mut child = ManagedBrain::start(cmd, addr, config.timeout.min(brain::START_WAIT), brain_log_path)?;
            let url = owner::url(addr);
            let connect_res = WsTransport::connect(&url, Duration::from_secs(5))
                .and_then(|t| run_client_dry_run(t, Some(token), &config.command, config.timeout));
            child.stop_and_write_log(brain_log_path);
            connect_res
        }
    }
}

fn run_client_dry_run<T: Transport>(
    transport: T,
    owner_token: Option<String>,
    command: &str,
    timeout: Duration,
) -> Result<DryRunOutcome, String> {
    let mut cfg = ClientConfig::new(crate::CLIENT_NAME);
    cfg.mode = Mode::DryRun;
    cfg.owner_token = owner_token;

    // Blank/fixture backends: zero screen capture, zero input hooks, zero posted events!
    let (backends, handles) = fakes::backends(None);
    let mut client = Client::new(cfg, transport, backends);
    let created = client.start(timeout.min(Duration::from_secs(10)))?;
    let _ = created;
    client.capture_once()?;
    client.send_text(command)?;

    let start = Instant::now();
    let mut last_frame = Duration::ZERO;
    loop {
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return Err("timed out".into());
        }
        let remaining = timeout.saturating_sub(elapsed);
        let event = client.pump(remaining.min(Duration::from_millis(100)))?;
        match event {
            Some(BrainEvent::TaskUpdated(t)) => match t.state.as_str() {
                "done" => {
                    let posted = handles.posted.borrow().len();
                    return Ok(DryRunOutcome {
                        planned_steps: client.results.len(),
                        posted_input_events: posted,
                        said: client.said.join(" "),
                    });
                }
                "stopped" => return Err("task stopped".into()),
                _ => {}
            },
            Some(BrainEvent::Error(e)) if REFUSED_REQUEST.contains(&e.code.as_str()) => return Err(e.message),
            _ => {}
        }
        let now = start.elapsed();
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            let _ = client.capture_once();
            last_frame = now;
        }
    }
}

/// Self-contained Demo brain over `MemTransport` for deterministic unit/integration tests.
fn run_embedded_fake_brain(
    mut brain: MemTransport,
    owner_token: &str,
    expected_command: &str,
    log: Arc<Mutex<Vec<String>>>,
) {
    let push_log = |line: &str| {
        log.lock().unwrap_or_else(|e| e.into_inner()).push(line.to_string());
    };
    push_log("brain python: embedded-fake (fake:demo)");

    // 1. Read session.create and verify app owner_proof before issuing brain owner_proof.
    let Ok(Some(Incoming::Text(create_msg))) = brain.recv(Duration::from_secs(5)) else {
        push_log("error: missing session.create");
        return;
    };
    let nonce = extract_json_string_field(&create_msg, "owner_nonce").unwrap_or_default();
    let app_proof = extract_json_string_field(&create_msg, "owner_proof").unwrap_or_default();
    let expected_app_proof = owner::proof(owner_token, Role::App, &nonce);
    if nonce.is_empty() || !owner::matches(&app_proof, &expected_app_proof) {
        push_log("error: owner proof mismatch");
        return;
    }
    let brain_proof = owner::proof(owner_token, Role::Brain, &nonce);
    let created_json = format!(
        r#"{{"type":"session.created","session":"selftest-1","ts":1.0,"id":"b_1","data":{{"session":"selftest-1","brain":"freefall-selftest/0.3","provider":"fake:demo","decider":"local","stt":"off","voice_local":true,"owner_proof":{}}}}}"#,
        json_string(&brain_proof)
    );
    if brain.send_text(created_json).is_err() {
        return;
    }

    // 2. Receive frame meta + binary frame + input.text.append
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_text: Option<String> = None;
    while Instant::now() < deadline && got_text.is_none() {
        match brain.recv(Duration::from_millis(100)) {
            Ok(Some(Incoming::Text(txt))) => {
                if txt.contains("\"input.text.append\"") {
                    got_text = extract_json_string_field(&txt, "text");
                }
            }
            Ok(Some(Incoming::Binary(_))) | Ok(None) => {}
            Ok(Some(Incoming::Closed)) | Err(_) => return,
        }
    }
    let text = got_text.unwrap_or_default();
    push_log(&format!("task received: {text}"));

    // 3. Emit active task + dry-run scroll command, wait for computer.command.results, emit say + done.
    let active = format!(
        r#"{{"type":"task.updated","session":"selftest-1","ts":1.1,"id":"b_2","data":{{"task_id":"1","state":"active","title":{}}}}}"#,
        json_string(&text)
    );
    let _ = brain.send_text(active);

    let scroll_cmd = r#"{"type":"computer.commands","session":"selftest-1","ts":1.2,"id":"b_3","data":{"cmds":[{"cmd_id":"c_1","line":"scroll 500 500 0 -3","frame_seq":1,"mode":"dry-run"}],"frame_seq":1}}"#;
    let _ = brain.send_text(scroll_cmd.into());

    // Wait briefly for command results from the client
    let res_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < res_deadline {
        match brain.recv(Duration::from_millis(100)) {
            Ok(Some(Incoming::Text(txt))) if txt.contains("\"computer.command.results\"") => {
                push_log("command result verified (dry-run)");
                break;
            }
            Ok(Some(Incoming::Closed)) | Err(_) => return,
            _ => {}
        }
    }

    let reply = if text == expected_command {
        format!("Dry run finished for {text}.")
    } else {
        format!("Dry run finished for unexpected text: {text}.")
    };
    let say = format!(
        r#"{{"type":"say","session":"selftest-1","ts":1.3,"id":"b_4","data":{{"text":{}}}}}"#,
        json_string(&reply)
    );
    let _ = brain.send_text(say);

    let done = format!(
        r#"{{"type":"task.updated","session":"selftest-1","ts":1.4,"id":"b_5","data":{{"task_id":"1","state":"done","title":{}}}}}"#,
        json_string(&text)
    );
    let _ = brain.send_text(done);
}

struct ManagedBrain {
    child: Child,
    output: Arc<Mutex<Vec<String>>>,
    readers: Vec<JoinHandle<()>>,
}

impl ManagedBrain {
    fn start(mut cmd: Command, addr: SocketAddr, wait: Duration, log_path: &Path) -> Result<Self, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start self-test brain: {e}"))?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(spawn_log_reader(out, output.clone()));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(spawn_log_reader(err, output.clone()));
        }
        let mut managed = Self { child, output, readers };
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = managed.child.try_wait() {
                managed.stop_and_write_log(log_path);
                return Err(format!("self-test brain exited early ({status})"));
            }
            if brain::listening(addr) {
                return Ok(managed);
            }
            if started.elapsed() >= wait {
                managed.stop_and_write_log(log_path);
                return Err(format!(
                    "self-test brain did not listen on {addr} within {} s",
                    wait.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn stop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        for r in self.readers.drain(..) {
            let _ = r.join();
        }
    }

    fn stop_and_write_log(&mut self, path: &Path) {
        self.stop();
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = std::fs::write(path, text);
    }
}

impl Drop for ManagedBrain {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_log_reader(stream: impl Read + Send + 'static, output: Arc<Mutex<Vec<String>>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        while matches!(reader.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            let line = String::from_utf8_lossy(&buf).trim_end().to_string();
            buf.clear();
            let mut lines = output.lock().unwrap_or_else(|e| e.into_inner());
            if lines.len() < 4000 {
                lines.push(line);
            }
        }
    })
}

fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let pos = json.find(&needle)?;
    let rest = json[pos + needle.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_brain_env_strips_all_api_keys_and_redirects_home() {
        let base = vec![
            ("OPENAI_API_KEY".into(), "sk-secret-value".into()),
            ("OPENROUTER_API_KEY".into(), "sk-or-secret".into()),
            ("CUSTOM_API_KEY".into(), "custom-secret".into()),
            ("FREEFALL_OWNER_TOKEN".into(), "stale-token".into()),
            ("PATH".into(), "/usr/bin".into()),
        ];
        let home = Path::new("/tmp/freefall-selftest-isolated");
        let env = isolated_brain_env(base, &"a".repeat(64), home);
        assert!(!env.iter().any(|(k, _)| k.contains("API_KEY")));
        assert!(env.iter().any(|(k, v)| k == "FREEFALL_APP_KEYS" && v.is_empty()));
        assert!(env.iter().any(|(k, v)| k == "FREEFALL_EXIT_WITH_APP" && v == "1"));
        assert!(env.iter().any(|(k, v)| k == owner::TOKEN_ENV && v == &"a".repeat(64)));
        assert!(
            env.iter()
                .any(|(k, v)| k == "FREEFALL_HOME" && *v == home.to_string_lossy())
        );
        assert!(env.iter().any(|(k, v)| k == "PATH" && v == "/usr/bin"));
    }

    #[test]
    fn embedded_fake_self_test_verifies_gate_executes_scroll_down_and_writes_receipt() {
        let dir = std::env::temp_dir().join(format!("freefall-win-selftest-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let report = run_self_test(&SelfTestConfig::with_embedded_fake(&dir));
        assert!(report.ok, "report failed: {report:?}");
        assert!(!report.disclosure_accepted_at_start);
        assert!(report.disclosure_gate_held);
        assert_eq!(report.provider, "Demo");
        assert_eq!(report.provider_spec, "fake:demo");
        assert_eq!(report.command, "scroll down");
        assert_eq!(report.demo, "done");
        assert_eq!(report.planned_steps, 1);
        assert_eq!(report.posted_input_events, 0);
        assert!(report.said.contains("scroll down"));
        assert!(dir.join("onboarding-model.png").is_file());
        assert!(dir.join("onboarding-disclosure.png").is_file());
        assert!(dir.join("onboarding-dry-run.png").is_file());
        assert!(dir.join("brain.log").is_file());
        assert!(dir.join("result.json").is_file());
        let json = std::fs::read_to_string(dir.join("result.json")).unwrap();
        assert!(json.contains("\"disclosure_gate_held\": true"));
        assert!(json.contains("\"ok\": true"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
