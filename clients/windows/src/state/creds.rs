//! Credential storage abstraction, 5 s `KeyPresence` cache, `KeychainDraft`,
//! and fail-closed child-process environment construction.
//!
//! Matches macOS `KeychainWrite.swift`, `KeychainDraft.swift`, `Shortcuts.swift`
//! (`KeyPresence`), and `BrainLaunch.swift` (`childEnvironment`, `fingerprint`).
//!
//! Security invariants:
//! - Secrets live ONLY in Windows Credential Manager under `ai.freefall.app:<ACCOUNT>`
//!   (or `MemoryCredentialStore` in unit tests).
//! - Secrets NEVER touch disk files, command-line arguments, or logs.
//! - Secrets are passed ONLY via the owned child brain's environment block, after
//!   stripping inherited `*_API_KEY` and `FREEFALL_OWNER_TOKEN` variables.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::state::json::sha256_bytes;

/// Default credential service prefix, matching macOS Keychain `kSecAttrService`.
pub const DEFAULT_SERVICE: &str = "ai.freefall.app";
/// Test override environment variable for the credential service prefix.
pub const SERVICE_ENV: &str = "FREEFALL_KEYCHAIN_SERVICE";
/// Environment variable carrying ONLY the sorted names (never values) of keys passed to the brain.
pub const APP_KEYS_ENV: &str = "FREEFALL_APP_KEYS";
/// Environment variable carrying the per-launch owner proof token.
pub const OWNER_TOKEN_ENV: &str = "FREEFALL_OWNER_TOKEN";
/// Default TTL for [`KeyPresence`] existence cache (seconds).
pub const DEFAULT_KEY_PRESENCE_TTL: Duration = Duration::from_secs(5);

/// All known API key account names the app may store or scrub.
pub const KNOWN_KEY_ACCOUNTS: &[&str] = &[
    "OPENROUTER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
    "AI_GATEWAY_API_KEY",
    "OLLAMA_API_KEY",
    "DEEPGRAM_API_KEY",
    "TYPESAFE_API_KEY",
    "DASHSCOPE_API_KEY",
];

/// Active credential service prefix (`FREEFALL_KEYCHAIN_SERVICE` or `ai.freefall.app`).
pub fn service_name() -> String {
    std::env::var(SERVICE_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_SERVICE.to_string())
}

/// Exact Windows Credential Manager `TargetName`: `ai.freefall.app:<ACCOUNT>`.
pub fn target_name(service: &str, account: &str) -> String {
    format!("{service}:{account}")
}

/// Parse `<service>:<account>` back into `<account>` when it belongs to `service`.
pub fn parse_target_account<'a>(service: &str, target: &'a str) -> Option<&'a str> {
    let rest = target.strip_prefix(service)?.strip_prefix(':')?;
    (!rest.is_empty()).then_some(rest)
}

/// Validate a credential account name before writing/reading.
pub fn validate_account(account: &str) -> Result<(), String> {
    if account.is_empty()
        || account.len() > 128
        || !account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return Err("invalid credential account name".into());
    }
    Ok(())
}

/// Scrub secret values (longest-first, length >= 8) from any error string.
pub fn scrub_secrets_from_error(err: &str, secrets: &[&str]) -> String {
    let mut out = err.to_string();
    let mut ordered: Vec<&str> = secrets.iter().copied().filter(|s| s.len() >= 8).collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    ordered.dedup();
    for secret in ordered {
        out = out.replace(secret, "[redacted]");
    }
    out
}

/// Backend storage for API keys (Windows Credential Manager in production,
/// [`MemoryCredentialStore`] in unit tests).
pub trait CredentialStore: Send + Sync {
    /// Save or replace `secret` under `account`. Never logs `secret`.
    fn save(&self, account: &str, secret: &str) -> Result<(), String>;

    /// Read `secret` for `account`. Used ONLY to build the owned brain's child
    /// environment or scrub logs; never displayed in UI.
    fn read(&self, account: &str) -> Result<Option<String>, String>;

    /// Whether a non-empty secret is saved for `account` (existence only).
    fn has(&self, account: &str) -> bool;

    /// Delete `account`. Returns `Ok(true)` if an entry existed and was deleted,
    /// `Ok(false)` if not found.
    fn delete(&self, account: &str) -> Result<bool, String>;

    /// Sorted list of saved account names under this service (never secret values).
    fn accounts(&self) -> Vec<String>;

    /// Read only the requested non-empty keys (`account -> value`).
    fn keys_for(&self, accounts: &[&str]) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for &account in accounts {
            if let Ok(Some(val)) = self.read(account)
                && !val.is_empty()
            {
                out.insert(account.to_string(), val);
            }
        }
        out
    }
}

/// In-memory [`CredentialStore`] for offline & unit tests (never touches disk).
#[derive(Debug, Default)]
pub struct MemoryCredentialStore {
    service: String,
    entries: Mutex<BTreeMap<String, String>>,
    fail_writes: Mutex<bool>,
}

