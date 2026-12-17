//! On-device speech-to-text model catalog, `%LOCALAPPDATA%\Freefall\models` &
//! Handy folder reuse detection, bundled brain `speech-model` runner,
//! `stt_language` config sync, on-device speech fallback, and local-voice
//! disclosure helpers.
//!
//! 1:1 Rust port of macOS `LocalSpeechModel`, `SpeechModelState`,
//! `SpeechInstall.swift`, `SpeechModel.swift`, `OnDeviceSpeech.swift`,
//! `BrainLaunch.Voice`, and `CompanionNotice.liveRefused`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::audio::pcm::TARGET_SAMPLE_RATE;

/// Default on-device speech model (`local_speech.DEFAULT` in the brain).
pub const DEFAULT_SPEECH_MODEL_ID: &str = "parakeet:v3";
/// Maximum overlay label length for short notices (matches `CompanionNotice.limit`).
pub const NOTICE_LIMIT: usize = 40;
/// Maximum audio kept for on-device speech fallback: 120 s at 24 kHz mono PCM16LE.
pub const FALLBACK_MAX_BYTES: usize = 120 * (TARGET_SAMPLE_RATE as usize) * 2;

/// One expected model artifact inside a speech model directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFileSpec {
    /// File name stored in Freefall's model folder.
    pub local_name: &'static str,
    /// Relative path inside the upstream repo / Handy model cache.
    pub remote_name: &'static str,
    /// Exact expected byte size (matches `src/freefall/audio/local_speech.py`).
    pub size_bytes: u64,
}

/// On-device speech model catalog entry (matches `src/freefall/audio/local_speech.py`
/// and macOS `LocalSpeechModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSpeechModel {
    pub id: &'static str,
    pub name: &'static str,
    pub size: &'static str,
    pub note: &'static str,
    pub folder: &'static str,
    pub languages: &'static [&'static str],
    pub files: &'static [ModelFileSpec],
}

const PARAKEET_FILES: &[ModelFileSpec] = &[
    ModelFileSpec {
        local_name: "config.json",
        remote_name: "config.json",
        size_bytes: 131,
    },
    ModelFileSpec {
        local_name: "vocab.txt",
        remote_name: "vocab.txt",
        size_bytes: 93_939,
    },
    ModelFileSpec {
        local_name: "decoder_joint-model.int8.onnx",
        remote_name: "decoder_joint-model.int8.onnx",
        size_bytes: 18_202_004,
    },
    ModelFileSpec {
        local_name: "encoder-model.int8.onnx",
        remote_name: "encoder-model.int8.onnx",
        size_bytes: 652_183_999,
    },
];

const CANARY_FILES: &[ModelFileSpec] = &[
    ModelFileSpec {
        local_name: "config.json",
        remote_name: "config.json",
        size_bytes: 193,
    },
    ModelFileSpec {
        local_name: "vocab.txt",
        remote_name: "vocab.txt",
        size_bytes: 53_555,
    },
    ModelFileSpec {
        local_name: "decoder-model.mix.onnx",
        remote_name: "decoder-model.int8.onnx",
        size_bytes: 85_218_444,
    },
    ModelFileSpec {
        local_name: "encoder-model.mix.onnx",
        remote_name: "encoder-model.onnx",
        size_bytes: 497_039_619,
    },
];

const WHISPER_SMALL_FILES: &[ModelFileSpec] = &[
    ModelFileSpec {
        local_name: "config.json",
        remote_name: "config.json",
        size_bytes: 2_227,
    },
    ModelFileSpec {
        local_name: "vocab.json",
        remote_name: "vocab.json",
        size_bytes: 1_036_584,
    },
    ModelFileSpec {
        local_name: "added_tokens.json",
        remote_name: "added_tokens.json",
        size_bytes: 34_604,
    },
    ModelFileSpec {
        local_name: "encoder_model_quantized.onnx",
        remote_name: "onnx/encoder_model_quantized.onnx",
        size_bytes: 92_326_160,
    },
    ModelFileSpec {
        local_name: "decoder_model_merged_quantized.onnx",
        remote_name: "onnx/decoder_model_merged_quantized.onnx",
        size_bytes: 156_750_845,
    },
];

