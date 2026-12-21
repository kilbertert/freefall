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
        let brain_url = read_string_field(&state_dir, "brainURL")
            .or_else(|| read_string_field(&state_dir, "brain_url"))
            .unwrap_or_else(|| DEFAULT_BRAIN_URL.to_string());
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

    use std::fmt;

    use freefall_client_core::protocol::Mode;
    use freefall_windows::state::app_state::{self as st, AppState};
    use freefall_windows::state::shortcuts as st_shortcuts;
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
    #[derive(Clone, PartialEq)]
    pub enum UiCommand {
        TogglePopover {
            anchor: Option<Rect>,
        },
        OpenCommandBox,
        /// Second launch or tray "Open Freefall": onboarding until onboarded.
        Reopen,
        Open(Surface),
        OpenSettingsPane(SettingsPane),
        OpenHistoryTask(String),
        Close(Surface),
        SelectMode(InputMode),
        Ask {
            text: String,
            replay: bool,
        },
        ConfirmReply {
            id: String,
            approved: bool,
        },
        InsertAnswer(String),
        ToggleLive,
        ToggleMic,
        TalkDown,
        TalkUp,
        UpdateMicLevel(f64),
        StopAll,
        DisclosureAccepted,
        OnboardingFinished,
        SettingsChanged,
        SaveCredential {
            provider: String,
            account: String,
            secret: String,
        },
        RemoveCredential {
            account: String,
        },
        SpeakTest,
        MicTest(bool),
        OpenUri(String),
        OpenBrainLog,
        ClearMemory,
        ReloadShortcuts,
        RestartBrain,
        CheckForUpdates,
        Quit,
    }

    impl fmt::Debug for UiCommand {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::TogglePopover { anchor } => f.debug_struct("TogglePopover").field("anchor", anchor).finish(),
                Self::OpenCommandBox => f.write_str("OpenCommandBox"),
                Self::Reopen => f.write_str("Reopen"),
                Self::Open(s) => f.debug_tuple("Open").field(s).finish(),
                Self::OpenSettingsPane(p) => f.debug_tuple("OpenSettingsPane").field(p).finish(),
                Self::OpenHistoryTask(id) => f.debug_tuple("OpenHistoryTask").field(id).finish(),
                Self::Close(s) => f.debug_tuple("Close").field(s).finish(),
                Self::SelectMode(m) => f.debug_tuple("SelectMode").field(m).finish(),
                Self::Ask { text, replay } => f
                    .debug_struct("Ask")
                    .field("text", text)
                    .field("replay", replay)
                    .finish(),
                Self::ConfirmReply { id, approved } => f
                    .debug_struct("ConfirmReply")
                    .field("id", id)
                    .field("approved", approved)
                    .finish(),
                Self::InsertAnswer(t) => f.debug_tuple("InsertAnswer").field(&t.len()).finish(),
                Self::ToggleLive => f.write_str("ToggleLive"),
                Self::ToggleMic => f.write_str("ToggleMic"),
                Self::TalkDown => f.write_str("TalkDown"),
                Self::TalkUp => f.write_str("TalkUp"),
                Self::UpdateMicLevel(v) => f.debug_tuple("UpdateMicLevel").field(v).finish(),
                Self::StopAll => f.write_str("StopAll"),
                Self::DisclosureAccepted => f.write_str("DisclosureAccepted"),
                Self::OnboardingFinished => f.write_str("OnboardingFinished"),
                Self::SettingsChanged => f.write_str("SettingsChanged"),
                Self::SaveCredential {
                    provider,
                    account,
                    secret: _,
                } => f
                    .debug_struct("SaveCredential")
                    .field("provider", provider)
                    .field("account", account)
                    .field("secret", &"<redacted>")
                    .finish(),
                Self::RemoveCredential { account } => {
                    f.debug_struct("RemoveCredential").field("account", account).finish()
                }
                Self::SpeakTest => f.write_str("SpeakTest"),
                Self::MicTest(on) => f.debug_tuple("MicTest").field(on).finish(),
                Self::OpenUri(u) => f.debug_tuple("OpenUri").field(u).finish(),
                Self::OpenBrainLog => f.write_str("OpenBrainLog"),
                Self::ClearMemory => f.write_str("ClearMemory"),
                Self::ReloadShortcuts => f.write_str("ReloadShortcuts"),
                Self::RestartBrain => f.write_str("RestartBrain"),
                Self::CheckForUpdates => f.write_str("CheckForUpdates"),
                Self::Quit => f.write_str("Quit"),
            }
        }
    }

    pub fn to_settings_shortcut(s: &st_shortcuts::Shortcut) -> settings::Shortcut {
        let mut mods = settings::ModSet::EMPTY;
        for m in &s.modifiers {
            match m {
                st_shortcuts::Modifier::Control => mods = mods.union(settings::ModSet::CTRL),
                st_shortcuts::Modifier::Alt => mods = mods.union(settings::ModSet::ALT),
                st_shortcuts::Modifier::Shift => mods = mods.union(settings::ModSet::SHIFT),
                st_shortcuts::Modifier::Win => mods = mods.union(settings::ModSet::WIN),
            }
        }
        settings::Shortcut::new(s.vk, mods)
    }

    pub fn from_settings_shortcut(s: settings::Shortcut) -> st_shortcuts::Shortcut {
        let mut mods = Vec::new();
        if s.modifiers.contains(settings::ModSet::CTRL) {
            mods.push(st_shortcuts::Modifier::Control);
        }
        if s.modifiers.contains(settings::ModSet::ALT) {
            mods.push(st_shortcuts::Modifier::Alt);
        }
        if s.modifiers.contains(settings::ModSet::SHIFT) {
            mods.push(st_shortcuts::Modifier::Shift);
        }
        if s.modifiers.contains(settings::ModSet::WIN) {
            mods.push(st_shortcuts::Modifier::Win);
        }
        st_shortcuts::Shortcut::new(s.vk, mods)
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
        let key_account = if !prev.key_account.is_empty() && prev.provider == s.provider {
            prev.key_account.clone()
        } else {
            freefall_windows::state::models::provider_named(&s.provider)
                .key_account
                .unwrap_or("")
                .to_string()
        };
        let saved_key_accounts: std::collections::BTreeSet<String> = app
            .creds
            .accounts()
            .into_iter()
            .filter(|a| app.key_is_saved(a))
            .collect();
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
            brain_url: if prev.focused_field == Some(settings::SettingsTextField::BrainUrl) {
                prev.brain_url.clone()
            } else {
                s.brain_url.clone()
            },
            brain_note: app.brain_note.clone(),
            voice_local: s.voice_local,
            live_provider: s.live_provider.clone(),
            stt_language: if prev.focused_field == Some(settings::SettingsTextField::SttLanguage) {
                prev.stt_language.clone()
            } else {
                s.voice_language.clone()
            },
            speech_model: s.speech_model.clone(),
            voice_on: s.voice_on,
            voice_name: s.voice_name.clone(),
            voice_rate: s.voice_rate,
            provider: s.provider.clone(),
            model: if prev.focused_field == Some(settings::SettingsTextField::Model) {
                prev.model.clone()
            } else {
                s.model.clone()
            },
            key_account,
            saved_key_accounts,
            talk_shortcut: to_settings_shortcut(&s.companion.talk),
            open_shortcut: s.companion.open.as_ref().map(to_settings_shortcut),
            stop_shortcut: s.companion.stop.as_ref().map(to_settings_shortcut),
            shortcut_note: app.shortcut_note.clone(),
            open_shortcut_note: app.open_shortcut_note.clone(),
            confirm_risky: s.confirm_risky,
            countdown_s: s.countdown,
            drive_consent: s.drive_consent,
            capture_mode: match s.capture_mode {
                st::CaptureMode::Screen => settings::CaptureMode::Screen,
                st::CaptureMode::App => settings::CaptureMode::App,
            },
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
            if !view.brain_url.trim().is_empty() {
                s.brain_url = view.brain_url.trim().to_string();
            }
            s.voice_local = view.voice_local;
            if !view.live_provider.trim().is_empty() {
                s.live_provider = view.live_provider.clone();
            }
            s.voice_language = view.stt_language.clone();
            s.speech_model = view.speech_model.clone();
            s.voice_on = view.voice_on;
            s.voice_name = view.voice_name.clone();
            s.voice_rate = view.voice_rate;
            if !view.provider.trim().is_empty() {
                s.provider = view.provider.clone();
            }
            if !view.model.trim().is_empty() {
                s.model = view.model.clone();
            }
            s.companion.talk = from_settings_shortcut(view.talk_shortcut);
            s.companion.open = view.open_shortcut.map(from_settings_shortcut);
            s.companion.stop = view.stop_shortcut.map(from_settings_shortcut);
            s.confirm_risky = view.confirm_risky;
            s.capture_mode = match view.capture_mode {
                settings::CaptureMode::Screen => st::CaptureMode::Screen,
                settings::CaptureMode::App => st::CaptureMode::App,
            };
            s.private_app = view.private_app.clone();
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
            PopoverAction::ChangeShortcut => UiCommand::OpenSettingsPane(SettingsPane::Shortcuts),
            PopoverAction::RequestDriveConsent => UiCommand::OpenSettingsPane(SettingsPane::Safety),
            PopoverAction::OpenHistory => UiCommand::Open(Surface::History),
            PopoverAction::SelectRecentTask(id) => UiCommand::OpenHistoryTask(id.clone()),
            PopoverAction::RetryBrain => UiCommand::RestartBrain,
            PopoverAction::ToggleLive => UiCommand::ToggleLive,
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
            SettingsEffect::OpenBrainLog(_) => UiCommand::OpenBrainLog,
            SettingsEffect::RunOnboardingAgain => UiCommand::Open(Surface::Onboarding),
            SettingsEffect::StartMicTest => UiCommand::MicTest(true),
            SettingsEffect::StopMicTest => UiCommand::MicTest(false),
            SettingsEffect::PlayTestReply => UiCommand::SpeakTest,
            SettingsEffect::SaveCredential {
                provider,
                account,
                secret,
            } => UiCommand::SaveCredential {
                provider: provider.clone(),
                account: account.clone(),
                secret: secret.clone(),
            },
            SettingsEffect::RemoveCredential { account, .. } => UiCommand::RemoveCredential {
                account: account.clone(),
            },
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
            "privacy:copy_report" | "about:copy_report" => SettingsAction::CopyDiagnosticReport { clipboard_ok: true },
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
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::mem::size_of;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use freefall_client_core::protocol::{InkDraw, InkShape as WireInkShape, Mode};
    use freefall_client_core::safety::PointerTolerance as CorePointerTolerance;
    use freefall_windows::audio::mic::{ChunkCallback, LevelCallback, MicController, PcmSink};
    use freefall_windows::audio::tts::SpeechEngine;
    use freefall_windows::brain::BrainSpawnOptions;
    use freefall_windows::desktop_session::{
        self, DesktopSession, SessionCaptureScope, SessionCommand, SessionConnectConfig, SessionUiEvent,
    };
    use freefall_windows::draw::DrawingStore;
    use freefall_windows::hooks::{self, Pumped};
    use freefall_windows::overlay::{self, BuddyModel, Ink, InkShape, OverlayLayerKind};
    use freefall_windows::state::app_state::{self as st, AppState, AskOutcome, ConnectionStatus};
    use freefall_windows::state::creds::CredentialStore;
    use freefall_windows::state::json::{default_user_freefall_dir, now_epoch_secs};
    use freefall_windows::state::models::brain_key_accounts;
    use freefall_windows::state::readiness::{MicrophoneGrant, Permissions};
    use freefall_windows::state::shortcuts::HotkeyEvent;
    use freefall_windows::ui::canvas::{Canvas, Point, Rect, Size};
    use freefall_windows::ui::disclosure::{self, DisclosureAction, DisclosureLayout, DisclosureState, DisclosureView};
    use freefall_windows::ui::history::{
        self, HistoryAction, HistoryEffect, HistoryLayout, HistoryState, HistoryViewInteraction,
    };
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
    use freefall_windows::win::overlay::{OnConfirmCallback, OverlayConfig, WinOverlay};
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
    use super::{APP_VERSION, InitialSurface, LaunchConfig, STATE_DIR_ENV};

    const WM_APP_DRAIN: u32 = WM_APP + 201;
    const POLL_INTERVAL_MS: u32 = 16;

    const VK_BACK: u16 = 0x08;
    const VK_ESCAPE: u16 = 0x1B;
    const VK_END: u16 = 0x23;
    const VK_HOME: u16 = 0x24;
    const VK_LEFT: u16 = 0x25;
    const VK_RIGHT: u16 = 0x27;
    const VK_DELETE: u16 = 0x2E;

    /// Thread-safe queue of [`UiCommand`]s + UI-thread wake handle so callbacks
    /// from Win32 WndProcs or background overlay/session threads never re-entrantly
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
            self.wake();
        }

        fn wake(&self) {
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
        state_dir: PathBuf,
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

        fn brain_log_path(&self) -> PathBuf {
            self.state_dir.join("Logs").join("brain.log")
        }
    }

    /// Integrated Windows desktop runtime owning tray, all 5 native windows,
    /// 60 Hz companion overlay, guide drawing store, global hotkeys, lazy
    /// WASAPI/SAPI audio, and the non-blocking background [`DesktopSession`].
    pub struct Desktop {
        exe: PathBuf,
        state_dir: PathBuf,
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
        /// Dedicated non-blocking background brain + WebSocket session worker.
        session: DesktopSession,
        started_at: Instant,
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

            let state_dir = config.state_dir.clone();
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
                state_dir: state_dir.clone(),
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

            let wake_bus = bus.clone();
            let session = DesktopSession::spawn(move || wake_bus.wake());

            Ok(Self {
                exe: exe.to_path_buf(),
                state_dir,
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
                session,
                started_at: Instant::now(),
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

        /// Start the 60 Hz layered overlay (with Stop + Confirmation pill callbacks)
        /// and global hotkeys.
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
            let bus_confirm = self.bus.clone();
            let on_confirm: OnConfirmCallback = Arc::new(move |id, approved| {
                bus_confirm.push(UiCommand::ConfirmReply { id, approved });
            });
            if let Ok(ov) =
                WinOverlay::start_with_callbacks(Arc::clone(&self.buddy_model), cfg, Some(on_stop), Some(on_confirm))
            {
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

        fn build_connect_config(&self) -> SessionConnectConfig {
            let s = self.shared.borrow();
            let app = &s.app;
            let set = &app.settings;

            let accounts = brain_key_accounts(&set.provider, &set.live_provider);
            let env_keys: BTreeMap<String, String> = app.creds.keys_for(&accounts);

            let mut spawn_options = BrainSpawnOptions::for_gui();
            spawn_options.hide_console_window = true;
            spawn_options.provider = Some(app.provider_spec());
            spawn_options.decider = app.decider_spec();
            spawn_options.stt = freefall_windows::state::models::LocalSpeechModel::named(Some(&set.speech_model))
                .map(|m| m.id.to_string())
                .or_else(|| set.voice_local.then(|| "whisper-local".to_string()));
            spawn_options.env_keys = env_keys;
            spawn_options.log_file = Some(s.brain_log_path());

            let capture_scope = match set.capture_mode {
                st::CaptureMode::Screen => SessionCaptureScope::FullScreen { display: 1 },
                st::CaptureMode::App => SessionCaptureScope::Private {
                    app_name: set.private_app.clone(),
                },
            };
            let pointer_tolerance = match set.pointer_tolerance {
                st::PointerTolerance::Sensitive => CorePointerTolerance::Sensitive,
                st::PointerTolerance::Standard => CorePointerTolerance::Standard,
                st::PointerTolerance::Assistive => CorePointerTolerance::Assistive,
            };
            let mem = app.memory_context();
            let memory_text = (!mem.is_empty()).then_some(mem);

            let use_fake_backends = std::env::var("FREEFALL_TEST_FAKE_BACKENDS").as_deref() == Ok("1")
                && freefall_client_core::transport::loopback_addr(&set.brain_url).is_ok();

            SessionConnectConfig {
                brain_url: set.brain_url.clone(),
                auto_start_brain: set.auto_start_brain,
                exe_path: self.exe.clone(),
                spawn_options,
                mode: app.effective_mode(),
                drive_consent: set.drive_consent,
                capture_scope,
                pointer_tolerance,
                confirmations: set.confirm_risky,
                confirm_countdown_s: f64::from(set.countdown),
                app_notes: true,
                has_overlay: true,
                drawings_visible: set.drawings_visible,
                routines: false,
                use_fake_backends,
                memory_text,
                ..SessionConnectConfig::default()
            }
        }

        /// Enqueue non-blocking background brain startup + live WebSocket connection.
        /// Never blocks the Win32 UI thread!
        pub fn ensure_brain(&mut self) {
            let cfg = self.build_connect_config();
            {
                let mut s = self.shared.borrow_mut();
                s.app.status = ConnectionStatus::Connecting;
                s.app.brain_note = None;
                s.sync_projections();
            }
            let _ = self.session.send(SessionCommand::Connect(cfg));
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
            // Lightweight 60 Hz UI timer drains global hotkeys, background session
            // events, and drives Onboarding PracticeStage animations ONLY when active.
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
                    self.drain_session_events();
                    self.drain_commands();
                    self.tick_onboarding_animation();
                }
                if timer_id != 0 {
                    let _ = KillTimer(None, timer_id);
                }
            }

            self.shutdown();
            Ok(())
        }

        fn tick_onboarding_animation(&mut self) {
            let Some(win) = &self.onboarding_win else {
                return;
            };
            let now_ms = self.started_at.elapsed().as_millis() as u64;
            let active = self.shared.borrow_mut().onboarding.tick_animation(now_ms);
            if active {
                win.handle().request_repaint();
            }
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

        fn drain_session_events(&mut self) {
            let events = self.session.drain_events();
            if events.is_empty() {
                return;
            }
            let now = overlay::monotonic_now();
            let mut speak_replies: Vec<String> = Vec::new();
            let mut pcm_chunks: Vec<Vec<u8>> = Vec::new();
            let mut queued_asks: Vec<(String, bool)> = Vec::new();

            {
                let mut s = self.shared.borrow_mut();
                for ev in events {
                    match ev {
                        SessionUiEvent::Connecting => {
                            s.app.status = ConnectionStatus::Connecting;
                        }
                        SessionUiEvent::Connected {
                            session_id,
                            recipients,
                            verified: _,
                        } => {
                            s.app.status = ConnectionStatus::Connected;
                            s.app.brain_running = true;
                            s.app.brain_note = None;
                            s.app.brain_session = Some(session_id);
                            s.app.brain_reports_specs = recipients;
                            if !s.app.pending_text.is_empty() && s.app.disclosure_accepted() {
                                for pending in s.app.pending_text.drain(..) {
                                    queued_asks.push((pending.text, pending.replay));
                                }
                            }
                        }
                        SessionUiEvent::Unreachable { error } => {
                            s.app.status = ConnectionStatus::Unreachable(error.clone());
                            s.app.brain_running = false;
                            s.app.brain_note = Some(error);
                        }
                        SessionUiEvent::LabelChanged { label, detail } => {
                            s.app.label = st::BuddyState::from_wire_label(&label);
                            let listening = s.app.listening;
                            if let Ok(mut b) = self.buddy_model.lock() {
                                b.set_protocol_label(&label, detail.as_deref(), listening, now);
                            }
                        }
                        SessionUiEvent::BuddyFlyTo {
                            x,
                            y,
                            display: _,
                            withdrawn,
                        } => {
                            let pt = self
                                .overlay
                                .as_ref()
                                .map(|ov| ov.physical_to_logical(x, y))
                                .unwrap_or_else(|| overlay::Point::new(x, y));
                            if let Ok(mut b) = self.buddy_model.lock() {
                                if withdrawn {
                                    b.cancel_preview(pt, now);
                                } else {
                                    b.fly(pt, now);
                                }
                            }
                        }
                        SessionUiEvent::TaskUpdated(task) => {
                            let input = desktop_session::to_task_update_input(&task);
                            s.app.on_task_updated(&input, now_epoch_secs());
                        }
                        SessionUiEvent::StepRecorded {
                            cmd_id,
                            line,
                            ok,
                            via,
                            error: _,
                            waited_ms,
                        } => {
                            s.app.on_command_done(&cmd_id, &line, ok, &via, waited_ms);
                        }
                        SessionUiEvent::ClockReported(report) => {
                            let input = desktop_session::to_clock_report_input(&report);
                            let _ = s.app.on_clock_report(&input);
                        }
                        SessionUiEvent::ConfirmRequested { id, summary, wait_secs } => {
                            s.app.label = st::BuddyState::Waiting;
                            if let Ok(mut b) = self.buddy_model.lock() {
                                b.request_confirm(id, summary, wait_secs, now);
                            }
                        }
                        SessionUiEvent::ConfirmCleared { id } => {
                            if let Ok(mut b) = self.buddy_model.lock() {
                                let should_clear = match (&id, &b.confirm) {
                                    (None, Some(_)) => true,
                                    (Some(target), Some(cur)) => &cur.id == target,
                                    _ => false,
                                };
                                if should_clear {
                                    b.confirm = None;
                                }
                            }
                        }
                        SessionUiEvent::InkDrawn(ink) => {
                            if ink.shape == WireInkShape::Clear {
                                if let Ok(mut b) = self.buddy_model.lock() {
                                    b.clear_ink();
                                }
                            } else if s.app.settings.drawing_on
                                && let Some(mut item) = wire_ink_to_overlay(&ink, now)
                            {
                                if let Some(ov) = &self.overlay {
                                    item.rect = ov.physical_rect_to_logical(item.rect);
                                    if let Some(end) = item.end {
                                        item.end = Some(ov.physical_to_logical(end.x, end.y));
                                    }
                                }
                                if let Ok(mut b) = self.buddy_model.lock() {
                                    b.draw_ink(item);
                                }
                            }
                        }
                        SessionUiEvent::SpokenReply { text } => {
                            s.app.answer = Some(text.clone());
                            s.app.answer_is_problem = false;
                            if let Ok(mut b) = self.buddy_model.lock() {
                                b.say(text.clone(), now);
                            }
                            if s.app.settings.voice_on && !s.app.live {
                                speak_replies.push(text);
                            }
                        }
                        SessionUiEvent::AnswerText { text, is_problem } => {
                            s.app.answer = Some(text.clone());
                            s.app.answer_is_problem = is_problem;
                            if is_problem && let Ok(mut b) = self.buddy_model.lock() {
                                b.show_error(&text, now);
                            }
                        }
                        SessionUiEvent::LiveStateChanged(live_state) => {
                            s.app.live = live_state.on;
                            s.app.live_detail = live_state.error.or(live_state.provider);
                        }
                        SessionUiEvent::LiveTranscript(tr) => {
                            if !tr.text.is_empty()
                                && let Ok(mut b) = self.buddy_model.lock()
                            {
                                b.transcript(tr.text, now);
                            }
                        }
                        SessionUiEvent::VoiceOutPcm { pcm16le, .. } => {
                            if !pcm16le.is_empty() {
                                pcm_chunks.push(pcm16le);
                            }
                        }
                        SessionUiEvent::StoppedByUser => {
                            s.app.listening = false;
                            s.app.live = false;
                            s.app.label = st::BuddyState::Idle;
                            if let Ok(mut b) = self.buddy_model.lock() {
                                b.set_state(overlay::BuddyState::Idle, None, now, overlay::Point::ZERO);
                            }
                        }
                    }
                }
                s.sync_projections();
            }

            for (text, replay) in queued_asks {
                let _ = self.session.send(SessionCommand::Ask { text, replay });
            }
            for reply in speak_replies {
                self.speak_text(&reply);
            }
            if !pcm_chunks.is_empty() {
                if self.voice_player.is_none()
                    && let Ok(player) = VoicePlayer::new()
                {
                    self.voice_player = Some(player);
                }
                if let Some(player) = &self.voice_player {
                    for chunk in pcm_chunks {
                        player.play(&chunk);
                    }
                }
            }

            self.refresh_tray();
            self.repaint_open_windows();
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
                UiCommand::OpenSettingsPane(pane) => {
                    self.shared.borrow_mut().settings.pane = pane;
                    self.open_surface(Surface::Settings);
                    self.repaint_open_windows();
                }
                UiCommand::OpenHistoryTask(task_id) => {
                    self.shared.borrow_mut().history.selection = Some(task_id);
                    self.open_surface(Surface::History);
                    self.repaint_open_windows();
                }
                UiCommand::Close(surface) => self.close_surface(surface),
                UiCommand::SelectMode(mode) => {
                    let proto_mode = desktop_model::protocol_mode(mode);
                    {
                        let mut s = self.shared.borrow_mut();
                        s.app.set_mode(proto_mode);
                        s.sync_projections();
                    }
                    let _ = self.session.send(SessionCommand::UpdateMode(proto_mode));
                    self.refresh_tray();
                    self.repaint_open_windows();
                }
                UiCommand::Ask { text, replay } => self.handle_ask(&text, replay),
                UiCommand::ConfirmReply { id, approved } => {
                    let _ = self.session.send(SessionCommand::ConfirmReply { id, approved });
                    self.repaint_open_windows();
                }
                UiCommand::InsertAnswer(text) => {
                    let _ = self.session.send(SessionCommand::AnswerInsert { text });
                }
                UiCommand::ToggleLive => {
                    let (currently_live, provider, speak, voice_local) = {
                        let s = self.shared.borrow();
                        (
                            s.app.live,
                            s.app.settings.live_provider.clone(),
                            s.app.settings.voice_on,
                            s.app.voice_kept_local(),
                        )
                    };
                    if currently_live {
                        let _ = self.session.send(SessionCommand::LiveStop);
                    } else if !voice_local {
                        let prov = (!provider.trim().is_empty()).then_some(provider);
                        let _ = self.session.send(SessionCommand::LiveStart {
                            provider: prov,
                            speak: Some(speak),
                        });
                    }
                }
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
                UiCommand::UpdateMicLevel(level) => {
                    let mut repaint_ob = false;
                    let mut repaint_set = false;
                    {
                        let mut s = self.shared.borrow_mut();
                        let lvl = level.clamp(0.0, 1.0) as f32;
                        if (s.settings.mic_level - lvl).abs() > 0.02 {
                            s.settings.mic_level = lvl;
                            repaint_set = s.settings.mic_testing;
                        }
                        let dbfs = -60.0 + lvl * 60.0;
                        if (s.onboarding.mic_test_dbfs - dbfs).abs() > 1.2 {
                            s.onboarding.mic_test_dbfs = dbfs;
                            repaint_ob = s.onboarding.ptt_testing;
                        }
                    }
                    if repaint_ob && let Some(win) = &self.onboarding_win {
                        win.handle().request_repaint();
                    }
                    if repaint_set && let Some(win) = &self.settings_win {
                        win.handle().request_repaint();
                    }
                }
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
                    self.push_live_settings_to_session();
                    self.refresh_tray();
                    self.repaint_open_windows();
                }
                UiCommand::SaveCredential {
                    provider,
                    account,
                    secret,
                } => {
                    {
                        let mut s = self.shared.borrow_mut();
                        let _ = s.app.save_api_key(&account, &secret);
                        if !provider.trim().is_empty() {
                            let _ = s.app.choose_model(&provider, None);
                        }
                        s.sync_projections();
                    }
                    self.refresh_tray();
                    self.repaint_open_windows();
                }
                UiCommand::RemoveCredential { account } => {
                    {
                        let mut s = self.shared.borrow_mut();
                        let _ = s.app.delete_api_key(&account);
                        s.sync_projections();
                    }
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
                UiCommand::OpenBrainLog => {
                    let log_path = self.shared.borrow().brain_log_path();
                    open_shell_path(&log_path);
                }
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
                    if self.shared.borrow().app.settings.onboarded {
                        let cfg = self.build_connect_config();
                        {
                            let mut s = self.shared.borrow_mut();
                            s.app.status = ConnectionStatus::Connecting;
                            s.app.brain_note = None;
                            s.sync_projections();
                        }
                        let _ = self.session.send(SessionCommand::Reconnect(Some(cfg)));
                        self.refresh_tray();
                        self.repaint_open_windows();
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

        fn push_live_settings_to_session(&self) {
            let (mode, drive_consent, scope, confirm_risky, countdown_s, drawings_visible) = {
                let s = self.shared.borrow();
                let set = &s.app.settings;
                let scope = match set.capture_mode {
                    st::CaptureMode::Screen => SessionCaptureScope::FullScreen { display: 1 },
                    st::CaptureMode::App => SessionCaptureScope::Private {
                        app_name: set.private_app.clone(),
                    },
                };
                (
                    s.app.effective_mode(),
                    set.drive_consent,
                    scope,
                    set.confirm_risky,
                    f64::from(set.countdown),
                    set.drawings_visible,
                )
            };
            let _ = self.session.send(SessionCommand::UpdateMode(mode));
            let _ = self.session.send(SessionCommand::UpdateDriveConsent(drive_consent));
            let _ = self.session.send(SessionCommand::UpdateCaptureScope(scope));
            let _ = self.session.send(SessionCommand::UpdateConfirmations {
                enabled: confirm_risky,
                countdown_s,
            });
            let _ = self.session.send(SessionCommand::UpdateDrawVisible(drawings_visible));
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
                    AskOutcome::QueuedAndConnect | AskOutcome::SendNow(_) => {
                        s.app.answer = None;
                        s.app.answer_is_problem = false;
                    }
                    AskOutcome::Empty => {}
                }
                s.sync_projections();
                out
            };

            match outcome {
                AskOutcome::SendNow(req) => {
                    let _ = self.session.send(SessionCommand::Ask {
                        text: req.text,
                        replay: req.replay,
                    });
                }
                AskOutcome::QueuedAndConnect => {
                    self.ensure_brain();
                }
                AskOutcome::Blocked(_) | AskOutcome::Empty => {}
            }
            self.refresh_tray();
            self.repaint_open_windows();
        }

        fn start_ptt(&mut self) {
            if let Some(tts) = &self.sapi_tts {
                tts.stop();
            }
            let mic_uid = self.shared.borrow().app.settings.companion.microphone_uid.clone();
            let mic = self
                .mic
                .get_or_insert_with(|| MicController::new(WasapiMicStreamer::new(), WinAudioInputs));
            mic.set_saved_uid(mic_uid);

            let session_tx_bus = self.bus.clone();
            let buddy_for_level = Arc::clone(&self.buddy_model);
            let on_level: LevelCallback = Arc::new(move |level| {
                if let Ok(mut b) = buddy_for_level.lock() {
                    b.set_mic_level(level);
                }
                session_tx_bus.push(UiCommand::UpdateMicLevel(level));
            });

            // Forward 24 kHz mono PCM16LE audio chunks straight to DesktopSession.
            let chunk_session_cmd = self.session.sender_handle();
            let on_chunk: ChunkCallback = Arc::new(move |pcm| {
                let _ = chunk_session_cmd.send(SessionCommand::AudioChunk(pcm.to_vec()));
            });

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
            let was_open = self.mic.as_ref().is_some_and(MicController::is_open);
            if let Some(mic) = &mut self.mic {
                mic.stop_ptt();
            }
            if was_open {
                let _ = self.session.send(SessionCommand::AudioEnd { pointer: None });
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
                b.set_mic_level(0.0);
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
            let _ = self.drawings.escape_pressed();
            let _ = self.drawings.clear(true);
            for draw_ev in self.drawings.drain_events() {
                let _ = self.session.send(SessionCommand::DrawEvent(draw_ev));
            }
            let _ = self.session.send(SessionCommand::StopAll);
            {
                let mut s = self.shared.borrow_mut();
                s.app.listening = false;
                s.app.live = false;
                s.app.label = st::BuddyState::Idle;
                s.app.fail_pending("Stopped");
                s.sync_projections();
            }
            if let Ok(mut b) = self.buddy_model.lock() {
                b.clear_ink();
                b.confirm = None;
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
            let (show_buddy, visible_to_capture, drawings_visible, private_mode, speed, follow_cursor) = {
                let s = self.shared.borrow();
                let set = &s.app.settings;
                (
                    set.show_buddy,
                    set.let_model_see_freefall,
                    set.drawings_visible,
                    set.capture_mode == st::CaptureMode::App,
                    set.speed,
                    set.follow_cursor,
                )
            };
            if let Ok(mut b) = self.buddy_model.lock() {
                b.speed = if speed < 0.25 {
                    overlay::buddy::Speed::Slow
                } else if speed > 0.75 {
                    overlay::buddy::Speed::Fast
                } else {
                    overlay::buddy::Speed::Normal
                };
                b.follow_pointer = follow_cursor;
            }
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

            if self.popover_win.is_none() {
                let mut cfg = WindowConfig::popover(480.0, None);
                cfg.exclude_from_capture = !self.shared.borrow().app.settings.let_model_see_freefall;
                let handler = PopoverHandler::new(Rc::clone(&self.shared), self.bus.clone());
                if let Ok(win) = WindowHost::create(cfg, Box::new(handler)) {
                    self.popover_win = Some(win);
                }
            }

            if let Some(win) = &self.popover_win {
                let dpi_scale = win.handle().dpi_scale();
                let work_area_dip = Rect::new(
                    work_area.x / dpi_scale,
                    work_area.y / dpi_scale,
                    work_area.w / dpi_scale,
                    work_area.h / dpi_scale,
                );
                let max_h_dip = CommandBox::max_height(work_area_dip);
                let natural_h_dip = {
                    let mut s = self.shared.borrow_mut();
                    s.sync_projections();
                    s.popover.maximum_height = Some(max_h_dip);
                    let (_, layout) = PopoverView::render(&s.popover, ThemeMode::Light, 1.0, None);
                    layout.height.min(max_h_dip)
                };
                let phys_w = (CommandBox::WIDTH * dpi_scale).round();
                let phys_h = (natural_h_dip * dpi_scale).round();
                let gap_px = (CommandBox::GAP * dpi_scale).round();
                let frame =
                    CommandBox::anchored_frame(Size::new(phys_w, phys_h), anchor, mon_bounds, work_area, gap_px);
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
            if self.shared.borrow().popover_visible {
                if let Some(win) = &self.popover_win {
                    let dpi_scale = win.handle().dpi_scale();
                    let target_h_dip = {
                        let s = self.shared.borrow();
                        let (_, layout) = PopoverView::render(&s.popover, ThemeMode::Light, 1.0, None);
                        layout.height
                    };
                    let want_w = (CommandBox::WIDTH * dpi_scale).round() as i32;
                    let want_h = (target_h_dip * dpi_scale).round() as i32;
                    let (cur_w, cur_h) = win.handle().client_size_px();
                    if (cur_w - want_w).abs() > 2 || (cur_h - want_h).abs() > 2 {
                        win.handle().set_size_px(want_w, want_h);
                    }
                }
            }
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
        /// hotkeys -> overlay -> tray -> background session & managed brain.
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
            self.session.shutdown();
            let _ = &self.state_dir;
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
                    let changed = self
                        .layout
                        .as_ref()
                        .is_some_and(|l| self.shared.borrow_mut().popover.update_hover(Some(pt), l));
                    if changed {
                        host.request_repaint();
                    }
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
                            PopoverAction::InsertAnswer => {
                                if let Some(ans) = self.shared.borrow().popover.answer_to_insert().map(str::to_string) {
                                    self.bus.push(UiCommand::InsertAnswer(ans));
                                }
                            }
                            _ => {}
                        }
                        self.shared.borrow_mut().popover.apply_local(&action);
                        if let Some(layout) = &self.layout {
                            let s = self.shared.borrow();
                            let (cx, cy, ch) = layout.ask_caret_dip(&s.popover);
                            host.set_ime_cursor(cx, cy, ch);
                        }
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
                    {
                        let mut s = self.shared.borrow_mut();
                        s.popover.ask_focused = true;
                        s.popover.ask_input.set_ime_preedit(None);
                        s.popover.ask_input.insert_char(ch);
                    }
                    if let Some(layout) = &self.layout {
                        let s = self.shared.borrow();
                        let (cx, cy, ch) = layout.ask_caret_dip(&s.popover);
                        host.set_ime_cursor(cx, cy, ch);
                    }
                    host.request_repaint();
                }
                HostEvent::ImeStart => {
                    if let Some(layout) = &self.layout {
                        let mut s = self.shared.borrow_mut();
                        s.popover.ask_focused = true;
                        let (cx, cy, ch) = layout.ask_caret_dip(&s.popover);
                        host.set_ime_cursor(cx, cy, ch);
                    }
                }
                HostEvent::ImeComposition(preedit) => {
                    {
                        let mut s = self.shared.borrow_mut();
                        s.popover.ask_focused = true;
                        s.popover.ask_input.set_ime_preedit(preedit);
                    }
                    if let Some(layout) = &self.layout {
                        let s = self.shared.borrow();
                        let (cx, cy, ch) = layout.ask_caret_dip(&s.popover);
                        host.set_ime_cursor(cx, cy, ch);
                    }
                    host.request_repaint();
                }
                HostEvent::ImeEnd => {
                    self.shared.borrow_mut().popover.ask_input.set_ime_preedit(None);
                    host.request_repaint();
                }
                HostEvent::KeyDown { vk, ctrl, shift, .. } => {
                    {
                        let mut s = self.shared.borrow_mut();
                        match vk {
                            VK_BACK if ctrl => s.popover.ask_input.delete_word_backward(),
                            VK_BACK => s.popover.ask_input.backspace(),
                            VK_DELETE => s.popover.ask_input.delete_forward(),
                            VK_LEFT if ctrl => s.popover.ask_input.move_word_left(shift),
                            VK_LEFT => s.popover.ask_input.move_left(shift),
                            VK_RIGHT if ctrl => s.popover.ask_input.move_word_right(shift),
                            VK_RIGHT => s.popover.ask_input.move_right(shift),
                            VK_HOME => s.popover.ask_input.move_home(shift),
                            VK_END => s.popover.ask_input.move_end(shift),
                            _ => return,
                        }
                    }
                    if let Some(layout) = &self.layout {
                        let s = self.shared.borrow();
                        let (cx, cy, ch) = layout.ask_caret_dip(&s.popover);
                        host.set_ime_cursor(cx, cy, ch);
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
                HostEvent::FocusLost => {
                    let keep_open = {
                        let s = self.shared.borrow();
                        s.popover.current.is_some()
                            || s.popover.label == freefall_windows::ui::theme::BuddyState::Waiting
                    };
                    if !keep_open {
                        self.bus.push(UiCommand::Close(Surface::Popover));
                    }
                }
                HostEvent::Escape | HostEvent::CloseRequested => {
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

        fn dispatch_onboarding_action(&self, action: OnboardingAction, host: &HostHandle) {
            let mut open_uri = None;
            let finished;
            let mut test_mic = None;
            let mut speak_test = false;
            let mut save_cred: Option<(String, String, String)> = None;
            {
                let mut s = self.shared.borrow_mut();
                let was_onboarded = s.onboarding.onboarded;
                let prev_replies = s.onboarding.test_replies_played;
                if matches!(action, OnboardingAction::CheckAndSaveKey)
                    && let Some(account) = s.onboarding.chosen_provider().key_account
                {
                    let trimmed = s.onboarding.key_draft.value.trim().to_string();
                    if !trimmed.is_empty() {
                        save_cred = Some((s.onboarding.provider.clone(), account.to_string(), trimmed));
                    }
                }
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
            if let Some((provider, account, secret)) = save_cred {
                self.bus.push(UiCommand::SaveCredential {
                    provider,
                    account,
                    secret,
                });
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
    }

    impl HostHandler for OnboardingHandler {
        fn render(&mut self, theme: ThemeMode, dpi_scale: f32) -> Canvas {
            let ob_theme = match theme {
                ThemeMode::Light => onboarding::ThemeMode::Light,
                ThemeMode::Dark => onboarding::ThemeMode::Dark,
            };
            let state = self.shared.borrow().onboarding.clone();
            let scene = onboarding::layout_onboarding(&state, ob_theme);
            let scale = dpi_scale.clamp(1.0, 4.0);
            let (w, h, rgba) = onboarding::render_onboarding_rgba_scaled(&state, ob_theme, scale);
            self.scene = Some(scene);
            Canvas::from_rgba(w, h, scale, rgba).unwrap_or_else(|| {
                Canvas::new(onboarding::WINDOW_WIDTH as f32, onboarding::WINDOW_HEIGHT as f32, scale)
            })
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseMove(pt) => {
                    let changed = self
                        .scene
                        .as_ref()
                        .is_some_and(|sc| self.shared.borrow_mut().onboarding.on_mouse_move(pt.x, pt.y, sc));
                    if changed {
                        host.request_repaint();
                    }
                }
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let Some(action) = self.scene.as_ref().and_then(|sc| sc.hit_test(pos.x, pos.y)) else {
                        if self.shared.borrow_mut().onboarding.focus_field(None) {
                            host.request_repaint();
                        }
                        return;
                    };
                    self.dispatch_onboarding_action(action, host);
                }
                HostEvent::CharInput(ch) => {
                    let changed = self.shared.borrow_mut().onboarding.on_char(ch);
                    if changed {
                        host.request_repaint();
                    }
                }
                HostEvent::KeyDown { vk, ctrl, shift, alt } => {
                    let handled = {
                        let mut s = self.shared.borrow_mut();
                        if s.onboarding.shortcut_recorder.recording {
                            s.onboarding.on_record_key(vk, ctrl, shift, alt, false)
                        } else {
                            match vk {
                                VK_BACK => s.onboarding.on_backspace(),
                                VK_DELETE => s.onboarding.on_delete(),
                                _ => false,
                            }
                        }
                    };
                    if handled {
                        host.request_repaint();
                    }
                }
                HostEvent::ClipboardPaste(text) => {
                    if self.shared.borrow_mut().onboarding.on_paste(&text) {
                        host.request_repaint();
                    }
                }
                HostEvent::SelectAll => {
                    if self.shared.borrow_mut().onboarding.on_select_all() {
                        host.request_repaint();
                    }
                }
                HostEvent::TabFocus { reverse } => {
                    if self.shared.borrow_mut().onboarding.on_tab(reverse) {
                        host.request_repaint();
                    }
                }
                HostEvent::ReturnPressed => {
                    let (changed, finished) = {
                        let mut s = self.shared.borrow_mut();
                        let was_onboarded = s.onboarding.onboarded;
                        let c = s.onboarding.on_return();
                        sync_onboarding_to_app(&mut s);
                        (c, !was_onboarded && s.onboarding.onboarded)
                    };
                    if finished {
                        self.bus.push(UiCommand::OnboardingFinished);
                    } else if changed {
                        self.bus.push(UiCommand::SettingsChanged);
                    }
                    if changed || finished {
                        host.request_repaint();
                    }
                }
                HostEvent::Escape => {
                    let cancelled = self
                        .shared
                        .borrow_mut()
                        .onboarding
                        .on_record_key(VK_ESCAPE, false, false, false, false);
                    if cancelled {
                        host.request_repaint();
                    }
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

        fn process_effects(&self, effects: &[SettingsEffect], host: &HostHandle) {
            let mut cmds = Vec::new();
            let changed;
            {
                let mut s = self.shared.borrow_mut();
                for eff in effects {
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
                            let log_path = s.brain_log_path();
                            let home = std::env::var("USERPROFILE").unwrap_or_default();
                            let perms = Permissions::new(true, true, MicrophoneGrant::Allowed);
                            let report = s.app.diagnostic_report(
                                APP_VERSION,
                                "Windows",
                                "Windows PC",
                                perms,
                                Some(&log_path),
                                &home,
                            );
                            let _ = host.write_clipboard(&report);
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
            if changed {
                self.bus.push(UiCommand::SettingsChanged);
            }
            for cmd in cmds {
                self.bus.push(cmd);
            }
        }
    }

    impl HostHandler for SettingsHandler {
        fn render(&mut self, theme: ThemeMode, dpi_scale: f32) -> Canvas {
            let s_theme = match theme {
                ThemeMode::Light => settings::ThemeMode::Light,
                ThemeMode::Dark => settings::ThemeMode::Dark,
            };
            let scale = dpi_scale.clamp(1.0, 4.0);
            let state = self.shared.borrow().settings.clone();
            let (img, layout) = settings::render_settings_rgba_scaled(&state, s_theme, scale);
            self.layout = layout;
            Canvas::from_rgba(img.width, img.height, scale, img.pixels)
                .unwrap_or_else(|| Canvas::new(700.0, 520.0, scale))
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseMove(pt) => {
                    let changed = self
                        .shared
                        .borrow_mut()
                        .settings
                        .on_mouse_move(pt.x, pt.y, &self.layout);
                    if changed {
                        host.request_repaint();
                    }
                }
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let hit_id = self.layout.hit_test(pos.x, pos.y).map(str::to_string);
                    let mut effects = self
                        .shared
                        .borrow_mut()
                        .settings
                        .on_mouse_down(pos.x, pos.y, &self.layout);
                    if effects.is_empty()
                        && let Some(id) = hit_id.as_deref()
                    {
                        let action = {
                            let s = self.shared.borrow();
                            desktop_model::settings_action(id, &s.settings)
                        };
                        if let Some(act) = action {
                            effects = self.shared.borrow_mut().settings.apply(act);
                        }
                    }
                    self.process_effects(&effects, host);
                    host.request_repaint();
                }
                HostEvent::MouseUp {
                    button: MouseButton::Left,
                    ..
                } => {
                    let was_dragging = self.shared.borrow().settings.dragging_slider.is_some();
                    self.shared.borrow_mut().settings.on_mouse_up();
                    if was_dragging {
                        self.process_effects(&[], host);
                        host.request_repaint();
                    }
                }
                HostEvent::MouseWheel { delta_y, .. } => {
                    let mut s = self.shared.borrow_mut();
                    let max_scroll = (self.layout.content_height - 460.0).max(0.0);
                    let next = (s.settings.scroll_offset + delta_y).clamp(0.0, max_scroll);
                    let _ = s.settings.apply(SettingsAction::SetScrollOffset(next));
                    host.request_repaint();
                }
                HostEvent::CharInput(ch) => {
                    if self.shared.borrow_mut().settings.on_char(ch) {
                        host.request_repaint();
                    }
                }
                HostEvent::KeyDown { vk, ctrl, shift, alt } => {
                    let recording = self.shared.borrow().settings.recorder.recording.is_some();
                    if recording {
                        let effects = self
                            .shared
                            .borrow_mut()
                            .settings
                            .on_record_key(vk, ctrl, shift, alt, false);
                        self.process_effects(&effects, host);
                        host.request_repaint();
                    } else {
                        let changed = match vk {
                            VK_BACK => self.shared.borrow_mut().settings.on_backspace(),
                            VK_DELETE => self.shared.borrow_mut().settings.on_delete(),
                            _ => false,
                        };
                        if changed {
                            host.request_repaint();
                        }
                    }
                }
                HostEvent::ClipboardPaste(text) => {
                    if self.shared.borrow_mut().settings.on_paste(&text) {
                        host.request_repaint();
                    }
                }
                HostEvent::SelectAll => {
                    if self.shared.borrow_mut().settings.on_select_all() {
                        host.request_repaint();
                    }
                }
                HostEvent::TabFocus { reverse } => {
                    if self.shared.borrow_mut().settings.on_tab(reverse) {
                        host.request_repaint();
                    }
                }
                HostEvent::ReturnPressed => {
                    let effects = self.shared.borrow_mut().settings.on_return();
                    self.process_effects(&effects, host);
                    host.request_repaint();
                }
                HostEvent::Escape => {
                    let recording = self.shared.borrow().settings.recorder.recording.is_some();
                    if recording {
                        let effects = self
                            .shared
                            .borrow_mut()
                            .settings
                            .on_record_key(VK_ESCAPE, false, false, false, false);
                        self.process_effects(&effects, host);
                        host.request_repaint();
                    } else {
                        self.bus.push(UiCommand::Close(Surface::Settings));
                    }
                }
                HostEvent::CloseRequested => {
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
        interaction: HistoryViewInteraction,
    }

    impl HistoryHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                layout: HistoryLayout::default(),
                interaction: HistoryViewInteraction::default(),
            }
        }
    }

    impl HostHandler for HistoryHandler {
        fn render(&mut self, theme: ThemeMode, dpi_scale: f32) -> Canvas {
            let h_theme = match theme {
                ThemeMode::Light => history::ThemeMode::Light,
                ThemeMode::Dark => history::ThemeMode::Dark,
            };
            let scale = dpi_scale.clamp(1.0, 4.0);
            let state = self.shared.borrow().history.clone();
            let (img, layout) = history::render_history_rgba_scaled(&state, &self.interaction, h_theme, scale);
            self.layout = layout;
            Canvas::from_rgba(img.width, img.height, scale, img.pixels)
                .unwrap_or_else(|| Canvas::new(780.0, 520.0, scale))
        }

        fn on_event(&mut self, event: HostEvent, host: &HostHandle) {
            match event {
                HostEvent::MouseMove(pt) => {
                    if self.interaction.on_mouse_move(pt.x, pt.y, &self.layout) {
                        host.request_repaint();
                    }
                }
                HostEvent::MouseWheel { pos, delta_y } => {
                    if self.interaction.on_mouse_wheel(pos.x, pos.y, delta_y, &self.layout) {
                        host.request_repaint();
                    }
                }
                HostEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                } => {
                    let Some(id) = self.layout.hit_test(pos.x, pos.y).map(str::to_string) else {
                        if self.interaction.focus_search(false) {
                            host.request_repaint();
                        }
                        return;
                    };
                    if id == "history:search" {
                        if self.interaction.focus_search(true) {
                            host.request_repaint();
                        }
                        return;
                    }
                    let _ = self.interaction.focus_search(false);
                    let action = if let Some(task_id) = id.strip_prefix("history:task:") {
                        self.interaction.reset_detail_scroll();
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
                    if self.interaction.on_char(&mut s.history, ch) {
                        host.request_repaint();
                    }
                }
                HostEvent::ClipboardPaste(text) => {
                    let mut s = self.shared.borrow_mut();
                    if self.interaction.on_paste(&mut s.history, &text) {
                        host.request_repaint();
                    }
                }
                HostEvent::SelectAll => {
                    let s = self.shared.borrow();
                    if self.interaction.on_select_all(&s.history) {
                        host.request_repaint();
                    }
                }
                HostEvent::KeyDown { vk, .. } => {
                    let mut s = self.shared.borrow_mut();
                    let changed = match vk {
                        VK_BACK => self.interaction.on_backspace(&mut s.history),
                        VK_DELETE => self.interaction.on_delete(&mut s.history),
                        _ => false,
                    };
                    if changed {
                        host.request_repaint();
                    }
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
        hovered_action: Option<DisclosureAction>,
        layout: Option<DisclosureLayout>,
    }

    impl DisclosureHandler {
        fn new(shared: Rc<RefCell<SharedUi>>, bus: CommandBus) -> Self {
            Self {
                shared,
                bus,
                hover: None,
                hovered_action: None,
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
                    let next = self.layout.as_ref().and_then(|l| l.hit_test(pt));
                    if next != self.hovered_action {
                        self.hovered_action = next;
                        host.request_repaint();
                    }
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
                HostEvent::ReturnPressed => {
                    let accepted = {
                        let mut s = self.shared.borrow_mut();
                        if s.disclosure.can_accept() {
                            s.disclosure.apply(&DisclosureAction::Accept)
                        } else {
                            false
                        }
                    };
                    if accepted {
                        self.bus.push(UiCommand::DisclosureAccepted);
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

    fn wire_ink_to_overlay(ink: &InkDraw, now: f64) -> Option<Ink> {
        let is_highlight = ink.params.get("highlight").and_then(|v| v.as_bool()).unwrap_or(false);
        let step_num = ink.params.get("step").and_then(|v| v.as_u64());
        let kind = ink.params.get("kind").and_then(|v| v.as_str());
        let shape = match ink.shape {
            WireInkShape::Circle => InkShape::Circle,
            WireInkShape::Rect if is_highlight => InkShape::Highlight,
            WireInkShape::Rect => InkShape::Rect,
            WireInkShape::Arrow => InkShape::Arrow,
            WireInkShape::Line => InkShape::Highlight,
            WireInkShape::Text if step_num.is_some() || kind == Some("label") => InkShape::Label,
            WireInkShape::Text => InkShape::Text,
            WireInkShape::Clear => return None,
        };
        let get_f64 = |k: &str| ink.params.get(k).and_then(|v| v.as_f64());
        let x1 = get_f64("x1");
        let y1 = get_f64("y1");
        let x2 = get_f64("x2");
        let y2 = get_f64("y2");
        let x = x1.or_else(|| get_f64("x")).or_else(|| get_f64("cx")).unwrap_or(0.0);
        let y = y1.or_else(|| get_f64("y")).or_else(|| get_f64("cy")).unwrap_or(0.0);
        let w = get_f64("w")
            .or_else(|| get_f64("width"))
            .or_else(|| get_f64("r").map(|r| r * 2.0))
            .unwrap_or(48.0);
        let h = get_f64("h")
            .or_else(|| get_f64("height"))
            .or_else(|| get_f64("r").map(|r| r * 2.0))
            .unwrap_or(48.0);
        let rect = overlay::Rect::new(x, y, w.max(8.0), h.max(8.0));
        let ttl_s = ink.ttl_ms.map(|ms| (ms as f64) / 1000.0);
        let color = freefall_windows::draw::DrawColor::rgba(ink.color.as_deref())
            .map(|c| {
                let [r, g, b, _] = c.to_u8();
                overlay::Rgba {
                    r,
                    g,
                    b,
                    a: (c.a as f32).clamp(0.0, 1.0),
                }
            })
            .unwrap_or_else(|| overlay::Rgba::hex(0xFF6233, 0.94));
        let mut item = Ink::new(shape, rect, color, now, ttl_s);
        if let (Some(ex), Some(ey)) = (x2, y2) {
            item.end = Some(overlay::Point::new(ex, ey));
        }
        let raw_text = ink.params.get("text").and_then(|v| v.as_str()).map(str::trim);
        if let Some(k) = step_num {
            item.text = Some(match raw_text {
                Some(t) if !t.is_empty() => format!("#{k} {t}"),
                _ => format!("#{k}"),
            });
        } else if let Some(text) = raw_text
            && !text.is_empty()
        {
            item.text = Some(text.to_string());
        }
        Some(item)
    }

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
        for cli in onboarding::AgentCli::ALL {
            s.agent_accounts.insert(cli, onboarding::AgentAccountStatus::Missing);
        }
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

    fn open_shell_path(path: &Path) {
        let target = HSTRING::from(path.as_os_str());
        let verb = HSTRING::from("open");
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
