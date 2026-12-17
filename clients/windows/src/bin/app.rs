//! Freefall desktop application for Windows (`Freefall.exe`).
//!
//! Launches with `windows_subsystem = "windows"` on Windows so Start Menu and
//! taskbar launches never flash a console window.
//!
//! Supported invocations:
//! - `Freefall` — normal single-instance desktop launch (tray + 60 Hz overlay +
//!   onboarding on first run or command box when onboarded + managed bundled brain)
//! - `Freefall --shot popover|popover-demo|onboarding[-step]|settings|history|overlay|disclosure
//!   [--theme light|dark] [--out FILE]`
//! - `Freefall --render-onboarding DIR`
//! - `Freefall --self-test DIR`
//! - `Freefall --version` / `-V`
//! - `Freefall --help` / `-h`
//!
//! Every desktop lifecycle operation routes through [`DesktopRuntime`]. The
//! [`DefaultDesktopRuntime`] renders `--shot` / `--render-onboarding` with the
//! real `ui` / `overlay` renderers, runs the real isolated `selftest`, and on
//! Windows drives the integrated desktop (`desktop` module): tray, window
//! host, overlay, hotkeys, audio and the managed brain.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use freefall_windows::brain;
use freefall_windows::selftest::{self, BrainSource, SelfTestConfig, SelfTestReport};
use freefall_windows::subcommands::{self, OverlayDemoArgs};
use freefall_windows::ui::settings::SettingsPane;
use freefall_windows::ui::{disclosure, history, onboarding, popover, settings};

/// Package version reported by `--version` and self-test receipts.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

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

/// Onboarding page names accepted by `--shot onboarding-<step>` (including
/// the legacy seven-page names `OnboardingStep::from_shot_name` maps).
const ONBOARDING_STEP_NAMES: [&str; 8] = [
    "agent",
    "model",
    "share",
    "permissions",
    "voice",
    "modes",
    "try",
    "practice",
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

    /// Theme of the shared `ui::theme` renderers (popover, disclosure).
    fn ui(self) -> freefall_windows::ui::theme::ThemeMode {
        match self {
            Self::Light => freefall_windows::ui::theme::ThemeMode::Light,
            Self::Dark => freefall_windows::ui::theme::ThemeMode::Dark,
        }
    }

    fn onboarding(self) -> onboarding::ThemeMode {
        match self {
            Self::Light => onboarding::ThemeMode::Light,
            Self::Dark => onboarding::ThemeMode::Dark,
        }
    }

    /// Theme of the Settings / History renderers.
    fn settings(self) -> settings::ThemeMode {
        match self {
            Self::Light => settings::ThemeMode::Light,
            Self::Dark => settings::ThemeMode::Dark,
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
                if ONBOARDING_STEP_NAMES.contains(&step) || ONBOARDING_SHOT_NAMES.contains(&step) {
                    Ok(Self::Onboarding(Some(step.to_string())))
                } else {
                    Err(format!(
                        "unknown onboarding shot {other:?} (expected agent, share, permissions, voice, practice, \
                         or one of the 15 --render-onboarding names such as 1-agent-chatgpt)"
                    ))
                }
            }
            other => Err(format!(
                "unknown --shot target {other:?} (expected popover, popover-demo, onboarding, settings, history, \
                 overlay, or disclosure)"
            )),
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
            "-h" | "--help" => return Ok(Command::Help),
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
               Surfaces: popover, popover-demo, onboarding[-<step>], settings, history, overlay,\n\
               disclosure. Prints the rendered PNG size in pixels.\n\
           Freefall --render-onboarding <DIR>\n\
               Render all 15 onboarding states in light and dark themes (30 PNGs) into DIR.\n\
           Freefall --self-test <DIR>\n\
               Run isolated first-launch onboarding, disclosure-gate, and Demo dry-run check\n\
               against a real brain on a free loopback port; writes result.json, brain.log\n\
               and 3 PNGs into DIR. Exits 1 unless the dry run really completed.\n\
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
        let brain_url = read_string_field(&state_dir, "brain_url").unwrap_or_else(|| DEFAULT_BRAIN_URL.to_string());
        let bundled_python = brain::bundled_python(exe);
        Self {
            state_dir,
            onboarded,
            brain_url,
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
    freefall_windows::state::json::default_local_app_data_dir()
}

/// Inspect `<state_dir>/settings.json` for `"onboarded": true` (the same file
/// `state::AppState` persists) without loading the whole app state.
pub fn read_onboarded_flag(state_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(state_dir.join("settings.json")) else {
        return false;
    };
    freefall_windows::state::json::JsonValue::parse(&raw)
        .ok()
        .and_then(|v| v.get("onboarded").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

fn read_string_field(state_dir: &Path, key: &str) -> Option<String> {
    let raw = fs::read_to_string(state_dir.join("settings.json")).ok()?;
    let value = freefall_windows::state::json::JsonValue::parse(&raw).ok()?;
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
}

/// Result of a single `--shot` render: the real PNG pixel size read from IHDR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotOutput {
    pub surface: String,
    pub theme: Theme,
    pub width: u32,
    pub height: u32,
    pub path: Option<PathBuf>,
}

/// Trait boundary connecting `Freefall.exe` to the desktop runtime.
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
    fn run_self_test(&self, out_dir: &Path, exe: &Path) -> Result<SelfTestReport, String>;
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
                let mut line = format!(
                    "shot {} {} {}x{}",
                    out.surface,
                    out.theme.as_str(),
                    out.width,
                    out.height
                );
                if let Some(p) = &out.path {
                    line.push(' ');
                    line.push_str(&p.display().to_string());
                }
                let _ = writeln!(stdout, "{line}");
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
            Ok(report) => {
                let _ = writeln!(stdout, "{}", report.to_json_pretty());
                if report.ok { 0 } else { 1 }
            }
            Err(err) => {
                let _ = writeln!(stderr, "Freefall --self-test: {err}");
                1
            }
        },
    }
}

/// Standard desktop launch sequence shared across runtimes.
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

// ---------------------------------------------------------------------------
// Real renderers for --shot / --render-onboarding
// ---------------------------------------------------------------------------

/// Read the pixel size from a PNG's IHDR chunk.
pub fn png_dimensions(png: &[u8]) -> Result<(u32, u32), String> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if png.len() < 24 || png[0..8] != SIGNATURE || &png[12..16] != b"IHDR" {
        return Err("renderer did not produce a PNG with an IHDR header".into());
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if width == 0 || height == 0 {
        return Err("renderer produced an empty PNG".into());
    }
    Ok((width, height))
}

/// Render the PNG bytes of one `--shot` surface with the integrated modules.
pub fn render_shot_png(surface: &ShotSurface, theme: Theme) -> Result<Vec<u8>, String> {
    Ok(match surface {
        ShotSurface::Popover => popover::render_popover_shot(theme.ui()),
        ShotSurface::PopoverDemo => popover::render_popover_demo_shot(theme.ui()),
        ShotSurface::Onboarding(step) => render_onboarding_shot_png(step.as_deref().unwrap_or("1-agent"), theme)?,
        ShotSurface::Settings => settings::render_settings_shot(SettingsPane::General, theme.settings()),
        ShotSurface::History => history::render_history_shot(theme.settings()),
        ShotSurface::Overlay => subcommands::render_overlay_demo_png(&OverlayDemoArgs {
            state: "showcase".into(),
            seconds: 0.0,
            sheet: false,
            theme: theme.as_str().into(),
            frame_file: None,
            out: None,
        }),
        ShotSurface::Disclosure => disclosure::render_disclosure_shot(theme.ui()),
    })
}

/// `ui::onboarding::render_named_shot` writes straight to a file; render into a
/// private scratch file and read the bytes back.
fn render_onboarding_shot_png(name: &str, theme: Theme) -> Result<Vec<u8>, String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!("freefall-shot-{}-{n}.png", std::process::id()));
    let result = onboarding::render_named_shot(name, theme.onboarding(), &scratch)
        .and_then(|()| fs::read(&scratch).map_err(|e| format!("cannot read {}: {e}", scratch.display())));
    let _ = fs::remove_file(&scratch);
    result
}

/// Default runtime: real renderers and self-test everywhere, plus the
/// integrated Windows desktop on Windows.
#[derive(Default)]
pub struct DefaultDesktopRuntime {
    /// Where `--self-test` gets its Demo brain; `None` = production discovery
    /// (bundled Python, `FREEFALL_PYTHON`, or a repo `.venv`; fails closed).
    self_test_brain: Option<BrainSource>,
    #[cfg(windows)]
    exe: PathBuf,
    #[cfg(windows)]
    instance: Option<freefall_windows::win::tray::SingleInstance>,
    #[cfg(windows)]
    desktop: Option<desktop::Desktop>,
}

impl DefaultDesktopRuntime {
    #[cfg_attr(not(windows), allow(unused_variables))]
    pub fn new(exe: &Path) -> Self {
        Self {
            self_test_brain: None,
            #[cfg(windows)]
            exe: exe.to_path_buf(),
            #[cfg(windows)]
            instance: None,
            #[cfg(windows)]
            desktop: None,
        }
    }

    #[cfg(test)]
    fn with_self_test_brain(source: BrainSource) -> Self {
        Self {
            self_test_brain: Some(source),
            #[cfg(windows)]
            exe: PathBuf::new(),
            #[cfg(windows)]
            instance: None,
            #[cfg(windows)]
            desktop: None,
        }
    }

    #[cfg(windows)]
    fn desktop(&mut self) -> Result<&mut desktop::Desktop, String> {
        self.desktop
            .as_mut()
            .ok_or_else(|| "desktop runtime not initialised (init_tray must run first)".to_string())
    }
}

impl DesktopRuntime for DefaultDesktopRuntime {
    fn acquire_single_instance(&mut self) -> Result<InstanceStatus, String> {
        #[cfg(windows)]
        {
            use freefall_windows::win::tray::{SingleInstance, SingleInstanceResult};
            match SingleInstance::acquire_or_signal_existing()? {
                SingleInstanceResult::Primary(guard) => {
                    self.instance = Some(guard);
                    Ok(InstanceStatus::Primary)
                }
                SingleInstanceResult::AlreadyRunning { .. } => Ok(InstanceStatus::ReopenedExisting),
            }
        }
        #[cfg(not(windows))]
        {
            Ok(InstanceStatus::Primary)
        }
    }

    fn init_tray(&mut self, config: &LaunchConfig) -> Result<(), String> {
        #[cfg(windows)]
        {
            freefall_windows::win::init()?;
            let mut desktop = desktop::Desktop::new(&self.exe, config)?;
            desktop.start_tray()?;
            self.desktop = Some(desktop);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = config;
            Err(
                "Freefall desktop GUI runs on Windows only; use --shot, --render-onboarding, --self-test, --version, or --help"
                    .into(),
            )
        }
    }