const WHISPER_TURBO_FILES: &[ModelFileSpec] = &[
    ModelFileSpec {
        local_name: "config.json",
        remote_name: "config.json",
        size_bytes: 1_332,
    },
    ModelFileSpec {
        local_name: "vocab.json",
        remote_name: "vocab.json",
        size_bytes: 1_036_558,
    },
    ModelFileSpec {
        local_name: "added_tokens.json",
        remote_name: "added_tokens.json",
        size_bytes: 34_648,
    },
    ModelFileSpec {
        local_name: "encoder_model_quantized.onnx",
        remote_name: "onnx/encoder_model_quantized.onnx",
        size_bytes: 644_822_195,
    },
    ModelFileSpec {
        local_name: "decoder_model_merged_quantized.onnx",
        remote_name: "onnx/decoder_model_merged_quantized.onnx",
        size_bytes: 439_936_716,
    },
];

/// All 4 supported on-device speech models, in Settings / Onboarding display order.
pub const LOCAL_SPEECH_MODELS: &[LocalSpeechModel] = &[
    LocalSpeechModel {
        id: "parakeet:v3",
        name: "Parakeet v3",
        size: "670 MB",
        note: "Recommended. Accurate and quick, 25 European languages.",
        folder: "parakeet-tdt-0.6b-v3-int8",
        languages: &[],
        files: PARAKEET_FILES,
    },
    LocalSpeechModel {
        id: "canary:180m-flash",
        name: "Canary 180M Flash",
        size: "580 MB",
        note: "Fastest, but misses more words. English, French, German or Spanish. Uses your computer's language by default.",
        folder: "canary-180m-flash-mix",
        languages: &["en", "de", "es", "fr"],
        files: CANARY_FILES,
    },
    LocalSpeechModel {
        id: "whisper:small",
        name: "Whisper Small",
        size: "250 MB",
        note: "Smallest, 99 languages. Quick on most CPUs; weak on single words.",
        folder: "whisper-small-quantized",
        languages: &[],
        files: WHISPER_SMALL_FILES,
    },
    LocalSpeechModel {
        id: "whisper:turbo",
        name: "Whisper Turbo",
        size: "1.1 GB",
        note: "Accurate, 99 languages. Slower on older CPUs. Uses up to 4 GB of memory.",
        folder: "whisper-large-v3-turbo-quantized",
        languages: &[],
        files: WHISPER_TURBO_FILES,
    },
];

impl LocalSpeechModel {
    pub fn all() -> &'static [LocalSpeechModel] {
        LOCAL_SPEECH_MODELS
    }

    pub fn named(id: Option<&str>) -> Option<&'static LocalSpeechModel> {
        let id = id?;
        LOCAL_SPEECH_MODELS.iter().find(|m| m.id == id)
    }

    pub fn default_model() -> &'static LocalSpeechModel {
        Self::named(Some(DEFAULT_SPEECH_MODEL_ID)).expect("default speech model exists")
    }

    pub fn is_default(&self) -> bool {
        self.id == DEFAULT_SPEECH_MODEL_ID
    }

    /// Total expected download size in bytes across all model files.
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size_bytes).sum()
    }

    /// Parse one `speech-model status` line: `"<spec> ready"` or `"<spec> missing"`.
    pub fn parse_status_line(line: &str) -> Option<(&'static str, SpeechModelState)> {
        let mut parts = line.split_whitespace();
        let id = parts.next()?;
        let status = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let model = Self::named(Some(id))?;
        let state = SpeechModelState::parse_line(status)?;
        Some((model.id, state))
    }
}

// ------------------------------------------------------------------ Disk & Handy folder reuse

/// Disk state of a local speech model across `%LOCALAPPDATA%\Freefall\models`
/// and Handy's shared cache folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskModelStatus {
    /// Fully installed in Freefall's own models directory.
    InstalledInFreefall(PathBuf),
    /// Complete copy found in Handy's models directory; installer can copy & verify
    /// locally without re-downloading from Hugging Face.
    ReusableFromHandy(PathBuf),
    /// Not present on disk (or incomplete / mismatched size).
    Missing,
}

/// Resolve Freefall's models root on Windows from environment values:
/// 1. `FREEFALL_MODELS_DIR` if non-empty
/// 2. `%LOCALAPPDATA%\Freefall\models` if `LOCALAPPDATA` is set
/// 3. `%USERPROFILE%\.freefall\models` fallback
pub fn models_root_from(freefall_models_dir: Option<&str>, local_appdata: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(dir) = freefall_models_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(local) = local_appdata.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(local).join("Freefall").join("models");
    }
    if let Some(h) = home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(h).join(".freefall").join("models");
    }
    PathBuf::from(".freefall").join("models")
}

/// Resolve Freefall's models root from the current process environment.
pub fn models_root() -> PathBuf {
    models_root_from(
        std::env::var("FREEFALL_MODELS_DIR").ok().as_deref(),
        std::env::var("LOCALAPPDATA").ok().as_deref(),
        std::env::var("USERPROFILE")
            .ok()
            .or_else(|| std::env::var("HOME").ok())
            .as_deref(),
    )
}

