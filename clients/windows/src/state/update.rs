//! `UpdateCheck`, strict `SHA256SUMS` verification, Windows Authenticode publisher
//! verification helper, and `UpdateInstall` 2-failure `update-state.json` rollback
//! state machine.
//!
//! 1:1 Rust port of macOS `UpdateCheck.swift` & `UpdateInstall.swift` adapted
//! for `windows-x64` MSI releases and `src/freefall/update.py`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::state::json::{
    JsonValue, constant_time_eq, default_local_app_data_dir, sha256_file, sha256_hex, write_atomic_private,
};

pub const UPDATE_PLATFORM: &str = "windows-x64";
pub const DAILY_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;
pub const FAILURES_BEFORE_ROLLBACK: u32 = 2;

// ------------------------------------------------------------------ SemVer

/// Strict `MAJOR.MINOR.PATCH` version (no `v` prefix, no leading zeros, no suffix).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SemVer {
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.trim().split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        let mut nums = [0u32; 3];
        for (idx, p) in parts.iter().enumerate() {
            if p.is_empty()
                || p.len() > 6
                || !p.bytes().all(|b| b.is_ascii_digit())
                || (*p != "0" && p.starts_with('0'))
            {
                return None;
            }
            nums[idx] = p.parse::<u32>().ok()?;
        }
        Some(Self {
            major: nums[0],
            minor: nums[1],
            patch: nums[2],
        })
    }

    pub fn is_newer(candidate: &str, current: &str) -> bool {
        match (Self::parse(candidate), Self::parse(current)) {
            (Some(c), Some(cur)) => c > cur,
            _ => false,
        }
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

// ------------------------------------------------------------------ UpdateCheck

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAsset {
    pub name: String,
    pub size: i64,
    pub sha256: String,
    pub team_id: Option<String>,
    pub publisher: Option<String>,
}

impl UpdateAsset {
    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            name: obj.get("name")?.as_str()?.to_string(),
            size: obj.get("size")?.as_i64()?,
            sha256: obj.get("sha256")?.as_str()?.to_string(),
            team_id: obj.get("team_id").and_then(JsonValue::as_str).map(String::from),
            publisher: obj.get("publisher").and_then(JsonValue::as_str).map(String::from),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOffer {
    pub current: String,
    pub version: String,
    pub tag: String,
    pub notes_url: Option<String>,
    pub releases_url: Option<String>,
    pub asset: UpdateAsset,
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    Available(UpdateOffer),
    Downloaded(UpdateOffer),
    UpToDate(String),
    NoKey {
        message: String,
        releases_url: Option<String>,
    },
    NoBuild(String),
    Failed {
        message: String,
        releases_url: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateTrigger {
    User,
    Daily,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateNext {
    AskToDownload,
    NotifyOnly,
    TellUser(String),
    StayQuiet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallGate {
    Ready,
    WaitForTask(String),
}

pub struct UpdateCheck;

impl UpdateCheck {
    pub const UNREADABLE: &'static str = "Freefall could not read the update check's answer. Try again later.";
    pub const STOP_TASK_FIRST: &'static str = "Stop the current task first. Freefall restarts to install the update.";

    pub fn check_arguments(current: &str) -> Vec<String> {
        vec![
            "-I".into(),
            "-m".into(),
            "freefall.cli".into(),
            "update".into(),
            "check".into(),
            "--json".into(),
            "--current".into(),
            current.to_string(),
            "--platform".into(),
            UPDATE_PLATFORM.into(),
        ]
    }

    pub fn download_arguments(current: &str, to_dir: &str) -> Vec<String> {
        vec![
            "-I".into(),
            "-m".into(),
            "freefall.cli".into(),
            "update".into(),
            "download".into(),
            "--json".into(),
            "--progress".into(),
            "--current".into(),
            current.to_string(),
            "--platform".into(),
            UPDATE_PLATFORM.into(),
            "--to".into(),
            to_dir.to_string(),
        ]
    }

    /// Parse the JSON stdout of `freefall.cli update check|download --json`.
    /// Enforces strict semver upgrade, `tag == "v" + version`, positive size,
    /// 64-hex SHA-256, and absolute downloaded file path.
    pub fn parse(output: &[u8], current: &str) -> UpdateOutcome {
        let text = String::from_utf8_lossy(output);
        let Some(line) = text.lines().map(str::trim).rev().find(|l| l.starts_with('{')) else {
            return UpdateOutcome::Failed {
                message: Self::UNREADABLE.into(),
                releases_url: None,
            };
        };
        let Ok(val) = JsonValue::parse(line) else {
            return UpdateOutcome::Failed {
                message: Self::UNREADABLE.into(),
                releases_url: None,
            };
        };
        let Some(obj) = val.as_object() else {
            return UpdateOutcome::Failed {
                message: Self::UNREADABLE.into(),
                releases_url: None,
            };
        };
        let status = obj.get("status").and_then(JsonValue::as_str).unwrap_or("");
        let releases = obj.get("releases_url").and_then(JsonValue::as_str).map(String::from);
        let message = obj.get("message").and_then(JsonValue::as_str).map(String::from);
        let error = obj.get("error").and_then(JsonValue::as_str).map(String::from);

        match status {
            "up_to_date" => UpdateOutcome::UpToDate(message.unwrap_or_else(|| "Freefall is up to date.".into())),
            "no_key" => UpdateOutcome::NoKey {
                message: message.unwrap_or_else(|| "This build cannot verify updates.".into()),
                releases_url: releases,
            },
            "no_build" => {
                UpdateOutcome::NoBuild(message.unwrap_or_else(|| "There is no build for this computer.".into()))
            }
            "error" => UpdateOutcome::Failed {
                message: error.unwrap_or_else(|| Self::UNREADABLE.into()),
                releases_url: releases,
            },
            "available" | "downloaded" => {
                let Some(version) = obj.get("version").and_then(JsonValue::as_str) else {
                    return Self::unreadable(releases);
                };
                let Some(tag) = obj.get("tag").and_then(JsonValue::as_str) else {
                    return Self::unreadable(releases);
                };
                let Some(asset) = obj.get("asset").and_then(UpdateAsset::from_json) else {
                    return Self::unreadable(releases);
                };
                if tag != format!("v{version}") || asset.size <= 0 || !is_sha256_hex(&asset.sha256) {
                    return Self::unreadable(releases);
                }
                if !SemVer::is_newer(version, current) {
                    return UpdateOutcome::Failed {
                        message: format!("The update would not be newer than {current}, so it was refused."),
                        releases_url: releases,
                    };
                }
                let path = obj.get("path").and_then(JsonValue::as_str).map(String::from);
                let offer = UpdateOffer {
                    current: current.to_string(),
                    version: version.to_string(),
                    tag: tag.to_string(),
                    notes_url: obj.get("notes_url").and_then(JsonValue::as_str).map(String::from),
                    releases_url: releases.clone(),
                    asset,
                    path: path.clone(),
                };
                if status == "available" {
                    UpdateOutcome::Available(offer)
                } else {
                    match path.as_deref() {
                        Some(p) if is_absolute_download_path(p) => UpdateOutcome::Downloaded(offer),
                        _ => Self::unreadable(releases),
                    }
                }
            }
            _ => Self::unreadable(releases),
        }
    }

    fn unreadable(releases_url: Option<String>) -> UpdateOutcome {
        UpdateOutcome::Failed {
            message: Self::UNREADABLE.into(),
            releases_url,
        }
    }

    /// Parse a progress JSON line from stderr: `{"progress": N, "total": M}`.
    pub fn parse_progress(line: &str) -> Option<(i64, i64)> {
        let val = JsonValue::parse(line.trim()).ok()?;
        let done = val.get("progress")?.as_i64()?;
        let total = val.get("total")?.as_i64()?;
        (total > 0 && done >= 0).then_some((done, total))
    }

    /// Daily checks are opt-in (off by default) and run at most once per 24 h.
    /// Manual user clicks always check.
    pub fn should_check(
        trigger: UpdateTrigger,
        daily_opt_in: bool,
        last_check_epoch_s: Option<f64>,
        now_epoch_s: f64,
    ) -> bool {
        match trigger {
            UpdateTrigger::User => true,
            UpdateTrigger::Daily => {
                if !daily_opt_in {
                    return false;
                }
                match last_check_epoch_s {
                    None => true,
                    Some(last) => (now_epoch_s - last) >= DAILY_CHECK_INTERVAL_SECS || now_epoch_s < last,
                }
            }
        }
    }

    pub fn next_action(outcome: &UpdateOutcome, trigger: UpdateTrigger) -> UpdateNext {
        match (outcome, trigger) {
            (UpdateOutcome::Available(_), UpdateTrigger::User) => UpdateNext::AskToDownload,
            (UpdateOutcome::Available(_), UpdateTrigger::Daily) => UpdateNext::NotifyOnly,
            (UpdateOutcome::Downloaded(_), _) => UpdateNext::AskToDownload,
            (UpdateOutcome::UpToDate(m), UpdateTrigger::User)
            | (UpdateOutcome::NoBuild(m), UpdateTrigger::User)
            | (UpdateOutcome::NoKey { message: m, .. }, UpdateTrigger::User)
            | (UpdateOutcome::Failed { message: m, .. }, UpdateTrigger::User) => UpdateNext::TellUser(m.clone()),
            _ => UpdateNext::StayQuiet,
        }
    }

    pub fn install_gate(task_running: bool) -> InstallGate {
        if task_running {
            InstallGate::WaitForTask(Self::STOP_TASK_FIRST.into())
        } else {
            InstallGate::Ready
        }
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_absolute_download_path(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
        || (b.len() >= 2 && b[0] == b'\\' && b[1] == b'\\')
}

// ------------------------------------------------------------------ Strict SHA256SUMS verification

/// Parse a `SHA256SUMS` file (`<64-hex>  <filename>` or `<64-hex> *<filename>`),
/// rejecting duplicate conflicting filenames or malformed lines.
pub fn parse_sha256_sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((digest_raw, rest)) = line.split_once(char::is_whitespace) else {
            return Err(format!("SHA256SUMS line {} is malformed", idx + 1));
        };
        let digest = digest_raw.to_ascii_lowercase();
        if !is_sha256_hex(&digest) {
            return Err(format!("SHA256SUMS line {} has an invalid SHA-256 digest", idx + 1));
        }
        let file = rest.trim_start().trim_start_matches('*');
        if file.is_empty() || file.contains("..") || file.contains('/') || file.contains('\\') {
            return Err(format!("SHA256SUMS line {} has an invalid asset name", idx + 1));
        }
        if let Some(prev) = map.insert(file.to_string(), digest.clone())
            && prev != digest
        {
            return Err(format!("SHA256SUMS has conflicting digests for {file}"));
        }
    }
    if map.is_empty() {
        return Err("SHA256SUMS contains no entries".into());
    }
    Ok(map)
}

/// Strictly verify `actual_bytes` against the digest for `filename` in `SHA256SUMS`.
pub fn verify_sha256_sums_bytes(sums_text: &str, filename: &str, actual_bytes: &[u8]) -> Result<(), String> {
    let sums = parse_sha256_sums(sums_text)?;
    let expected = sums
        .get(filename)
        .ok_or_else(|| format!("{filename} is missing from SHA256SUMS"))?;
    let actual = sha256_hex(actual_bytes);
    if !constant_time_eq(expected.as_bytes(), actual.as_bytes()) {
        return Err(format!(
            "SHA-256 mismatch for {filename}: expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

/// Strictly verify a downloaded file on disk against an expected 64-hex SHA-256 digest.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if !is_sha256_hex(&expected) {
        return Err("expected SHA-256 digest is invalid".into());
    }
    let actual = sha256_file(path)?;
    if !constant_time_eq(expected.as_bytes(), actual.as_bytes()) {
        return Err(format!(
            "The download does not match the signed manifest (SHA-256): expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ Authenticode publisher verification

/// Result of inspecting a Windows MSI/EXE Authenticode signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticodeSignature {
    pub valid: bool,
    pub publisher: Option<String>,
    pub self_signed: bool,
}

impl AuthenticodeSignature {
    pub fn unsigned() -> Self {
        Self {
            valid: false,
            publisher: None,
            self_signed: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureTrust {
    Accept { note: Option<String> },
    Refuse(String),
}

pub trait AuthenticodeVerifier: Send + Sync {
    fn verify(&self, path: &Path) -> AuthenticodeSignature;
}

/// Windows trust policy mirroring macOS `UpdateInstall.trust`:
/// - When the signed manifest specifies `manifest_publisher` (non-empty) OR the
///   running install is Authenticode-signed by a publisher, the candidate MSI
///   MUST have a valid Authenticode chain matching that exact publisher.
/// - When BOTH the running build and manifest publisher are unsigned/absent
///   (development / unsigned release), accepts based on the Ed25519 manifest +
///   SHA-256 and returns an explanatory note.
pub fn trust_windows_installer(
    running: &AuthenticodeSignature,
    candidate: &AuthenticodeSignature,
    manifest_publisher: Option<&str>,
) -> SignatureTrust {
    let expected_pub = manifest_publisher.map(str::trim).filter(|s| !s.is_empty());

    if let Some(expected) = expected_pub {
        if !candidate.valid || candidate.self_signed {
            return SignatureTrust::Refuse(
                "The downloaded installer's Authenticode signature is invalid, so it was not installed.".into(),
            );
        }
        match candidate.publisher.as_deref().map(str::trim) {
            Some(actual) if actual.eq_ignore_ascii_case(expected) => {}
            other => {
                return SignatureTrust::Refuse(format!(
                    "The downloaded installer is signed by a different publisher ({}), expected {expected}, so it was not installed.",
                    other.unwrap_or("none")
                ));
            }
        }
        if running.valid
            && !running.self_signed
            && let Some(run_pub) = running.publisher.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && !run_pub.eq_ignore_ascii_case(expected)
        {
            return SignatureTrust::Refuse(format!(
                "The signed manifest names another publisher ({expected}) than this install ({run_pub}), so the update was not installed."
            ));
        }
        return SignatureTrust::Accept { note: None };
    }

    // Running build is publisher-signed but manifest omitted publisher -> refuse downgrade to unsigned.
    if running.valid
        && !running.self_signed
        && let Some(run_pub) = running.publisher.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        return SignatureTrust::Refuse(format!(
            "The signed manifest names no publisher, while this install is signed by {run_pub}, so the update was not installed."
        ));
    }

    SignatureTrust::Accept {
        note: Some(
            "This Windows installer is not Authenticode-signed. Freefall verified the Ed25519 update manifest and SHA-256 instead."
                .into(),
        ),
    }
}

/// Real Windows Authenticode verifier using PowerShell's `Get-AuthenticodeSignature`
/// with the path passed exclusively through an environment variable (never interpolated
/// into a command string). Falls back to unsigned on non-Windows hosts.
pub struct SystemAuthenticodeVerifier;

impl AuthenticodeVerifier for SystemAuthenticodeVerifier {
    fn verify(&self, path: &Path) -> AuthenticodeSignature {
        #[cfg(windows)]
        {
            verify_authenticode_windows(path)
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            AuthenticodeSignature::unsigned()
        }
    }
}

#[cfg(windows)]
fn verify_authenticode_windows(path: &Path) -> AuthenticodeSignature {
    use std::process::{Command, Stdio};
    let Some(sys_root) = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR")) else {
        return AuthenticodeSignature::unsigned();
    };
    let ps = PathBuf::from(sys_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if !ps.is_file() {
        return AuthenticodeSignature::unsigned();
    }
    let output = Command::new(&ps)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Restricted",
            "-Command",
            "$s = Get-AuthenticodeSignature -LiteralPath $env:FREEFALL_VERIFY_MSI; \
             if ($null -eq $s) { exit 1 }; \
             [Console]::Out.WriteLine($s.Status.ToString()); \
             if ($null -ne $s.SignerCertificate) { [Console]::Out.WriteLine($s.SignerCertificate.Subject) }",
        ])
        .env("FREEFALL_VERIFY_MSI", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = output else {
        return AuthenticodeSignature::unsigned();
    };
    if !out.status.success() {
        return AuthenticodeSignature::unsigned();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines().map(str::trim);
    let status = lines.next().unwrap_or("");
    let subject = lines.next().filter(|s| !s.is_empty()).map(String::from);
    AuthenticodeSignature {
        valid: status.eq_ignore_ascii_case("Valid"),
        publisher: subject,
        self_signed: status.eq_ignore_ascii_case("UnknownError"),
    }
}

// ------------------------------------------------------------------ update-state.json & 2-failure rollback

/// Persisted in `%LOCALAPPDATA%\Freefall\update-state.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateState {
    pub from_version: String,
    pub to_version: String,
    pub app_path: String,
    pub previous_path: String,
    pub launches: u32,
    pub brain_failures: u32,
    pub healthy: bool,
}

impl UpdateState {
    pub fn new(
        from_version: impl Into<String>,
        to_version: impl Into<String>,
        app_path: impl Into<String>,
        previous_path: impl Into<String>,
    ) -> Self {
        Self {
            from_version: from_version.into(),
            to_version: to_version.into(),
            app_path: app_path.into(),
            previous_path: previous_path.into(),
            launches: 0,
            brain_failures: 0,
            healthy: false,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("fromVersion".into(), JsonValue::String(self.from_version.clone()));
        m.insert("toVersion".into(), JsonValue::String(self.to_version.clone()));
        m.insert("appPath".into(), JsonValue::String(self.app_path.clone()));
        m.insert("previousPath".into(), JsonValue::String(self.previous_path.clone()));
        m.insert("launches".into(), JsonValue::Int(self.launches as i64));
        m.insert("brainFailures".into(), JsonValue::Int(self.brain_failures as i64));
        m.insert("healthy".into(), JsonValue::Bool(self.healthy));
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            from_version: obj
                .get("fromVersion")
                .or_else(|| obj.get("from_version"))?
                .as_str()?
                .to_string(),
            to_version: obj
                .get("toVersion")
                .or_else(|| obj.get("to_version"))?
                .as_str()?
                .to_string(),
            app_path: obj
                .get("appPath")
                .or_else(|| obj.get("app_path"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string(),
            previous_path: obj
                .get("previousPath")
                .or_else(|| obj.get("previous_path"))?
                .as_str()?
                .to_string(),
            launches: obj.get("launches").and_then(JsonValue::as_u64).unwrap_or(0) as u32,
            brain_failures: obj
                .get("brainFailures")
                .or_else(|| obj.get("brain_failures"))
                .and_then(JsonValue::as_u64)
                .unwrap_or(0) as u32,
            healthy: obj.get("healthy").and_then(JsonValue::as_bool).unwrap_or(false),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateHealth {
    NothingPending,
    Confirmed,
    Watching { failures: u32 },
    OfferRollback { to: String },
}

/// Manages `update-state.json` lifecycle and 2-failure rollback state machine.
#[derive(Debug, Clone)]
pub struct UpdateStateStore {
    pub profile_dir: PathBuf,
}

impl Default for UpdateStateStore {
    fn default() -> Self {
        Self::new(Self::default_profile_dir())
    }
}

impl UpdateStateStore {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self { profile_dir }
    }

    pub fn default_profile_dir() -> PathBuf {
        if let Ok(p) = std::env::var("FREEFALL_UPDATE_PROFILE")
            && !p.trim().is_empty()
        {
            return PathBuf::from(p);
        }
        default_local_app_data_dir()
    }

    pub fn updates_dir(&self) -> PathBuf {
        self.profile_dir.join("Updates")
    }

    pub fn state_path(&self) -> PathBuf {
        self.profile_dir.join("update-state.json")
    }

    pub fn load(&self) -> Option<UpdateState> {
        let text = fs::read_to_string(self.state_path()).ok()?;
        let val = JsonValue::parse(&text).ok()?;
        UpdateState::from_json(&val)
    }

    pub fn save(&self, state: &UpdateState) -> Result<(), String> {
        let text = state.to_json().to_pretty_string();
        write_atomic_private(&self.state_path(), text.as_bytes())
    }

    pub fn clear(&self) {
        let _ = fs::remove_file(self.state_path());
    }

    /// Count a launch of the newly installed version (ignored once healthy or for other versions).
    pub fn record_launch(&self, version: &str) {
        let Some(mut s) = self.load() else { return };
        if s.to_version != version || s.healthy {
            return;
        }
        s.launches = s.launches.saturating_add(1);
        let _ = self.save(&s);
    }

    /// Record brain startup health after an update:
    /// - First good brain start marks `healthy = true` and resets `brain_failures = 0`.
    /// - Two failures (`brain_failures >= 2`) before reaching healthy offers rollback
    ///   when `previous_path` exists on disk.
    pub fn record_brain(&self, ok: bool, version: &str) -> UpdateHealth {
        let Some(mut s) = self.load() else {
            return UpdateHealth::NothingPending;
        };
        if s.to_version != version {
            return UpdateHealth::NothingPending;
        }
        if s.healthy {
            return UpdateHealth::Confirmed;
        }
        if ok {
            s.healthy = true;
            s.brain_failures = 0;
            let _ = self.save(&s);
            return UpdateHealth::Confirmed;
        }
        s.brain_failures = s.brain_failures.saturating_add(1);
        let _ = self.save(&s);
        if s.brain_failures >= FAILURES_BEFORE_ROLLBACK && Path::new(&s.previous_path).exists() {
            UpdateHealth::OfferRollback { to: s.from_version }
        } else {
            UpdateHealth::Watching {
                failures: s.brain_failures,
            }
        }
    }

    /// Previous version offered in tray/popover rollback item, if eligible.
    pub fn rollback_version(&self) -> Option<String> {
        let s = self.load()?;
        if !s.healthy && s.brain_failures >= FAILURES_BEFORE_ROLLBACK && Path::new(&s.previous_path).exists() {
            Some(s.from_version)
        } else {
            None
        }
    }
}
