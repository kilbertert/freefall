//! Full `freefall-client` CLI subcommand parser and handlers for Windows:
//! `connect`, `act`, `ax`, `locate`, `read`, `elements`, `hit`,
//! `overlay-demo`, `draw-shots`, `doctor`, and `update`.
//!
//! Invoking `freefall-windows` with legacy flags (`--fake`, `--brain`, `--text`,
//! `--mode`, `--private`, `--seconds`, `--yes`, `--help`, or no arguments)
//! bypasses subcommand dispatch (`try_run` returns `None`) so 100% backward
//! compatibility with existing scripts and tests is preserved.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use freefall_client_core::fakes;
use freefall_client_core::lines::{self, Line};
use freefall_client_core::plan::{Held, Mapping, plan};
use freefall_client_core::privacy::{TargetBinding, element_table};
use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};
use freefall_client_core::runner::{self, Args as LegacyArgs, FAKE_TARGET, RunHooks};

use crate::background::{ClickWindowInput, OwnWindowSnapshot, click_stack, hit_test, off_target_report};
use crate::frame::{self, MonitorInfo};
use crate::hooks::{self, PointerTolerance};
use crate::open_target::{self, AppEntry, KnownFolders, OpenPlan};
use crate::uia::{self, UiaElement};

/// Every subcommand recognized by [`try_run`]. Leading flags (`--fake`, etc.) are NOT
/// in this list so legacy flag invocations continue through `runner::parse_args`.
pub const KNOWN_SUBCOMMANDS: &[&str] = &[
    "connect",
    "act",
    "ax",
    "locate",
    "read",
    "elements",
    "hit",
    "overlay-demo",
    "draw-shots",
    "doctor",
    "update",
    "help",
];

/// Exact 15 verification draw-shot scene names (matching `DrawShotsCommand.swift`).
pub const DRAW_SHOT_NAMES: &[&str] = &[
    "box",
    "circle",
    "arrow",
    "stroke",
    "pen-drawing",
    "step",
    "label",
    "pointer",
    "card",
    "answer-short",
    "answer-long",
    "draw-on",
    "hover-close",
    "all-dark",
    "all-light",
];

/// Failures before `update brain` recommends rollback (matching `UpdateInstall.swift`).
pub const FAILURES_BEFORE_ROLLBACK: u32 = 2;

pub const USAGE: &str = "\
usage: freefall-windows <command> [options]
  connect       stream to a brain and execute its commands
  act           run command lines locally, no brain
  ax            print an app's accessibility tree, focus, or windows
  locate        print an element's center or rect in frame pixels
  read          print an element's value (redacts password fields)
  elements      print the numbered #N element table; act on it by id
  hit           z-order click-stack hit-test at screen coordinates X Y
  overlay-demo  preview companion states, flight, bubble, confirm pill, and ink
  draw-shots    render verification shots for all 15 drawing shapes + cards
  doctor        check Windows capture, UIA, hooks, audio, displays, and brain
  update        check, install, report brain health, or roll back an update";

/// Parsed generic subcommand flags and positional arguments (matching `freefall-client/main.swift`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawArgs {
    pub positional: Vec<String>,
    pub options: BTreeMap<String, String>,
    pub flags: BTreeSet<String>,
}

const BOOL_FLAGS: &[&str] = &[
    "overlay",
    "drive-consent",
    "json",
    "no-capture",
    "help",
    "no-ax",
    "sheet",
    "in-app-frame",
    "full-display",
    "live",
    "speak",
    "rect",
    "fake",
    "yes",
    "focus",
    "windows",
];

impl RawArgs {
    pub fn parse(argv: &[String]) -> Self {
        let mut out = Self::default();
        let mut i = 0;
        while i < argv.len() {
            let a = &argv[i];
            if let Some(rest) = a.strip_prefix("--") {
                if let Some((k, v)) = rest.split_once('=') {
                    out.options.insert(k.to_string(), v.to_string());
                } else if BOOL_FLAGS.contains(&rest) {
                    out.flags.insert(rest.to_string());
                } else if rest == "at" && i + 2 < argv.len() {
                    out.options
                        .insert("at".into(), format!("{} {}", argv[i + 1], argv[i + 2]));
                    i += 2;
                } else if i + 1 < argv.len() && !argv[i + 1].starts_with("--") {
                    out.options.insert(rest.to_string(), argv[i + 1].clone());
                    i += 1;
                } else {
                    out.flags.insert(rest.to_string());
                }
            } else if a == "-h" {
                out.flags.insert("help".into());
            } else {
                out.positional.push(a.clone());
            }
            i += 1;
        }
        out
    }

    pub fn app(&self) -> Option<&str> {
        self.options
            .get("app")
            .or_else(|| self.options.get("target-app"))
            .or_else(|| self.options.get("target"))
            .or_else(|| self.options.get("private"))
            .map(String::as_str)
    }

    pub fn option(&self, key: &str) -> Option<&str> {
        self.options.get(key).map(String::as_str)
    }

    pub fn flag(&self, key: &str) -> bool {
        self.flags.contains(key)
    }

    pub fn mode(&self, default: Mode) -> Result<Mode, String> {
        match self.option("mode") {
            None => Ok(default),
            Some(m) => Mode::parse(m).ok_or_else(|| format!("unknown mode '{m}' (dry-run|background|drive|guide)")),
        }
    }
}

/// Capture mode for `connect --capture screen|app`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Screen,
    App,
}

impl CaptureKind {
    pub fn resolve(raw: Option<&str>, target_app: Option<&str>) -> Result<Self, String> {
        match raw {
            None => Ok(if target_app.is_some() { Self::App } else { Self::Screen }),
            Some("screen") => Ok(Self::Screen),
            Some("app") => Ok(Self::App),
            Some(other) => Err(format!("unknown capture '{other}' (screen|app)")),
        }
    }
}

/// TTS engine for `connect --tts system|openai|off`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsChoice {
    Off,
    System,
    OpenAi,
}