/// Resolve Windows Handy model cache folders (`%APPDATA%\com.pais.handy\models`
/// and `%LOCALAPPDATA%\com.pais.handy\models`), deduplicated.
pub fn handy_model_roots_from(appdata: Option<&str>, local_appdata: Option<&str>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for base in [appdata, local_appdata].into_iter().flatten() {
        let trimmed = base.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = PathBuf::from(trimmed).join("com.pais.handy").join("models");
        if !roots.contains(&candidate) {
            roots.push(candidate);
        }
    }
    roots
}

/// Resolve Windows Handy model cache folders from the current process environment.
pub fn handy_model_roots() -> Vec<PathBuf> {
    handy_model_roots_from(
        std::env::var("APPDATA").ok().as_deref(),
        std::env::var("LOCALAPPDATA").ok().as_deref(),
    )
}

/// Check whether `spec` is installed in `models_root` or reusable from any
/// folder in `handy_roots` (checking exact file sizes, matching `local_speech.py`).
pub fn detect_model_on_disk(spec: &str, models_root: &Path, handy_roots: &[PathBuf]) -> DiskModelStatus {
    let Some(model) = LocalSpeechModel::named(Some(spec)) else {
        return DiskModelStatus::Missing;
    };
    let own_dir = models_root.join(model.folder);
    if has_all_local_files(&own_dir, model.files) {
        return DiskModelStatus::InstalledInFreefall(own_dir);
    }
    for root in handy_roots {
        let handy_dir = root.join(model.folder);
        if has_all_handy_files(&handy_dir, model.files) {
            return DiskModelStatus::ReusableFromHandy(handy_dir);
        }
    }
    DiskModelStatus::Missing
}

/// Detect all 4 models on disk against `models_root` and `handy_roots`.
pub fn detect_all_models_on_disk(models_root: &Path, handy_roots: &[PathBuf]) -> Vec<(&'static str, DiskModelStatus)> {
    LOCAL_SPEECH_MODELS
        .iter()
        .map(|m| (m.id, detect_model_on_disk(m.id, models_root, handy_roots)))
        .collect()
}

fn has_all_local_files(dir: &Path, files: &[ModelFileSpec]) -> bool {
    files
        .iter()
        .all(|f| file_matches_size(&dir.join(f.local_name), f.size_bytes))
}

fn has_all_handy_files(dir: &Path, files: &[ModelFileSpec]) -> bool {
    files.iter().all(|f| {
        file_matches_size(&dir.join(f.remote_name), f.size_bytes)
            || file_matches_size(&dir.join(f.local_name), f.size_bytes)
    })
}

fn file_matches_size(path: &Path, expected_size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == expected_size)
}

// ------------------------------------------------------------------ Installer state machine

/// State of one on-device speech model, parsed from `freefall speech-model` output.
#[derive(Debug, Clone, PartialEq)]
pub enum SpeechModelState {
    Checking,
    Unavailable,
    Missing,
    Ready,
    Downloading(f64),
    Failed(String),
}

impl SpeechModelState {
    /// Parse one line of `freefall speech-model install` output.
    pub fn parse_line(line: &str) -> Option<Self> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let (head, rest) = match trimmed.split_once(' ') {
            Some((h, r)) => (h, Some(r)),
            None => (trimmed, None),
        };
        match head {
            "unavailable" => Some(Self::Unavailable),
            "missing" => Some(Self::Missing),
            "ready" => Some(Self::Ready),
            "progress" => {
                let p: f64 = rest?.parse().ok()?;
                if !p.is_finite() {
                    return None;
                }
                Some(Self::Downloading(p.clamp(0.0, 1.0)))
            }
            "error" => Some(Self::Failed(
                rest.unwrap_or("The speech model could not be installed.").to_string(),
            )),
            _ => None,
        }
    }

    /// Why `freefall speech-model remove` failed, or `None` when it succeeded.
    pub fn removal_error(succeeded: bool, output: &[String]) -> Option<String> {
        if succeeded {
            return None;
        }
        for line in output.iter().rev() {
            if line.starts_with("error ")
                && let Some(Self::Failed(why)) = Self::parse_line(line)
                && !why.is_empty()
            {
                return Some(why);
            }
        }
        Some("The speech model could not be removed.".into())
    }
}

/// Pure state machine for on-device speech model downloads, fed by lines from
/// `freefall speech-model status|install|remove`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechInstall {
    states: HashMap<String, SpeechModelState>,
    working: Option<String>,
}

impl SpeechInstall {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn working(&self) -> Option<&str> {
        self.working.as_deref()
    }