    fn start_overlay(&mut self, _config: &LaunchConfig) -> Result<(), String> {
        #[cfg(windows)]
        {
            self.desktop()?.start_companion();
        }
        Ok(())
    }

    fn ensure_brain(&mut self, _config: &LaunchConfig) -> Result<(), String> {
        #[cfg(windows)]
        {
            self.desktop()?.ensure_brain();
        }
        Ok(())
    }

    fn show_initial_surface(&mut self, surface: InitialSurface) -> Result<(), String> {
        #[cfg(windows)]
        {
            self.desktop()?.show_initial(surface);
        }
        #[cfg(not(windows))]
        let _ = surface;
        Ok(())
    }

    fn run_event_loop(&mut self) -> Result<(), String> {
        #[cfg(windows)]
        {
            let result = self.desktop()?.run();
            // Clean shutdown: windows, overlay, hotkeys, audio and the owned
            // brain go down with the desktop; the instance mutex last.
            self.desktop = None;
            self.instance = None;
            result
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    fn render_shot(&self, req: &ShotRequest) -> Result<ShotOutput, String> {
        let png = render_shot_png(&req.surface, req.theme)?;
        let (width, height) = png_dimensions(&png)?;
        if let Some(out_path) = &req.out {
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            fs::write(out_path, &png).map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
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
        onboarding::render_onboarding_dir(out_dir)
    }

    fn run_self_test(&self, out_dir: &Path, _exe: &Path) -> Result<SelfTestReport, String> {
        fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
        let mut config = SelfTestConfig::new(out_dir);
        if let Some(source) = &self.self_test_brain {
            config.brain_source = source.clone();
        }
        // The report says ok only when the real dry run completed end-to-end.
        Ok(selftest::run_self_test(&config))
    }
}

// ---------------------------------------------------------------------------
// OS-neutral desktop model: AppState -> view-state projections and the
// action -> command mapping the Windows runtime dispatches (tested anywhere).
// ---------------------------------------------------------------------------

mod desktop_model {
    #![cfg_attr(not(windows), allow(dead_code))]

    use freefall_client_core::protocol::Mode;
    use freefall_windows::state::app_state::{self as st, AppState};
    use freefall_windows::state::task_book;
    use freefall_windows::ui::canvas::Rect;
    use freefall_windows::ui::disclosure::{self, DisclosureConsent, DisclosureState};
    use freefall_windows::ui::history::{self, HistoryState, HistoryStep};
    use freefall_windows::ui::popover::{self, InputMode, PopoverAction, PopoverState, StepSummary, TaskSummary};
    use freefall_windows::ui::settings::{self, SettingsAction, SettingsEffect, SettingsPane, SettingsState};
    use freefall_windows::ui::theme::BuddyState;
    use freefall_windows::ui::widgets::StepGlyphStatus;

    /// The desktop windows the runtime hosts.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Surface {
        Popover,
        Onboarding,
        Settings,
        History,
        Disclosure,
    }

    /// Work queued from tray / window / hotkey / overlay callbacks and run by
    /// the UI thread between messages (never inside a window procedure).
    #[derive(Debug, Clone, PartialEq)]
    pub enum UiCommand {
        TogglePopover {
            anchor: Option<Rect>,
        },
        OpenCommandBox,
        /// Second launch or tray "Open Freefall": onboarding until onboarded.
        Reopen,
        Open(Surface),
        Close(Surface),
        SelectMode(InputMode),
        Ask {
            text: String,
            replay: bool,
        },
        ToggleMic,
        TalkDown,
        TalkUp,
        StopAll,
        DisclosureAccepted,
        OnboardingFinished,
        SettingsChanged,
        SpeakTest,
        MicTest(bool),
        OpenUri(String),
        ClearMemory,
        ReloadShortcuts,
        RestartBrain,
        CheckForUpdates,
        Quit,
    }

    pub fn input_mode(mode: Mode) -> InputMode {
        match mode {
            Mode::DryRun => InputMode::DryRun,
            Mode::Background => InputMode::Background,
            Mode::Drive => InputMode::Drive,
            Mode::Guide => InputMode::Guide,
        }
    }

    pub fn protocol_mode(mode: InputMode) -> Mode {
        match mode {
            InputMode::DryRun => Mode::DryRun,
            InputMode::Background => Mode::Background,
            InputMode::Drive => Mode::Drive,
            InputMode::Guide => Mode::Guide,
        }
    }

    fn settings_mode(mode: Mode) -> settings::InputMode {
        match mode {
            Mode::DryRun => settings::InputMode::DryRun,
            Mode::Background => settings::InputMode::Background,
            Mode::Drive => settings::InputMode::Drive,
            Mode::Guide => settings::InputMode::Guide,
        }
    }

    fn mode_from_settings(mode: settings::InputMode) -> Mode {
        match mode {
            settings::InputMode::DryRun => Mode::DryRun,
            settings::InputMode::Background => Mode::Background,
            settings::InputMode::Drive => Mode::Drive,
            settings::InputMode::Guide => Mode::Guide,
        }
    }

    fn connection(status: &st::ConnectionStatus) -> popover::ConnectionStatus {
        match status {
            st::ConnectionStatus::Off => popover::ConnectionStatus::Off,
            st::ConnectionStatus::Connecting => popover::ConnectionStatus::Connecting,
            st::ConnectionStatus::Connected => popover::ConnectionStatus::Connected,
            st::ConnectionStatus::Unreachable(why) => popover::ConnectionStatus::Unreachable(why.clone()),
        }
    }

    fn buddy(label: st::BuddyState) -> BuddyState {
        match label {
            st::BuddyState::Idle => BuddyState::Idle,
            st::BuddyState::Listening => BuddyState::Listening,
            st::BuddyState::Thinking => BuddyState::Thinking,
            st::BuddyState::Working => BuddyState::Working,
            st::BuddyState::Waiting => BuddyState::Waiting,
            st::BuddyState::Paused => BuddyState::Paused,
            st::BuddyState::Error => BuddyState::Error,
            st::BuddyState::Done => BuddyState::Done,
        }
    }

    fn glyph(status: task_book::StepStatus) -> StepGlyphStatus {
        match status {
            task_book::StepStatus::Done => StepGlyphStatus::Done,
            task_book::StepStatus::Active => StepGlyphStatus::Active,
            task_book::StepStatus::Waiting => StepGlyphStatus::Waiting,
            task_book::StepStatus::Todo => StepGlyphStatus::Todo,
            task_book::StepStatus::Failed => StepGlyphStatus::Failed,
        }
    }

    fn history_status(status: task_book::StepStatus) -> history::StepStatus {
        match status {
            task_book::StepStatus::Done => history::StepStatus::Done,
            task_book::StepStatus::Active => history::StepStatus::Active,
            task_book::StepStatus::Waiting => history::StepStatus::Waiting,
            task_book::StepStatus::Todo => history::StepStatus::Todo,
            task_book::StepStatus::Failed => history::StepStatus::Failed,
        }
    }

    fn step_total_ms(step: &task_book::Step) -> f64 {
        [step.see, step.send, step.think, step.act, step.app, step.check]
            .into_iter()
            .flatten()
            .sum()
    }

    /// "just now", "5 min ago", "3 h ago", "2 d ago".
    pub fn age_label(started_s: f64, now_s: f64) -> String {
        let age = (now_s - started_s).max(0.0);
        if age < 60.0 {
            "just now".into()
        } else if age < 3600.0 {
            format!("{} min ago", (age / 60.0).floor() as u64)
        } else if age < 86_400.0 {
            format!("{} h ago", (age / 3600.0).floor() as u64)
        } else {
            format!("{} d ago", (age / 86_400.0).floor() as u64)
        }
    }

    fn task_summary(task: &task_book::TaskRecord, now_s: f64) -> TaskSummary {
        TaskSummary {
            id: task.id.clone(),
            title: task.title.clone(),
            landed: task.state == "done" && task.steps.iter().all(|s| s.ok),
            duration_s: (task.ended.unwrap_or(now_s) - task.started).max(0.0),
            age_label: age_label(task.started, now_s),
            steps: task
                .steps
                .iter()
                .map(|s| StepSummary {
                    id: s.id.clone(),
                    text: s.text.clone(),
                    status: glyph(s.status),
                    total_ms: step_total_ms(s),
                })
                .collect(),
        }
    }

    /// Project live [`AppState`] onto the Command Box view, keeping the
    /// view-local parts (typed text, focus, scroll, height clamp) of `prev`.
    pub fn popover_state(app: &AppState, prev: &PopoverState, now_s: f64) -> PopoverState {
        let mut s = prev.clone();
        s.status = connection(&app.status);
        s.label = buddy(app.label);
        s.microphone_open = app.listening;
        s.listening = app.listening;
        s.brain_note = app.brain_note.clone();
        s.sending_text = app.sending_text();
        s.model_offer = app.model_offer().map(|o| popover::ModelOffer {
            provider: o.provider,
            title: o.title,
            note: o.note,
        });
        s.talk_shortcut_display = app.settings.companion.talk.display();
        s.talk_moved_note = app.talk_moved_note.clone();
        s.shortcut_note = app.shortcut_note.clone().or_else(|| app.open_shortcut_note.clone());
        s.update_note = app.update_note.clone();
        s.live = app.live;
        s.live_detail = app.live_detail.clone();
        s.live_disabled_reason = app
            .voice_kept_local()
            .then(|| "Voice stays on this PC, so Live is off".to_string());
        s.mode = input_mode(app.effective_mode());
        s.drive_consent = app.settings.drive_consent;
        s.is_demo_model = app.settings.provider == "Demo";
        s.answer = app.answer.clone();
        s.answer_is_problem = app.answer_is_problem;
        s.answer_note = app.answer_note.clone();
        s.current = app.current_task().map(|t| task_summary(t, now_s));
        s.countdown_s = u32::from(app.settings.countdown);
        s.recent = app.recent_tasks().into_iter().map(|t| task_summary(t, now_s)).collect();
        s
    }

    /// Project persisted task history onto the History window.
    pub fn history_state(app: &AppState, prev: &HistoryState, now_s: f64) -> HistoryState {
        let tasks = app
            .tasks
            .iter()
            .map(|t| history::TaskRecord {
                id: t.id.clone(),
                run: t.run.clone(),
                title: t.title.clone(),
                state: t.state.clone(),
                started_ms: (t.started * 1000.0) as i64,
                ended_ms: t.ended.map(|e| (e * 1000.0) as i64),
                mode: t.mode.clone(),
                notes: t.notes.clone(),
                steps: t
                    .steps
                    .iter()
                    .map(|s| {
                        let mut step = HistoryStep::new(
                            s.id.clone(),
                            s.line.clone(),
                            s.text.clone(),
                            history_status(s.status),
                            [s.see, s.send, s.think, s.act, s.app, s.check],
                            s.waited_ms,
                        );
                        step.ok = s.ok;
                        step.via = s.via.clone();
                        step
                    })
                    .collect(),
            })
            .collect();
        HistoryState {
            tasks,
            selection: prev.selection.clone(),
            query: prev.query.clone(),
            now_ms: (now_s * 1000.0) as i64,
            tz_offset_s: prev.tz_offset_s,
            copied_feedback: prev.copied_feedback,
        }
    }

    /// Project the live recipients and consent onto the Disclosure modal.
    pub fn disclosure_state(app: &AppState) -> DisclosureState {
        let recipients = app.shown_recipients();
        let consent = DisclosureConsent::from_stored(app.settings.disclosure_recipients.clone());
        let new_recipients = if app.settings.disclosure_recipients.is_some() {
            consent.unaccepted(&recipients)
        } else {
            Vec::new()
        };
        DisclosureState {
            recipients,
            new_recipients,
            voice_local: app.voice_stays_local() || app.settings.voice_local,
            memory_on: app.settings.companion.memory_enabled,
            capture_mode: match app.settings.capture_mode {
                st::CaptureMode::Screen => disclosure::CaptureMode::Screen,
                st::CaptureMode::App => disclosure::CaptureMode::App,
            },
            private_app: app.settings.private_app.clone(),
            consent,
            ..DisclosureState::default()
        }
    }

    /// Project persisted settings onto the Settings window (view-local pane
    /// and scroll come from `prev`).
    pub fn settings_state(app: &AppState, prev: &SettingsState) -> SettingsState {
        let s = &app.settings;
        SettingsState {
            pane: prev.pane,
            scroll_offset: prev.scroll_offset,
            mode: settings_mode(s.mode),
            speed: s.speed,
            show_buddy: s.show_buddy,
            follow_cursor: s.follow_cursor,
            drawing_on: s.drawing_on,
            drawings_visible: s.drawings_visible,
            update_daily: s.update_daily,
            auto_start_brain: s.auto_start_brain,
            brain_url: s.brain_url.clone(),
            brain_note: app.brain_note.clone(),
            voice_local: s.voice_local,
            stt_language: s.voice_language.clone(),
            speech_model: s.speech_model.clone(),
            voice_on: s.voice_on,
            voice_name: s.voice_name.clone(),
            voice_rate: s.voice_rate,
            provider: s.provider.clone(),
            model: s.model.clone(),
            confirm_risky: s.confirm_risky,
            countdown_s: s.countdown,
            drive_consent: s.drive_consent,
            private_app: s.private_app.clone(),
            let_model_see_freefall: s.let_model_see_freefall,
            memory_enabled: s.companion.memory_enabled,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            mic_testing: prev.mic_testing,
            mic_level: prev.mic_level,
            ..prev.clone()
        }
    }

    /// Write the Settings window's edits back into persisted [`AppState`]
    /// settings. Returns true when anything changed.
    pub fn apply_settings(app: &mut AppState, view: &SettingsState) -> bool {
        let before = app.settings.to_json();
        {
            let s = &mut app.settings;
            s.speed = view.speed;
            s.show_buddy = view.show_buddy;
            s.follow_cursor = view.follow_cursor;
            s.drawing_on = view.drawing_on;
            s.drawings_visible = view.drawings_visible;
            s.update_daily = view.update_daily;
            s.auto_start_brain = view.auto_start_brain;
            s.voice_local = view.voice_local;
            s.voice_language = view.stt_language.clone();
            s.speech_model = view.speech_model.clone();
            s.voice_on = view.voice_on;
            s.voice_rate = view.voice_rate;
            s.confirm_risky = view.confirm_risky;
            s.let_model_see_freefall = view.let_model_see_freefall;
            s.companion.memory_enabled = view.memory_enabled;
        }
        app.set_countdown(view.countdown_s);
        app.set_drive_consent(view.drive_consent);
        app.set_mode(mode_from_settings(view.mode));
        let changed = app.settings.to_json() != before;
        if changed {
            let _ = app.save_settings();
        }
        changed
    }

    /// Global effect of a Command Box action (view-local ones return `None`).
    pub fn popover_command(action: &PopoverAction) -> Option<UiCommand> {
        Some(match action {
            PopoverAction::OpenSettings | PopoverAction::AcceptModelOffer | PopoverAction::OpenOtherModels => {
                UiCommand::Open(Surface::Settings)
            }
            PopoverAction::ChangeShortcut => UiCommand::Open(Surface::Settings),
            PopoverAction::OpenHistory | PopoverAction::SelectRecentTask(_) => UiCommand::Open(Surface::History),
            PopoverAction::RetryBrain => UiCommand::RestartBrain,
            PopoverAction::ToggleMic => UiCommand::ToggleMic,
            PopoverAction::SubmitAsk(text) => UiCommand::Ask {
                text: text.clone(),
                replay: false,
            },
            PopoverAction::DownloadUpdate => UiCommand::CheckForUpdates,
            PopoverAction::SelectMode(mode) => UiCommand::SelectMode(*mode),
            PopoverAction::StopTask => UiCommand::StopAll,
            PopoverAction::Quit => UiCommand::Quit,
            _ => return None,
        })
    }

    /// Global effect of a Settings state transition.
    pub fn settings_command(effect: &SettingsEffect) -> Option<UiCommand> {
        Some(match effect {
            SettingsEffect::BrainSettingsChanged | SettingsEffect::ReconnectBrain | SettingsEffect::RestartBrain => {
                UiCommand::RestartBrain
            }
            SettingsEffect::RunOnboardingAgain => UiCommand::Open(Surface::Onboarding),
            SettingsEffect::StartMicTest => UiCommand::MicTest(true),
            SettingsEffect::StopMicTest => UiCommand::MicTest(false),
            SettingsEffect::PlayTestReply => UiCommand::SpeakTest,
            SettingsEffect::ShortcutsChanged => UiCommand::ReloadShortcuts,
            SettingsEffect::ClearMemory => UiCommand::ClearMemory,
            SettingsEffect::OpenSystemSettings(uri) | SettingsEffect::OpenUrl(uri) => UiCommand::OpenUri(uri.clone()),
            SettingsEffect::CheckForUpdates | SettingsEffect::InstallUpdate => UiCommand::CheckForUpdates,
            _ => return None,
        })
    }

    /// Map a Settings hit-region id to the action it triggers.
    pub fn settings_action(id: &str, s: &SettingsState) -> Option<SettingsAction> {
        if let Some(slug) = id.strip_prefix("pane:") {
            return SettingsPane::ALL
                .into_iter()
                .find(|p| p.slug() == slug)
                .map(SettingsAction::SelectPane);
        }
        if let Some(wire) = id.strip_prefix("general:mode:") {
            return settings::InputMode::ALL
                .into_iter()
                .find(|m| m.wire_name() == wire)
                .map(SettingsAction::SetInputMode);
        }
        if let Some(model) = id.strip_prefix("voice:select_model:") {
            return Some(SettingsAction::SelectSpeechModel(model.to_string()));
        }
        if let Some(model) = id.strip_prefix("voice:download_model:") {
            return Some(SettingsAction::DownloadSpeechModel(model.to_string()));
        }
        if let Some(model) = id.strip_prefix("voice:remove_model:") {
            return Some(SettingsAction::RemoveSpeechModel(model.to_string()));
        }
        if let Some(app) = id.strip_prefix("privacy:remove_notes:") {
            return Some(SettingsAction::RequestRemoveAppNotes(app.to_string()));
        }
        Some(match id {
            "general:show_buddy" => SettingsAction::SetShowBuddy(!s.show_buddy),
            "general:follow_cursor" => SettingsAction::SetFollowCursor(!s.follow_cursor),
            "general:drawing_on" => SettingsAction::SetDrawingOn(!s.drawing_on),
            "general:drawings_visible" => SettingsAction::SetDrawingsVisible(!s.drawings_visible),
            "general:launch_at_sign_in" => SettingsAction::SetLaunchAtSignIn(!s.launch_at_sign_in),
            "general:auto_start_brain" => SettingsAction::SetAutoStartBrain(!s.auto_start_brain),
            "general:open_brain_log" => SettingsAction::OpenBrainLog,
            "general:run_onboarding" => SettingsAction::RunOnboardingAgain,
            "voice:mic_test" => SettingsAction::ToggleMicTest,
            "voice:voice_local" => SettingsAction::SetVoiceLocal(!s.voice_local),
            "voice:play_test" => SettingsAction::PlayTestReply,
            "voice:cancel_download" => SettingsAction::CancelSpeechDownload,
            "models:check_chatgpt" => SettingsAction::CheckChatGptPlan,
            "models:replace_key" => SettingsAction::BeginReplaceKey,
            "safety:confirm_risky" => SettingsAction::SetConfirmRisky(!s.confirm_risky),
            "safety:drive_consent" => SettingsAction::SetDriveConsent(!s.drive_consent),
            "safety:countdown_inc" => SettingsAction::IncrementCountdown,
            "safety:countdown_dec" => SettingsAction::DecrementCountdown,
            "shortcuts:reset_defaults" => SettingsAction::RestoreDefaultShortcuts,
            "privacy:let_model_see" => SettingsAction::SetLetModelSeeFreefall(!s.let_model_see_freefall),
            "privacy:memory_enabled" => SettingsAction::SetMemoryEnabled(!s.memory_enabled),
            "privacy:clear_memory" => SettingsAction::ClearMemory,
            "privacy:confirm_remove_notes" => SettingsAction::ConfirmRemoveAppNotes,
            "privacy:cancel_remove_notes" => SettingsAction::CancelRemoveAppNotes,
            "about:update_daily" => SettingsAction::SetUpdateDaily(!s.update_daily),
            "about:check_updates" => SettingsAction::CheckForUpdates,
            "about:install_update" => SettingsAction::InstallUpdate,
            "about:link_github" => SettingsAction::OpenExternalLink("https://github.com/freefall-ai/freefall"),
            "about:link_issues" => SettingsAction::OpenExternalLink("https://github.com/freefall-ai/freefall/issues"),
            "about:link_security" => {
                SettingsAction::OpenExternalLink("https://github.com/freefall-ai/freefall/security")
            }
            _ => return None,
        })
    }
}

// ---------------------------------------------------------------------------
// Windows integrated desktop runtime
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod desktop {
    use std::cell::RefCell;
    use std::collections::{BTreeSet, VecDeque};
    use std::mem::size_of;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use freefall_client_core::protocol::Mode;
    use freefall_windows::audio::mic::{ChunkCallback, LevelCallback, MicController, PcmSink};
    use freefall_windows::audio::tts::SpeechEngine;
    use freefall_windows::brain::{self, Ensured};
    use freefall_windows::draw::DrawingStore;
    use freefall_windows::hooks::{self, Pumped};
    use freefall_windows::overlay::{self, BuddyModel, OverlayLayerKind};
    use freefall_windows::state::app_state::{self as st, AppState, AskOutcome, ConnectionStatus};
    use freefall_windows::state::creds::CredentialStore;
    use freefall_windows::state::json::{default_user_freefall_dir, now_epoch_secs};
    use freefall_windows::state::readiness::{MicrophoneGrant, Permissions};
    use freefall_windows::state::shortcuts::HotkeyEvent;
    use freefall_windows::ui::canvas::{Canvas, Point, Rect, Size};
    use freefall_windows::ui::disclosure::{self, DisclosureAction, DisclosureLayout, DisclosureState, DisclosureView};
    use freefall_windows::ui::history::{self, HistoryAction, HistoryEffect, HistoryLayout, HistoryState};
    use freefall_windows::ui::onboarding::{
        self, CaptureScopeChoice, OnboardingAction, OnboardingMode, OnboardingScene, OnboardingState,
        WindowsPermissions,
    };
    use freefall_windows::ui::popover::{
        CommandBox, PopoverAction, PopoverLayout, PopoverState, PopoverView, TrayStatus,
    };
    use freefall_windows::ui::settings::{self, SettingsAction, SettingsEffect, SettingsLayout, SettingsState};
    use freefall_windows::ui::theme::ThemeMode;
    use freefall_windows::win::audio::{VoicePlayer, WasapiMicStreamer, WinAudioInputs};
    use freefall_windows::win::creds::WinCredentialStore;
    use freefall_windows::win::hotkeys::{HotkeyManager, probe_windows_input};
    use freefall_windows::win::overlay::{OverlayConfig, WinOverlay};
    use freefall_windows::win::startup;
    use freefall_windows::win::tray::{TrayAction, TrayController, TrayViewState};
    use freefall_windows::win::tts::SapiSystemSpeech;
    use freefall_windows::win::window_host::{
        HostEvent, HostHandle, HostHandler, MouseButton, WindowConfig, WindowHost, monitor_work_areas,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Shell::{SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, KillTimer, MSG, PostThreadMessageW, SW_SHOWNORMAL, SetTimer, TranslateMessage,
        WM_APP, WM_TIMER,
    };
    use windows::core::{HSTRING, PCWSTR};

    use super::desktop_model::{self, Surface, UiCommand};
    use super::{InitialSurface, LaunchConfig, STATE_DIR_ENV};

    const WM_APP_DRAIN: u32 = WM_APP + 201;
    const POLL_INTERVAL_MS: u32 = 25;

    const VK_BACK: u16 = 0x08;
    const VK_END: u16 = 0x23;
    const VK_HOME: u16 = 0x24;
    const VK_LEFT: u16 = 0x25;
    const VK_RIGHT: u16 = 0x27;
    const VK_DELETE: u16 = 0x2E;

    /// Thread-safe queue of [`UiCommand`]s + UI-thread wake handle so callbacks
    /// from Win32 WndProcs or background overlay threads never re-entrantly
    /// borrow desktop state.
    #[derive(Clone)]
    struct CommandBus {
        queue: Arc<Mutex<VecDeque<UiCommand>>>,
        ui_thread_id: u32,
    }

    impl CommandBus {
        fn new(ui_thread_id: u32) -> Self {
            Self {
                queue: Arc::new(Mutex::new(VecDeque::new())),
                ui_thread_id,
            }
        }

        fn push(&self, cmd: UiCommand) {
            self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(cmd);
            // SAFETY: wakes GetMessageW on the UI thread immediately.
            unsafe {
                let _ = PostThreadMessageW(self.ui_thread_id, WM_APP_DRAIN, WPARAM(0), LPARAM(0));
            }
        }

        fn drain(&self) -> Vec<UiCommand> {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.drain(..).collect()
        }
    }

    /// UI-thread view models shared between [`Desktop`] and the live [`WindowHost`] handlers.
    struct SharedUi {
        app: AppState,
        exe: PathBuf,
        popover: PopoverState,
        onboarding: OnboardingState,
        settings: SettingsState,
        history: HistoryState,
        disclosure: DisclosureState,
        popover_visible: bool,
    }

    impl SharedUi {
        fn sync_projections(&mut self) {
            let now = now_epoch_secs();
            self.popover = desktop_model::popover_state(&self.app, &self.popover, now);
            self.history = desktop_model::history_state(&self.app, &self.history, now);
            self.disclosure = desktop_model::disclosure_state(&self.app);
            self.settings = desktop_model::settings_state(&self.app, &self.settings);
            self.settings.launch_at_sign_in = startup::is_launch_at_signin_enabled();
        }
    }

    /// Integrated Windows desktop runtime owning tray, all 5 native windows,
    /// 60 Hz companion overlay, guide drawing store, global hotkeys, lazy
    /// WASAPI/SAPI audio, and the managed bundled brain.
    pub struct Desktop {
        exe: PathBuf,
        bus: CommandBus,
        shared: Rc<RefCell<SharedUi>>,
        tray: Option<TrayController>,
        buddy_model: Arc<Mutex<BuddyModel>>,
        overlay: Option<WinOverlay>,
        drawings: DrawingStore,
        hotkeys: Option<HotkeyManager>,
        /// Strictly lazy, PTT-only microphone controller (never opened at launch).
        mic: Option<MicController<WasapiMicStreamer, WinAudioInputs>>,
        /// Lazy 24 kHz voice playback sink (constructed only on first use).
        voice_player: Option<VoicePlayer>,
        /// Lazy SAPI5 spoken-reply engine (constructed only when speaking).
        sapi_tts: Option<SapiSystemSpeech>,
        /// Managed bundled brain (started only once onboarded; stopped on Drop).
        brain: Option<Ensured>,
        popover_win: Option<WindowHost>,
        onboarding_win: Option<WindowHost>,
        settings_win: Option<WindowHost>,
        history_win: Option<WindowHost>,
        disclosure_win: Option<WindowHost>,
    }

    impl Desktop {
        pub fn new(exe: &Path, config: &LaunchConfig) -> Result<Self, String> {
            // SAFETY: reads current thread id on the UI thread.
            let ui_thread_id = unsafe { GetCurrentThreadId() };
            let bus = CommandBus::new(ui_thread_id);

            let state_dir = &config.state_dir;
            let memory_dir = if std::env::var_os(STATE_DIR_ENV).is_some_and(|v| !v.is_empty()) {
                state_dir.join("memory")
            } else {
                default_user_freefall_dir()
            };
            let creds: Arc<dyn CredentialStore> = Arc::new(WinCredentialStore::new());
            let input_probe = probe_windows_input();
            let app = AppState::load(
                state_dir.join("settings.json"),
                state_dir.join("history.json"),
                state_dir.join("readiness.json"),
                memory_dir,
                state_dir.clone(),
                creds,
                input_probe,
            );

            let onboarding = build_onboarding_state(&app);
            let mut shared_ui = SharedUi {
                app,
                exe: exe.to_path_buf(),
                popover: PopoverState::default(),
                onboarding,
                settings: SettingsState::default(),
                history: HistoryState::default(),
                disclosure: DisclosureState::default(),
                popover_visible: false,
            };
            shared_ui.sync_projections();

            let buddy_model = Arc::new(Mutex::new(BuddyModel::new(
                overlay::Point::ZERO,
                overlay::monotonic_now(),
            )));

            Ok(Self {
                exe: exe.to_path_buf(),
                bus,
                shared: Rc::new(RefCell::new(shared_ui)),
                tray: None,
                buddy_model,
                overlay: None,
                drawings: DrawingStore::new(),
                hotkeys: None,
                mic: None,
                voice_player: None,
                sapi_tts: None,
                brain: None,
                popover_win: None,
                onboarding_win: None,
                settings_win: None,
                history_win: None,
                disclosure_win: None,
            })
        }

        pub fn start_tray(&mut self) -> Result<(), String> {
            let initial = self.build_tray_view_state();
            let bus = self.bus.clone();
            let tray = TrayController::create(initial, move |action| match action {
                TrayAction::TogglePopover { icon_rect } => {
                    bus.push(UiCommand::TogglePopover { anchor: icon_rect });
                }
                TrayAction::OpenCommandBox => bus.push(UiCommand::OpenCommandBox),
                TrayAction::ReopenCommandBox => bus.push(UiCommand::Reopen),
                TrayAction::SelectMode(m) => bus.push(UiCommand::SelectMode(m)),
                TrayAction::CheckForUpdates => bus.push(UiCommand::CheckForUpdates),
                TrayAction::RollbackUpdate => bus.push(UiCommand::Open(Surface::Settings)),
                TrayAction::OpenSettings => bus.push(UiCommand::Open(Surface::Settings)),
                TrayAction::OpenHistory => bus.push(UiCommand::Open(Surface::History)),
                TrayAction::Quit => bus.push(UiCommand::Quit),
            })?;
            self.tray = Some(tray);
            Ok(())
        }

        /// Start the 60 Hz layered overlay and global hotkeys (best-effort so
        /// missing permissions or blocked hotkeys degrade gracefully into UI notes).
        pub fn start_companion(&mut self) {
            let (cfg, show_buddy) = {
                let s = self.shared.borrow();
                let set = &s.app.settings;
                (
                    OverlayConfig {
                        layer: OverlayLayerKind::Companion,
                        visible_to_capture: set.let_model_see_freefall,
                        drawings_visible: set.drawings_visible,
                        private_mode: set.capture_mode == st::CaptureMode::App,
                        scheme_override: None,
                    },
                    set.show_buddy,
                )
            };

            let bus_stop = self.bus.clone();
            let on_stop: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                bus_stop.push(UiCommand::StopAll);
            });
            if let Ok(ov) = WinOverlay::start(Arc::clone(&self.buddy_model), cfg, Some(on_stop)) {
                if !show_buddy {
                    ov.hide();
                }
                self.overlay = Some(ov);
            }

            self.start_hotkeys();
        }

        fn start_hotkeys(&mut self) {
            self.hotkeys = None;
            let (talk, stop, open) = {
                let s = self.shared.borrow();
                let c = &s.app.settings.companion;
                (c.talk.clone(), c.stop.clone(), c.open.clone())
            };
            match HotkeyManager::start(talk, stop, open) {
                Ok(mgr) => {
                    let report = mgr.report().clone();
                    {
                        let mut s = self.shared.borrow_mut();
                        s.app.shortcut_note = report.talk_problem;
                        s.app.open_shortcut_note = report.open_problem;
                        s.sync_projections();
                    }
                    self.hotkeys = Some(mgr);
                }
                Err(err) => {
                    let mut s = self.shared.borrow_mut();
                    s.app.shortcut_note = Some(err);
                    s.sync_projections();
                }
            }
            self.refresh_tray();
        }

        pub fn ensure_brain(&mut self) {
            let (url, auto_start) = {
                let s = self.shared.borrow();
                (s.app.settings.brain_url.clone(), s.app.settings.auto_start_brain)
            };
            if !auto_start {
                return;
            }
            match brain::ensure(&url, &self.exe, brain::START_WAIT) {
                Ok(ensured) => {
                    let running = ensured.started.is_some()
                        || freefall_client_core::transport::loopback_addr(&ensured.url)
                            .map(brain::listening)
                            .unwrap_or(false);
                    self.brain = Some(ensured);
                    let mut s = self.shared.borrow_mut();
                    s.app.brain_running = running;
                    s.app.brain_note = None;
                    s.app.status = if running {
                        ConnectionStatus::Connected
                    } else {
                        ConnectionStatus::Off
                    };
                    s.sync_projections();
                }
                Err(err) => {
                    let mut s = self.shared.borrow_mut();
                    s.app.brain_running = false;
                    s.app.brain_note = Some(err.clone());
                    s.app.status = ConnectionStatus::Unreachable(err);
                    s.sync_projections();
                }
            }
            self.refresh_tray();
            self.repaint_open_windows();
        }

        pub fn show_initial(&mut self, surface: InitialSurface) {
            match surface {
                InitialSurface::Onboarding => self.open_surface(Surface::Onboarding),
                InitialSurface::CommandBox => self.show_popover(self.tray.as_ref().and_then(TrayController::icon_rect)),
            }
        }

        pub fn run(&mut self) -> Result<(), String> {
            // Periodic lightweight timer drains global hotkey events and updates
            // live UI without busy-spinning.
            // SAFETY: UI thread timer cleared with KillTimer before run() returns.
            let timer_id = unsafe { SetTimer(None, 0, POLL_INTERVAL_MS, None) };

            let mut msg = MSG::default();
            // SAFETY: standard Win32 thread message loop.
            unsafe {
                while hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) == Pumped::Message {
                    if msg.message != WM_APP_DRAIN && msg.message != WM_TIMER {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    self.poll_hotkeys();
                    self.drain_commands();
                }
                if timer_id != 0 {
                    let _ = KillTimer(None, timer_id);
                }
            }

            self.shutdown();
            Ok(())
        }

        fn poll_hotkeys(&mut self) {
            let events = match &self.hotkeys {
                Some(mgr) => mgr.drain(),
                None => return,
            };
            for ev in events {
                let cmd = match ev {
                    HotkeyEvent::TalkDown => UiCommand::TalkDown,
                    HotkeyEvent::TalkUp => UiCommand::TalkUp,
                    HotkeyEvent::StopTriggered => UiCommand::StopAll,
                    HotkeyEvent::OpenTriggered => UiCommand::OpenCommandBox,
                };
                self.bus.push(cmd);
            }
        }

        fn drain_commands(&mut self) {
            for cmd in self.bus.drain() {
                self.handle_command(cmd);
            }
        }

        fn handle_command(&mut self, cmd: UiCommand) {
            match cmd {
                UiCommand::TogglePopover { anchor } => {
                    let onboarded = self.shared.borrow().app.settings.onboarded;
                    if !onboarded {
                        self.open_surface(Surface::Onboarding);
                        return;
                    }
                    let visible = self.shared.borrow().popover_visible;
                    if visible {
                        self.hide_popover();
                    } else {
                        self.show_popover(anchor.or_else(|| self.tray.as_ref().and_then(TrayController::icon_rect)));
                    }
                }
                UiCommand::OpenCommandBox => {
                    let onboarded = self.shared.borrow().app.settings.onboarded;
                    if onboarded {
                        // Opened by global shortcut: float near top-center of work area.
                        self.show_popover(None);
                    } else {
                        self.open_surface(Surface::Onboarding);
                    }
                }
                UiCommand::Reopen => {
                    let onboarded = self.shared.borrow().app.settings.onboarded;
                    if onboarded {
                        self.show_popover(self.tray.as_ref().and_then(TrayController::icon_rect));
                    } else {
                        self.open_surface(Surface::Onboarding);
                    }
                }
                UiCommand::Open(surface) => self.open_surface(surface),
                UiCommand::Close(surface) => self.close_surface(surface),
                UiCommand::SelectMode(mode) => {
                    {
                        let mut s = self.shared.borrow_mut();
                        s.app.set_mode(desktop_model::protocol_mode(mode));
                        s.sync_projections();
                    }
                    self.refresh_tray();
                    self.repaint_open_windows();
                }
                UiCommand::Ask { text, replay } => self.handle_ask(&text, replay),
                UiCommand::ToggleMic => {
                    let active = self.mic.as_ref().is_some_and(MicController::is_open);
                    if active {
                        self.stop_ptt();
                    } else {
                        self.start_ptt();
                    }
                }
                UiCommand::TalkDown => self.start_ptt(),
                UiCommand::TalkUp => self.stop_ptt(),
                UiCommand::StopAll => self.stop_all(),
                UiCommand::DisclosureAccepted => {
                    let pending_text = {
                        let mut s = self.shared.borrow_mut();
                        s.app.accept_disclosure();
                        s.sync_projections();
                        s.app.pending_text.first().map(|p| (p.text.clone(), p.replay))
                    };
                    self.close_surface(Surface::Disclosure);
                    self.refresh_tray();
                    self.repaint_open_windows();
                    if let Some((text, replay)) = pending_text {
                        self.handle_ask(&text, replay);
                    }
                }
                UiCommand::OnboardingFinished => {
                    {
                        let mut s = self.shared.borrow_mut();
                        sync_onboarding_to_app(&mut s);
                        s.app.set_onboarded(true);
                        s.sync_projections();
                    }
                    self.close_surface(Surface::Onboarding);
                    self.apply_overlay_settings();
                    self.ensure_brain();
                    self.show_popover(self.tray.as_ref().and_then(TrayController::icon_rect));
                }
                UiCommand::SettingsChanged => {
                    self.apply_overlay_settings();
                    self.refresh_tray();
                    self.repaint_open_windows();
                }
                UiCommand::SpeakTest => self.speak_text("Freefall voice check."),
                UiCommand::MicTest(on) => {
                    if on {
                        self.start_ptt();
                    } else {
                        self.stop_ptt();
                    }
                }
                UiCommand::OpenUri(uri) => open_shell_uri(&uri),
                UiCommand::ClearMemory => {
                    {
                        let mut s = self.shared.borrow_mut();
                        let _ = s.app.clear_memory();
                        s.sync_projections();
                    }
                    self.repaint_open_windows();
                }
                UiCommand::ReloadShortcuts => self.start_hotkeys(),
                UiCommand::RestartBrain => {
                    self.brain = None;
                    if self.shared.borrow().app.settings.onboarded {
                        self.ensure_brain();
                    }
                }
                UiCommand::CheckForUpdates => {
                    self.open_surface(Surface::Settings);
                }
                UiCommand::Quit => {
                    WindowHost::post_quit(0);
                }
            }
        }

        fn handle_ask(&mut self, text: &str, replay: bool) {
            let needs_disclosure = {
                let s = self.shared.borrow();
                !s.app.disclosure_accepted()
            };
            if needs_disclosure {
                {
                    let mut s = self.shared.borrow_mut();
                    s.app.needs_disclosure = true;
                    s.app.pending_text.push(st::PendingText::new(text, replay));
                    s.sync_projections();
                }
                self.open_surface(Surface::Disclosure);
                return;
            }

            let outcome = {
                let mut s = self.shared.borrow_mut();
                if replay {
                    s.app.set_mode(Mode::DryRun);
                }
                let perms = Permissions::new(true, true, MicrophoneGrant::Allowed);
                let out = s.app.ask(text, replay, &perms);
                match &out {
                    AskOutcome::Blocked(problem) => {
                        s.app.answer = Some(problem.full.clone());
                        s.app.answer_is_problem = true;
                    }
                    AskOutcome::QueuedAndConnect => {
                        s.app.answer = Some(format!("Queued: {}", text.trim()));
                        s.app.answer_is_problem = false;
                    }
                    AskOutcome::SendNow(req) => {
                        s.app.answer = Some(format!("Sent: {}", req.text));
                        s.app.answer_is_problem = false;
                    }
                    AskOutcome::Empty => {}
                }
                s.sync_projections();
                out
            };

            if matches!(outcome, AskOutcome::QueuedAndConnect) && self.brain.is_none() {
                self.ensure_brain();
            }
            self.refresh_tray();
            self.repaint_open_windows();
        }

        fn start_ptt(&mut self) {
            let mic_uid = self.shared.borrow().app.settings.companion.microphone_uid.clone();
            let mic = self
                .mic
                .get_or_insert_with(|| MicController::new(WasapiMicStreamer::new(), WinAudioInputs));
            mic.set_saved_uid(mic_uid);

            let on_chunk: ChunkCallback = Arc::new(|_pcm| {});
            let on_level: LevelCallback = Arc::new(|_level| {});
            match mic.start_ptt(overlay::monotonic_now(), on_chunk, Some(on_level)) {
                Ok(_) => {
                    {
                        let mut s = self.shared.borrow_mut();
                        s.app.listening = true;
                        s.app.label = st::BuddyState::Listening;
                        s.sync_projections();
                    }
                    if let Ok(mut b) = self.buddy_model.lock() {
                        b.set_state(
                            overlay::BuddyState::Listening,
                            None,
                            overlay::monotonic_now(),
                            overlay::Point::ZERO,
                        );
                    }
                }
                Err(err) => {
                    let mut s = self.shared.borrow_mut();
                    s.app.listening = false;
                    s.app.answer = Some(err);
                    s.app.answer_is_problem = true;
                    s.sync_projections();
                }
            }
            self.refresh_tray();
            self.repaint_open_windows();
        }

        fn stop_ptt(&mut self) {
            if let Some(mic) = &mut self.mic {
                mic.stop_ptt();
            }
            {
                let mut s = self.shared.borrow_mut();
                s.app.listening = false;
                if s.app.label == st::BuddyState::Listening {
                    s.app.label = st::BuddyState::Idle;
                }
                s.sync_projections();
            }
            if let Ok(mut b) = self.buddy_model.lock() {
                b.set_state(
                    overlay::BuddyState::Idle,
                    None,
                    overlay::monotonic_now(),
                    overlay::Point::ZERO,
                );
            }
            self.refresh_tray();
            self.repaint_open_windows();
        }

        fn stop_all(&mut self) {
            if let Some(mic) = &mut self.mic {
                mic.stop_all();
            }
            if let Some(tts) = &self.sapi_tts {
                tts.stop();
            }
            if let Some(player) = &self.voice_player {
                player.flush();
                player.stop();
            }
            let _ = self.drawings.clear(true);
            {
                let mut s = self.shared.borrow_mut();
                s.app.listening = false;
                s.app.live = false;
                s.app.label = st::BuddyState::Idle;
                s.app.fail_pending("Stopped");
                s.sync_projections();
            }
            if let Ok(mut b) = self.buddy_model.lock() {
                b.set_state(
                    overlay::BuddyState::Idle,
                    None,
                    overlay::monotonic_now(),
                    overlay::Point::ZERO,
                );
            }
            self.refresh_tray();
            self.repaint_open_windows();
        }

        fn speak_text(&mut self, text: &str) {
            let (voice_name, rate) = {
                let s = self.shared.borrow();
                (s.app.settings.voice_name.clone(), s.app.settings.voice_rate)
            };
            let voice_opt = (!voice_name.trim().is_empty()).then_some(voice_name.as_str());
            let tts = self
                .sapi_tts
                .get_or_insert_with(|| SapiSystemSpeech::new(voice_opt, rate));
            tts.speak(text);
        }

        fn apply_overlay_settings(&mut self) {
            let (show_buddy, visible_to_capture, drawings_visible, private_mode) = {
                let s = self.shared.borrow();
                let set = &s.app.settings;
                (
                    set.show_buddy,
                    set.let_model_see_freefall,
                    set.drawings_visible,
                    set.capture_mode == st::CaptureMode::App,
                )
            };
            if let Some(ov) = &self.overlay {
                ov.set_visible_to_capture(visible_to_capture);
                ov.set_capture_visibility(drawings_visible, private_mode);
                if show_buddy {
                    ov.show();
                } else {
                    ov.hide();
                }
            }
            let exclude = !visible_to_capture;
            for host in [
                self.popover_win.as_ref(),
                self.onboarding_win.as_ref(),
                self.settings_win.as_ref(),
                self.history_win.as_ref(),
                self.disclosure_win.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                host.handle().set_capture_exclusion(exclude);
            }
        }

        fn open_surface(&mut self, surface: Surface) {
            match surface {
                Surface::Popover => {
                    self.show_popover(self.tray.as_ref().and_then(TrayController::icon_rect));
                }
                Surface::Onboarding => {
                    if let Some(win) = &self.onboarding_win {
                        win.handle().show(true);
                        win.handle().request_repaint();
                        return;
                    }
                    let mut cfg = WindowConfig::onboarding();
                    cfg.exclude_from_capture = !self.shared.borrow().app.settings.let_model_see_freefall;
                    let handler = OnboardingHandler::new(Rc::clone(&self.shared), self.bus.clone());
                    if let Ok(win) = WindowHost::create(cfg, Box::new(handler)) {
                        win.handle().show(true);
                        self.onboarding_win = Some(win);
                    }
                }
                Surface::Settings => {
                    if let Some(win) = &self.settings_win {
                        win.handle().show(true);
                        win.handle().request_repaint();
                        return;
                    }
                    self.shared.borrow_mut().sync_projections();
                    let mut cfg = WindowConfig::settings();
                    cfg.exclude_from_capture = !self.shared.borrow().app.settings.let_model_see_freefall;
                    let handler = SettingsHandler::new(Rc::clone(&self.shared), self.bus.clone());
                    if let Ok(win) = WindowHost::create(cfg, Box::new(handler)) {
                        win.handle().show(true);
                        self.settings_win = Some(win);
                    }
                }
                Surface::History => {
                    if let Some(win) = &self.history_win {
                        win.handle().show(true);
                        win.handle().request_repaint();
                        return;
                    }
                    self.shared.borrow_mut().sync_projections();
                    let mut cfg = WindowConfig::history();
                    cfg.exclude_from_capture = !self.shared.borrow().app.settings.let_model_see_freefall;
                    let handler = HistoryHandler::new(Rc::clone(&self.shared), self.bus.clone());
                    if let Ok(win) = WindowHost::create(cfg, Box::new(handler)) {
                        win.handle().show(true);
                        self.history_win = Some(win);
                    }
                }
                Surface::Disclosure => {
                    if let Some(win) = &self.disclosure_win {
                        win.handle().show(true);
                        win.handle().request_repaint();
                        return;
                    }
                    self.shared.borrow_mut().sync_projections();
                    let mut cfg = WindowConfig::disclosure();
                    cfg.exclude_from_capture = !self.shared.borrow().app.settings.let_model_see_freefall;
                    let handler = DisclosureHandler::new(Rc::clone(&self.shared), self.bus.clone());
                    if let Ok(win) = WindowHost::create(cfg, Box::new(handler)) {
                        win.handle().show(true);
                        self.disclosure_win = Some(win);
                    }
                }
            }
        }

        fn close_surface(&mut self, surface: Surface) {
            match surface {
                Surface::Popover => self.hide_popover(),
                Surface::Onboarding => self.onboarding_win = None,
                Surface::Settings => self.settings_win = None,
                Surface::History => self.history_win = None,
                Surface::Disclosure => self.disclosure_win = None,
            }
        }

        fn show_popover(&mut self, anchor: Option<Rect>) {
            let monitors = monitor_work_areas();
            let (mon_bounds, work_area) = monitors
                .iter()
                .find(|(b, _)| anchor.is_some_and(|r| b.contains_point(Point::new(r.mid_x(), r.mid_y()))))
                .or_else(|| monitors.first())
                .copied()
                .unwrap_or((Rect::new(0.0, 0.0, 1920.0, 1080.0), Rect::new(0.0, 0.0, 1920.0, 1040.0)));

            let max_h = CommandBox::max_height(work_area);
            let natural_h = {
                let mut s = self.shared.borrow_mut();
                s.sync_projections();
                s.popover.maximum_height = Some(max_h);
                let (_, layout) = PopoverView::render(&s.popover, ThemeMode::Light, 1.0, None);
                layout.height.min(max_h)
            };
            let frame = CommandBox::anchored_frame(
                Size::new(CommandBox::WIDTH, natural_h),
                anchor,
                mon_bounds,
                work_area,
                CommandBox::GAP,
            );

            if self.popover_win.is_none() {
                let mut cfg = WindowConfig::popover(frame.h, Some((frame.x as i32, frame.y as i32)));
                cfg.exclude_from_capture = !self.shared.borrow().app.settings.let_model_see_freefall;
                let handler = PopoverHandler::new(Rc::clone(&self.shared), self.bus.clone());
                if let Ok(win) = WindowHost::create(cfg, Box::new(handler)) {
                    self.popover_win = Some(win);
                }
            }

            if let Some(win) = &self.popover_win {
                win.handle().set_bounds(
                    frame.x.round() as i32,
                    frame.y.round() as i32,
                    frame.w.round() as i32,
                    frame.h.round() as i32,
                    true,
                );
                win.handle().show(true);
                win.handle().request_repaint();
                self.shared.borrow_mut().popover_visible = true;
            }
        }

        fn hide_popover(&mut self) {
            if let Some(win) = &self.popover_win {
                win.handle().hide();
            }
            self.shared.borrow_mut().popover_visible = false;
        }

        fn build_tray_view_state(&self) -> TrayViewState {
            let s = self.shared.borrow();
            let status = TrayStatus::from_popover(&s.popover);
            let capture = match s.app.settings.capture_mode {
                st::CaptureMode::Screen => disclosure::CaptureMode::Screen,
                st::CaptureMode::App => disclosure::CaptureMode::App,
            };
            let active = s.app.listening || s.app.current_task().is_some();
            let tooltip = disclosure::tray_tooltip(
                s.app.brain_running,
                capture,
                s.app.shared_app(),
                &s.app.shown_recipients(),
                active,
                &s.popover.talk_shortcut_display,
            );
            TrayViewState {
                status,
                tooltip,
                mode: desktop_model::input_mode(s.app.effective_mode()),
                drive_consent: s.app.settings.drive_consent,
                ..TrayViewState::default()
            }
        }

        fn refresh_tray(&self) {
            if let Some(tray) = &self.tray {
                let _ = tray.update(self.build_tray_view_state());
            }
        }

        fn repaint_open_windows(&self) {
            for host in [
                self.popover_win.as_ref(),
                self.onboarding_win.as_ref(),
                self.settings_win.as_ref(),
                self.history_win.as_ref(),
                self.disclosure_win.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                host.handle().request_repaint();
            }
        }

        /// Deterministic teardown order: audio -> drawings -> windows ->
        /// hotkeys -> overlay -> tray -> managed brain.
        fn shutdown(&mut self) {
            if let Some(mic) = &mut self.mic {
                mic.stop_all();
            }
            self.mic = None;
            if let Some(tts) = &self.sapi_tts {
                tts.stop();
            }
            self.sapi_tts = None;
            if let Some(player) = &self.voice_player {
                player.flush();
                player.stop();
            }
            self.voice_player = None;
            let _ = self.drawings.clear(true);
            self.popover_win = None;
            self.onboarding_win = None;
            self.settings_win = None;
            self.history_win = None;
            self.disclosure_win = None;
            self.hotkeys = None;
            self.overlay = None;
            self.tray = None;
            self.brain = None;
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    // -----------------------------------------------------------------------
    // WindowHost handlers for all 5 native desktop surfaces
    // -----------------------------------------------------------------------

    struct PopoverHandler {
        shared: Rc<RefCell<SharedUi>>,
        bus: CommandBus,
        hover: Option<Point>,
        layout: Option<PopoverLayout>,
    }

    impl PopoverHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                hover: None,
                layout: None,
            }
        }
    }

