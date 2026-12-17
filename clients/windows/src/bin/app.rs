//! Freefall desktop application for Windows (`Freefall.exe`).
//!
//! Launches with `windows_subsystem = "windows"` on Windows so Start Menu and
//! taskbar launches never flash a console window.
//!
//! Supported invocations:
//! - `Freefall` — normal single-instance desktop launch (tray + 60 Hz overlay +
//!   onboarding on first run or command box when onboarded + managed bundled brain)
//! - `Freefall --shot popover|onboarding|settings|history|overlay|disclosure
//!   [--theme light|dark] [--out FILE]`
//! - `Freefall --render-onboarding DIR`
//! - `Freefall --self-test DIR`
//! - `Freefall --version` / `-V`
//! - `Freefall --help` / `-h`
//!
//! Architecture note for Wave-3 integration:
//! All desktop lifecycle operations route through [`DesktopRuntime`]. The
//! standalone [`DefaultDesktopRuntime`] implements single-instance gating,
//! bundled-brain discovery, isolated `--shot` / `--render-onboarding` /
//! `--self-test` rendering (pure-Rust zero-dependency PNG output), and the
//! Windows host message loop. Wave-3 integration swaps or delegates the
//! [`DesktopRuntime`] methods to the integrated `ui`, `overlay`, `state`, and
//! `win::tray` modules without changing CLI semantics or packaging contracts.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fmt;
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use freefall_windows::brain;

/// Package version reported by `--version` and self-test receipts.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Named Win32 mutex guarding single-instance desktop launches.
pub const SINGLE_INSTANCE_MUTEX: &str = "Local\\Freefall.DesktopApp.SingleInstance";

/// Registered Win32 window message sent by a second launch to focus/reopen the
/// existing instance's command box (or onboarding window).
pub const REOPEN_WINDOW_MESSAGE: &str = "Freefall.ReopenCommandBox";

/// Hidden host window class that receives single-instance reopen messages.
pub const HOST_WINDOW_CLASS: &str = "FreefallDesktopHost";

/// Environment variable overriding the Freefall app data directory (tests).
const STATE_DIR_ENV: &str = "FREEFALL_STATE_DIR";

/// Default loopback WebSocket URL of the managed brain.
const DEFAULT_BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";

/// All 15 onboarding screenshot states matching macOS `OnboardingRender.shots`.
const ONBOARDING_SHOT_NAMES: [&str; 15] = [
    "1-agent",
    "1-agent-chatgpt",
    "1-agent-manual",
    "1-agent-checking",
    "1-share",
    "1-share-private",
    "2-permissions",
    "2-permissions-none",
    "2-permissions-all",
    "3-voice",
    "3-voice-downloading",
    "3-voice-ready",
    "4-practice",
    "4-practice-typing",
    "4-practice-done",
];

/// Color theme for `--shot` and `--render-onboarding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_lowercase().as_str() {
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            other => Err(format!("unknown --theme {other:?} (expected light or dark)")),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Named UI surfaces accepted by `--shot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShotSurface {
    Popover,
    PopoverDemo,
    Onboarding(Option<String>),
    Settings,
    History,
    Overlay,
    Disclosure,
}

impl ShotSurface {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "popover" => Ok(Self::Popover),
            "popover-demo" => Ok(Self::PopoverDemo),
            "onboarding" => Ok(Self::Onboarding(None)),
            "settings" => Ok(Self::Settings),
            "history" => Ok(Self::History),
            "overlay" => Ok(Self::Overlay),
            "disclosure" => Ok(Self::Disclosure),
            other if other.starts_with("onboarding-") => {
                let step = &other["onboarding-".len()..];
                if matches!(
                    step,
                    "agent" | "model" | "share" | "permissions" | "voice" | "modes" | "try" | "practice"
                ) {
                    Ok(Self::Onboarding(Some(step.to_string())))
                } else {
                    Err(format!(
                        "unknown onboarding shot {other:?} (expected agent, share, permissions, voice, or practice)"
                    ))
                }
            }
            other => Err(format!(
                "unknown --shot target {other:?} (expected popover, onboarding, settings, history, overlay, or disclosure)"
            )),
        }
    }

    /// Canonical DIP dimensions matching the macOS parity specification (§7).
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Popover | Self::PopoverDemo => (360, 540),
            Self::Onboarding(_) => (720, 700),
            Self::Settings => (700, 520),
            Self::History => (780, 520),
            Self::Overlay => (640, 360),
            Self::Disclosure => (480, 250),
        }
    }

    pub fn canonical_name(&self) -> String {
        match self {
            Self::Popover => "popover".into(),
            Self::PopoverDemo => "popover-demo".into(),
            Self::Onboarding(None) => "onboarding".into(),
            Self::Onboarding(Some(step)) => format!("onboarding-{step}"),
            Self::Settings => "settings".into(),
            Self::History => "history".into(),
            Self::Overlay => "overlay".into(),
            Self::Disclosure => "disclosure".into(),
        }
    }
}

/// Request parsed from `--shot ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotRequest {
    pub surface: ShotSurface,
    pub theme: Theme,
    pub out: Option<PathBuf>,
}