    pub fn state(&self, id: &str) -> SpeechModelState {
        self.states.get(id).cloned().unwrap_or(SpeechModelState::Checking)
    }

    /// All models currently marked `Ready`, in catalog order.
    pub fn installed(&self) -> Vec<&'static str> {
        LOCAL_SPEECH_MODELS
            .iter()
            .filter(|m| self.states.get(m.id) == Some(&SpeechModelState::Ready))
            .map(|m| m.id)
            .collect()
    }

    /// Feed a `speech-model status` line (`"<spec> ready"` or `"<spec> missing"`).
    /// A model currently being downloaded keeps its progress.
    pub fn status_line(&mut self, line: &str) {
        let Some((id, state)) = LocalSpeechModel::parse_status_line(line) else {
            return;
        };
        if self.working.as_deref() == Some(id) {
            return;
        }
        self.states.insert(id.to_string(), state);
    }

    /// Begin downloading `id`. Refused while another download is active, for an
    /// unknown model, or for one already `Ready`.
    pub fn begin(&mut self, id: &str) -> bool {
        if self.working.is_some() || LocalSpeechModel::named(Some(id)).is_none() {
            return false;
        }
        if self.states.get(id) == Some(&SpeechModelState::Ready) {
            return false;
        }
        self.working = Some(id.to_string());
        self.states.insert(id.to_string(), SpeechModelState::Downloading(0.0));
        true
    }

    /// Feed one line of `speech-model install` output for the active model.
    pub fn install_line(&mut self, line: &str) {
        let Some(id) = self.working.clone() else {
            return;
        };
        let Some(next) = SpeechModelState::parse_line(line) else {
            return;
        };
        if let SpeechModelState::Downloading(p) = next
            && let Some(SpeechModelState::Downloading(before)) = self.states.get(&id)
            && p < *before
        {
            return;
        }
        self.states.insert(id, next);
    }

    /// The install tool exited. Returns `Some(id)` when the model is `Ready`.
    pub fn ended(&mut self) -> Option<String> {
        let id = self.working.take()?;
        match self.states.get(&id) {
            Some(SpeechModelState::Ready) => Some(id),
            Some(SpeechModelState::Failed(_)) => None,
            _ => {
                self.states
                    .insert(id, SpeechModelState::Failed("The download stopped. Try again.".into()));
                None
            }
        }
    }

    /// Cancel an active download: drops partial state and marks the model missing.
    pub fn cancel(&mut self) {
        let Some(id) = self.working.take() else {
            return;
        };
        self.states.insert(id, SpeechModelState::Missing);
    }

    /// Mark a model as removed from disk (ignored if currently downloading).
    pub fn removed(&mut self, id: &str) {
        if self.working.as_deref() == Some(id) {
            return;
        }
        self.states.insert(id.to_string(), SpeechModelState::Missing);
    }

    /// Progress in `0.0..=1.0` while `id` is downloading.
    pub fn progress(&self, id: &str) -> Option<f64> {
        match self.state(id) {
            SpeechModelState::Downloading(p) => Some(p),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ Bundled brain speech-model runner

/// Command line for running `freefall speech-model ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechToolCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Build the bundled brain's `speech-model` command from `client_exe`, matching
/// `<install>\brain\python\python.exe -I -B -u -m freefall.cli speech-model ...`.
pub fn bundled_speech_tool_command(client_exe: &Path, action_args: &[&str]) -> Option<SpeechToolCommand> {
    let python = crate::brain::bundled_python(client_exe)?;
    let mut args = vec![
        "-I".into(),
        "-B".into(),
        "-u".into(),
        "-m".into(),
        "freefall.cli".into(),
        "speech-model".into(),
    ];
    args.extend(action_args.iter().map(|s| (*s).to_string()));
    Some(SpeechToolCommand { program: python, args })
}

/// Factory callback resolving `freefall speech-model <args>` to a runnable command.
pub type SpeechToolBuilder = Box<dyn Fn(&[&str]) -> Option<SpeechToolCommand> + Send + Sync>;

/// Runs the bundled brain's `speech-model` subcommand (`status`, `install`,
/// `remove`) and drives [`SpeechInstall`] with cancellable child management.
pub struct SpeechModelManager {
    pub flow: SpeechInstall,
    pub available: bool,
    pub needs_runtime: bool,
    pub removing: Option<String>,
    pub removal_errors: HashMap<String, String>,
    models_dir: PathBuf,
    tool_builder: SpeechToolBuilder,
    active_child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
}

impl SpeechModelManager {
    /// Create a manager backed by the bundled brain adjacent to `client_exe`.
    pub fn for_executable(client_exe: PathBuf) -> Self {
        Self::with_tool(move |args| bundled_speech_tool_command(&client_exe, args))
    }

    /// Create a manager with a custom command builder (used in tests).
    pub fn with_tool<F>(tool_builder: F) -> Self
    where
        F: Fn(&[&str]) -> Option<SpeechToolCommand> + Send + Sync + 'static,
    {
        Self {
            flow: SpeechInstall::new(),
            available: true,
            needs_runtime: false,
            removing: None,
            removal_errors: HashMap::new(),
            models_dir: models_root(),
            tool_builder: Box::new(tool_builder),
            active_child: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Override the `FREEFALL_MODELS_DIR` passed to the `speech-model` child
    /// when not already set in the environment (useful for tests).
    pub fn set_models_dir(&mut self, dir: PathBuf) {
        self.models_dir = dir;
    }

    /// Model currently being downloaded or removed.
    pub fn working(&self) -> Option<&str> {
        self.flow.working().or(self.removing.as_deref())
    }

    /// Run `speech-model status` and update model states.
    pub fn refresh(&mut self) -> Result<(), String> {
        self.needs_runtime = false;
        let lines = self.run_tool_capture(&["status"])?.1;
        for line in lines {
            if line == "unavailable" {
                self.available = false;
            } else if line == "needs-runtime" {
                self.needs_runtime = true;
            } else if LocalSpeechModel::parse_status_line(&line).is_some() {
                self.available = true;
                self.flow.status_line(&line);
            }
        }
        Ok(())
    }

    /// Run `speech-model install <id>`, streaming progress lines to `on_progress`
    /// and returning `Ok(Some(id))` when the model finishes as `Ready`.
    pub fn install(
        &mut self,
        id: &str,
        mut on_progress: impl FnMut(&SpeechModelState),
    ) -> Result<Option<String>, String> {
        if self.working().is_some() || !self.flow.begin(id) {
            return Ok(None);
        }
        self.cancelled.store(false, Ordering::Release);
        self.removal_errors.remove(id);
        let Some(cmd_spec) = (self.tool_builder)(&["install", id]) else {
            self.available = false;
            self.flow.ended();
            return Err("bundled brain speech-model tool not found".into());
        };
        let mut cmd = self.build_command(&cmd_spec);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                let msg = format!("cannot run speech-model install: {e}");
                self.flow.install_line(&format!("error {msg}"));
                self.flow.ended();
                return Err(msg);
            }
        };
        let stdout = child.stdout.take();
        *self.active_child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);

        if let Some(out) = stdout {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if self.cancelled.load(Ordering::Acquire) || self.flow.working().is_none() {
                    break;
                }
                self.flow.install_line(&line);
                on_progress(&self.flow.state(id));
            }
        }

        if let Some(mut child) = self.active_child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.wait();
        }
        if self.cancelled.swap(false, Ordering::AcqRel) {
            self.flow.cancel();
            return Ok(None);
        }
        Ok(self.flow.ended())
    }

    /// Run `speech-model remove <id>`. Records any error message in `removal_errors`.
    pub fn remove(&mut self, id: &str) -> Result<bool, String> {
        if self.working().is_some() {
            return Ok(false);
        }
        self.removing = Some(id.to_string());
        self.removal_errors.remove(id);
        let run_res = self.run_tool_capture(&["remove", id]);
        self.removing = None;
        match run_res {
            Ok((succeeded, output)) => {
                if let Some(why) = SpeechModelState::removal_error(succeeded, &output) {
                    self.removal_errors.insert(id.to_string(), why);
                    let _ = self.refresh();
                    Ok(false)
                } else {
                    self.flow.removed(id);
                    Ok(true)
                }
            }
            Err(err) => {
                self.removal_errors.insert(id.to_string(), err.clone());
                Err(err)
            }
        }
    }

    /// Cancel an active install/remove by terminating the child process.
    pub fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(mut child) = self.active_child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.removing = None;
        self.flow.cancel();
    }

    /// Return a handle that can kill the active child process from another thread.
    pub fn cancel_handle(&self) -> SpeechCancelHandle {
        SpeechCancelHandle {
            active_child: Arc::clone(&self.active_child),
            cancelled: Arc::clone(&self.cancelled),
        }
    }

    fn build_command(&self, cmd_spec: &SpeechToolCommand) -> Command {
        let mut cmd = Command::new(&cmd_spec.program);
        cmd.args(&cmd_spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // Keep the Python brain (`local_speech.py`, which defaults to `~/.freefall/models`
        // on win32) aligned with `%LOCALAPPDATA%\Freefall\models` used by `detect_model_on_disk`.
        let env_set = std::env::var_os("FREEFALL_MODELS_DIR").is_some_and(|v| !v.is_empty());
        if !env_set {
            cmd.env("FREEFALL_MODELS_DIR", &self.models_dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    }

    fn run_tool_capture(&mut self, action_args: &[&str]) -> Result<(bool, Vec<String>), String> {
        let Some(cmd_spec) = (self.tool_builder)(action_args) else {
            self.available = false;
            return Err("bundled brain speech-model tool not found".into());
        };
        let mut cmd = self.build_command(&cmd_spec);
        let mut child = cmd.spawn().map_err(|e| format!("cannot run speech-model: {e}"))?;
        let stdout = child.stdout.take();
        *self.active_child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);

        let mut lines = Vec::new();
        if let Some(out) = stdout {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                lines.push(line);
            }
        }
        let succeeded = if let Some(mut child) = self.active_child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            child.wait().is_ok_and(|s| s.success())
        } else {
            false
        };
        Ok((succeeded, lines))
    }
}