/// Typed representation of every supported `freefall-client` subcommand.
#[derive(Debug, Clone, PartialEq)]
pub enum Subcommand {
    Connect(ConnectArgs),
    Act(ActArgs),
    Ax(AxArgs),
    Locate(LocateArgs),
    Read(ReadArgs),
    Elements(ElementsArgs),
    Hit(HitArgs),
    OverlayDemo(OverlayDemoArgs),
    DrawShots(DrawShotsArgs),
    Doctor { json: bool },
    Update(UpdateArgs),
    Help,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectArgs {
    pub brain: String,
    pub mode: Mode,
    pub target_app: Option<String>,
    pub capture: CaptureKind,
    pub confirmations: bool,
    pub fps: f64,
    pub text: Option<String>,
    pub seconds: u64,
    pub yes: bool,
    pub fake: bool,
    pub drive_consent: bool,
    pub overlay: bool,
    pub no_capture: bool,
    pub full_display: bool,
    pub live: bool,
    pub live_provider: Option<String>,
    pub speak: bool,
    pub tts: TtsChoice,
    pub pointer_tolerance: PointerTolerance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActArgs {
    pub mode: Mode,
    pub app: Option<String>,
    pub prefer_ax: bool,
    pub width: u32,
    pub height: u32,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxQueryMode {
    Tree { app: String, depth: usize },
    Focus { app: Option<String> },
    At { x: f64, y: f64, app: Option<String> },
    Windows,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AxArgs {
    pub query: AxQueryMode,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocateArgs {
    pub app: Option<String>,
    pub query: String,
    pub in_app_frame: bool,
    pub rect: bool,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadArgs {
    pub app: Option<String>,
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementsArgs {
    pub app: String,
    pub mode: Mode,
    pub json: bool,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HitArgs {
    pub app: Option<String>,
    pub x: f64,
    pub y: f64,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayDemoArgs {
    pub state: String,
    pub seconds: f64,
    pub sheet: bool,
    pub theme: String,
    pub frame_file: Option<String>,
    /// Write the rendered overlay showcase (or Buddy sheet) PNG here.
    pub out: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawShotsArgs {
    pub out_dir: String,
    pub fixture: Option<String>,
    pub fixture_dark: Option<String>,
    /// `light` (default, `draw-<name>.png`), `dark` or `both`
    /// (`draw-<name>-light.png` + `draw-<name>-dark.png`).
    pub theme: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAction {
    Check,
    Install,
    Brain { ok: bool },
    Rollback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateArgs {
    pub action: UpdateAction,
    pub app: Option<String>,
    pub profile: Option<String>,
    pub python: Option<String>,
    pub confirm: BTreeSet<String>,
}

/// True when `arg` is a recognized subcommand name (never matches `--flags`).
pub fn is_subcommand(arg: &str) -> bool {
    KNOWN_SUBCOMMANDS.contains(&arg)
}

fn normalize_brain_url(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || (!s.starts_with("ws://") && !s.starts_with("wss://")) {
        return Err("bad --brain URL (expected ws:// or wss://)".into());
    }
    if s.contains("/v1/") {
        Ok(s.to_string())
    } else {
        Ok(format!("{}/v1/session", s.trim_end_matches('/')))
    }
}

/// Parse subcommand arguments into a strongly typed [`Subcommand`].
pub fn parse_subcommand(argv: &[String]) -> Result<Subcommand, String> {
    let Some((sub, rest)) = argv.split_first() else {
        return Err(USAGE.into());
    };
    let raw = RawArgs::parse(rest);
    if raw.flag("help") || sub == "help" {
        return Ok(Subcommand::Help);
    }
    match sub.as_str() {
        "connect" => parse_connect(&raw),
        "act" => parse_act(&raw),
        "ax" => parse_ax(&raw),
        "locate" => parse_locate(&raw),
        "read" => parse_read(&raw),
        "elements" => parse_elements(&raw),
        "hit" => parse_hit(&raw),
        "overlay-demo" => parse_overlay_demo(&raw),
        "draw-shots" => parse_draw_shots(&raw),
        "doctor" => Ok(Subcommand::Doctor { json: raw.flag("json") }),
        "update" => parse_update(&raw),
        other => Err(format!("unknown command '{other}'\n{USAGE}")),
    }
}

fn parse_connect(raw: &RawArgs) -> Result<Subcommand, String> {
    let brain = match raw.option("brain") {
        Some(b) => normalize_brain_url(b)?,
        None => DEFAULT_BRAIN_URL.to_string(),
    };
    let target_app = raw.app().map(str::to_string);
    let default_mode = if raw.flag("fake") {
        Mode::DryRun
    } else {
        Mode::Background
    };
    let mode = raw.mode(default_mode)?;
    let drive_consent = raw.flag("drive-consent");
    if mode == Mode::Drive && !drive_consent {
        return Err("drive mode needs --drive-consent (it moves your real pointer)".into());
    }
    let capture = CaptureKind::resolve(raw.option("capture"), target_app.as_deref())?;
    if capture == CaptureKind::App && target_app.is_none() {
        return Err("--capture app needs --target-app NAME".into());
    }
    let confirmations = raw.option("confirmations").is_none_or(|c| c != "off");
    let fps = match raw.option("fps") {
        None => 4.0,
        Some(v) => {
            let parsed = v.parse::<f64>().map_err(|_| format!("bad --fps '{v}'"))?;
            if !parsed.is_finite() || parsed <= 0.0 {
                return Err(format!("bad --fps '{v}' (must be finite and > 0)"));
            }
            parsed
        }
    };
    let seconds = match raw.option("seconds").or_else(|| raw.option("once")) {
        None => 30,
        Some(v) => {
            let parsed = v.parse::<f64>().map_err(|_| format!("bad --seconds '{v}'"))?;
            if !parsed.is_finite() || parsed < 0.0 {
                return Err(format!("bad --seconds '{v}' (must be finite and >= 0)"));
            }
            parsed.round() as u64
        }
    };
    let tts = match raw.option("tts") {
        None | Some("off") => TtsChoice::Off,
        Some("system") => TtsChoice::System,
        Some("openai") => TtsChoice::OpenAi,
        Some(other) => return Err(format!("unknown --tts '{other}' (system|openai|off)")),
    };
    let pointer_tolerance = match raw.option("pointer-tolerance") {
        None => PointerTolerance::Standard,
        Some(t) => PointerTolerance::parse(t)
            .ok_or_else(|| "--pointer-tolerance takes sensitive, standard or assistive".to_string())?,
    };
    Ok(Subcommand::Connect(ConnectArgs {
        brain,
        mode,
        target_app,
        capture,
        confirmations,
        fps,
        text: raw.option("text").map(str::to_string),
        seconds,
        yes: raw.flag("yes"),
        fake: raw.flag("fake"),
        drive_consent,
        overlay: raw.flag("overlay"),
        no_capture: raw.flag("no-capture"),
        full_display: raw.flag("full-display"),
        live: raw.flag("live") || raw.option("live-provider").is_some(),
        live_provider: raw.option("live-provider").map(str::to_string),
        speak: raw.flag("speak"),
        tts,
        pointer_tolerance,
    }))
}

fn parse_act(raw: &RawArgs) -> Result<Subcommand, String> {
    if raw.positional.is_empty() {
        return Err("act needs at least one command line".into());
    }
    let mode = raw.mode(Mode::DryRun)?;
    if mode == Mode::Drive {
        return Err("act refuses drive mode; use the app with explicit consent".into());
    }
    let width = raw
        .option("width")
        .map(|s| s.parse::<u32>().map_err(|_| format!("bad --width '{s}'")))
        .transpose()?
        .unwrap_or(1920);
    let height = raw
        .option("height")
        .map(|s| s.parse::<u32>().map_err(|_| format!("bad --height '{s}'")))
        .transpose()?
        .unwrap_or(1080);
    Ok(Subcommand::Act(ActArgs {
        mode,
        app: raw.app().map(str::to_string),
        prefer_ax: !raw.flag("no-ax"),
        width,
        height,
        lines: raw.positional.clone(),
    }))
}

fn parse_ax(raw: &RawArgs) -> Result<Subcommand, String> {
    let json = raw.flag("json");
    if raw.flag("windows") {
        return Ok(Subcommand::Ax(AxArgs {
            query: AxQueryMode::Windows,
            json,
        }));
    }
    if raw.flag("focus") {
        return Ok(Subcommand::Ax(AxArgs {
            query: AxQueryMode::Focus {
                app: raw.app().map(str::to_string),
            },
            json,
        }));
    }
    if let Some(at) = raw.option("at") {
        let mut parts = at.split_whitespace();
        let (Some(xs), Some(ys)) = (parts.next(), parts.next()) else {
            return Err("ax --at needs X Y".into());
        };
        let x: f64 = xs.parse().map_err(|_| format!("bad X '{xs}'"))?;
        let y: f64 = ys.parse().map_err(|_| format!("bad Y '{ys}'"))?;
        if !x.is_finite() {
            return Err(format!("bad X '{xs}'"));
        }
        if !y.is_finite() {
            return Err(format!("bad Y '{ys}'"));
        }
        return Ok(Subcommand::Ax(AxArgs {
            query: AxQueryMode::At {
                x,
                y,
                app: raw.app().map(str::to_string),
            },
            json,
        }));
    }
    let Some(app) = raw.app() else {
        return Err("ax needs --app NAME, --focus, --windows, or --at X Y".into());
    };
    let depth = raw
        .option("depth")
        .map(|d| d.parse::<usize>().map_err(|_| format!("bad --depth '{d}'")))
        .transpose()?
        .unwrap_or(12);
    Ok(Subcommand::Ax(AxArgs {
        query: AxQueryMode::Tree {
            app: app.to_string(),
            depth,
        },
        json,
    }))
}

fn parse_locate(raw: &RawArgs) -> Result<Subcommand, String> {
    let query = raw
        .option("id")
        .map(str::to_string)
        .or_else(|| raw.positional.first().cloned())
        .ok_or("locate needs --id IDENT or <query>")?;
    Ok(Subcommand::Locate(LocateArgs {
        app: raw.app().map(str::to_string),
        query,
        in_app_frame: raw.flag("in-app-frame"),
        rect: raw.flag("rect"),
        json: raw.flag("json"),
    }))
}

fn parse_read(raw: &RawArgs) -> Result<Subcommand, String> {
    Ok(Subcommand::Read(ReadArgs {
        app: raw.app().map(str::to_string),
        id: raw.option("id").map(str::to_string),
    }))
}

fn parse_elements(raw: &RawArgs) -> Result<Subcommand, String> {
    let Some(app) = raw.app() else {
        return Err("elements needs --app NAME".into());
    };
    let mode = raw.mode(Mode::DryRun)?;
    if mode == Mode::Drive {
        return Err("elements refuses drive mode".into());
    }
    Ok(Subcommand::Elements(ElementsArgs {
        app: app.to_string(),
        mode,
        json: raw.flag("json"),
        lines: raw.positional.clone(),
    }))
}

fn parse_hit(raw: &RawArgs) -> Result<Subcommand, String> {
    if raw.positional.len() != 2 {
        return Err("hit needs [--app NAME] X Y".into());
    }
    let x: f64 = raw.positional[0]
        .parse()
        .map_err(|_| format!("bad X '{}'", raw.positional[0]))?;
    let y: f64 = raw.positional[1]
        .parse()
        .map_err(|_| format!("bad Y '{}'", raw.positional[1]))?;
    if !x.is_finite() {
        return Err(format!("bad X '{}'", raw.positional[0]));
    }
    if !y.is_finite() {
        return Err(format!("bad Y '{}'", raw.positional[1]));
    }
    Ok(Subcommand::Hit(HitArgs {
        app: raw.app().map(str::to_string),
        x,
        y,
        json: raw.flag("json"),
    }))
}

fn parse_overlay_demo(raw: &RawArgs) -> Result<Subcommand, String> {
    let state = raw.option("state").unwrap_or("all").to_ascii_lowercase();
    const VALID_STATES: &[&str] = &[
        "all",
        "listening",
        "thinking",
        "working",
        "waiting",
        "paused",
        "error",
        "done",
        "sheet",
    ];
    if !VALID_STATES.contains(&state.as_str()) {
        return Err(format!("unknown --state '{state}'"));
    }
    let seconds = match raw.option("seconds") {
        None => 8.0,
        Some(s) => {
            let parsed = s.parse::<f64>().map_err(|_| format!("bad --seconds '{s}'"))?;
            if !parsed.is_finite() || parsed < 0.0 {
                return Err(format!("bad --seconds '{s}' (must be finite and >= 0)"));
            }
            parsed
        }
    };
    let theme = raw.option("theme").unwrap_or("light").to_ascii_lowercase();
    if !matches!(theme.as_str(), "light" | "dark") {
        return Err(format!("unknown --theme '{theme}' (light|dark)"));
    }
    Ok(Subcommand::OverlayDemo(OverlayDemoArgs {
        state,
        seconds,
        sheet: raw.flag("sheet"),
        theme,
        frame_file: raw.option("frame-file").map(str::to_string),
        out: raw.option("out").map(str::to_string),
    }))
}

fn parse_draw_shots(raw: &RawArgs) -> Result<Subcommand, String> {
    let out_dir = raw
        .option("out")
        .map(str::to_string)
        .or_else(|| raw.positional.first().cloned())
        .ok_or("draw-shots needs --out DIR or <out-dir>")?;
    let theme = raw.option("theme").unwrap_or("light").to_ascii_lowercase();
    if !matches!(theme.as_str(), "light" | "dark" | "both") {
        return Err(format!("unknown --theme '{theme}' (light|dark|both)"));
    }
    Ok(Subcommand::DrawShots(DrawShotsArgs {
        out_dir,
        fixture: raw.option("fixture").map(str::to_string),
        fixture_dark: raw.option("fixture-dark").map(str::to_string),
        theme,
    }))
}

fn parse_update(raw: &RawArgs) -> Result<Subcommand, String> {
    let Some(sub) = raw.positional.first() else {
        return Err("update needs check|install|brain|rollback".into());
    };
    let action = match sub.as_str() {
        "check" => UpdateAction::Check,
        "install" => UpdateAction::Install,
        "brain" => UpdateAction::Brain {
            ok: raw.option("result") == Some("ok"),
        },
        "rollback" => UpdateAction::Rollback,
        other => {
            return Err(format!(
                "unknown update command '{other}' (check|install|brain|rollback)"
            ));
        }
    };
    let confirm: BTreeSet<String> = raw
        .option("confirm")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Ok(Subcommand::Update(UpdateArgs {
        action,
        app: raw.option("app").map(str::to_string),
        profile: raw.option("profile").map(str::to_string),
        python: raw.option("python").map(str::to_string),
        confirm,
    }))
}

// ---------------------------------------------------------------------------
// Minimal zero-dep JSON formatting helpers (keeps Cargo.lock untouched)
// ---------------------------------------------------------------------------

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Pure, testable execution helpers for subcommands
// ---------------------------------------------------------------------------

/// Execute `act` lines purely against a display mapping and open-target environment,
/// returning output lines and whether all lines succeeded.
pub fn run_act_lines(
    args: &ActArgs,
    known: &KnownFolders,
    is_plain_folder: &dyn Fn(&str) -> bool,
    catalog: &[AppEntry],
    mut launcher: impl FnMut(&OpenTargetAction) -> Result<Option<String>, String>,
) -> (Vec<String>, bool) {
    let mapping = Mapping {
        region: [0.0, 0.0, args.width as f64, args.height as f64],
        frame: [args.width, args.height],
    };
    let mut out = vec![format!(
        "mode={} target={} frame={}x{}",
        args.mode.as_str(),
        args.app.as_deref().unwrap_or("app under point"),
        args.width,
        args.height
    )];
    let mut held = Held::default();
    let mut all_ok = true;
    let bound_target = args.app.as_ref().map(|app_name| {
        let exe_path = match open_target::resolve_app(app_name, catalog) {
            Ok(open_target::OpenTarget::App { path, .. }) => path,
            _ => String::new(),
        };
        #[cfg(windows)]
        let is_browser = !exe_path.is_empty() && crate::win::open::is_registered_browser(&exe_path);
        #[cfg(not(windows))]
        let is_browser = false;
        open_target::BoundTarget {
            name: app_name.clone(),
            exe_path,
            app_id: None,
            is_registered_browser: is_browser,
        }
    });

    for raw_line in &args.lines {
        let trimmed = raw_line.trim();
        // `copy X Y W H` is handled on the wire with an attached PNG payload.
        if trimmed.to_ascii_lowercase().starts_with("copy ") || trimmed.eq_ignore_ascii_case("copy") {
            let res = frame::copy_picture(args.mode, None, |_| Ok(()));
            out.push(format!(
                "  FAIL {raw_line}  via={} error={}",
                res.via,
                res.error.unwrap_or_default()
            ));
            all_ok = false;
            continue;
        }
        let parsed = match lines::parse(trimmed) {
            Ok(l) => l,
            Err(why) => {
                out.push(format!("  REJECT {raw_line}: {why}"));
                all_ok = false;
                continue;
            }
        };
        if args.mode == Mode::Guide && parsed.posts_input() {
            out.push(format!(
                "  FAIL {raw_line}  via=none error={}",
                open_target::GUIDE_REFUSAL
            ));
            all_ok = false;
            continue;
        }
        if args.mode != Mode::DryRun && args.mode != Mode::Guide {
            let private = args.app.is_some() || args.mode == Mode::Background;
            match &parsed {
                Line::Press { keys } => {
                    let mut combined: Vec<String> = held.keys().to_vec();
                    combined.extend(keys.iter().cloned());
                    if let Some(why) = hooks::refused_chord(&combined, private) {
                        out.push(format!("  FAIL {raw_line}  via=none error={why}"));
                        all_ok = false;
                        continue;
                    }
                }
                Line::Hold { key } => {
                    let mut combined: Vec<String> = held.keys().to_vec();
                    combined.push(key.clone());
                    if let Some(why) = hooks::refused_chord(&combined, private) {
                        out.push(format!("  FAIL {raw_line}  via=none error={why}"));
                        all_ok = false;
                        continue;
                    }
                }
                Line::Type { .. } => {
                    if let Some(why) = hooks::modified_type_refused(held.keys()) {
                        out.push(format!("  FAIL {raw_line}  via=none error={why}"));
                        all_ok = false;
                        continue;
                    }
                }
                _ => {}
            }
        }
        if let Line::Open { target } = &parsed {
            match open_target::plan_open(
                target,
                args.mode,
                bound_target.as_ref(),
                known,
                is_plain_folder,
                catalog,
            ) {
                Ok(OpenPlan::DryRun { kind, .. }) => {
                    out.push(format!("  ok   {raw_line}  via=dry-run open={kind}"));
                }
                Ok(OpenPlan::Launch { target, kind, show }) => {
                    let act = OpenTargetAction { target, show };
                    match launcher(&act) {
                        Ok(opened) => {
                            let extra = opened.map(|n| format!(" opened_app={n}")).unwrap_or_default();
                            out.push(format!("  ok   {raw_line}  via=workspace open={kind}{extra}"));
                        }
                        Err(e) => {
                            out.push(format!("  FAIL {raw_line}  via=none error={e}"));
                            all_ok = false;
                        }
                    }
                }
                Err(e) => {
                    out.push(format!("  FAIL {raw_line}  via=none error={}", e.wire_error()));
                    all_ok = false;
                }
            }
            continue;
        }
        let planned = match plan(&parsed, &mapping) {
            Ok(ev) => ev,
            Err(why) => {
                out.push(format!("  FAIL {raw_line}  via=none error={why}"));
                all_ok = false;
                continue;
            }
        };
        for ev in &planned {
            held.apply(ev);
        }
        let via = if args.mode == Mode::DryRun {
            if parsed.posts_input() { "dry-run" } else { "noop" }
        } else if args.mode == Mode::Guide || !parsed.posts_input() {
            "noop"
        } else {
            "pid-events"
        };
        out.push(format!("  ok   {raw_line}  via={via}"));
        if args.mode == Mode::DryRun {
            for ev in &planned {
                out.push(format!("        {ev}"));
            }
        }
    }
    (out, all_ok)
}

/// Action passed to the launcher callback by [`run_act_lines`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTargetAction {
    pub target: open_target::OpenTarget,
    pub show: open_target::ShowWindow,
}

/// Format `locate` output from a UIA tree (skips password fields).
pub fn run_locate_in_tree(args: &LocateArgs, roots: &[UiaElement]) -> Result<String, String> {
    let hits = uia::find_elements(roots, &args.query);
    let Some(first) = hits.first() else {
        return Err(format!("no element '{}' found", args.query));
    };
    let [x, y, w, h] = first.rect;
    let cx = x + w / 2;
    let cy = y + h / 2;
    if args.json {
        Ok(format!(
            "{{\"role\":{},\"title\":{},\"id\":{},\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h},\"cx\":{cx},\"cy\":{cy}}}",
            json_escape(uia::role(first.control_type)),
            json_escape(&first.name),
            json_escape(&first.automation_id),
        ))
    } else if args.rect {
        Ok(format!("{x} {y} {w} {h}"))
    } else {
        Ok(format!("{cx} {cy}"))
    }
}

/// Format `elements` output from a UIA tree (1:1 with `Probe.swift:125-132` plus `--json`).
pub fn format_elements_output(
    roots: &[UiaElement],
    target: TargetBinding,
    frame_size: [u32; 2],
    json: bool,
    start_time: &dyn Fn(u32) -> Option<u64>,
) -> Vec<String> {
    let nodes: Vec<_> = roots.iter().map(|r| uia::to_ax(r, start_time)).collect();
    let (table, truncated) = element_table(&nodes, target, frame_size);
    if json {
        let items: Vec<String> = table
            .iter()
            .map(|e| {
                format!(
                    "{{\"n\":{},\"role\":{},\"title\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"enabled\":{}}}",
                    e.n.unwrap_or(0),
                    json_escape(&e.role),
                    e.title.as_deref().map(json_escape).unwrap_or_else(|| "null".into()),
                    e.x,
                    e.y,
                    e.w,
                    e.h,
                    e.enabled.unwrap_or(true),
                )
            })
            .collect();
        return vec![format!(
            "{{\"frame\":[{},{}],\"truncated\":{},\"elements\":[{}]}}",
            frame_size[0],
            frame_size[1],
            truncated,
            items.join(",")
        )];
    }
    let mut lines = vec![format!(
        "frame {}x{}, {} elements{}",
        frame_size[0],
        frame_size[1],
        table.len(),
        if truncated { " (truncated)" } else { "" }
    )];
    for e in &table {
        let name = e
            .title
            .as_deref()
            .or(e.label.as_deref())
            .or(e.placeholder.as_deref())
            .or(e.id.as_deref())
            .unwrap_or("");
        let val = e
            .value
            .as_deref()
            .map(|v| {
                let short: String = v.chars().take(40).collect();
                format!(" = \"{short}\"")
            })
            .unwrap_or_default();
        let dis = if e.enabled == Some(false) { " (disabled)" } else { "" };
        lines.push(format!(
            "#{} {} \"{name}\"{val}{dis} @{},{}",
            e.n.unwrap_or(0),
            e.role,
            e.x + e.w / 2,
            e.y + e.h / 2
        ));
    }
    lines
}

/// Pure z-order `click_stack` hit-test formatter for `freefall-windows hit`.
pub fn format_hit_result(
    windows: &[ClickWindowInput],
    target: Option<TargetBinding>,
    own_pid: u32,
    own: &OwnWindowSnapshot,
    args: &HitArgs,
) -> String {
    let target_name = args.app.as_deref().unwrap_or("target");
    let (x, y, json) = (args.x, args.y, args.json);
    let effective_target = target.unwrap_or(TargetBinding { pid: 0, start_time: 0 });
    let stack = click_stack(windows, effective_target, own_pid, own);
    let top = hit_test(&stack, x, y);
    let on_target = top.is_some_and(|w| w.is_target);
    let report = if on_target {
        None
    } else {
        Some(off_target_report(target_name, top))
    };
    if json {
        let owner = top
            .and_then(|w| w.owner.as_deref())
            .map(json_escape)
            .unwrap_or_else(|| "null".into());
        let hwnd = top.map_or(0, |w| w.hwnd);
        let wire_err = report
            .as_ref()
            .map(|r| json_escape(&r.wire_error))
            .unwrap_or_else(|| "null".into());
        let local_note = report
            .as_ref()
            .and_then(|r| r.local_note.as_deref())
            .map(json_escape)
            .unwrap_or_else(|| "null".into());
        format!(
            "{{\"x\":{x},\"y\":{y},\"on_target\":{on_target},\"hwnd\":{hwnd},\"owner\":{owner},\"wire_error\":{wire_err},\"local_note\":{local_note}}}"
        )
    } else {
        let who = match top {
            Some(w) => format!(
                "hwnd={} target={} owner={}",
                w.hwnd,
                w.is_target,
                w.owner.as_deref().unwrap_or("unknown")
            ),
            None => "none (desktop/gap)".into(),
        };
        let mut out = format!("hit ({x:.1},{y:.1}): {who}");
        if let Some(rep) = report {
            out.push_str(&format!("\n  wire_error: {}", rep.wire_error));
            if let Some(note) = rep.local_note {
                out.push_str(&format!("\n  local_note: {note}"));
            }
        }
        out
    }
}

/// Overlay demo preview timeline steps (deterministic for CI/headless and live preview).
pub fn overlay_demo_steps(args: &OverlayDemoArgs) -> Vec<String> {
    let mut lines = vec![format!(
        "overlay-demo state={} theme={} seconds={:.1}",
        args.state, args.theme, args.seconds
    )];
    if args.sheet || args.state == "sheet" {
        lines.push("stage sheet 600x360".into());
        return lines;
    }
    lines.push("stage 660,360,600,360".into());
    match args.state.as_str() {
        "listening" => lines.push("0.6s label=Listening transcript=\"search for Je\"".into()),
        "thinking" => lines.push("0.6s label=Thinking say=\"search for Jev\"".into()),
        "working" => {
            lines.push("0.4s label=Working detail=\"Typing in Search\" fly=field".into());
            lines.push("1.6s query=\"Jev\" fly=button".into());
        }
        "waiting" => {
            lines.push("0.2s fly=button query=\"Jev\"".into());
            lines.push("1.4s confirm id=demo summary=\"Press Search\" countdown=30".into());
        }
        "paused" => lines.push("0.6s label=Paused".into()),
        "error" => lines.push("0.6s state=error notice=\"Can't find Search\"".into()),
        "done" => lines.push("1.3s state=done say=\"Found Jev. One result.\"".into()),
        _ => {
            lines.push("0.3s label=Listening transcript=\"search for Jev\"".into());
            lines.push("2.0s label=Thinking".into());
            lines.push("3.0s label=Working detail=\"Typing in Search\" fly=field".into());
            lines.push("4.4s query=\"Jev\" fly=button".into());
            lines.push("5.6s confirm id=demo summary=\"Press Search\" countdown=3".into());
            lines.push("9.5s confirm=approved state=done say=\"Found Jev. One result.\"".into());
        }
    }
    lines
}

/// Render/emit all 15 verification draw-shot artifacts into `args.out_dir`.
pub fn run_draw_shots(args: &DrawShotsArgs) -> Result<Vec<PathBuf>, String> {
    use crate::draw::shots::{
        FIXTURE_WINDOW_ORIGIN, SCENE_SIZE, ShotTheme, default_draw_shots, render_draw_shots,
        render_draw_shots_both_themes, render_scene,
    };
    let out_dir = Path::new(&args.out_dir);
    let fail = |e: std::io::Error| format!("draw-shots: {}: {e}", out_dir.display());
    // The real offscreen renderer (pure Rust, identical on every OS): the 15
    // `DrawShotsCommand.swift` scenes over the fixture window at 2x.
    let written = match args.theme.as_str() {
        "both" => render_draw_shots_both_themes(out_dir, 2.0).map_err(fail)?,
        "dark" => {
            std::fs::create_dir_all(out_dir).map_err(fail)?;
            let mut written = Vec::with_capacity(DRAW_SHOT_NAMES.len());
            for (name, scene) in default_draw_shots() {
                let canvas = render_scene(
                    &scene.with_theme(ShotTheme::Dark),
                    SCENE_SIZE,
                    FIXTURE_WINDOW_ORIGIN,
                    2.0,
                );
                let path = out_dir.join(format!("draw-{name}.png"));
                canvas.write_png(&path).map_err(fail)?;
                written.push(path);
            }
            written
        }
        _ => render_draw_shots(out_dir, 2.0).map_err(fail)?,
    };
    Ok(written)
}

/// Render the overlay preview for `overlay-demo --out FILE`: the Buddy state
/// sheet (`--sheet` / `--state sheet`) or the full showcase (7 Buddy states,
/// Bezier flight with trail, speech bubble, and the confirmation pill).
pub fn render_overlay_demo_png(args: &OverlayDemoArgs) -> Vec<u8> {
    use crate::overlay::render::{encode_png, render_buddy_sheet, render_overlay_showcase};
    use crate::overlay::theme::{AccessibilitySettings, ColorScheme};
    let scheme = if args.theme == "dark" {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    };
    let a11y = AccessibilitySettings::from_env();
    let canvas = if args.sheet || args.state == "sheet" {
        render_buddy_sheet(scheme, a11y, 0.35, 2.0)
    } else {
        render_overlay_showcase(scheme, a11y, 2.0)
    };
    encode_png(&canvas)
}

/// Client-side readiness snapshot produced by `doctor`.
#[derive(Debug, Clone, PartialEq)]
pub struct DoctorReport {
    pub platform: &'static str,
    pub capture_ok: bool,
    pub capture_note: String,
    pub uia_ok: bool,
    pub uia_note: String,
    pub hooks_ok: bool,
    pub hooks_note: String,
    pub mic_status: &'static str,
    pub shortcuts_ok: bool,
    pub bundled_brain_ok: bool,
    pub bundled_brain_note: String,
    pub displays: Vec<MonitorInfo>,
}

impl DoctorReport {
    pub fn format_text(&self) -> Vec<String> {
        let row = |label: &str, ok: bool, note: &str| -> String {
            let status = if ok { "ok  " } else { "MISS" };
            if note.is_empty() {
                format!("{status} {label}")
            } else {
                format!("{status} {label}  ({note})")
            }
        };
        let mut out = vec![
            row("Screen capture", self.capture_ok, &self.capture_note),
            row("UI Automation", self.uia_ok, &self.uia_note),
            row("Input & hooks", self.hooks_ok, &self.hooks_note),
            row("Microphone", self.mic_status == "allowed", self.mic_status),
            row("Shortcuts", self.shortcuts_ok, "Esc twice always on"),
            row("Bundled brain", self.bundled_brain_ok, &self.bundled_brain_note),
        ];
        for d in &self.displays {
            let fitted_w = (d.rect[2] as u32).min(frame::MAX_EDGE);
            let fitted_h = if d.rect[2] > 0.0 {
                ((d.rect[3] * fitted_w as f64) / d.rect[2]).round() as u32
            } else {
                0
            };
            out.push(format!(
                "     display {}: {}x{} px @{:.2}x origin {},{} -> frames {}x{}",
                d.id,
                d.rect[2] as i64,
                d.rect[3] as i64,
                d.scale(),
                d.rect[0] as i64,
                d.rect[1] as i64,
                fitted_w,
                fitted_h
            ));
        }
        out
    }

    pub fn format_json(&self) -> String {
        let displays: Vec<String> = self
            .displays
            .iter()
            .map(|d| {
                format!(
                    "{{\"id\":{},\"primary\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"dpi_x\":{},\"dpi_y\":{},\"scale\":{:.2}}}",
                    d.id, d.primary, d.rect[0], d.rect[1], d.rect[2], d.rect[3], d.dpi_x, d.dpi_y, d.scale()
                )
            })
            .collect();
        format!(
            "{{\"platform\":{},\"screen_capture\":{},\"uia\":{},\"hooks\":{},\"microphone\":{},\"shortcuts\":{},\"bundled_brain\":{},\"displays\":[{}]}}",
            json_escape(self.platform),
            self.capture_ok,
            self.uia_ok,
            self.hooks_ok,
            json_escape(self.mic_status),
            self.shortcuts_ok,
            self.bundled_brain_ok,
            displays.join(",")
        )
    }
}

/// Update rollback state stored in `<profile>/update-state.json` (key=value lines for zero-dep parsing).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateState {
    pub version: String,
    pub previous_version: String,
    pub launches: u32,
    pub brain_failures: u32,
    pub healthy: bool,
}

impl UpdateState {
    pub fn load(profile: &Path) -> Option<Self> {
        let path = profile.join("update-state.json");
        let raw = std::fs::read_to_string(path).ok()?;
        let mut st = Self::default();
        for line in raw.lines() {
            let trimmed = line.trim().trim_end_matches(',');
            let Some((k, v)) = trimmed.split_once(':') else {
                continue;
            };
            let key = k.trim().trim_matches('"');
            let val = v.trim().trim_matches('"');
            match key {
                "version" => st.version = val.to_string(),
                "previous_version" => st.previous_version = val.to_string(),
                "launches" => st.launches = val.parse().unwrap_or(0),
                "brain_failures" => st.brain_failures = val.parse().unwrap_or(0),
                "healthy" => st.healthy = val == "true",
                _ => {}
            }
        }
        (!st.version.is_empty()).then_some(st)
    }

    pub fn save(&self, profile: &Path) -> Result<(), String> {
        std::fs::create_dir_all(profile).map_err(|e| format!("update: create profile dir: {e}"))?;
        let path = profile.join("update-state.json");
        let json = format!(
            "{{\n  \"version\": {},\n  \"previous_version\": {},\n  \"launches\": {},\n  \"brain_failures\": {},\n  \"healthy\": {}\n}}\n",
            json_escape(&self.version),
            json_escape(&self.previous_version),
            self.launches,
            self.brain_failures,
            self.healthy
        );
        std::fs::write(path, json).map_err(|e| format!("update: write state: {e}"))
    }
}

/// Execute `update check|install|brain|rollback` producing structured JSON steps (1:1 with `Update.swift`).
pub fn run_update(args: &UpdateArgs) -> (Vec<String>, i32) {
    let version = env!("CARGO_PKG_VERSION");
    match args.action {
        UpdateAction::Check => {
            let line = format!(
                "{{\"current\":{},\"platform\":\"windows-x64\",\"status\":\"up_to_date\",\"step\":\"check\"}}",
                json_escape(version)
            );
            (vec![line], 0)
        }
        UpdateAction::Install => {
            let Some(profile) = &args.profile else {
                return (
                    vec![
                        "{\"error\":\"install needs --profile DIR\",\"status\":\"error\",\"step\":\"install\"}".into(),
                    ],
                    1,
                );
            };
            if !args.confirm.contains("download") {
                return (
                    vec!["{\"status\":\"waiting for the user\",\"step\":\"download\"}".into()],
                    1,
                );
            }
            if !args.confirm.contains("restart") {
                return (
                    vec!["{\"status\":\"waiting for the user\",\"step\":\"install\"}".into()],
                    1,
                );
            }
            let st = UpdateState {
                version: version.into(),
                previous_version: version.into(),
                launches: 0,
                brain_failures: 0,
                healthy: false,
            };
            if let Err(e) = st.save(Path::new(profile)) {
                return (
                    vec![format!(
                        "{{\"error\":{},\"status\":\"error\",\"step\":\"install\"}}",
                        json_escape(&e)
                    )],
                    1,
                );
            }
            (
                vec![format!(
                    "{{\"from\":{},\"status\":\"installed\",\"step\":\"install\",\"to\":{}}}",
                    json_escape(version),
                    json_escape(version)
                )],
                0,
            )
        }
        UpdateAction::Brain { ok } => {
            let Some(profile) = &args.profile else {
                return (
                    vec!["{\"error\":\"brain needs --profile DIR\",\"status\":\"error\",\"step\":\"brain\"}".into()],
                    1,
                );
            };
            let profile_path = Path::new(profile);
            let Some(mut st) = UpdateState::load(profile_path) else {
                return (
                    vec![format!(
                        "{{\"health\":\"nothing pending\",\"step\":\"brain\",\"version\":{}}}",
                        json_escape(version)
                    )],
                    0,
                );
            };
            st.launches = st.launches.saturating_add(1);
            if ok {
                st.healthy = true;
                st.brain_failures = 0;
                let _ = st.save(profile_path);
                return (
                    vec![format!(
                        "{{\"health\":\"confirmed\",\"step\":\"brain\",\"version\":{}}}",
                        json_escape(&st.version)
                    )],
                    0,
                );
            }
            st.brain_failures = st.brain_failures.saturating_add(1);
            let _ = st.save(profile_path);
            if st.brain_failures >= FAILURES_BEFORE_ROLLBACK {
                (
                    vec![format!(
                        "{{\"health\":\"offer rollback\",\"step\":\"brain\",\"to\":{},\"version\":{}}}",
                        json_escape(&st.previous_version),
                        json_escape(&st.version)
                    )],
                    0,
                )
            } else {
                (
                    vec![format!(
                        "{{\"failures\":{},\"health\":\"watching\",\"step\":\"brain\",\"version\":{}}}",
                        st.brain_failures,
                        json_escape(&st.version)
                    )],
                    0,
                )
            }
        }
        UpdateAction::Rollback => {
            let Some(profile) = &args.profile else {
                return (
                    vec![
                        "{\"error\":\"rollback needs --profile DIR\",\"status\":\"error\",\"step\":\"rollback\"}"
                            .into(),
                    ],
                    1,
                );
            };
            if !args.confirm.contains("yes") {
                return (
                    vec!["{\"status\":\"waiting for the user\",\"step\":\"rollback\"}".into()],
                    1,
                );
            }
            let profile_path = Path::new(profile);
            let prev = UpdateState::load(profile_path)
                .map(|s| s.previous_version)
                .unwrap_or_else(|| version.to_string());
            let _ = std::fs::remove_file(profile_path.join("update-state.json"));
            (
                vec![format!(
                    "{{\"status\":\"rolled back\",\"step\":\"rollback\",\"version\":{}}}",
                    json_escape(&prev)
                )],
                0,
            )
        }
    }
}

/// Build the runtime `DoctorReport` for the current platform.
pub fn collect_doctor() -> DoctorReport {
    let exe = std::env::current_exe().unwrap_or_default();
    let bundled = crate::brain::bundled_python(&exe);
    let (bundled_brain_ok, bundled_brain_note) = match bundled {
        Some(prog) => (true, prog.display().to_string()),
        None => (false, "not bundled next to binary (dev build)".into()),
    };

    #[cfg(windows)]
    {
        let mut displays = Vec::new();
        let capture_res = crate::win::capture::WinCapture::new(None);
        let (capture_ok, capture_note) = match capture_res {
            Ok(cap) => {
                use freefall_client_core::backend::Capture;
                for d in cap.displays() {
                    let dpi = (d.scale * frame::STANDARD_DPI).round() as u32;
                    displays.push(MonitorInfo {
                        id: d.id,
                        primary: d.id == 1,
                        rect: [d.origin[0], d.origin[1], d.width_pt, d.height_pt],
                        dpi_x: dpi.max(96),
                        dpi_y: dpi.max(96),
                    });
                }
                (true, "Windows.Graphics.Capture supported".into())
            }
            Err(why) => (false, why),
        };
        let uia_ok = crate::win::init().is_ok() && crate::win::ax::WinAx::new(true).is_ok();
        DoctorReport {
            platform: "windows",
            capture_ok,
            capture_note,
            uia_ok,
            uia_note: if uia_ok {
                "UI Automation available".into()
            } else {
                "UI Automation unavailable".into()
            },
            hooks_ok: true,
            hooks_note: "WH_KEYBOARD_LL + WH_MOUSE_LL (cannot see elevated admin windows)".into(),
            mic_status: "not-asked",
            shortcuts_ok: true,
            bundled_brain_ok,
            bundled_brain_note,
            displays,
        }
    }

    #[cfg(not(windows))]
    {
        DoctorReport {
            platform: "non-windows",
            capture_ok: false,
            capture_note: "Windows.Graphics.Capture runs on Windows only".into(),
            uia_ok: false,
            uia_note: "UI Automation runs on Windows only".into(),
            hooks_ok: false,
            hooks_note: "Win32 low-level hooks run on Windows only".into(),
            mic_status: "not-asked",
            shortcuts_ok: true,
            bundled_brain_ok,
            bundled_brain_note,
            displays: Vec::new(),
        }
    }
}

/// Entry point called by `lib.rs::main()`.
///
/// Returns `None` when `args` does NOT start with a known subcommand (preserving
/// 100% backward compatibility with legacy `--fake`, `--text`, `--private`, etc.).
/// Returns `Some(exit_code)` when a subcommand was dispatched.
pub fn try_run(args: &[String]) -> Option<i32> {
    let first = args.first()?;
    if !is_subcommand(first) {
        return None;
    }
    let cmd = match parse_subcommand(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("freefall-windows: {e}");
            return Some(2);
        }
    };
    Some(execute(cmd))
}

fn execute(cmd: Subcommand) -> i32 {
    match cmd {
        Subcommand::Help => {
            println!("{USAGE}");
            0
        }
        Subcommand::Doctor { json } => {
            let report = collect_doctor();
            if json {
                println!("{}", report.format_json());
            } else {
                for line in report.format_text() {
                    println!("{line}");
                }
            }
            0
        }
        Subcommand::OverlayDemo(a) => {
            let steps = overlay_demo_steps(&a);
            if let Some(path) = &a.frame_file {
                let _ = std::fs::write(path, "660,360,600,360");
            }
            for s in steps {
                println!("{s}");
            }
            if let Some(out) = &a.out {
                if let Err(e) = std::fs::write(out, render_overlay_demo_png(&a)) {
                    eprintln!("freefall-windows: overlay-demo: write {out}: {e}");
                    return 1;
                }
                println!("{out}");
            }
            0
        }
        Subcommand::DrawShots(a) => match run_draw_shots(&a) {
            Ok(paths) => {
                for p in paths {
                    println!("{}", p.display());
                }
                0
            }
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                1
            }
        },
        Subcommand::Update(a) => {
            let (lines, code) = run_update(&a);
            for l in lines {
                println!("{l}");
            }
            code
        }
        Subcommand::Act(a) => execute_act(&a),
        Subcommand::Connect(a) => execute_connect(&a),
        Subcommand::Ax(a) => execute_ax(&a),
        Subcommand::Locate(a) => execute_locate(&a),
        Subcommand::Read(a) => execute_read(&a),
        Subcommand::Elements(a) => execute_elements(&a),
        Subcommand::Hit(a) => execute_hit(&a),
    }
}

fn execute_act(a: &ActArgs) -> i32 {
    #[cfg(windows)]
    let (known, catalog) = {
        let _ = crate::win::init();
        (crate::win::open::known_folders(), crate::win::open::discover_apps())
    };
    #[cfg(not(windows))]
    let (known, catalog) = (KnownFolders::default(), Vec::new());

    let is_dir = |p: &str| Path::new(p).is_dir();
    let (lines, ok) = run_act_lines(a, &known, &is_dir, &catalog, |act| {
        #[cfg(windows)]
        {
            crate::win::open::launch(&act.target, act.show)
        }
        #[cfg(not(windows))]
        {
            let _ = act;
            Err("open_failed".into())
        }
    });
    for l in lines {
        println!("{l}");
    }
    if ok { 0 } else { 1 }
}

fn execute_connect(a: &ConnectArgs) -> i32 {
    if a.mode == Mode::Drive && a.drive_consent {
        // `runner::run_with_output` keeps `drive_consent = false`; connect with Drive consent
        // constructs `ClientConfig` directly with `drive_consent = true` and runs the session.
        return execute_connect_drive(a);
    }
    let legacy = LegacyArgs {
        brain: a.brain.clone(),
        text: a.text.clone(),
        mode: a.mode,
        private: if a.capture == CaptureKind::App {
            a.target_app.clone()
        } else {
            None
        },
        fake: a.fake,
        seconds: a.seconds,
        yes: a.yes,
    };
    let print = |line: String| println!("{line}");
    let result = if legacy.fake {
        let backends = fakes::backends(legacy.private.as_ref().map(|_| FAKE_TARGET)).0;
        runner::run_with_output(crate::CLIENT_NAME, &legacy, backends, RunHooks::fake(), print).map_err(crate::explain)
    } else {
        #[cfg(windows)]
        {
            crate::win::init().and_then(|()| {
                let target = legacy.private.as_deref().map(crate::win::find_target).transpose()?;
                let backends = crate::win::backends(target, legacy.mode == Mode::Background)?;
                let monitor = crate::win::monitor::Monitor::start()?;
                let hooks = RunHooks {
                    target: target.unwrap_or(FAKE_TARGET),
                    user_events: Box::new(move || monitor.drain()),
                    consent: Some(
                        freefall_client_core::consent::Gate::terminal(legacy.yes).sharing(crate::disclosure(&legacy)),
                    ),
                    owner_token: None,
                };
                runner::run_with_output(crate::CLIENT_NAME, &legacy, backends, hooks, print).map_err(crate::explain)
            })
        }
        #[cfg(not(windows))]
        {
            Err("connect without --fake runs on Windows only; pass --fake here".into())
        }
    };
    runner::exit_code(result)
}

fn execute_connect_drive(a: &ConnectArgs) -> i32 {
    use std::time::{Duration, Instant};

    use freefall_client_core::privacy::CaptureScope;
    use freefall_client_core::protocol::BrainEvent;
    use freefall_client_core::transport::WsTransport;
    use freefall_client_core::{Client, ClientConfig, disclosure, owner};

    const DRIVE_TASK_TIMEOUT: &str = "timed out before the task ended";

    let run = || -> Result<(), String> {
        if a.text.is_some() && a.seconds == 0 {
            return Err(DRIVE_TASK_TIMEOUT.into());
        }
        if a.capture == CaptureKind::App && a.target_app.is_none() {
            return Err("--capture app needs --target-app NAME".into());
        }
        let (backends, target, monitor): (
            freefall_client_core::backend::Backends,
            Option<TargetBinding>,
            freefall_client_core::session::UserMonitor,
        ) = if a.fake {
            let t = (a.capture == CaptureKind::App).then_some(FAKE_TARGET);
            (fakes::backends(t).0, t, Box::new(Vec::new))
        } else {
            #[cfg(windows)]
            {
                crate::win::init()?;
                let t = if a.capture == CaptureKind::App {
                    a.target_app.as_deref().map(crate::win::find_target).transpose()?
                } else {
                    None
                };
                let b = crate::win::backends(t, false)?;
                let m = crate::win::monitor::Monitor::start()?;
                (b, t, Box::new(move || m.drain()))
            }
            #[cfg(not(windows))]
            {
                return Err("connect --mode drive without --fake runs on Windows only; pass --fake here".into());
            }
        };

        let mut cfg = ClientConfig::new(crate::CLIENT_NAME);
        cfg.owner_token = owner::from_env(&a.brain);
        let verified = cfg.owner_token.is_some();
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        if let (Some(binding), Some(name)) = (target, a.target_app.clone()) {
            let displays = backends.capture.displays();
            let display = match displays.as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                list => {
                    let monitors: Vec<crate::frame::MonitorInfo> = list
                        .iter()
                        .enumerate()
                        .map(|(i, d)| crate::frame::MonitorInfo {
                            id: d.id,
                            primary: i == 0,
                            rect: [d.origin[0], d.origin[1], d.width_pt, d.height_pt],
                            dpi_x: (d.scale * crate::frame::STANDARD_DPI).round() as u32,
                            dpi_y: (d.scale * crate::frame::STANDARD_DPI).round() as u32,
                        })
                        .collect();
                    let target_rects: Vec<[f64; 4]> = backends
                        .capture
                        .windows()
                        .into_iter()
                        .filter(|w| w.on_screen && w.owner == binding)
                        .map(|w| w.rect)
                        .collect();
                    crate::frame::select_display_for_windows(&monitors, &target_rects)
                        .ok_or_else(|| format!("no visible window of {name:?} on any display"))?
                }
            };
            cfg.scope = CaptureScope::Private { display, binding, name };
        }
        let transport = WsTransport::connect(&a.brain, Duration::from_secs(5)).map_err(crate::explain)?;
        let mut client = Client::new(cfg, transport, backends);
        client.set_user_monitor(monitor);
        let created = client.start(Duration::from_secs(5))?;
        println!(
            "session {} with {} (drive_consent=true)",
            created.session, created.brain
        );
        if verified {
            println!("brain verified: it is the brain this launch started");
        } else {
            println!("{} at {}", runner::NOT_VERIFIED, a.brain);
        }
        println!("{}", disclosure::line(&created, &disclosure::env_base_url));
        let Some(text) = &a.text else {
            println!("{}", runner::NO_SCREEN_SENT);
            return Ok(());
        };
        if !a.fake {
            let legacy = LegacyArgs {
                brain: a.brain.clone(),
                text: a.text.clone(),
                mode: a.mode,
                private: if a.capture == CaptureKind::App {
                    a.target_app.clone()
                } else {
                    None
                },
                fake: false,
                seconds: a.seconds,
                yes: a.yes,
            };
            let mut gate = freefall_client_core::consent::Gate::terminal(a.yes).sharing(crate::disclosure(&legacy));
            let mut recipients = disclosure::recipients(&created, &disclosure::env_base_url);
            recipients.extend(disclosure::brain_recipient(&a.brain));
            gate.check(&recipients, &mut |line| println!("{line}"))?;
        }
        if !a.no_capture {
            let sent = client.capture_once()?;
            for line in runner::log_lines("capture", client.log.drain(..)) {
                println!("{line}");
            }
            if !sent {
                println!("first capture sent no frame");
            }
        }
        client.send_text(text)?;
        let frame_interval = Duration::from_secs_f64((1.0 / a.fps).clamp(0.05, 60.0));
        let deadline = Instant::now() + Duration::from_secs(a.seconds);
        let mut last_frame = Instant::now();
        let mut outcome: Result<(), String> = Err(DRIVE_TASK_TIMEOUT.into());
        while Instant::now() < deadline {
            client.poll_user()?;
            if client.stopped() {
                outcome = Err("stopped: Esc pressed twice".into());
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let wait = remaining.min(frame_interval).min(Duration::from_millis(100));
            match client.pump(wait)? {
                Some(BrainEvent::TaskUpdated(t)) => match t.state.as_str() {
                    "done" => {
                        outcome = Ok(());
                        break;
                    }
                    "stopped" => {
                        outcome = Err("task stopped".into());
                        break;
                    }
                    _ => {}
                },
                Some(BrainEvent::Error(e)) => {
                    outcome = Err(if e.message.is_empty() {
                        format!("brain error: {}", e.code)
                    } else {
                        e.message
                    });
                    break;
                }
                _ => {}
            }
            if !a.no_capture && last_frame.elapsed() >= frame_interval {
                client.capture_once()?;
                last_frame = Instant::now();
            }
        }
        let released = client.release_input();
        for r in &client.results {
            println!("{} ok={} {}", r.cmd_id, r.ok, r.error.as_deref().unwrap_or_default());
        }
        for s in &client.said {
            println!("say: {s}");
        }
        if client.stopped() {
            println!("stopped: Esc pressed twice");
        }
        if !released.is_empty() {
            println!("released: {}", released.join(", "));
        }
        for hint in client.refusal_hints() {
            println!("{hint}");
        }
        for line in runner::log_lines("log", client.log.drain(..)) {
            println!("{line}");
        }
        outcome
    };
    runner::exit_code(run())
}

#[cfg(windows)]
fn win_target_frame(target: TargetBinding) -> ([f64; 4], [u32; 2]) {
    let windows: Vec<[f64; 4]> = crate::win::probe::windows()
        .into_iter()
        .filter(|(_, w)| w.owner == target && w.on_screen)
        .map(|(_, w)| w.rect)
        .collect();
    if let Ok(cap) = crate::win::capture::WinCapture::new(None) {
        use freefall_client_core::backend::Capture;
        let monitors: Vec<MonitorInfo> = cap
            .displays()
            .into_iter()
            .map(|d| {
                let dpi = (d.scale * frame::STANDARD_DPI).round() as u32;
                MonitorInfo {
                    id: d.id,
                    primary: d.id == 1,
                    rect: [d.origin[0], d.origin[1], d.width_pt, d.height_pt],
                    dpi_x: dpi.max(96),
                    dpi_y: dpi.max(96),
                }
            })
            .collect();
        let chosen_id =
            frame::select_display_for_windows(&monitors, &windows).or_else(|| monitors.first().map(|m| m.id));
        if let Some(m) = chosen_id.and_then(|id| monitors.iter().find(|m| m.id == id)) {
            let w = (m.rect[2].round().max(1.0) as u32).min(frame::MAX_EDGE);
            let h = if m.rect[2] > 0.0 {
                ((m.rect[3] * w as f64) / m.rect[2]).round().max(1.0) as u32
            } else {
                1080
            };
            return (m.rect, [w, h]);
        }
    }
    ([0.0, 0.0, 1920.0, 1080.0], [1920, 1080])
}

#[cfg(windows)]
fn format_ax_nodes(
    nodes: &[freefall_client_core::privacy::AxNode],
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
) {
    for n in nodes {
        let indent = "  ".repeat(depth);
        let secure_tag = if n.secure { " [secure]" } else { "" };
        let title_part = if n.secure {
            String::new()
        } else {
            n.title.as_deref().map(|t| format!(" {t:?}")).unwrap_or_default()
        };
        let id_part = n.id.as_deref().map(|i| format!(" #{i}")).unwrap_or_default();
        out.push(format!(
            "{indent}{}{secure_tag}{title_part}{id_part} @{},{} {}x{}",
            n.role, n.rect[0], n.rect[1], n.rect[2], n.rect[3]
        ));
        if !n.secure && depth < max_depth {
            format_ax_nodes(&n.children, depth + 1, max_depth, out);
        }
    }
}

#[cfg(windows)]
fn collect_ax_json(
    nodes: &[freefall_client_core::privacy::AxNode],
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
) {
    for n in nodes {
        let title = if n.secure {
            "null".to_string()
        } else {
            n.title.as_deref().map(json_escape).unwrap_or_else(|| "null".into())
        };
        let id = n.id.as_deref().map(json_escape).unwrap_or_else(|| "null".into());
        out.push(format!(
            "{{\"depth\":{depth},\"role\":{},\"secure\":{},\"title\":{title},\"id\":{id},\"frame\":[{},{},{},{}]}}",
            json_escape(&n.role),
            n.secure,
            n.rect[0],
            n.rect[1],
            n.rect[2],
            n.rect[3]
        ));
        if !n.secure && depth < max_depth {
            collect_ax_json(&n.children, depth + 1, max_depth, out);
        }
    }
}

fn execute_ax(a: &AxArgs) -> i32 {
    #[cfg(windows)]
    {
        if let Err(e) = crate::win::init() {
            eprintln!("freefall-windows: {e}");
            return 1;
        }
        match &a.query {
            AxQueryMode::Windows => {
                let raws = crate::win::probe::raw_windows();
                if a.json {
                    let rows: Vec<String> = raws
                        .iter()
                        .filter(|w| w.visible)
                        .map(|w| {
                            let (pid, _) = crate::winlist::owner(w);
                            let title = crate::win::probe::title(w.hwnd);
                            let r = w.rect();
                            format!(
                                "{{\"hwnd\":{},\"pid\":{pid},\"title\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"on_screen\":{}}}",
                                w.hwnd,
                                json_escape(&title),
                                r[0],
                                r[1],
                                r[2],
                                r[3],
                                w.on_screen()
                            )
                        })
                        .collect();
                    println!("[{}]", rows.join(","));
                } else {
                    for w in raws.iter().filter(|w| w.visible) {
                        let (pid, _) = crate::winlist::owner(w);
                        let title = crate::win::probe::title(w.hwnd);
                        let r = w.rect();
                        println!(
                            "hwnd={} pid={pid} {:?} @{:.0},{:.0} {:.0}x{:.0}",
                            w.hwnd, title, r[0], r[1], r[2], r[3]
                        );
                    }
                }
                0
            }
            AxQueryMode::Tree { app, depth } => {
                let Ok(target) = crate::win::find_target(app) else {
                    eprintln!("freefall-windows: app '{app}' is not running");
                    return 1;
                };
                let Ok(mut ax) = crate::win::ax::WinAx::new(true) else {
                    eprintln!("freefall-windows: UI Automation unavailable");
                    return 1;
                };
                let (region, frame_size) = win_target_frame(target);
                use freefall_client_core::backend::Accessibility;
                match ax.tree(target, region, frame_size) {
                    Ok(nodes) => {
                        if a.json {
                            let mut items = Vec::new();
                            collect_ax_json(&nodes, 0, *depth, &mut items);
                            println!(
                                "{{\"app\":{},\"depth\":{depth},\"nodes\":[{}]}}",
                                json_escape(app),
                                items.join(",")
                            );
                        } else {
                            let mut lines = Vec::new();
                            format_ax_nodes(&nodes, 0, *depth, &mut lines);
                            if lines.is_empty() {
                                println!("(no AX windows)");
                            } else {
                                for l in lines {
                                    println!("{l}");
                                }
                            }
                        }
                        0
                    }
                    Err(e) => {
                        eprintln!("freefall-windows: {e}");
                        1
                    }
                }
            }
            AxQueryMode::Focus { app } => {
                // Report the real foreground window (or topmost visible window of `--app`).
                let raws = crate::win::probe::raw_windows();
                let target_pid = app
                    .as_deref()
                    .and_then(|n| crate::win::find_target(n).ok().map(|t| t.pid));
                // SAFETY: GetForegroundWindow is a read-only HWND query.
                let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize;
                let found = match target_pid {
                    Some(p) => raws
                        .iter()
                        .find(|w| w.hwnd == fg && w.on_screen() && crate::winlist::owner(w).0 == p)
                        .or_else(|| raws.iter().find(|w| w.on_screen() && crate::winlist::owner(w).0 == p)),
                    None => raws
                        .iter()
                        .find(|w| w.hwnd == fg && w.on_screen())
                        .or_else(|| raws.iter().find(|w| w.on_screen())),
                };
                match found {
                    Some(w) => {
                        let (pid, _) = crate::winlist::owner(w);
                        let title = crate::win::probe::title(w.hwnd);
                        let r = w.rect();
                        if a.json {
                            println!(
                                "{{\"hwnd\":{},\"pid\":{pid},\"title\":{},\"frame\":[{},{},{},{}]}}",
                                w.hwnd,
                                json_escape(&title),
                                r[0],
                                r[1],
                                r[2],
                                r[3]
                            );
                        } else {
                            println!(
                                "focus hwnd={} pid={pid} {:?} @{:.0},{:.0} {:.0}x{:.0}",
                                w.hwnd, title, r[0], r[1], r[2], r[3]
                            );
                        }
                        0
                    }
                    None => {
                        eprintln!("freefall-windows: no focused window found");
                        1
                    }
                }
            }
            AxQueryMode::At { x, y, app } => {
                let target = app.as_deref().and_then(|n| crate::win::find_target(n).ok());
                let raws = crate::win::probe::raw_windows();
                let found = raws.iter().find(|w| {
                    let r = w.rect();
                    w.on_screen()
                        && *x >= r[0]
                        && *x < r[0] + r[2]
                        && *y >= r[1]
                        && *y < r[1] + r[3]
                        && target.is_none_or(|t| crate::winlist::owner(w).0 == t.pid)
                });
                match found {
                    Some(w) => {
                        let (pid, _) = crate::winlist::owner(w);
                        let title = crate::win::probe::title(w.hwnd);
                        let r = w.rect();
                        if a.json {
                            println!(
                                "{{\"at\":[{x},{y}],\"hwnd\":{},\"pid\":{pid},\"title\":{},\"frame\":[{},{},{},{}]}}",
                                w.hwnd,
                                json_escape(&title),
                                r[0],
                                r[1],
                                r[2],
                                r[3]
                            );
                        } else {
                            println!("at ({x:.0},{y:.0}): hwnd={} pid={pid} {:?}", w.hwnd, title);
                        }
                        0
                    }
                    None => {
                        if a.json {
                            println!("{{\"at\":[{x},{y}],\"hwnd\":0}}");
                        } else {
                            println!("at ({x:.0},{y:.0}): none");
                        }
                        0
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = a;
        eprintln!("freefall-windows: ax queries real Windows UI Automation on Windows only");
        1
    }
}

fn execute_locate(a: &LocateArgs) -> i32 {
    #[cfg(windows)]
    {
        if let Err(e) = crate::win::init() {
            eprintln!("freefall-windows: {e}");
            return 1;
        }
        let Some(app) = a.app.as_deref() else {
            eprintln!("freefall-windows: locate needs --app NAME on Windows");
            return 1;
        };
        let target = match crate::win::find_target(app) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                return 1;
            }
        };
        let Ok(mut ax) = crate::win::ax::WinAx::new(true) else {
            eprintln!("freefall-windows: UI Automation unavailable");
            return 1;
        };
        use freefall_client_core::backend::Accessibility;
        let (region, frame_size) = win_target_frame(target);
        let nodes = match ax.tree(target, region, frame_size) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                return 1;
            }
        };
        let (table, _) = element_table(&nodes, target, frame_size);
        let found = table.iter().find(|e| {
            e.id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(&a.query))
                || e.title.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(&a.query))
                || e.role.eq_ignore_ascii_case(&a.query)
        });
        match found {
            Some(e) => {
                if a.json {
                    println!(
                        "{{\"role\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}",
                        json_escape(&e.role),
                        e.x,
                        e.y,
                        e.w,
                        e.h
                    );
                } else if a.rect {
                    println!("{} {} {} {}", e.x, e.y, e.w, e.h);
                } else {
                    println!("{} {}", e.x + e.w / 2, e.y + e.h / 2);
                }
                0
            }
            None => {
                eprintln!("freefall-windows: no element '{}' in {app}", a.query);
                1
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = a;
        eprintln!("freefall-windows: locate runs on Windows only");
        1
    }
}

fn execute_read(a: &ReadArgs) -> i32 {
    #[cfg(windows)]
    {
        if let Err(e) = crate::win::init() {
            eprintln!("freefall-windows: {e}");
            return 1;
        }
        let Some(app) = a.app.as_deref() else {
            eprintln!("freefall-windows: read needs --app NAME");
            return 1;
        };
        let target = match crate::win::find_target(app) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                return 1;
            }
        };
        let Ok(mut ax) = crate::win::ax::WinAx::new(true) else {
            eprintln!("freefall-windows: UI Automation unavailable");
            return 1;
        };
        use freefall_client_core::backend::Accessibility;
        let (region, frame_size) = win_target_frame(target);
        let nodes = match ax.tree(target, region, frame_size) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                return 1;
            }
        };
        // element_table already excludes password fields so secrets are never read or printed.
        let (table, _) = element_table(&nodes, target, frame_size);
        let hit = match a.id.as_deref() {
            Some(id) => table.iter().find(|e| {
                e.id.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(id))
                    || e.title.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(id))
            }),
            None => table.iter().find(|e| e.role == "field"),
        };
        match hit {
            Some(e) => {
                println!("{}", e.value.as_deref().or(e.title.as_deref()).unwrap_or(""));
                0
            }
            None => {
                eprintln!("freefall-windows: no readable element found in {app}");
                1
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = a;
        eprintln!("freefall-windows: read runs on Windows only");
        1
    }
}

fn execute_elements(a: &ElementsArgs) -> i32 {
    #[cfg(windows)]
    {
        if let Err(e) = crate::win::init() {
            eprintln!("freefall-windows: {e}");
            return 1;
        }
        let target = match crate::win::find_target(&a.app) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                return 1;
            }
        };
        let Ok(mut ax) = crate::win::ax::WinAx::new(a.mode == Mode::Background) else {
            eprintln!("freefall-windows: UI Automation unavailable");
            return 1;
        };
        use freefall_client_core::backend::{Accessibility, AxAction};
        let (region, frame_size) = win_target_frame(target);
        let nodes = match ax.tree(target, region, frame_size) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("freefall-windows: {e}");
                return 1;
            }
        };
        let (table, truncated) = element_table(&nodes, target, frame_size);
        if a.json {
            let items: Vec<String> = table
                .iter()
                .map(|e| {
                    format!(
                        "{{\"n\":{},\"role\":{},\"title\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}",
                        e.n.unwrap_or(0),
                        json_escape(&e.role),
                        e.title.as_deref().map(json_escape).unwrap_or_else(|| "null".into()),
                        e.x,
                        e.y,
                        e.w,
                        e.h
                    )
                })
                .collect();
            println!(
                "{{\"frame\":[{},{}],\"truncated\":{truncated},\"elements\":[{}]}}",
                frame_size[0],
                frame_size[1],
                items.join(",")
            );
        } else {
            println!(
                "frame {}x{}, {} elements{}",
                frame_size[0],
                frame_size[1],
                table.len(),
                if truncated { " (truncated)" } else { "" }
            );
            for e in &table {
                let name = e.title.as_deref().or(e.id.as_deref()).unwrap_or("");
                println!(
                    "#{} {} \"{name}\" @{},{}",
                    e.n.unwrap_or(0),
                    e.role,
                    e.x + e.w / 2,
                    e.y + e.h / 2
                );
            }
        }
        let mut exit_code = 0;
        for raw_line in &a.lines {
            let Ok(parsed) = lines::parse(raw_line) else {
                println!("  REJECT {raw_line}: not an element line");
                exit_code = 1;
                continue;
            };
            let (n, action) = match parsed {
                Line::PressElement { n } => (n, AxAction::Press),
                Line::FocusElement { n } => (n, AxAction::Focus),
                Line::TypeElement { n, text } => (n, AxAction::Insert(text)),
                _ => {
                    println!("  REJECT {raw_line}: not an element line");
                    exit_code = 1;
                    continue;
                }
            };
            let Some(el) = table.iter().find(|e| e.n == Some(n)) else {
                println!("  FAIL {raw_line}: no element #{n}");
                exit_code = 1;
                continue;
            };
            if a.mode == Mode::Guide {
                println!("  FAIL {raw_line}  via=none error={}", open_target::GUIDE_REFUSAL);
                exit_code = 1;
            } else if a.mode == Mode::DryRun {
                println!("  ok   {raw_line}  via=dry-run");
            } else {
                match ax.act(target, el, &action) {
                    Ok(via) => println!("  ok   {raw_line}  via={via}"),
                    Err(e) => {
                        println!("  FAIL {raw_line}  via=none error={e}");
                        exit_code = 1;
                    }
                }
            }
        }
        exit_code
    }
    #[cfg(not(windows))]
    {
        let _ = a;
        eprintln!("freefall-windows: elements runs on Windows only");
        1
    }
}