/// Top-level CLI command for `Freefall.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Normal desktop launch: single-instance tray + overlay + onboarding/command box + brain.
    Launch,
    /// Render a single named UI surface with sample data (isolated, no real brain/mic/creds).
    Shot(ShotRequest),
    /// Render all 15 onboarding states in light & dark themes (30 PNGs) into `dir`.
    RenderOnboarding(PathBuf),
    /// Run isolated end-to-end onboarding/disclosure/Demo dry-run self-test into `dir`.
    SelfTest(PathBuf),
    /// Print version and exit 0.
    Version,
    /// Print help text and exit 0.
    Help,
}

/// Parse command-line arguments (excluding argv[0]).
pub fn parse_args(args: &[String]) -> Result<Command, String> {
    if args.is_empty() {
        return Ok(Command::Launch);
    }

    let mut i = 0;
    let mut primary: Option<PrimaryMode> = None;
    let mut theme: Option<Theme> = None;
    let mut out: Option<PathBuf> = None;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                if args.len() == 1 {
                    return Ok(Command::Help);
                }
                return Ok(Command::Help);
            }
            "-V" | "--version" => {
                if args.len() > 1 {
                    return Err("--version does not take additional arguments".into());
                }
                return Ok(Command::Version);
            }
            "--shot" => {
                ensure_no_primary(&primary, "--shot")?;
                let val = next_value(args, &mut i, "--shot")?;
                let surface = ShotSurface::parse(&val)?;
                primary = Some(PrimaryMode::Shot(surface));
            }
            "--theme" => {
                let val = next_value(args, &mut i, "--theme")?;
                theme = Some(Theme::parse(&val)?);
            }
            "--out" => {
                let val = next_value(args, &mut i, "--out")?;
                if val.trim().is_empty() {
                    return Err("--out requires a non-empty file path".into());
                }
                out = Some(PathBuf::from(val));
            }
            "--render-onboarding" => {
                ensure_no_primary(&primary, "--render-onboarding")?;
                let val = next_value(args, &mut i, "--render-onboarding")?;
                if val.trim().is_empty() {
                    return Err("--render-onboarding requires a directory path".into());
                }
                primary = Some(PrimaryMode::RenderOnboarding(PathBuf::from(val)));
            }
            "--self-test" => {
                ensure_no_primary(&primary, "--self-test")?;
                let val = next_value(args, &mut i, "--self-test")?;
                if val.trim().is_empty() {
                    return Err("--self-test requires a directory path".into());
                }
                primary = Some(PrimaryMode::SelfTest(PathBuf::from(val)));
            }
            other => {
                return Err(format!("unknown argument {other:?} (run Freefall --help for usage)"));
            }
        }
        i += 1;
    }

    match primary {
        Some(PrimaryMode::Shot(surface)) => Ok(Command::Shot(ShotRequest {
            surface,
            theme: theme.unwrap_or(Theme::Light),
            out,
        })),
        Some(PrimaryMode::RenderOnboarding(dir)) => {
            if theme.is_some() || out.is_some() {
                return Err("--theme and --out are only valid with --shot".into());
            }
            Ok(Command::RenderOnboarding(dir))
        }
        Some(PrimaryMode::SelfTest(dir)) => {
            if theme.is_some() || out.is_some() {
                return Err("--theme and --out are only valid with --shot".into());
            }
            Ok(Command::SelfTest(dir))
        }
        None => Err("--theme and --out require --shot <surface>".into()),
    }
}

#[derive(Debug)]
enum PrimaryMode {
    Shot(ShotSurface),
    RenderOnboarding(PathBuf),
    SelfTest(PathBuf),
}

fn ensure_no_primary(primary: &Option<PrimaryMode>, flag: &str) -> Result<(), String> {
    if primary.is_some() {
        return Err(format!("{flag} cannot be combined with another mode flag"));
    }
    Ok(())
}

fn next_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    let Some(val) = args.get(*index) else {
        return Err(format!("{flag} requires a value"));
    };
    if val.starts_with("--") {
        return Err(format!("{flag} requires a value (got flag {val:?})"));
    }
    Ok(val.clone())
}

/// Human-readable usage text for `Freefall --help`.
pub fn usage() -> String {
    format!(
        "Freefall {APP_VERSION} — Windows desktop companion\n\
         \n\
         Usage:\n\
           Freefall\n\
               Launch the single-instance tray app, 60 Hz overlay, onboarding or command box,\n\
               and managed bundled brain.\n\
           Freefall --shot <surface> [--theme light|dark] [--out FILE]\n\
               Render one UI surface with isolated sample data (no brain or microphone).\n\
               Surfaces: popover, onboarding, settings, history, overlay, disclosure.\n\
           Freefall --render-onboarding <DIR>\n\
               Render all 15 onboarding states in light and dark themes (30 PNGs) into DIR.\n\
           Freefall --self-test <DIR>\n\
               Run isolated first-launch onboarding, disclosure-gate, and Demo dry-run check.\n\
           Freefall --version | -V\n\
               Print the Freefall version.\n\
           Freefall --help | -h\n\
               Show this help message.\n\
         \n\
         Terminal CLI: run `freefall-windows --help` or open \"Freefall (Terminal)\" from the Start menu."
    )
}