/// Cross-thread cancellation handle for terminating an in-flight `speech-model` child.
#[derive(Clone)]
pub struct SpeechCancelHandle {
    active_child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
}

impl SpeechCancelHandle {
    pub fn kill(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(mut child) = self.active_child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// ------------------------------------------------------------------ Voice config & stt_language sync

/// Supported speech languages in Settings > Voice (`BrainLaunch.Voice.languages`).
pub const SUPPORTED_LANGUAGES: &[(&str, &str)] = &[
    ("", "Detect automatically"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("pt", "Portuguese (Brazil)"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ru", "Russian"),
];

/// Voice settings passed to the brain (`BrainLaunch.Voice` 1:1 port).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceConfig {
    /// Keeps audio on this computer via loopback Whisper server (`whisper-local`).
    pub local: bool,
    /// ISO 639-1 language code (`""` = detect automatically).
    pub language: String,
    /// On-device `LocalSpeechModel` id (`""` = cloud). Takes precedence over `local`.
    pub model: String,
}

impl VoiceConfig {
    pub const LOCAL_STT: &'static str = "whisper-local";
    pub const LOCAL_URL: &'static str = "http://127.0.0.1:8178/v1";

    /// Whether the user's app settings keep voice on this computer.
    pub fn voice_kept_local(&self) -> bool {
        self.local || LocalSpeechModel::named(Some(&self.model)).is_some()
    }

    /// Whether the disclosure may claim voice stays local and omit Live's company:
    /// true ONLY when the connected brain explicitly reported `voice_local: true`.
    pub fn stays_local(brain_reported: Option<bool>) -> bool {
        brain_reported == Some(true)
    }

    /// Extra `freefall serve` arguments. Only allowlisted model IDs and ISO 639-1
    /// language codes pass so stored values can never inject arbitrary flags.
    pub fn serve_arguments(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(m) = LocalSpeechModel::named(Some(&self.model)) {
            out.push("--stt".into());
            out.push(m.id.into());
        } else if self.local {
            out.push("--stt".into());
            out.push(Self::LOCAL_STT.into());
        }
        if is_supported_language(&self.language) && !self.language.is_empty() {
            out.push("--stt-language".into());
            out.push(self.language.clone());
        }
        out
    }
}

/// Whether `code` is in the allowlisted speech languages (including `""` for auto).
pub fn is_supported_language(code: &str) -> bool {
    SUPPORTED_LANGUAGES.iter().any(|&(c, _)| c == code)
}

/// Read the top-level `stt_language` value from a brain `config.toml` document.
pub fn parse_stt_language_toml(toml: &str) -> Option<String> {
    let mut in_top_level = true;
    for raw in toml.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_top_level = false;
            continue;
        }
        if !in_top_level {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim().trim_matches('"') == "stt_language" {
            let value = v.trim().trim_matches(|c| c == '"' || c == '\'');
            return if value.is_empty() {
                None
            } else {
                Some(value.to_string())
            };
        }
    }
    None
}

/// Synchronize `stt_language` into a brain `config.toml` string.
///
/// - Rejects codes outside [`SUPPORTED_LANGUAGES`] so stored values cannot
///   corrupt or inject TOML keys.
/// - Empty `language` (`""`, Detect automatically) removes any top-level
///   `stt_language` line.
/// - Non-empty valid `language` updates the existing top-level `stt_language`
///   line in place, or inserts it before the first `[section]` header.
pub fn sync_stt_language_toml(existing: &str, language: &str) -> Result<String, String> {
    let trimmed = language.trim();
    if !is_supported_language(trimmed) {
        return Err(format!("unsupported stt_language code: {trimmed:?}"));
    }

    let mut out: Vec<String> = Vec::new();
    let mut in_top_level = true;
    let mut replaced = false;
    let mut insert_at: Option<usize> = None;

    for raw in existing.lines() {
        let code_part = raw.split('#').next().unwrap_or("").trim();
        if code_part.starts_with('[') && in_top_level {
            in_top_level = false;
            insert_at = Some(out.len());
        }
        if in_top_level
            && let Some((k, _)) = code_part.split_once('=')
            && k.trim().trim_matches('"') == "stt_language"
        {
            if !trimmed.is_empty() && !replaced {
                out.push(format!("stt_language = \"{trimmed}\""));
                replaced = true;
            }
            continue;
        }
        out.push(raw.to_string());
    }

    if !trimmed.is_empty() && !replaced {
        let entry = format!("stt_language = \"{trimmed}\"");
        match insert_at {
            Some(pos) => out.insert(pos, entry),
            None => out.push(entry),
        }
    }

    if out.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!("{}\n", out.join("\n")))
    }
}