    impl HostHandler for PopoverHandler {
        fn render(&mut self, theme: ThemeMode, dpi_scale: f32) -> Canvas {
            let state = self.shared.borrow().popover.clone();
            let (canvas, layout) = PopoverView::render(&state, theme, dpi_scale, self.hover);
            self.layout = Some(layout);
            canvas
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseMove(pt) => {
                    self.hover = Some(pt);
                    host.request_repaint();
                }
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    if let Some(action) = self.layout.as_ref().and_then(|l| l.hit_test(pos)) {
                        match &action {
                            PopoverAction::CopyAnswer | PopoverAction::CopyReport => {
                                if let Some(ans) = self.shared.borrow().popover.answer.clone() {
                                    let _ = host.write_clipboard(&ans);
                                }
                            }
                            _ => {}
                        }
                        self.shared.borrow_mut().popover.apply_local(&action);
                        if let Some(cmd) = desktop_model::popover_command(&action) {
                            self.bus.push(cmd);
                        }
                        host.request_repaint();
                    }
                }
                HostEvent::MouseWheel { delta_y, .. } => {
                    if let Some(layout) = &self.layout {
                        self.shared.borrow_mut().popover.scroll_by(delta_y, layout);
                        host.request_repaint();
                    }
                }
                HostEvent::CharInput(ch) => {
                    let mut s = self.shared.borrow_mut();
                    s.popover.ask_focused = true;
                    s.popover.ask_input.insert_char(ch);
                    host.request_repaint();
                }
                HostEvent::KeyDown { vk, shift, .. } => {
                    let mut s = self.shared.borrow_mut();
                    match vk {
                        VK_BACK => s.popover.ask_input.backspace(),
                        VK_DELETE => s.popover.ask_input.delete_forward(),
                        VK_LEFT => s.popover.ask_input.move_left(shift),
                        VK_RIGHT => s.popover.ask_input.move_right(shift),
                        VK_HOME => s.popover.ask_input.move_home(shift),
                        VK_END => s.popover.ask_input.move_end(shift),
                        _ => return,
                    }
                    host.request_repaint();
                }
                HostEvent::ReturnPressed => {
                    let text = {
                        let mut s = self.shared.borrow_mut();
                        let t = s.popover.ask_input.text().trim().to_string();
                        if !t.is_empty() {
                            s.popover.ask_input.clear();
                        }
                        t
                    };
                    if !text.is_empty() {
                        self.bus.push(UiCommand::Ask { text, replay: false });
                        host.request_repaint();
                    }
                }
                HostEvent::ClipboardPaste(text) => {
                    let mut s = self.shared.borrow_mut();
                    s.popover.ask_focused = true;
                    s.popover.ask_input.paste(&text);
                    host.request_repaint();
                }
                HostEvent::ClipboardCopyRequested => {
                    let s = self.shared.borrow();
                    if let Some(sel) = s
                        .popover
                        .ask_input
                        .copy_selection()
                        .or_else(|| s.popover.answer.clone())
                    {
                        let _ = host.write_clipboard(&sel);
                    }
                }
                HostEvent::ClipboardCutRequested => {
                    let cut = self.shared.borrow_mut().popover.ask_input.cut_selection();
                    if let Some(text) = cut {
                        let _ = host.write_clipboard(&text);
                        host.request_repaint();
                    }
                }
                HostEvent::SelectAll => {
                    self.shared.borrow_mut().popover.ask_input.select_all();
                    host.request_repaint();
                }
                HostEvent::Undo => {
                    if self.shared.borrow_mut().popover.ask_input.undo() {
                        host.request_repaint();
                    }
                }
                HostEvent::Redo => {
                    if self.shared.borrow_mut().popover.ask_input.redo() {
                        host.request_repaint();
                    }
                }
                HostEvent::Escape | HostEvent::FocusLost | HostEvent::CloseRequested => {
                    self.bus.push(UiCommand::Close(Surface::Popover));
                }
                _ => {}
            }
        }
    }

    struct OnboardingHandler {
        shared: Rc<RefCell<SharedUi>>,
        bus: CommandBus,
        scene: Option<OnboardingScene>,
    }

    impl OnboardingHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                scene: None,
            }
        }
    }

    impl HostHandler for OnboardingHandler {
        fn render(&mut self, theme: ThemeMode, _dpi_scale: f32) -> Canvas {
            let ob_theme = match theme {
                ThemeMode::Light => onboarding::ThemeMode::Light,
                ThemeMode::Dark => onboarding::ThemeMode::Dark,
            };
            let state = self.shared.borrow().onboarding.clone();
            let scene = onboarding::layout_onboarding(&state, ob_theme);
            let rgba = onboarding::render_onboarding_rgba(&state, ob_theme);
            self.scene = Some(scene);
            Canvas::from_rgba(onboarding::WINDOW_WIDTH, onboarding::WINDOW_HEIGHT, 1.0, rgba)
                .unwrap_or_else(|| Canvas::new(onboarding::WINDOW_WIDTH as f32, onboarding::WINDOW_HEIGHT as f32, 1.0))
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let Some(action) = self.scene.as_ref().and_then(|sc| sc.hit_test(pos.x, pos.y)) else {
                        return;
                    };
                    let mut open_uri = None;
                    let finished;
                    let mut test_mic = None;
                    let mut speak_test = false;
                    {
                        let mut s = self.shared.borrow_mut();
                        let was_onboarded = s.onboarding.onboarded;
                        let prev_replies = s.onboarding.test_replies_played;
                        let _ = s.onboarding.dispatch(action.clone());
                        if let Some(uri) = s.onboarding.last_settings_uri_opened.take() {
                            open_uri = Some(uri);
                        }
                        if s.onboarding.test_replies_played > prev_replies {
                            speak_test = true;
                        }
                        if matches!(action, OnboardingAction::ToggleHoldToTalkTest) {
                            test_mic = Some(s.onboarding.ptt_testing);
                        }
                        sync_onboarding_to_app(&mut s);
                        finished = !was_onboarded && s.onboarding.onboarded;
                    }
                    if let Some(uri) = open_uri {
                        self.bus.push(UiCommand::OpenUri(uri));
                    }
                    if let Some(on) = test_mic {
                        self.bus.push(UiCommand::MicTest(on));
                    }
                    if speak_test {
                        self.bus.push(UiCommand::SpeakTest);
                    }
                    if finished {
                        self.bus.push(UiCommand::OnboardingFinished);
                    } else {
                        self.bus.push(UiCommand::SettingsChanged);
                    }
                    host.request_repaint();
                }
                HostEvent::CloseRequested => {
                    self.bus.push(UiCommand::Close(Surface::Onboarding));
                }
                _ => {}
            }
        }
    }

    struct SettingsHandler {
        shared: Rc<RefCell<SharedUi>>,
        bus: CommandBus,
        layout: SettingsLayout,
    }

    impl SettingsHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                layout: SettingsLayout::default(),
            }
        }
    }

    impl HostHandler for SettingsHandler {
        fn render(&mut self, theme: ThemeMode, _dpi_scale: f32) -> Canvas {
            let s_theme = match theme {
                ThemeMode::Light => settings::ThemeMode::Light,
                ThemeMode::Dark => settings::ThemeMode::Dark,
            };
            let state = self.shared.borrow().settings.clone();
            let (img, layout) = settings::render_settings_rgba(&state, s_theme);
            self.layout = layout;
            Canvas::from_rgba(img.width, img.height, 1.0, img.pixels).unwrap_or_else(|| Canvas::new(700.0, 520.0, 1.0))
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let Some(id) = self.layout.hit_test(pos.x, pos.y).map(str::to_string) else {
                        return;
                    };
                    let mut cmds = Vec::new();
                    let mut changed = false;
                    {
                        let mut s = self.shared.borrow_mut();
                        if let Some(action) = desktop_model::settings_action(&id, &s.settings) {
                            let effects = s.settings.apply(action);
                            for eff in &effects {
                                match eff {
                                    SettingsEffect::UpdateWindowsRunRegistry { enabled } => {
                                        let exe = s.exe.clone();
                                        let res = if *enabled {
                                            startup::enable_launch_at_signin(&exe)
                                        } else {
                                            startup::disable_launch_at_signin()
                                        };
                                        s.settings.launch_note = res.err();
                                    }
                                    SettingsEffect::CopyDiagnosticReport => {
                                        let summary = format!(
                                            "Freefall {} (provider={}, mode={})",
                                            env!("CARGO_PKG_VERSION"),
                                            s.app.settings.provider,
                                            s.app.effective_mode().as_str()
                                        );
                                        let _ = host.write_clipboard(&summary);
                                    }
                                    other => {
                                        if let Some(cmd) = desktop_model::settings_command(other) {
                                            cmds.push(cmd);
                                        }
                                    }
                                }
                            }
                            let view = s.settings.clone();
                            changed = desktop_model::apply_settings(&mut s.app, &view);
                            s.sync_projections();
                        }
                    }
                    if changed {
                        self.bus.push(UiCommand::SettingsChanged);
                    }
                    for cmd in cmds {
                        self.bus.push(cmd);
                    }
                    host.request_repaint();
                }
                HostEvent::MouseWheel { delta_y, .. } => {
                    let mut s = self.shared.borrow_mut();
                    let max_scroll = (self.layout.content_height - 460.0).max(0.0);
                    let next = (s.settings.scroll_offset + delta_y).clamp(0.0, max_scroll);
                    let _ = s.settings.apply(SettingsAction::SetScrollOffset(next));
                    host.request_repaint();
                }
                HostEvent::Escape | HostEvent::CloseRequested => {
                    self.bus.push(UiCommand::Close(Surface::Settings));
                }
                _ => {}
            }
        }
    }

    struct HistoryHandler {
        shared: Rc<RefCell<SharedUi>>,
        bus: CommandBus,
        layout: HistoryLayout,
    }

    impl HistoryHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                layout: HistoryLayout::default(),
            }
        }
    }

    impl HostHandler for HistoryHandler {
        fn render(&mut self, theme: ThemeMode, _dpi_scale: f32) -> Canvas {
            let h_theme = match theme {
                ThemeMode::Light => history::ThemeMode::Light,
                ThemeMode::Dark => history::ThemeMode::Dark,
            };
            let state = self.shared.borrow().history.clone();
            let (img, layout) = history::render_history_rgba(&state, h_theme);
            self.layout = layout;
            Canvas::from_rgba(img.width, img.height, 1.0, img.pixels).unwrap_or_else(|| Canvas::new(780.0, 520.0, 1.0))
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let Some(id) = self.layout.hit_test(pos.x, pos.y).map(str::to_string) else {
                        return;
                    };
                    let action = if let Some(task_id) = id.strip_prefix("history:task:") {
                        Some(HistoryAction::SelectTask(task_id.to_string()))
                    } else if id == "history:replay_dry_run" {
                        Some(HistoryAction::ReplaySelectedInDryRun)
                    } else if id == "history:copy_log" {
                        Some(HistoryAction::CopySelectedLog)
                    } else {
                        None
                    };
                    let Some(action) = action else { return };
                    let effects = self.shared.borrow_mut().history.apply(action);
                    for eff in effects {
                        match eff {
                            HistoryEffect::CopyLog(tsv) => {
                                let _ = host.write_clipboard(&tsv);
                            }
                            HistoryEffect::ReplayInDryRun { title, replay } => {
                                self.bus.push(UiCommand::Ask { text: title, replay });
                            }
                        }
                    }
                    host.request_repaint();
                }
                HostEvent::CharInput(ch) => {
                    let mut s = self.shared.borrow_mut();
                    let mut q = s.history.query.clone();
                    q.push(ch);
                    let _ = s.history.apply(HistoryAction::SetQuery(q));
                    host.request_repaint();
                }
                HostEvent::KeyDown { vk: VK_BACK, .. } => {
                    let mut s = self.shared.borrow_mut();
                    let mut q = s.history.query.clone();
                    q.pop();
                    let _ = s.history.apply(HistoryAction::SetQuery(q));
                    host.request_repaint();
                }
                HostEvent::Escape | HostEvent::CloseRequested => {
                    self.bus.push(UiCommand::Close(Surface::History));
                }
                _ => {}
            }
        }
    }

    struct DisclosureHandler {
        shared: Rc<RefCell<SharedUi>>,
        bus: CommandBus,
        hover: Option<Point>,
        layout: Option<DisclosureLayout>,
    }

    impl DisclosureHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                hover: None,
                layout: None,
            }
        }
    }

    impl HostHandler for DisclosureHandler {
        fn render(&mut self, theme: ThemeMode, dpi_scale: f32) -> Canvas {
            let state = self.shared.borrow().disclosure.clone();
            let (canvas, layout) = DisclosureView::render(&state, theme, dpi_scale, self.hover);
            self.layout = Some(layout);
            canvas
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseMove(pt) => {
                    self.hover = Some(pt);
                    host.request_repaint();
                }
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let Some(action) = self.layout.as_ref().and_then(|l| l.hit_test(pos)) else {
                        return;
                    };
                    match &action {
                        DisclosureAction::Accept => {
                            let accepted = self.shared.borrow_mut().disclosure.apply(&action);
                            if accepted {
                                self.bus.push(UiCommand::DisclosureAccepted);
                            }
                        }
                        DisclosureAction::Cancel => {
                            self.bus.push(UiCommand::Close(Surface::Disclosure));
                        }
                        _ => {
                            let mut s = self.shared.borrow_mut();
                            let _ = s.disclosure.apply(&action);
                            let cap = match s.disclosure.capture_mode {
                                disclosure::CaptureMode::Screen => st::CaptureMode::Screen,
                                disclosure::CaptureMode::App => st::CaptureMode::App,
                            };
                            let app_name =
                                (!s.disclosure.private_app.is_empty()).then(|| s.disclosure.private_app.clone());
                            s.app.set_capture_mode(cap, app_name);
                            host.request_repaint();
                        }
                    }
                }
                HostEvent::Escape | HostEvent::CloseRequested => {
                    self.bus.push(UiCommand::Close(Surface::Disclosure));
                }
                _ => {}
            }
        }
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn build_onboarding_state(app: &AppState) -> OnboardingState {
        let accepted = app
            .settings
            .disclosure_recipients
            .as_ref()
            .map(|v| v.iter().cloned().collect::<BTreeSet<_>>());
        let consent = onboarding::DisclosureConsent::new(accepted);
        let mut s = OnboardingState::resume_first_run(
            app.settings.onboarding_resume_step.as_deref(),
            consent,
            WindowsPermissions::default(),
        );
        s.provider = app.settings.provider.clone();
        s.model = app.settings.model.clone();
        s.brain_url = app.settings.brain_url.clone();
        s.auto_start_brain = app.settings.auto_start_brain;
        s.launch_at_sign_in = startup::is_launch_at_signin_enabled();
        s.memory_enabled = app.settings.companion.memory_enabled;
        s.voice_on = app.settings.voice_on;
        s.speech_model = app.settings.speech_model.clone();
        s.speech_language = app.settings.voice_language.clone();
        s.capture_mode = match app.settings.capture_mode {
            st::CaptureMode::Screen => CaptureScopeChoice::WholeScreen,
            st::CaptureMode::App => CaptureScopeChoice::PrivateApp,
        };
        s.private_app = app.settings.private_app.clone();
        s.mode = match app.settings.mode {
            Mode::Guide => OnboardingMode::Guide,
            _ => OnboardingMode::Background,
        };
        s
    }

    fn sync_onboarding_to_app(s: &mut SharedUi) {
        let ob = &s.onboarding;
        s.app.set_onboarding_resume_step(ob.onboarding_resume_step.clone());
        let _ = s.app.choose_model(&ob.provider, Some(&ob.model));
        let cap = match ob.capture_mode {
            CaptureScopeChoice::WholeScreen => st::CaptureMode::Screen,
            CaptureScopeChoice::PrivateApp => st::CaptureMode::App,
        };
        let private_app = (!ob.private_app.is_empty()).then(|| ob.private_app.clone());
        s.app.set_capture_mode(cap, private_app);
        if let Some(stored) = ob.consent.stored() {
            s.app.consent.accept(&stored);
            s.app.settings.disclosure_recipients = s.app.consent.stored();
        }
        s.app.settings.voice_on = ob.voice_on;
        s.app.settings.speech_model = ob.speech_model.clone();
        s.app.settings.voice_language = ob.speech_language.clone();
        s.app.settings.companion.memory_enabled = ob.memory_enabled;
        let mode = match ob.mode {
            OnboardingMode::Background => Mode::Background,
            OnboardingMode::Guide => Mode::Guide,
        };
        s.app.set_mode(mode);
        let _ = s.app.save_settings();
    }

    fn open_shell_uri(uri: &str) {
        if !(uri.starts_with("ms-settings:") || uri.starts_with("https://")) {
            return;
        }
        let verb = HSTRING::from("open");
        let target = HSTRING::from(uri);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(target.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: valid NUL-terminated HSTRING buffers live across ShellExecuteExW.
        let _ = unsafe { ShellExecuteExW(&mut info) };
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
    let mut runtime = DefaultDesktopRuntime::new(&exe);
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
    fn parses_all_shot_surfaces_themes_and_out_file() {
        for (raw, expected) in [
            ("popover", ShotSurface::Popover),
            ("popover-demo", ShotSurface::PopoverDemo),
            ("onboarding", ShotSurface::Onboarding(None)),
            ("onboarding-share", ShotSurface::Onboarding(Some("share".into()))),
            (
                "onboarding-1-agent-chatgpt",
                ShotSurface::Onboarding(Some("1-agent-chatgpt".into())),
            ),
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

        fn run_self_test(&self, out_dir: &Path, exe: &Path) -> Result<SelfTestReport, String> {
            DefaultDesktopRuntime::with_self_test_brain(BrainSource::EmbeddedFake).run_self_test(out_dir, exe)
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
    fn shot_writes_real_ui_pngs_and_reports_ihdr_pixel_dimensions() {
        let dir = unique_temp_dir("shots-all");
        let mut rt = DefaultDesktopRuntime::default();
        let cases = [
            (ShotSurface::Popover, Theme::Dark),
            (ShotSurface::PopoverDemo, Theme::Light),
            (ShotSurface::Onboarding(None), Theme::Light),
            (ShotSurface::Onboarding(Some("share".into())), Theme::Dark),
            (ShotSurface::Settings, Theme::Dark),
            (ShotSurface::History, Theme::Light),
            (ShotSurface::Overlay, Theme::Dark),
            (ShotSurface::Disclosure, Theme::Light),
        ];
        for (surface, theme) in cases {
            let name = surface.canonical_name();
            let png_path = dir.join(format!("{name}-{}.png", theme.as_str()));
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = execute(
                Command::Shot(ShotRequest {
                    surface,
                    theme,
                    out: Some(png_path.clone()),
                }),
                &mut rt,
                Path::new("Freefall.exe"),
                dir.clone(),
                &mut out,
                &mut err,
            );
            assert_eq!(code, 0, "{name}: {}", String::from_utf8_lossy(&err));
            let bytes = fs::read(&png_path).unwrap();
            let (w, h) = png_dimensions(&bytes).expect("valid PNG IHDR");
            assert!(w >= 360 && h >= 250, "{name} unexpected size {w}x{h}");
            // Real UI renders substantially richer PNGs than a 2-color stand-in.
            assert!(bytes.len() > 2_000, "{name} PNG suspiciously small ({} B)", bytes.len());
            let stdout = String::from_utf8(out).unwrap();
            let expected = format!("shot {name} {} {w}x{h}", theme.as_str());
            assert!(stdout.contains(&expected), "stdout={stdout:?}, expected={expected:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_onboarding_produces_all_30_real_light_and_dark_pngs() {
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
                let (w, h) = png_dimensions(&bytes).unwrap();
                assert_eq!((w, h), (onboarding::WINDOW_WIDTH, onboarding::WINDOW_HEIGHT));
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_test_runs_real_protocol_and_writes_result_log_and_three_pngs() {
        let dir = unique_temp_dir("self-test-ok");
        let mut rt = DefaultDesktopRuntime::with_self_test_brain(BrainSource::EmbeddedFake);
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
        assert!(json.contains("\"posted_input_events\": 0"), "{json}");
        assert!(dir.join("brain.log").is_file());
        for png in [
            "onboarding-model.png",
            "onboarding-disclosure.png",
            "onboarding-dry-run.png",
        ] {
            let bytes = fs::read(dir.join(png)).unwrap();
            let (w, h) = png_dimensions(&bytes).unwrap();
            assert_eq!((w, h), (onboarding::WINDOW_WIDTH, onboarding::WINDOW_HEIGHT));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_test_never_reports_ok_without_a_real_brain() {
        let dir = unique_temp_dir("self-test-no-brain");
        let mut rt = DefaultDesktopRuntime::with_self_test_brain(BrainSource::Command {
            executable: dir.join("missing-python"),
            arguments: vec![],
            bundled: false,
        });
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
        assert_eq!(code, 1, "must exit 1 when brain cannot start");
        let json = fs::read_to_string(dir.join("result.json")).unwrap();
        assert!(json.contains("\"ok\": false"), "{json}");
        assert!(json.contains("\"disclosure_gate_held\": true"), "{json}");
        assert!(dir.join("brain.log").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_model_projects_app_state_and_routes_settings_actions() {
        let dir = unique_temp_dir("model-proj");
        let mut app = freefall_windows::state::app_state::AppState::isolated(&dir);
        app.settings.provider = "Demo".into();
        app.settings.drive_consent = true;
        app.set_mode(freefall_client_core::protocol::Mode::Drive);

        let pop = desktop_model::popover_state(&app, &popover::PopoverState::default(), 1_765_963_200.0);
        assert!(pop.is_demo_model);
        // Demo provider forces Drive/Background down to DryRun via effective_mode, while keeping Guide.
        assert_eq!(pop.mode, popover::InputMode::DryRun);
        app.set_mode(freefall_client_core::protocol::Mode::Guide);
        let pop_guide = desktop_model::popover_state(&app, &popover::PopoverState::default(), 1_765_963_200.0);
        assert_eq!(pop_guide.mode, popover::InputMode::Guide);

        let mut set_view = desktop_model::settings_state(&app, &settings::SettingsState::default());
        let act = desktop_model::settings_action("pane:safety", &set_view).unwrap();
        let _ = set_view.apply(act);
        assert_eq!(set_view.pane, SettingsPane::Safety);

        let toggle = desktop_model::settings_action("safety:confirm_risky", &set_view).unwrap();
        let _ = set_view.apply(toggle);
        assert!(desktop_model::apply_settings(&mut app, &set_view));
        assert!(!app.settings.confirm_risky);

        assert_eq!(
            desktop_model::popover_command(&popover::PopoverAction::Quit),
            Some(desktop_model::UiCommand::Quit)
        );
        assert_eq!(desktop_model::age_label(100.0, 130.0), "just now");
        assert_eq!(desktop_model::age_label(100.0, 460.0), "6 min ago");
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