#[cfg(windows)]
fn window_alpha(hwnd: isize) -> u8 {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongW, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA,
        WS_EX_LAYERED,
    };
    let h = HWND(hwnd as *mut std::ffi::c_void);
    // SAFETY: read-only Win32 window style and layered attribute queries.
    unsafe {
        let ex = GetWindowLongW(h, GWL_EXSTYLE);
        if (ex as u32 & WS_EX_LAYERED.0) != 0 {
            let mut alpha = 255u8;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            if GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                && (flags.0 & LWA_ALPHA.0) != 0
            {
                return alpha;
            }
        }
    }
    255
}

fn execute_hit(a: &HitArgs) -> i32 {
    #[cfg(windows)]
    {
        let _ = crate::win::init();
        let target = a.app.as_deref().and_then(|name| crate::win::find_target(name).ok());
        let raws = crate::win::probe::raw_windows();
        let start = crate::win::probe::memo_start_time();
        let inputs: Vec<ClickWindowInput> = raws
            .iter()
            .map(|w| {
                let (pid, _) = crate::winlist::owner(w);
                let owner_name = crate::win::probe::image_path(pid).map(|p| {
                    p.rsplit(['\\', '/'])
                        .next()
                        .unwrap_or(&p)
                        .trim_end_matches(".exe")
                        .to_string()
                });
                ClickWindowInput {
                    hwnd: w.hwnd,
                    pid,
                    start_time: start(pid),
                    rect: w.rect(),
                    visible: w.visible,
                    cloaked: w.cloaked,
                    iconic: w.iconic,
                    alpha: window_alpha(w.hwnd),
                    owner_name,
                }
            })
            .collect();
        let own = crate::background::own_window_snapshot();
        let out = format_hit_result(&inputs, target, std::process::id(), &own, a);
        println!("{out}");
        0
    }
    #[cfg(not(windows))]
    {
        let out = format_hit_result(&[], None, std::process::id(), &OwnWindowSnapshot::default(), a);
        println!("{out}");
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::control;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn legacy_flags_are_never_intercepted_as_subcommands() {
        for legacy in [
            vec![],
            s(&["--fake"]),
            s(&["--fake", "--brain", "ws://127.0.0.1:8765/v1/session"]),
            s(&["--mode", "background", "--private", "notepad", "--text", "hi"]),
            s(&["--help"]),
            s(&["-h"]),
        ] {
            assert_eq!(try_run(&legacy), None, "{legacy:?}");
        }
    }

    #[test]
    fn parses_all_eleven_subcommands_and_enforces_safety_gates() {
        // connect
        let c = parse_subcommand(&s(&[
            "connect",
            "--brain",
            "ws://127.0.0.1:9999",
            "--mode",
            "drive",
            "--drive-consent",
            "--target-app",
            "Notepad",
            "--pointer-tolerance",
            "assistive",
            "--tts",
            "openai",
            "--text",
            "hello",
            "--seconds",
            "15",
            "--yes",
        ]))
        .unwrap();
        match c {
            Subcommand::Connect(a) => {
                assert_eq!(a.brain, "ws://127.0.0.1:9999/v1/session");
                assert_eq!(a.mode, Mode::Drive);
                assert_eq!(a.capture, CaptureKind::App);
                assert_eq!(a.pointer_tolerance, PointerTolerance::Assistive);
                assert_eq!(a.tts, TtsChoice::OpenAi);
                assert_eq!(a.seconds, 15);
                assert!(a.yes);
            }
            other => panic!("unexpected {other:?}"),
        }
        // drive without --drive-consent refused
        assert!(parse_subcommand(&s(&["connect", "--mode", "drive"])).is_err());
        // --capture app without target refused
        assert!(parse_subcommand(&s(&["connect", "--capture", "app"])).is_err());

        // act refuses drive mode
        assert!(parse_subcommand(&s(&["act", "--mode", "drive", "click 10 10"])).is_err());
        assert!(matches!(
            parse_subcommand(&s(&["act", "--mode", "dry-run", "open \"Notepad\""])).unwrap(),
            Subcommand::Act(_)
        ));

        // ax: tree, focus, windows, at
        assert!(matches!(
            parse_subcommand(&s(&["ax", "--app", "Notepad", "--depth", "6"])).unwrap(),
            Subcommand::Ax(AxArgs {
                query: AxQueryMode::Tree { depth: 6, .. },
                ..
            })
        ));
        assert!(matches!(
            parse_subcommand(&s(&["ax", "--focus", "--json"])).unwrap(),
            Subcommand::Ax(AxArgs {
                query: AxQueryMode::Focus { .. },
                json: true
            })
        ));
        assert!(matches!(
            parse_subcommand(&s(&["ax", "--windows"])).unwrap(),
            Subcommand::Ax(AxArgs {
                query: AxQueryMode::Windows,
                ..
            })
        ));
        assert!(matches!(
            parse_subcommand(&s(&["ax", "--at", "120", "340"])).unwrap(),
            Subcommand::Ax(AxArgs {
                query: AxQueryMode::At { .. },
                ..
            })
        ));

        // locate, read, elements, hit, overlay-demo, draw-shots, doctor, update
        assert!(matches!(
            parse_subcommand(&s(&["locate", "Search", "--app", "Notepad", "--rect"])).unwrap(),
            Subcommand::Locate(LocateArgs { rect: true, .. })
        ));
        assert!(matches!(
            parse_subcommand(&s(&["read", "--app", "Notepad", "--id", "field1"])).unwrap(),
            Subcommand::Read(_)
        ));
        assert!(parse_subcommand(&s(&["elements", "--app", "Notepad", "--mode", "drive"])).is_err());
        assert!(matches!(
            parse_subcommand(&s(&["elements", "--app", "Notepad", "--json"])).unwrap(),
            Subcommand::Elements(ElementsArgs { json: true, .. })
        ));
        assert!(matches!(
            parse_subcommand(&s(&["hit", "--app", "Notepad", "100", "200", "--json"])).unwrap(),
            Subcommand::Hit(HitArgs { json: true, .. })
        ));
        assert!(matches!(
            parse_subcommand(&s(&["overlay-demo", "--state", "waiting", "--theme", "dark"])).unwrap(),
            Subcommand::OverlayDemo(_)
        ));
        assert!(matches!(
            parse_subcommand(&s(&["draw-shots", "--out", "out-dir"])).unwrap(),
            Subcommand::DrawShots(_)
        ));
        assert!(matches!(
            parse_subcommand(&s(&["doctor", "--json"])).unwrap(),
            Subcommand::Doctor { json: true }
        ));
        assert!(matches!(
            parse_subcommand(&s(&[
                "update",
                "install",
                "--profile",
                "prof",
                "--confirm",
                "download,restart"
            ]))
            .unwrap(),
            Subcommand::Update(UpdateArgs {
                action: UpdateAction::Install,
                ..
            })
        ));
    }

    #[test]
    fn act_and_update_and_draw_shots_and_locate_and_elements_behave_accurately() {
        // act in dry-run validates open + plans click without launching
        let folders = KnownFolders::from_profile(r"C:\Users\runneradmin", r"C:\Program Files", r"C:\Public");
        let act_args = ActArgs {
            mode: Mode::DryRun,
            app: None,
            prefer_ax: true,
            width: 1280,
            height: 720,
            lines: s(&[
                "open \"https://example.com\"",
                "click 100 200",
                "open \"file:///C:/Windows\"",
            ]),
        };
        let (lines, ok) = run_act_lines(&act_args, &folders, &|_| false, &[], |_| {
            panic!("dry-run must never launch")
        });
        assert!(!ok, "refused scheme fails");
        let joined = lines.join("\n");
        assert!(joined.contains("via=dry-run open=url"), "{joined}");
        assert!(joined.contains("mouse_move"), "{joined}");
        assert!(joined.contains("error=open_scheme_refused"), "{joined}");

        // locate & elements skip password fields
        let target = TargetBinding { pid: 10, start_time: 1 };
        let start = |p: u32| (p == 10).then_some(1);
        let root = UiaElement {
            control_type: control::WINDOW,
            name: "Main".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 800, 600],
            children: vec![
                UiaElement {
                    control_type: control::EDIT,
                    name: "Secret".into(),
                    automation_id: "pw".into(),
                    is_password: true,
                    is_enabled: true,
                    process_id: 10,
                    rect: [10, 10, 100, 20],
                    ..Default::default()
                },
                UiaElement {
                    control_type: control::BUTTON,
                    name: "Send".into(),
                    automation_id: "send_btn".into(),
                    is_enabled: true,
                    process_id: 10,
                    rect: [20, 40, 80, 30],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let loc = run_locate_in_tree(
            &LocateArgs {
                app: Some("App".into()),
                query: "send_btn".into(),
                in_app_frame: false,
                rect: false,
                json: false,
            },
            std::slice::from_ref(&root),
        )
        .unwrap();
        assert_eq!(loc, "60 55");
        assert!(
            run_locate_in_tree(
                &LocateArgs {
                    app: Some("App".into()),
                    query: "pw".into(),
                    in_app_frame: false,
                    rect: false,
                    json: false,
                },
                std::slice::from_ref(&root),
            )
            .is_err()
        );
        let elem_lines = format_elements_output(std::slice::from_ref(&root), target, [800, 600], false, &start);
        assert!(elem_lines.iter().any(|l| l.contains("#1 button \"Send\"")));
        assert!(!elem_lines.iter().any(|l| l.contains("Secret")));

        // update rollback flow after 2 brain failures
        let tmp = std::env::temp_dir().join(format!("freefall-upd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let prof = tmp.to_string_lossy().into_owned();
        let (l_wait, code) = run_update(&UpdateArgs {
            action: UpdateAction::Install,
            app: None,
            profile: Some(prof.clone()),
            python: None,
            confirm: BTreeSet::new(),
        });
        assert_eq!(code, 1);
        assert!(l_wait[0].contains("waiting for the user"));
        let (_, code) = run_update(&UpdateArgs {
            action: UpdateAction::Install,
            app: None,
            profile: Some(prof.clone()),
            python: None,
            confirm: ["download", "restart"].into_iter().map(String::from).collect(),
        });
        assert_eq!(code, 0);
        let (b1, _) = run_update(&UpdateArgs {
            action: UpdateAction::Brain { ok: false },
            app: None,
            profile: Some(prof.clone()),
            python: None,
            confirm: BTreeSet::new(),
        });
        assert!(b1[0].contains("\"watching\""), "{b1:?}");
        let (b2, _) = run_update(&UpdateArgs {
            action: UpdateAction::Brain { ok: false },
            app: None,
            profile: Some(prof.clone()),
            python: None,
            confirm: BTreeSet::new(),
        });
        assert!(b2[0].contains("\"offer rollback\""), "{b2:?}");
        let (rb, code) = run_update(&UpdateArgs {
            action: UpdateAction::Rollback,
            app: None,
            profile: Some(prof.clone()),
            python: None,
            confirm: ["yes"].into_iter().map(String::from).collect(),
        });
        assert_eq!(code, 0);
        assert!(rb[0].contains("\"rolled back\""), "{rb:?}");

        // draw-shots writes all 15 valid PNGs
        let shots_dir = tmp.join("shots");
        let files = run_draw_shots(&DrawShotsArgs {
            out_dir: shots_dir.to_string_lossy().into_owned(),
            fixture: None,
            fixture_dark: None,
            theme: "light".into(),
        })
        .unwrap();
        assert_eq!(files.len(), 15);
        for (f, name) in files.iter().zip(DRAW_SHOT_NAMES) {
            assert!(f.ends_with(format!("draw-{name}.png")), "{f:?}");
            let bytes = std::fs::read(f).unwrap();
            assert!(frame::validate_clipboard_png(&bytes).is_ok());
            // The real renderer: 960x600 scenes at 2x, never a 1x1 placeholder.
            let (w, h, _) = crate::draw::shots::verify_png_bytes(&bytes).unwrap();
            assert_eq!((w, h), (1920, 1200), "{f:?}");
        }
        let both = run_draw_shots(&DrawShotsArgs {
            out_dir: tmp.join("both").to_string_lossy().into_owned(),
            fixture: None,
            fixture_dark: None,
            theme: "both".into(),
        })
        .unwrap();
        assert_eq!(both.len(), 30);
        let demo = render_overlay_demo_png(&OverlayDemoArgs {
            state: "all".into(),
            seconds: 0.0,
            sheet: false,
            theme: "dark".into(),
            frame_file: None,
            out: None,
        });
        assert!(crate::draw::shots::verify_png_bytes(&demo).is_ok());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