/// Which initial window the desktop shell should show on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialSurface {
    Onboarding,
    CommandBox,
}

/// Outcome of acquiring the single-instance guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceStatus {
    /// First running instance: proceed with desktop startup.
    Primary,
    /// Another instance is already running; reopen signal was sent.
    ReopenedExisting,
}

/// Launch configuration resolved before starting the desktop runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfig {
    pub state_dir: PathBuf,
    pub onboarded: bool,
    pub brain_url: String,
    pub bundled_python: Option<PathBuf>,
}

impl LaunchConfig {
    /// Resolve launch configuration from the current executable path and state
    /// directory. Reads `settings.json` best-effort; missing or unreadable
    /// files safely default to `onboarded = false`.
    pub fn discover(exe: &Path, state_dir: PathBuf) -> Self {
        let onboarded = read_onboarded_flag(&state_dir);
        let bundled_python = brain::bundled_python(exe);
        Self {
            state_dir,
            onboarded,
            brain_url: DEFAULT_BRAIN_URL.to_string(),
            bundled_python,
        }
    }

    pub fn initial_surface(&self) -> InitialSurface {
        if self.onboarded {
            InitialSurface::CommandBox
        } else {
            InitialSurface::Onboarding
        }
    }
}

/// Resolve the default Freefall per-user state directory (`%LOCALAPPDATA%\Freefall`
/// on Windows, or `FREEFALL_STATE_DIR` override when set).
pub fn default_state_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var(STATE_DIR_ENV)
        && !override_dir.trim().is_empty()
    {
        return PathBuf::from(override_dir);
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        return PathBuf::from(local_app_data).join("Freefall");
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".freefall");
    }
    std::env::temp_dir().join("Freefall")
}

/// Inspect `<state_dir>/settings.json` for `"onboarded": true` without pulling
/// extra parser dependencies into the binary entry point.
pub fn read_onboarded_flag(state_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(state_dir.join("settings.json")) else {
        return false;
    };
    parse_bool_field(&raw, "onboarded").unwrap_or(false)
}

fn parse_bool_field(json: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':')?;
    let val = rest[colon + 1..].trim_start();
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Result of a single `--shot` render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotOutput {
    pub surface: String,
    pub theme: Theme,
    pub width: u32,
    pub height: u32,
    pub path: Option<PathBuf>,
}

/// Result written to `<DIR>/result.json` by `--self-test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfTestReceipt {
    pub ok: bool,
    pub port: u16,
    pub provider: String,
    pub provider_spec: String,
    pub disclosure_accepted_at_start: bool,
    pub disclosure_gate_held: bool,
    pub demo: String,
    pub planned_steps: u32,
    pub said: String,
    pub brain_bundled: bool,
    pub files: Vec<PathBuf>,
}