// ------------------------------------------------------------------ On-device speech fallback

/// Push-to-talk fallback chain order (`SpeechFallback.order`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechFallbackPath {
    Configured,
    DownloadedLocal,
    PlatformOnDevice,
    SetUp,
}

/// Decision made after the brain reports `error { code: "audio", speech_fallback: true }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechFallbackChoice {
    PlatformOnDevice,
    SetUp,
}

/// Failure modes for on-device recognition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnDeviceSpeechError {
    NotOnDevice,
    NoAudio,
    NothingHeard,
    Failed(String),
}

/// Platform on-device speech recognizer (strictly offline; never sends audio over network).
pub trait OnDeviceRecognizer: Send + Sync {
    /// True only when `locale` can be recognized on this computer without network access.
    fn supports_on_device(&self, locale: &str) -> bool;
    /// True when OS speech recognition is authorized.
    fn authorize(&self) -> bool;
    /// Transcribe 24 kHz mono PCM16LE bytes on device.
    fn transcribe(&self, pcm_le_24k_mono: &[u8], locale: &str) -> Result<String, OnDeviceSpeechError>;
}

/// Exact port of `SpeechFallback` from `OnDeviceSpeech.swift`.
pub struct SpeechFallback;

impl SpeechFallback {
    pub const ORDER: [SpeechFallbackPath; 4] = [
        SpeechFallbackPath::Configured,
        SpeechFallbackPath::DownloadedLocal,
        SpeechFallbackPath::PlatformOnDevice,
        SpeechFallbackPath::SetUp,
    ];