impl MemoryCredentialStore {
    pub fn new() -> Self {
        Self::with_service(DEFAULT_SERVICE)
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            entries: Mutex::new(BTreeMap::new()),
            fail_writes: Mutex::new(false),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    /// Force `save` to fail (for testing `KeychainDraft` failure retention).
    pub fn set_fail_writes(&self, fail: bool) {
        *self.fail_writes.lock().unwrap_or_else(|e| e.into_inner()) = fail;
    }

    /// Inspect stored target keys (`<service>:<account>`) without exposing values.
    pub fn stored_targets(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn save(&self, account: &str, secret: &str) -> Result<(), String> {
        validate_account(account)?;
        if *self.fail_writes.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err("credential store rejected write".into());
        }
        let target = target_name(&self.service, account);
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(target, secret.to_string());
        Ok(())
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        validate_account(account)?;
        let target = target_name(&self.service, account);
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&target)
            .cloned())
    }

    fn has(&self, account: &str) -> bool {
        if validate_account(account).is_err() {
            return false;
        }
        let target = target_name(&self.service, account);
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&target)
            .is_some_and(|v| !v.is_empty())
    }

    fn delete(&self, account: &str) -> Result<bool, String> {
        validate_account(account)?;
        let target = target_name(&self.service, account);
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&target)
            .is_some())
    }

    fn accounts(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter_map(|k| parse_target_account(&self.service, k).map(String::from))
            .collect();
        names.sort();
        names
    }
}

/// Cached "is a key saved" presence answers (5 s TTL by default).
///
/// Stores ONLY `(account -> bool, timestamp)` — never secret values!
/// Call [`KeyPresence::clear`] after saving or deleting a key.
pub struct KeyPresence<L = Box<dyn Fn(&str) -> bool + Send + Sync>> {
    ttl: Duration,
    lookup: L,
    cache: Mutex<HashMap<String, (bool, Instant)>>,
}

impl<L: Fn(&str) -> bool> KeyPresence<L> {
    pub fn new(ttl: Duration, lookup: L) -> Self {
        Self {
            ttl,
            lookup,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn has(&self, account: &str) -> bool {
        self.has_at(account, Instant::now())
    }

    /// Deterministic clock variant for TTL tests.
    pub fn has_at(&self, account: &str, now: Instant) -> bool {
        let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(saved, at)) = guard.get(account)
            && now >= at
            && now.duration_since(at) < self.ttl
        {
            return saved;
        }
        drop(guard);
        let saved = (self.lookup)(account);
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account.to_string(), (saved, now));
        saved
    }

    pub fn clear(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Editable credential form state (`KeychainDraft.swift` 1:1 port).
///
/// Retains the pasted key if persistence fails so the user can retry without
/// re-pasting; clears itself completely once persisted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeychainDraft {
    pub value: String,
    replacing: bool,
    save_failed: bool,
}

impl KeychainDraft {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn replacing(&self) -> bool {
        self.replacing
    }

    pub fn save_failed(&self) -> bool {
        self.save_failed
    }

    pub fn can_save(&self) -> bool {
        !self.trimmed_value().is_empty()
    }

    pub fn begin_replacement(&mut self) {
        self.replacing = true;
        self.save_failed = false;
    }

    pub fn save<F: FnOnce(&str) -> bool>(&mut self, persist: F) -> bool {
        let key = self.trimmed_value().to_string();
        if key.is_empty() {
            return false;
        }
        if !persist(&key) {
            self.save_failed = true;
            return false;
        }
        *self = Self::default();
        true
    }

    fn trimmed_value(&self) -> &str {
        self.value.trim()
    }
}

/// Whether `name` is an inherited model API key env var that must be stripped
/// before spawning the owned brain (`*_API_KEY` or any known key account, any case).
pub fn is_inherited_api_key_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY") || KNOWN_KEY_ACCOUNTS.contains(&upper.as_str())
}

/// Build the child process environment for the owned brain (`BrainLaunch.childEnvironment`).
///
/// - Strips all inherited `*_API_KEY` and known key accounts (public #1220).
/// - Strips any inherited `FREEFALL_OWNER_TOKEN`.
/// - Injects ONLY the explicitly saved non-empty `keys` directly into the child env.
/// - Sets `FREEFALL_APP_KEYS` to the sorted comma-separated account names (NEVER values).
/// - Sets `FREEFALL_EXIT_WITH_APP=1`, `PYTHONUNBUFFERED=1`, and optional `FREEFALL_OWNER_TOKEN`.
pub fn child_brain_env(
    base: &BTreeMap<String, String>,
    keys: &BTreeMap<String, String>,
    owner_token: Option<&str>,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = base
        .iter()
        .filter(|(k, _)| !is_inherited_api_key_env(k) && !k.eq_ignore_ascii_case(OWNER_TOKEN_ENV))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let mut given_names = Vec::new();
    for (k, v) in keys {
        if !v.is_empty() {
            env.insert(k.clone(), v.clone());
            given_names.push(k.as_str());
        }
    }
    given_names.sort();
    if let Some(tok) = owner_token
        && !tok.is_empty()
    {
        env.insert(OWNER_TOKEN_ENV.into(), tok.to_string());
    }
    env.insert(APP_KEYS_ENV.into(), given_names.join(","));
    env.insert("FREEFALL_EXIT_WITH_APP".into(), "1".into());
    env.insert("PYTHONUNBUFFERED".into(), "1".into());
    env
}

/// In-memory SHA-256 fingerprint of the active key set so key changes trigger a
/// brain restart. Never persisted to disk or logged.
pub fn keys_fingerprint(keys: &BTreeMap<String, String>) -> [u8; 32] {
    let mut buf = Vec::new();
    for (k, v) in keys {
        if v.is_empty() {
            continue;
        }
        buf.extend_from_slice(&(k.len() as u32).to_be_bytes());
        buf.extend_from_slice(k.as_bytes());
        buf.extend_from_slice(&(v.len() as u32).to_be_bytes());
        buf.extend_from_slice(v.as_bytes());
    }
    sha256_bytes(&buf)
}