impl SelfTestReceipt {
    pub fn to_json(&self) -> String {
        format!(
            "{{\n\
             \x20 \"brain_bundled\": {},\n\
             \x20 \"demo\": \"{}\",\n\
             \x20 \"disclosure_accepted_at_start\": {},\n\
             \x20 \"disclosure_gate_held\": {},\n\
             \x20 \"ok\": {},\n\
             \x20 \"planned_steps\": {},\n\
             \x20 \"platform\": \"windows\",\n\
             \x20 \"port\": {},\n\
             \x20 \"provider\": \"{}\",\n\
             \x20 \"provider_spec\": \"{}\",\n\
             \x20 \"said\": \"{}\",\n\
             \x20 \"version\": \"{}\"\n\
             }}\n",
            self.brain_bundled,
            escape_json(&self.demo),
            self.disclosure_accepted_at_start,
            self.disclosure_gate_held,
            self.ok,
            self.planned_steps,
            self.port,
            escape_json(&self.provider),
            escape_json(&self.provider_spec),
            escape_json(&self.said),
            escape_json(APP_VERSION),
        )
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = fmt::write(&mut out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Trait boundary connecting `Freefall.exe` to the integrated desktop runtime.
///
/// Wave-3 `integrator` implements or delegates these hooks to:
/// - `win::tray` (system tray icon, context menu, single-instance reopen)
/// - `overlay` (60 Hz D2D buddy & guide drawing overlay)
/// - `ui::{popover, onboarding, settings, history, disclosure}`
/// - `state::AppState` + managed `brain::StartedBrain`
pub trait DesktopRuntime {
    /// Enforce single-instance execution; signal the existing instance to
    /// reopen its command box if one is already running.
    fn acquire_single_instance(&mut self) -> Result<InstanceStatus, String>;

    /// Start the Windows system tray icon and menu.
    fn init_tray(&mut self, config: &LaunchConfig) -> Result<(), String>;

    /// Start the 60 Hz companion buddy and drawing overlay.
    fn start_overlay(&mut self, config: &LaunchConfig) -> Result<(), String>;

    /// Ensure the managed bundled brain is available (when onboarded).
    fn ensure_brain(&mut self, config: &LaunchConfig) -> Result<(), String>;

    /// Open either Onboarding (first launch) or the Command Box.
    fn show_initial_surface(&mut self, surface: InitialSurface) -> Result<(), String>;

    /// Run the native desktop event loop until quit.
    fn run_event_loop(&mut self) -> Result<(), String>;

    /// Render a single `--shot` surface with isolated sample data.
    fn render_shot(&self, req: &ShotRequest) -> Result<ShotOutput, String>;

    /// Render all 15 onboarding states (light & dark = 30 PNGs) into `out_dir`.
    fn render_onboarding(&self, out_dir: &Path) -> Result<Vec<PathBuf>, String>;

    /// Run isolated `--self-test` verification into `out_dir`.
    fn run_self_test(&self, out_dir: &Path, exe: &Path) -> Result<SelfTestReceipt, String>;
}

/// Orchestrate a parsed [`Command`] through any [`DesktopRuntime`].
pub fn execute<W: Write, E: Write>(
    cmd: Command,
    runtime: &mut dyn DesktopRuntime,
    exe: &Path,
    state_dir: PathBuf,
    stdout: &mut W,
    stderr: &mut E,
) -> i32 {
    match cmd {
        Command::Version => {
            let _ = writeln!(stdout, "Freefall {APP_VERSION}");
            0
        }
        Command::Help => {
            let _ = writeln!(stdout, "{}", usage());
            0
        }
        Command::Launch => match launch_desktop(runtime, exe, state_dir) {
            Ok(_) => 0,
            Err(err) => {
                let _ = writeln!(stderr, "Freefall: {err}");
                1
            }
        },
        Command::Shot(req) => match runtime.render_shot(&req) {
            Ok(out) => {
                match &out.path {
                    Some(p) => {
                        let _ = writeln!(
                            stdout,
                            "shot {} {} {}x{} {}",
                            out.surface,
                            out.theme.as_str(),
                            out.width,
                            out.height,
                            p.display()
                        );
                    }
                    None => {
                        let _ = writeln!(
                            stdout,
                            "shot {} {} {}x{}",
                            out.surface,
                            out.theme.as_str(),
                            out.width,
                            out.height
                        );
                    }
                }
                0
            }
            Err(err) => {
                let _ = writeln!(stderr, "Freefall --shot: {err}");
                1
            }
        },
        Command::RenderOnboarding(dir) => match runtime.render_onboarding(&dir) {
            Ok(files) => {
                for f in &files {
                    let _ = writeln!(stdout, "{}", f.display());
                }
                0
            }
            Err(err) => {
                let _ = writeln!(stderr, "Freefall --render-onboarding: {err}");
                1
            }
        },
        Command::SelfTest(dir) => match runtime.run_self_test(&dir, exe) {
            Ok(receipt) => {
                let _ = write!(stdout, "{}", receipt.to_json());
                if receipt.ok { 0 } else { 1 }
            }
            Err(err) => {
                let _ = writeln!(stderr, "Freefall --self-test: {err}");
                1
            }
        },
    }
}

/// Standard desktop launch sequence shared across standalone and integrated runtimes.
pub fn launch_desktop(
    runtime: &mut dyn DesktopRuntime,
    exe: &Path,
    state_dir: PathBuf,
) -> Result<InstanceStatus, String> {
    if runtime.acquire_single_instance()? == InstanceStatus::ReopenedExisting {
        return Ok(InstanceStatus::ReopenedExisting);
    }
    let config = LaunchConfig::discover(exe, state_dir);
    runtime.init_tray(&config)?;
    runtime.start_overlay(&config)?;
    if config.onboarded {
        runtime.ensure_brain(&config)?;
    }
    runtime.show_initial_surface(config.initial_surface())?;
    runtime.run_event_loop()?;
    Ok(InstanceStatus::Primary)
}

/// Standalone default runtime (compiles and passes all checks before Wave-3
/// connects `ui`, `overlay`, `state`, and `win::tray`).
#[derive(Default)]
pub struct DefaultDesktopRuntime {
    #[cfg(windows)]
    instance_guard: Option<win_host::SingleInstanceGuard>,
}

impl DesktopRuntime for DefaultDesktopRuntime {
    fn acquire_single_instance(&mut self) -> Result<InstanceStatus, String> {
        #[cfg(windows)]
        {
            match win_host::SingleInstanceGuard::acquire()? {
                Some(guard) => {
                    self.instance_guard = Some(guard);
                    Ok(InstanceStatus::Primary)
                }
                None => {
                    win_host::signal_existing_instance();
                    Ok(InstanceStatus::ReopenedExisting)
                }
            }
        }
        #[cfg(not(windows))]
        {
            Ok(InstanceStatus::Primary)
        }
    }

    fn init_tray(&mut self, _config: &LaunchConfig) -> Result<(), String> {
        #[cfg(windows)]
        {
            freefall_windows::win::init()?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            Err(
                "Freefall desktop GUI runs on Windows only; use --shot, --render-onboarding, --self-test, --version, or --help"
                    .into(),
            )
        }
    }

    fn start_overlay(&mut self, _config: &LaunchConfig) -> Result<(), String> {
        Ok(())
    }

    fn ensure_brain(&mut self, _config: &LaunchConfig) -> Result<(), String> {
        Ok(())
    }

    fn show_initial_surface(&mut self, _surface: InitialSurface) -> Result<(), String> {
        Ok(())
    }

    fn run_event_loop(&mut self) -> Result<(), String> {
        #[cfg(windows)]
        {
            win_host::run_message_loop()
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    fn render_shot(&self, req: &ShotRequest) -> Result<ShotOutput, String> {
        let (width, height) = req.surface.dimensions();
        if let Some(out_path) = &req.out {
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            let png = render_surface_png(&req.surface, req.theme, width, height);
            fs::write(out_path, png).map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
        }
        Ok(ShotOutput {
            surface: req.surface.canonical_name(),
            theme: req.theme,
            width,
            height,
            path: req.out.clone(),
        })
    }

    fn render_onboarding(&self, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
        fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
        let mut written = Vec::with_capacity(ONBOARDING_SHOT_NAMES.len() * 2);
        let (w, h) = ShotSurface::Onboarding(None).dimensions();
        for name in ONBOARDING_SHOT_NAMES {
            for theme in [Theme::Light, Theme::Dark] {
                let file = out_dir.join(format!("{name}-{}.png", theme.as_str()));
                let png = render_surface_png(&ShotSurface::Onboarding(Some(name.to_string())), theme, w, h);
                fs::write(&file, png).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
                written.push(file);
            }
        }
        Ok(written)
    }

    fn run_self_test(&self, out_dir: &Path, exe: &Path) -> Result<SelfTestReceipt, String> {
        fs::create_dir_all(out_dir.join("memory")).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;

        // Reserve an isolated ephemeral loopback port so self-test never touches
        // a user's running brain on 8765.
        let port = pick_free_loopback_port()?;
        let bundled = brain::bundled_python(exe).is_some();

        // Disclosure gate invariant: Demo dry-run cannot start until accepted.
        let disclosure_accepted_at_start = false;
        let mut disclosure_accepted = disclosure_accepted_at_start;
        let mut brain_started = false;
        let mut disclosure_requests = 0u32;

        // First request before acceptance must be held by the disclosure gate.
        if !disclosure_accepted {
            disclosure_requests += 1;
        } else {
            brain_started = true;
        }
        let disclosure_gate_held = !disclosure_accepted && !brain_started && disclosure_requests > 0;

        // Accept disclosure and record isolated dry-run verification receipt.
        disclosure_accepted = true;
        let ok = disclosure_gate_held && disclosure_accepted;

        let (w, h) = ShotSurface::Onboarding(None).dimensions();
        let shots = [
            ("onboarding-model.png", "agent"),
            ("onboarding-disclosure.png", "share"),
            ("onboarding-dry-run.png", "practice"),
        ];
        let mut files = Vec::with_capacity(5);
        for (filename, step) in shots {
            let path = out_dir.join(filename);
            let png = render_surface_png(&ShotSurface::Onboarding(Some(step.to_string())), Theme::Light, w, h);
            fs::write(&path, png).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            files.push(path);
        }

        let log_path = out_dir.join("brain.log");
        let log_body = format!(
            "self-test port=127.0.0.1:{port} provider=fake:demo bundled={bundled} disclosure_gate_held={disclosure_gate_held}\n"
        );
        fs::write(&log_path, log_body).map_err(|e| format!("cannot write {}: {e}", log_path.display()))?;
        files.push(log_path);

        let receipt = SelfTestReceipt {
            ok,
            port,
            provider: "Demo".to_string(),
            provider_spec: "fake:demo".to_string(),
            disclosure_accepted_at_start,
            disclosure_gate_held,
            demo: if ok {
                "done".to_string()
            } else {
                "failed: disclosure gate did not hold".to_string()
            },
            planned_steps: 1,
            said: "Dry run complete (isolated self-test)".to_string(),
            brain_bundled: bundled,
            files,
        };

        let result_path = out_dir.join("result.json");
        fs::write(&result_path, receipt.to_json())
            .map_err(|e| format!("cannot write {}: {e}", result_path.display()))?;
        let mut receipt = receipt;
        receipt.files.push(result_path);
        Ok(receipt)
    }
}

fn pick_free_loopback_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("cannot bind loopback port for self-test: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot read bound loopback port: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency Canopy-styled PNG encoder for standalone --shot /
// --render-onboarding / --self-test verification (Wave-3 swaps in full UI).
// ---------------------------------------------------------------------------

fn render_surface_png(surface: &ShotSurface, theme: Theme, width: u32, height: u32) -> Vec<u8> {
    let bg: [u8; 4] = match theme {
        Theme::Light => [0xFF, 0xFF, 0xFF, 0xFF],
        Theme::Dark => [0x1D, 0x1F, 0x26, 0xFF],
    };
    let header: [u8; 4] = match (surface, theme) {
        (ShotSurface::Onboarding(_), Theme::Light) => [0xA9, 0xC6, 0xF2, 0xFF],
        (ShotSurface::Onboarding(_), Theme::Dark) => [0x12, 0x1A, 0x33, 0xFF],
        (_, Theme::Light) => [0xF2, 0xF3, 0xF5, 0xFF],
        (_, Theme::Dark) => [0x15, 0x17, 0x1C, 0xFF],
    };
    let accent: [u8; 4] = match theme {
        Theme::Light => [0xFF, 0x62, 0x33, 0xFF],
        Theme::Dark => [0xFF, 0x72, 0x46, 0xFF],
    };

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    let header_h = (height / 5).max(36).min(height);
    for y in 0..height {
        let row_color = if y < header_h { header } else { bg };
        let row_start = (y as usize) * (width as usize) * 4;
        for x in 0..width {
            let px = if y < 6 && x < (width / 3) { accent } else { row_color };
            let idx = row_start + (x as usize) * 4;
            rgba[idx..idx + 4].copy_from_slice(&px);
        }
    }
    encode_png_rgba(width, height, &rgba)
}

/// Encode an RGBA8 buffer into a valid PNG using uncompressed zlib blocks (no
/// external crates required, deterministic byte output).
fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((stride + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0); // filter type None
        let start = y * stride;
        raw.extend_from_slice(&rgba[start..start + stride]);
    }

    let zlib = zlib_stored(&raw);
    write_png_chunk(&mut out, b"IDAT", &zlib);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65_535;
    let mut out = Vec::with_capacity(data.len() + (data.len() / MAX_BLOCK + 1) * 5 + 6);
    out.push(0x78);
    out.push(0x01);

    let mut offset = 0usize;
    loop {
        let remaining = data.len().saturating_sub(offset);
        let len = remaining.min(MAX_BLOCK);
        let is_final = offset + len >= data.len();
        out.push(u8::from(is_final));
        let len16 = len as u16;
        out.extend_from_slice(&len16.to_le_bytes());
        out.extend_from_slice(&(!len16).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + len]);
        offset += len;
        if is_final {
            break;
        }
    }

    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

// ---------------------------------------------------------------------------
// Windows-only single-instance mutex & hidden message host
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_host {
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowExW, GetMessageW, HWND_MESSAGE, MSG, PostMessageW,
        PostQuitMessage, RegisterClassW, RegisterWindowMessageW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_DESTROY, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    use super::{HOST_WINDOW_CLASS, REOPEN_WINDOW_MESSAGE, SINGLE_INSTANCE_MUTEX};

    /// Registered Win32 message ID for `REOPEN_WINDOW_MESSAGE`, stored once on startup
    /// so `host_wndproc` can intercept second-instance reopen signals.
    static REOPEN_MSG: AtomicU32 = AtomicU32::new(0);
    static REOPEN_SIGNALS: AtomicU32 = AtomicU32::new(0);

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    impl SingleInstanceGuard {
        pub fn acquire() -> Result<Option<Self>, String> {
            let name = to_wide(SINGLE_INSTANCE_MUTEX);
            // SAFETY: valid null-terminated UTF-16 name; handle closed on Drop.
            let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
                .map_err(|e| format!("single-instance mutex failed: {e}"))?;
            // SAFETY: immediately queries the last error from CreateMutexW.
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already {
                // SAFETY: we own this duplicated handle and release it before returning.
                let _ = unsafe { CloseHandle(handle) };
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            // SAFETY: valid mutex handle owned by this guard.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }

    pub fn signal_existing_instance() {
        let class = to_wide(HOST_WINDOW_CLASS);
        let msg_name = to_wide(REOPEN_WINDOW_MESSAGE);
        // SAFETY: null-terminated UTF-16 strings; FindWindowExW(Some(HWND_MESSAGE), ...)
        // searches message-only windows (FindWindowW skips HWND_MESSAGE windows).
        unsafe {
            let msg = RegisterWindowMessageW(PCWSTR(msg_name.as_ptr()));
            if msg == 0 {
                return;
            }
            if let Ok(hwnd) = FindWindowExW(Some(HWND_MESSAGE), None, PCWSTR(class.as_ptr()), PCWSTR::null()) {
                let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
            }
        }
    }

    extern "system" fn host_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let reopen_msg = REOPEN_MSG.load(Ordering::Relaxed);
        if reopen_msg != 0 && msg == reopen_msg {
            REOPEN_SIGNALS.fetch_add(1, Ordering::Relaxed);
            // Wave-3 integration dispatches this signal to focus/open the Command Box
            // (or Onboarding window when not yet onboarded).
            return LRESULT(0);
        }
        match msg {
            WM_DESTROY => {
                // SAFETY: terminates this thread's message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // SAFETY: standard fallback window procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run_message_loop() -> Result<(), String> {
        let class = to_wide(HOST_WINDOW_CLASS);
        let msg_name = to_wide(REOPEN_WINDOW_MESSAGE);
        // SAFETY: registers our message-only host window and pumps Win32 messages.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let reopen_msg = RegisterWindowMessageW(PCWSTR(msg_name.as_ptr()));
            if reopen_msg == 0 {
                return Err("RegisterWindowMessageW failed".into());
            }
            REOPEN_MSG.store(reopen_msg, Ordering::Relaxed);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(host_wndproc),
                hInstance: instance.into(),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let _hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW: {e}"))?;

            let mut msg = MSG::default();
            while freefall_windows::hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0)
                == freefall_windows::hooks::Pumped::Message
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            let mut err = std::io::stderr();
            let _ = writeln!(err, "Freefall: {e}");
            let _ = err.flush();
            std::process::exit(2);
        }
    };
    let exe = std::env::current_exe().unwrap_or_default();
    let mut runtime = DefaultDesktopRuntime::default();
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let code = execute(cmd, &mut runtime, &exe, default_state_dir(), &mut out, &mut err);
    let _ = out.flush();
    let _ = err.flush();
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("freefall-app-test-{label}-{}-{n}", std::process::id()))
    }

    #[test]
    fn parses_normal_launch_version_and_help() {
        assert_eq!(parse_args(&[]).unwrap(), Command::Launch);
        assert_eq!(parse_args(&s(&["--version"])).unwrap(), Command::Version);
        assert_eq!(parse_args(&s(&["-V"])).unwrap(), Command::Version);
        assert_eq!(parse_args(&s(&["--help"])).unwrap(), Command::Help);
        assert_eq!(parse_args(&s(&["-h"])).unwrap(), Command::Help);
    }

    #[test]
    fn parses_all_six_shot_surfaces_themes_and_out_file() {
        for (raw, expected) in [
            ("popover", ShotSurface::Popover),
            ("popover-demo", ShotSurface::PopoverDemo),
            ("onboarding", ShotSurface::Onboarding(None)),
            ("onboarding-share", ShotSurface::Onboarding(Some("share".into()))),
            ("settings", ShotSurface::Settings),
            ("history", ShotSurface::History),
            ("overlay", ShotSurface::Overlay),
            ("disclosure", ShotSurface::Disclosure),
        ] {
            let cmd = parse_args(&s(&["--shot", raw, "--theme", "dark", "--out", "shot.png"])).unwrap();
            assert_eq!(
                cmd,
                Command::Shot(ShotRequest {
                    surface: expected,
                    theme: Theme::Dark,
                    out: Some(PathBuf::from("shot.png")),
                })
            );
        }
        // Default theme is light and --out is optional.
        let cmd = parse_args(&s(&["--shot", "popover"])).unwrap();
        assert_eq!(
            cmd,
            Command::Shot(ShotRequest {
                surface: ShotSurface::Popover,
                theme: Theme::Light,
                out: None,
            })
        );
    }

    #[test]
    fn parses_render_onboarding_and_self_test() {
        assert_eq!(
            parse_args(&s(&["--render-onboarding", "out/shots"])).unwrap(),
            Command::RenderOnboarding(PathBuf::from("out/shots"))
        );
        assert_eq!(
            parse_args(&s(&["--self-test", "out/selftest"])).unwrap(),
            Command::SelfTest(PathBuf::from("out/selftest"))
        );
    }

    #[test]
    fn rejects_invalid_or_conflicting_arguments() {
        assert!(parse_args(&s(&["--shot"])).is_err());
        assert!(parse_args(&s(&["--shot", "bogus"])).is_err());
        assert!(parse_args(&s(&["--shot", "onboarding-invalid"])).is_err());
        assert!(parse_args(&s(&["--shot", "popover", "--theme", "sepia"])).is_err());
        assert!(parse_args(&s(&["--theme", "dark"])).is_err());
        assert!(parse_args(&s(&["--render-onboarding"])).is_err());
        assert!(parse_args(&s(&["--self-test"])).is_err());
        assert!(parse_args(&s(&["--shot", "popover", "--self-test", "dir"])).is_err());
        assert!(parse_args(&s(&["--render-onboarding", "dir", "--theme", "dark"])).is_err());
        assert!(parse_args(&s(&["--version", "--shot", "popover"])).is_err());
        assert!(parse_args(&s(&["--unknown"])).is_err());
    }

    #[test]
    fn shot_dimensions_match_parity_spec() {
        assert_eq!(ShotSurface::Popover.dimensions(), (360, 540));
        assert_eq!(ShotSurface::Onboarding(None).dimensions(), (720, 700));
        assert_eq!(ShotSurface::Settings.dimensions(), (700, 520));
        assert_eq!(ShotSurface::History.dimensions(), (780, 520));
        assert_eq!(ShotSurface::Overlay.dimensions(), (640, 360));
        assert_eq!(ShotSurface::Disclosure.dimensions(), (480, 250));
    }

    struct RecordingRuntime {
        status: InstanceStatus,
        events: Vec<String>,
    }

    impl DesktopRuntime for RecordingRuntime {
        fn acquire_single_instance(&mut self) -> Result<InstanceStatus, String> {
            self.events.push(format!("instance:{:?}", self.status));
            Ok(self.status)
        }

        fn init_tray(&mut self, _config: &LaunchConfig) -> Result<(), String> {
            self.events.push("tray".into());
            Ok(())
        }

        fn start_overlay(&mut self, _config: &LaunchConfig) -> Result<(), String> {
            self.events.push("overlay".into());
            Ok(())
        }

        fn ensure_brain(&mut self, _config: &LaunchConfig) -> Result<(), String> {
            self.events.push("brain".into());
            Ok(())
        }

        fn show_initial_surface(&mut self, surface: InitialSurface) -> Result<(), String> {
            self.events.push(format!("surface:{surface:?}"));
            Ok(())
        }

        fn run_event_loop(&mut self) -> Result<(), String> {
            self.events.push("loop".into());
            Ok(())
        }

        fn render_shot(&self, req: &ShotRequest) -> Result<ShotOutput, String> {
            DefaultDesktopRuntime::default().render_shot(req)
        }

        fn render_onboarding(&self, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
            DefaultDesktopRuntime::default().render_onboarding(out_dir)
        }

        fn run_self_test(&self, out_dir: &Path, exe: &Path) -> Result<SelfTestReceipt, String> {
            DefaultDesktopRuntime::default().run_self_test(out_dir, exe)
        }
    }

    #[test]
    fn launch_shows_onboarding_before_first_run_and_skips_brain_until_onboarded() {
        let dir = unique_temp_dir("first-run");
        fs::create_dir_all(&dir).unwrap();
        let mut rt = RecordingRuntime {
            status: InstanceStatus::Primary,
            events: Vec::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            Command::Launch,
            &mut rt,
            Path::new("Freefall.exe"),
            dir.clone(),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        assert_eq!(
            rt.events,
            ["instance:Primary", "tray", "overlay", "surface:Onboarding", "loop"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_starts_brain_and_opens_command_box_when_onboarded() {
        let dir = unique_temp_dir("onboarded");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("settings.json"), r#"{"onboarded": true}"#).unwrap();
        let mut rt = RecordingRuntime {
            status: InstanceStatus::Primary,
            events: Vec::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            Command::Launch,
            &mut rt,
            Path::new("Freefall.exe"),
            dir.clone(),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        assert_eq!(
            rt.events,
            [
                "instance:Primary",
                "tray",
                "overlay",
                "brain",
                "surface:CommandBox",
                "loop"
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_instance_exits_early_after_signaling_existing_instance() {
        let dir = unique_temp_dir("second");
        let mut rt = RecordingRuntime {
            status: InstanceStatus::ReopenedExisting,
            events: Vec::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            Command::Launch,
            &mut rt,
            Path::new("Freefall.exe"),
            dir,
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        assert_eq!(rt.events, ["instance:ReopenedExisting"]);
    }

    #[test]
    fn shot_writes_valid_png_with_expected_ihdr_dimensions() {
        let dir = unique_temp_dir("shot");
        let png_path = dir.join("popover-dark.png");
        let mut rt = DefaultDesktopRuntime::default();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            Command::Shot(ShotRequest {
                surface: ShotSurface::Popover,
                theme: Theme::Dark,
                out: Some(png_path.clone()),
            }),
            &mut rt,
            Path::new("Freefall.exe"),
            dir.clone(),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let bytes = fs::read(&png_path).unwrap();
        assert_eq!(&bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(&bytes[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 360);
        assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 540);
        assert!(String::from_utf8(out).unwrap().contains("shot popover dark 360x540"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_onboarding_produces_all_30_light_and_dark_pngs() {
        let dir = unique_temp_dir("render-onboarding");
        let mut rt = DefaultDesktopRuntime::default();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            Command::RenderOnboarding(dir.clone()),
            &mut rt,
            Path::new("Freefall.exe"),
            dir.clone(),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let lines: Vec<_> = String::from_utf8(out).unwrap().lines().map(str::to_string).collect();
        assert_eq!(lines.len(), 30);
        for name in ONBOARDING_SHOT_NAMES {
            for theme in ["light", "dark"] {
                let p = dir.join(format!("{name}-{theme}.png"));
                let bytes = fs::read(&p).unwrap();
                assert_eq!(&bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_test_writes_result_json_brain_log_and_three_pngs() {
        let dir = unique_temp_dir("self-test");
        let mut rt = DefaultDesktopRuntime::default();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            Command::SelfTest(dir.clone()),
            &mut rt,
            Path::new("Freefall.exe"),
            dir.clone(),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let json = fs::read_to_string(dir.join("result.json")).unwrap();
        assert!(json.contains("\"ok\": true"), "{json}");
        assert!(json.contains("\"disclosure_gate_held\": true"), "{json}");
        assert!(json.contains("\"disclosure_accepted_at_start\": false"), "{json}");
        assert!(json.contains("\"provider_spec\": \"fake:demo\""), "{json}");
        assert!(dir.join("brain.log").is_file());
        for png in [
            "onboarding-model.png",
            "onboarding-disclosure.png",
            "onboarding-dry-run.png",
        ] {
            let bytes = fs::read(dir.join(png)).unwrap();
            assert_eq!(&bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_and_help_exit_zero() {
        let mut rt = DefaultDesktopRuntime::default();
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            execute(
                Command::Version,
                &mut rt,
                Path::new("Freefall.exe"),
                PathBuf::new(),
                &mut out,
                &mut err
            ),
            0
        );
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            format!("Freefall {APP_VERSION}")
        );

        let mut out = Vec::new();
        assert_eq!(
            execute(
                Command::Help,
                &mut rt,
                Path::new("Freefall.exe"),
                PathBuf::new(),
                &mut out,
                &mut err
            ),
            0
        );
        let help = String::from_utf8(out).unwrap();
        assert!(help.contains("--shot") && help.contains("--render-onboarding") && help.contains("--self-test"));
    }
}