    pub const MAX_BYTES: usize = FALLBACK_MAX_BYTES;

    pub const NOTICE: &'static str =
        "Using on-device speech recognition until your speech setting works (Settings > Voice).";

    /// Choose whether to run platform on-device recognition or show setup instructions.
    pub fn choose(
        brain_asked: bool,
        recognizer: Option<&dyn OnDeviceRecognizer>,
        locale: &str,
        has_audio: bool,
    ) -> SpeechFallbackChoice {
        let Some(rec) = recognizer else {
            return SpeechFallbackChoice::SetUp;
        };
        if !brain_asked || !has_audio || !rec.supports_on_device(locale) {
            return SpeechFallbackChoice::SetUp;
        }
        if rec.authorize() {
            SpeechFallbackChoice::PlatformOnDevice
        } else {
            SpeechFallbackChoice::SetUp
        }
    }

    /// Effective locale: configured `voice_language` if non-empty, else `system_locale`.
    pub fn locale(voice_language: &str, system_locale: &str) -> String {
        let v = voice_language.trim();
        if !v.is_empty() {
            return v.to_string();
        }
        let sys = system_locale.trim();
        if !sys.is_empty() {
            sys.to_string()
        } else {
            "en-US".to_string()
        }
    }
}

/// Thread-safe Push-to-Talk recording buffer kept locally for on-device fallback
/// (capped at 120 s = 5,760,000 bytes at 24 kHz mono PCM16LE).
#[derive(Debug, Default)]
pub struct TalkAudioBuffer {
    inner: Mutex<TalkAudioInner>,
}

#[derive(Debug, Default)]
struct TalkAudioInner {
    pcm: Vec<u8>,
    keeping: bool,
}

impl TalkAudioBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a new Push-to-Talk recording; resets any previous audio.
    pub fn begin(&self, keeping: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.pcm.clear();
        guard.keeping = keeping;
    }

    /// Stop keeping incoming chunks (called on PTT release; Live audio is never kept).
    pub fn end(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.keeping = false;
    }

    /// Append one PCM chunk if keeping and within the 120 s cap (`5_760_000` bytes).
    pub fn keep(&self, chunk: &[u8]) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.keeping && guard.pcm.len() + chunk.len() <= FALLBACK_MAX_BYTES {
            guard.pcm.extend_from_slice(chunk);
        }
    }

    /// Take the kept recording once, leaving the buffer empty.
    pub fn take(&self) -> Vec<u8> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut guard.pcm)
    }

    /// Snapshot length of kept PCM bytes.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pcm.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ------------------------------------------------------------------ Disclosure & Live refusal notices

/// Two-size notice: a short line fitted within 40 characters for the companion
/// pill, and the full explanation for the bubble / answer card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceNotice {
    pub short: String,
    pub full: String,
}

impl VoiceNotice {
    pub fn new(short: impl AsRef<str>, full: impl Into<String>) -> Self {
        Self {
            short: fit_notice(short.as_ref(), NOTICE_LIMIT),
            full: full.into(),
        }
    }
}

/// Fit `text` on one line within `limit` Unicode chars at word boundaries,
/// appending `…` when truncated (matches `CompanionNotice.fit`).
pub fn fit_notice(text: &str, limit: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= limit {
        return one;
    }
    if limit == 0 {
        return String::new();
    }
    let mut out = String::new();
    for word in one.split(' ') {
        let candidate_len = if out.is_empty() {
            word.chars().count()
        } else {
            out.chars().count() + 1 + word.chars().count()
        };
        if candidate_len > limit - 1 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        out = one.chars().take(limit - 1).collect();
    }
    while let Some(last) = out.chars().last() {
        if ",;:-".contains(last) {
            out.pop();
        } else {
            break;
        }
    }
    out.push('…');
    out
}

/// Note displayed under Settings > Voice > Speech recognition and Onboarding Voice.
pub fn speech_recognition_note(speech_model: &str) -> &'static str {
    if LocalSpeechModel::named(Some(speech_model)).is_none() {
        "Your voice goes to a cloud service. Download a model below (from Hugging Face) to transcribe on this computer instead, with no key."
    } else {
        "Used for the talk keys. Your voice stays on this computer; the text of what you say still goes to your model. Live mode stays off while a model here is in use, because it streams your voice to its model."
    }
}

/// Disclosure sentence for the on-device speech fallback path (adds no cloud company).
pub fn on_device_speech_disclosure() -> &'static str {
    "If your speech setting cannot turn a push to talk into text, on-device speech recognition does it on this computer. Nothing is sent for that."
}

/// Exact 4-case Live refusal notice (matches `CompanionNotice.liveRefused` and `LiveRefusedTests.swift`):
/// - Names the picked local speech model when set (not the switch if the switch is off).
/// - Names both the model and the local switch when both are on.
/// - Names only the local switch when it alone is on.
/// - Names the connected brain when neither app setting is on (`brain_reports_voice_local == true`).
pub fn live_refused_notice(model: Option<&LocalSpeechModel>, whisper_server: bool) -> VoiceNotice {
    let why = " Live streams your voice to its model.";
    if let Some(m) = model {
        let full = if whisper_server {
            format!(
                "To use Live, in Settings > Voice choose Cloud for Speech recognition and turn off Voice stays on this computer.{why}"
            )
        } else {
            format!(
                "To use Live, choose Cloud instead of {} in Settings > Voice > Speech recognition.{why}",
                m.name
            )
        };
        return VoiceNotice::new(format!("{} is picked: Live is off", m.name), full);
    }
    if whisper_server {
        return VoiceNotice::new(
            "Voice stays on this PC: Live is off",
            format!("To use Live, turn off Voice stays on this computer in Settings > Voice.{why}"),
        );
    }
    VoiceNotice::new(
        "The brain keeps voice local: Live is off",
        "To use Live, start the brain with a cloud --stt, or set stt in config.toml. If you just changed Settings > Voice, try again in a moment.",
    )
}

/// First-run voice disclosure text reflecting whether voice stays local.
pub fn first_run_voice_disclosure(recipients: &[&str], voice_local: bool) -> String {
    if recipients.is_empty() {
        return "Freefall reads your screen, your voice and the text of the app you are using on this computer only, while it is running.".into();
    }
    let names = format_company_list(recipients);
    if voice_local {
        format!(
            "Freefall sends your screen and the text of the app you are using to {names}, while it is running. Your voice stays on this computer."
        )
    } else {
        format!(
            "Freefall sends your screen, your voice and the text of the app you are using to {names}, while it is running."
        )
    }
}

fn format_company_list(names: &[&str]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].to_string(),
        _ => format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1]),
    }
}
