//! `DiagnosticReport`, `BrainLogs` rotation, and 13-pattern secret/path/email/title redaction.
//!
//! 1:1 Rust port of macOS `DiagnosticReport.swift`, `BrainLogs.swift`, and
//! `BrainLaunch.swift` (`redact`, `scrubURLCredentials`).
//!
//! Zero regex crate dependency: all 13 token/header/query secret patterns, URL
//! credential scrubbing, email scrubbing, home-path shortening, and quoted-text
//! blanking run in guaranteed linear time.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::state::readiness::Permissions;

/// Tail cap read from each brain log file (`64 KiB`).
pub const MAX_LOG_BYTES: usize = 64 * 1024;
/// Maximum allowlisted lines kept per log file.
pub const MAX_LOG_LINES: usize = 200;
/// Maximum characters kept per output line (truncated with `…`).
pub const MAX_LINE_CHARS: usize = 300;
/// Number of rotated historical logs kept next to `brain.log` (`brain.1.log..brain.3.log`).
pub const KEPT_ROTATED_LOGS: usize = 3;

/// Auth scheme tokens recognized after `Authorization:` (beyond `Bearer` and `Basic`).
const AUTH_SCHEMES: &[&str] = &[
    "token",
    "apikey",
    "api-key",
    "oauth",
    "digest",
    "negotiate",
    "hawk",
    "mutual",
    "hoba",
    "mac",
    "hmac",
    "aws4-hmac-sha256",
];

/// Query parameter keys whose values are always redacted (pattern #4).
const QUERY_SECRET_KEYS: &[&str] = &[
    "key",
    "api_key",
    "api-key",
    "apikey",
    "access_token",
    "access-token",
    "token",
    "secret",
    "sig",
    "signature",
    "x-amz-signature",
    "x-amz-security-token",
    "x-amz-credential",
    "x-goog-signature",
    "x-goog-credential",
];

/// Header/JSON key names whose non-scheme values are redacted (pattern #5).
const HEADER_SECRET_KEYS: &[&str] = &[
    "x-goog-api-key",
    "x-api-key",
    "api_key",
    "api-key",
    "apikey",
    "access_token",
    "access-token",
    "authorization",
];

/// Connection-string key names whose `=` values are redacted (pattern #6).
const CONN_SECRET_KEYS: &[&str] = &["signature", "accountkey", "sharedaccesskey", "sharedaccesssignature"];

/// Summary of the last task without its title (the title is the user's request!).
#[derive(Debug, Clone, PartialEq)]
pub struct LastTaskSummary {
    pub state: String,
    pub mode: String,
    pub steps: usize,
    pub seconds: f64,
}

/// Non-sensitive environment & readiness facts for [`DiagnosticReport::text`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReportFacts {
    pub app_version: String,
    pub os_version: String,
    pub machine_model: String,
    pub mode: String,
    pub capture_mode: String,
    pub provider: String,
    pub model: String,
    /// `"saved"`, `"missing"`, or `"not-needed"`.
    pub model_key: String,
    pub brain: String,
    pub permissions: Permissions,
    pub last_task: Option<LastTaskSummary>,
    pub last_problem: Option<String>,
}

/// Brain log rotation (`brain.log` -> `brain.1.log` -> `brain.2.log` -> `brain.3.log`).
pub struct BrainLogs;

impl BrainLogs {
    pub const KEPT: usize = KEPT_ROTATED_LOGS;

    /// Returns `[brain.1.log, ..., brain.<keep>.log]` newest first.
    pub fn previous(log: &Path, keep: usize) -> Vec<PathBuf> {
        if keep == 0 {
            return Vec::new();
        }
        let dir = log.parent().unwrap_or_else(|| Path::new("."));
        let stem = log.file_stem().and_then(|s| s.to_str()).unwrap_or("brain");
        let ext = log.extension().and_then(|s| s.to_str()).unwrap_or("");
        (1..=keep)
            .map(|i| {
                let name = if ext.is_empty() {
                    format!("{stem}.{i}")
                } else {
                    format!("{stem}.{i}.{ext}")
                };
                dir.join(name)
            })
            .collect()
    }

    /// Rotate `log` when non-empty and create a fresh private empty log file.
    pub fn rotate(log: &Path, keep: usize) {
        let older = Self::previous(log, keep);
        let size = fs::metadata(log).map(|m| m.len()).unwrap_or(0);
        if size > 0
            && let Some(last) = older.last()
        {
            let _ = fs::remove_file(last);
            for i in (1..older.len()).rev() {
                if older[i - 1].exists() {
                    let _ = fs::rename(&older[i - 1], &older[i]);
                }
            }
            let _ = fs::rename(log, &older[0]);
        }
        if let Some(parent) = log.parent() {
            let _ = crate::state::json::create_private_dir(parent);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(log);
        }
        #[cfg(not(unix))]
        {
            let _ = File::create(log);
        }
    }

    /// Read at most the last `max_bytes` (default 64 KiB) from `path`.
    pub fn read_tail_capped(path: &Path, max_bytes: usize) -> Option<String> {
        let mut f = File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        let cap = max_bytes as u64;
        if len > cap {
            f.seek(SeekFrom::End(-(cap as i64))).ok()?;
        }
        let mut buf = Vec::with_capacity((len.min(cap)) as usize);
        f.read_to_end(&mut buf).ok()?;
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Collect `(file_name, tail_text)` for `log` and its rotated predecessors (`brain.1..3.log`).
    pub fn collect_for_report(log: &Path, max_bytes: usize) -> Vec<(String, String)> {
        let mut paths = vec![log.to_path_buf()];
        paths.extend(Self::previous(log, Self::KEPT));
        paths
            .into_iter()
            .filter_map(|p| {
                let text = Self::read_tail_capped(&p, max_bytes)?;
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("brain.log")
                    .to_string();
                Some((name, text))
            })
            .collect()
    }
}

/// Redact secrets, URL credentials, all 13 token/header/query shapes, emails,
/// home directory paths, quoted strings, and task summaries.
pub struct DiagnosticReport;

impl DiagnosticReport {
    pub const CONTENTS_NOTE: &'static str = "Copies the app and Windows versions, mode, model name, which permissions are on, \
         whether a key is saved, the last task's state, and error lines from the brain logs, for a GitHub issue. \
         No keys, no request text and nothing seen on screen.";

    /// Build the plain-text diagnostic report ready for clipboard copy.
    pub fn text(facts: &ReportFacts, logs: &[(String, String)], secrets: &[&str], home: &str) -> String {
        let clean = |s: &str| Self::scrub(s, secrets, home);
        let mut out = vec![
            "Freefall report (no keys, no request text, no screen content)".to_string(),
            String::new(),
            format!("App: {}", facts.app_version),
            format!("Windows: {}", facts.os_version),
            format!("Machine: {}", facts.machine_model),
            format!("Mode: {}, capture: {}", facts.mode, facts.capture_mode),
            format!(
                "Model: {} / {}, key: {}",
                clean(&facts.provider),
                clean(&facts.model),
                facts.model_key
            ),
            format!("Brain: {}", clean(&facts.brain)),
            format!(
                "Screen Capture: ready {}, frames seen {}",
                on_off(facts.permissions.screen_recording),
                yes_no(facts.permissions.screen_frames_seen)
            ),
            format!("Accessibility: {}", on_off(facts.permissions.accessibility)),
            format!("Microphone: {}", facts.permissions.microphone.as_str()),
        ];
        if let Some(t) = &facts.last_task {
            out.push(format!(
                "Last task: {}, {} mode, {} steps, {:.1} s",
                t.state, t.mode, t.steps, t.seconds
            ));
        }
        if let Some(problem) = &facts.last_problem {
            out.push(format!("Last problem: {}", clean(problem)));
        }
        for (name, body) in logs {
            let capped = tail_utf8_bytes(body, MAX_LOG_BYTES);
            let (kept, left) = Self::safe_lines(capped, secrets, home, MAX_LOG_LINES);
            out.push(String::new());
            out.push(format!("--- {name}: {} lines kept, {left} left out ---", kept.len()));
            out.extend(kept);
        }
        out.join("\n") + "\n"
    }

    /// Filter one log to allowlisted lines + Python tracebacks, redacting each line
    /// and keeping at most the last `limit` lines. Returns `(kept_lines, omitted_count)`.
    pub fn safe_lines(text: &str, secrets: &[&str], home: &str, limit: usize) -> (Vec<String>, usize) {
        let mut kept = Vec::new();
        let mut left = 0usize;
        let mut in_traceback = false;
        for raw in text.split('\n') {
            if raw.is_empty() {
                continue;
            }
            let line = raw.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            if line.starts_with("Traceback (most recent call last)") {
                in_traceback = true;
                kept.push(line.to_string());
                continue;
            }
            if in_traceback {
                if line.starts_with(' ') || line.starts_with('\t') {
                    kept.push(Self::scrub(line, secrets, home));
                    continue;
                }
                in_traceback = false;
                kept.push(Self::scrub(line, secrets, home));
                continue;
            }
            if let Some(safe) = Self::allowed_line(line) {
                kept.push(Self::scrub(&safe, secrets, home));
            } else {
                left += 1;
            }
        }
        if kept.len() > limit {
            left += kept.len() - limit;
            kept.drain(0..(kept.len() - limit));
        }
        (kept, left)
    }

    /// Allowlist matching `DiagnosticReport.allowed` in Swift:
    /// - `task <id> done: <summary>` -> `task <id> done` (drops model summary/title)
    /// - `task <id> <state>: <first>: <rest>` -> `task <id> <state>: <first>`
    /// - Known log prefixes and `<Name>(Error|Exception|Warning|Exit|Interrupt)\b`.
    pub fn allowed_line(line: &str) -> Option<String> {
        if let Some(rest) = line.strip_prefix("task ") {
            let mut parts = rest.splitn(2, ' ');
            let id = parts.next().filter(|s| !s.is_empty())?;
            let after_id = parts.next()?;
            let state_len = after_id
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if state_len > 0 {
                let state = &after_id[..state_len];
                let tail = &after_id[state_len..];
                if tail.is_empty() {
                    return Some(format!("task {id} {state}"));
                }
                if let Some(msg) = tail.strip_prefix(": ") {
                    let head = format!("task {id} {state}");
                    if state == "done" {
                        return Some(head);
                    }
                    let first = msg.split_once(": ").map_or(msg, |(a, _)| a).trim();
                    return Some(if first.is_empty() {
                        head
                    } else {
                        format!("{head}: {first}")
                    });
                }
            }
        }
        const PREFIXES: &[&str] = &[
            "brain listening",
            "freefall ",
            "provider ",
            "push to talk:",
            "refused ",
            "Could not ",
            "WARNING",
            "ERROR",
            "error:",
            "warning:",
        ];
        if PREFIXES.iter().any(|p| line.starts_with(p)) {
            return Some(line.to_string());
        }
        if starts_with_exception_ident(line) {
            return Some(line.to_string());
        }
        None
    }

    /// Scrub secrets, URL creds, 13 secret patterns, emails, home folder path,
    /// quoted strings (preserving Python traceback `File "..."` paths), and cap
    /// length at [`MAX_LINE_CHARS`].
    pub fn scrub(line: &str, secrets: &[&str], home: &str) -> String {
        let mut t = redact(line, secrets);
        t = scrub_emails(&t);
        t = shorten_home(&t, home);
        let is_frame = t.trim_start().starts_with("File \"");
        if !is_frame {
            t = blank_quotes(&t);
        }
        if t.chars().count() > MAX_LINE_CHARS {
            let mut cut: String = t.chars().take(MAX_LINE_CHARS - 1).collect();
            cut.push('…');
            cut
        } else {
            t
        }
    }
}

/// Scrub exact secret values (longest first, >= 8 chars), URL credentials, and
/// all 13 `BrainLaunch.redactPatterns` shapes.
pub fn redact(text: &str, secrets: &[&str]) -> String {
    let mut t = text.to_string();
    let mut ordered: Vec<&str> = secrets.iter().copied().filter(|s| s.len() >= 8).collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    ordered.dedup();
    for s in ordered {
        t = t.replace(s, "[redacted]");
    }
    t = scrub_url_credentials(&t);
    // Patterns 1..6 (contextual headers/schemes/query/connection strings)
    t = redact_bearer_basic(&t);
    t = redact_authorization_headers(&t);
    t = redact_query_params(&t);
    t = redact_header_keys(&t);
    t = redact_connection_keys(&t);
    // Patterns 7..13 (prefixed secret tokens & JWTs)
    t = redact_prefixed_tokens(&t);
    t
}

/// Scrub `user:password@` from any whitespace-delimited token containing `://`.
pub fn scrub_url_credentials(text: &str) -> String {
    if !text.contains("://") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    let flush = |tok: &mut String, out: &mut String| {
        if let Some(scheme_pos) = tok.find("://") {
            let after_scheme = scheme_pos + 3;
            if let Some(at_pos) = tok.rfind('@')
                && at_pos > after_scheme
            {
                out.push_str(&tok[..after_scheme]);
                out.push_str("[redacted]");
                out.push_str(&tok[at_pos..]);
                tok.clear();
                return;
            }
        }
        out.push_str(tok);
        tok.clear();
    };
    for ch in text.chars() {
        if ch.is_whitespace() {
            flush(&mut token, &mut out);
            out.push(ch);
        } else {
            token.push(ch);
        }
    }
    flush(&mut token, &mut out);
    out
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_word_boundary_before(bytes: &[u8], i: usize) -> bool {
    i == 0 || !is_word_byte(bytes[i - 1])
}

fn is_word_boundary_after(bytes: &[u8], end: usize) -> bool {
    end >= bytes.len() || !is_word_byte(bytes[end])
}

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn is_header_val_stop(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b',' | b';' | b'&' | b'}')
}

/// Match `AUTH_SCHEMES` or `SCRAM-SHA-[0-9]+` case-insensitively at `bytes[pos..]`,
/// returning matched length if followed by a word boundary.
fn match_auth_scheme(bytes: &[u8], pos: usize) -> Option<usize> {
    let rest = &bytes[pos..];
    // SCRAM-SHA-[0-9]+
    if rest.len() > 10 && rest[..10].eq_ignore_ascii_case(b"scram-sha-") {
        let digits = rest[10..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && is_word_boundary_after(bytes, pos + 10 + digits) {
            return Some(10 + digits);
        }
    }
    for &scheme in AUTH_SCHEMES {
        let sb = scheme.as_bytes();
        if rest.len() >= sb.len()
            && rest[..sb.len()].eq_ignore_ascii_case(sb)
            && is_word_boundary_after(bytes, pos + sb.len())
        {
            return Some(sb.len());
        }
    }
    None
}

fn match_bearer_or_basic(bytes: &[u8], pos: usize) -> Option<usize> {
    let rest = &bytes[pos..];
    for kw in [b"bearer".as_slice(), b"basic".as_slice()] {
        if rest.len() >= kw.len()
            && rest[..kw.len()].eq_ignore_ascii_case(kw)
            && is_word_boundary_after(bytes, pos + kw.len())
        {
            return Some(kw.len());
        }
    }
    None
}

/// Pattern #1: `\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=\-]{6,}` (ci) -> `$1 [redacted]`
fn redact_bearer_basic(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_word_boundary_before(bytes, i)
            && let Some(kw_len) = match_bearer_or_basic(bytes, i)
        {
            let mut j = i + kw_len;
            let ws_start = j;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j > ws_start {
                let tok_start = j;
                while j < bytes.len() && is_bearer_token_byte(bytes[j]) {
                    j += 1;
                }
                if j - tok_start >= 6 {
                    out.push_str(&text[i..i + kw_len]);
                    out.push_str(" [redacted]");
                    i = j;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Patterns #2 & #3:
/// - #2: `(authorization"?\s*[:=]\s*"?<authSchemes>\s+)[^\s"',;&}]{6,}` -> `$1[redacted]`
/// - #3: `(authorization"?\s*[:=]\s*"?)(?!\s*(?:Bearer|Basic|<authSchemes>)\b)[^\r\n"']+` -> `$1[redacted]`
fn redact_authorization_headers(text: &str) -> String {
    let bytes = text.as_bytes();
    let kw = b"authorization";
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes.len() - i >= kw.len() && bytes[i..i + kw.len()].eq_ignore_ascii_case(kw) {
            let mut j = i + kw.len();
            if j < bytes.len() && bytes[j] == b'"' {
                j += 1;
            }
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b':' | b'=') {
                j += 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                }
                let val_start = j;
                // Check Pattern #2: `<authSchemes>\s+<token>=6+`
                if let Some(scheme_len) = match_auth_scheme(bytes, val_start) {
                    let mut k = val_start + scheme_len;
                    let ws_start = k;
                    while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
                        k += 1;
                    }
                    if k > ws_start {
                        let tok_start = k;
                        while k < bytes.len() && !is_header_val_stop(bytes[k]) {
                            k += 1;
                        }
                        if k - tok_start >= 6 {
                            out.push_str(&text[i..tok_start]);
                            out.push_str("[redacted]");
                            i = k;
                            continue;
                        }
                    }
                }
                // Check Pattern #3: not starting with Bearer/Basic/<authSchemes>
                let mut probe = val_start;
                while probe < bytes.len() && matches!(bytes[probe], b' ' | b'\t') {
                    probe += 1;
                }
                let is_known_scheme =
                    match_bearer_or_basic(bytes, probe).is_some() || match_auth_scheme(bytes, probe).is_some();
                if !is_known_scheme {
                    let mut k = val_start;
                    while k < bytes.len() && !matches!(bytes[k], b'\r' | b'\n' | b'"' | b'\'') {
                        k += 1;
                    }
                    if k > val_start {
                        out.push_str(&text[i..val_start]);
                        out.push_str("[redacted]");
                        i = k;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Pattern #4: `([?&;](?:key|api[_-]?key|apikey|access[_-]?token|token|secret|sig|signature|x-amz-...|x-goog-...)=)[^&\s"'<>]+`
fn redact_query_params(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'?' | b'&' | b';') {
            let mut matched = None;
            for &key in QUERY_SECRET_KEYS {
                let kb = key.as_bytes();
                let start = i + 1;
                if bytes.len() > start + kb.len()
                    && bytes[start..start + kb.len()].eq_ignore_ascii_case(kb)
                    && bytes[start + kb.len()] == b'='
                {
                    matched = Some(start + kb.len() + 1);
                    break;
                }
            }
            if let Some(val_start) = matched {
                let mut k = val_start;
                while k < bytes.len()
                    && !bytes[k].is_ascii_whitespace()
                    && !matches!(bytes[k], b'&' | b'"' | b'\'' | b'<' | b'>')
                {
                    k += 1;
                }
                if k > val_start {
                    out.push_str(&text[i..val_start]);
                    out.push_str("[redacted]");
                    i = k;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Pattern #5: `((?:x-goog-api-key|x-api-key|api[_-]?key|access[_-]?token|authorization)"?\s*[:=]\s*"?)(?!Bearer|Basic|<authSchemes>)[^\s"',;&}]{6,}`
fn redact_header_keys(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let mut matched_len = None;
        for &key in HEADER_SECRET_KEYS {
            let kb = key.as_bytes();
            if bytes.len() - i >= kb.len() && bytes[i..i + kb.len()].eq_ignore_ascii_case(kb) {
                matched_len = Some(kb.len());
                break;
            }
        }
        if let Some(klen) = matched_len {
            let mut j = i + klen;
            if j < bytes.len() && bytes[j] == b'"' {
                j += 1;
            }
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b':' | b'=') {
                j += 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                }
                let val_start = j;
                let is_scheme =
                    match_bearer_or_basic(bytes, val_start).is_some() || match_auth_scheme(bytes, val_start).is_some();
                if !is_scheme {
                    let mut k = val_start;
                    while k < bytes.len() && !is_header_val_stop(bytes[k]) {
                        k += 1;
                    }
                    if k - val_start >= 6 {
                        out.push_str(&text[i..val_start]);
                        out.push_str("[redacted]");
                        i = k;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Pattern #6: `(\b(?:signature|accountkey|sharedaccesskey|sharedaccesssignature)"?\s*=\s*"?)[^\s"',;&}]{6,}`
fn redact_connection_keys(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_word_boundary_before(bytes, i) {
            let mut matched_len = None;
            for &key in CONN_SECRET_KEYS {
                let kb = key.as_bytes();
                if bytes.len() - i >= kb.len() && bytes[i..i + kb.len()].eq_ignore_ascii_case(kb) {
                    matched_len = Some(kb.len());
                    break;
                }
            }
            if let Some(klen) = matched_len {
                let mut j = i + klen;
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                }
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'"' {
                        j += 1;
                    }
                    let val_start = j;
                    let mut k = val_start;
                    while k < bytes.len() && !is_header_val_stop(bytes[k]) {
                        k += 1;
                    }
                    if k - val_start >= 6 {
                        out.push_str(&text[i..val_start]);
                        out.push_str("[redacted]");
                        i = k;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Patterns #7..#13: `sk-`, `gsk_`, `xai-`, `xox[abposr]-`, `vck_`, `AIza`, and JWT `eyJ...`.
fn redact_prefixed_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_word_boundary_before(bytes, i)
            && let Some(end) = match_prefixed_token(bytes, i)
        {
            out.push_str("[redacted]");
            i = end;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_prefixed_token(bytes: &[u8], i: usize) -> Option<usize> {
    let rest = &bytes[i..];
    // #7: \bsk-[A-Za-z0-9_\-]{8,}
    if rest.starts_with(b"sk-") {
        let n = rest[3..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'-')
            .count();
        if n >= 8 {
            return Some(i + 3 + n);
        }
    }
    // #8: \bgsk_[A-Za-z0-9]{16,}
    if rest.starts_with(b"gsk_") {
        let n = rest[4..].iter().take_while(|b| b.is_ascii_alphanumeric()).count();
        if n >= 16 {
            return Some(i + 4 + n);
        }
    }
    // #9: \bxai-[A-Za-z0-9]{16,}
    if rest.starts_with(b"xai-") {
        let n = rest[4..].iter().take_while(|b| b.is_ascii_alphanumeric()).count();
        if n >= 16 {
            return Some(i + 4 + n);
        }
    }
    // #10: \bxox[abposr]-[A-Za-z0-9\-]{8,}
    if rest.len() >= 5
        && rest.starts_with(b"xox")
        && matches!(rest[3], b'a' | b'b' | b'p' | b'o' | b's' | b'r')
        && rest[4] == b'-'
    {
        let n = rest[5..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-')
            .count();
        if n >= 8 {
            return Some(i + 5 + n);
        }
    }
    // #11: \bvck_[A-Za-z0-9_\-]{16,}
    if rest.starts_with(b"vck_") {
        let n = rest[4..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'-')
            .count();
        if n >= 16 {
            return Some(i + 4 + n);
        }
    }
    // #12: \b(?:AIza|AQ\.)[0-9A-Za-z_\-]{30,}
    if rest.starts_with(b"AIza") {
        let n = rest[4..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'-')
            .count();
        if n >= 30 {
            return Some(i + 4 + n);
        }
    }
    if rest.starts_with(b"AQ.") {
        let n = rest[3..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'-')
            .count();
        if n >= 30 {
            return Some(i + 3 + n);
        }
    }
    // #13: \beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}
    if rest.starts_with(b"eyJ") {
        let b64url = |b: &&u8| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'-';
        let n1 = rest[3..].iter().take_while(b64url).count();
        if n1 >= 8 && rest.get(3 + n1) == Some(&b'.') {
            let p2 = 3 + n1 + 1;
            let n2 = rest[p2..].iter().take_while(b64url).count();
            if n2 >= 4 && rest.get(p2 + n2) == Some(&b'.') {
                let p3 = p2 + n2 + 1;
                let n3 = rest[p3..].iter().take_while(b64url).count();
                if n3 >= 4 {
                    return Some(i + p3 + n3);
                }
            }
        }
    }
    None
}

/// Scrub email addresses (`user@example.com` -> `[redacted]`), ignoring already-scrubbed
/// URL credentials (`[redacted]@host`).
pub fn scrub_emails(text: &str) -> String {
    if !text.contains('@') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_email_local_byte(bytes[i])
            && (i == 0 || !is_email_local_byte(bytes[i - 1]))
            && let Some(end) = match_email_at(bytes, i)
        {
            // Skip `[redacted]@host` from URL credential scrubbing.
            let is_url_redacted = i >= 1 && bytes[i - 1] == b']';
            if !is_url_redacted {
                out.push_str("[redacted]");
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_email_local_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

fn match_email_at(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() && is_email_local_byte(bytes[j]) {
        j += 1;
    }
    if j == start || j >= bytes.len() || bytes[j] != b'@' {
        return None;
    }
    let dom_start = j + 1;
    let mut k = dom_start;
    while k < bytes.len() && is_email_domain_byte(bytes[k]) {
        k += 1;
    }
    // Trim trailing dots from domain (e.g., sentence period).
    let mut trimmed_end = k;
    while trimmed_end > dom_start && bytes[trimmed_end - 1] == b'.' {
        trimmed_end -= 1;
    }
    let domain = &bytes[dom_start..trimmed_end];
    let dot = domain.iter().rposition(|&b| b == b'.')?;
    let tld = &domain[dot + 1..];
    if dot == 0 || tld.len() < 2 || !tld.iter().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some(trimmed_end)
}

fn shorten_home(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() || home == "/" {
        return text.to_string();
    }
    let mut out = text.replace(home, "~");
    // Also scrub alternate slash form (e.g. Windows forward-slash paths in Python tracebacks).
    if home.contains('\\') {
        let fwd = home.replace('\\', "/");
        out = out.replace(&fwd, "~");
    }
    out
}

/// Blank double-quoted, curly-quoted, and single-quoted strings (including unclosed
/// trailing quotes) matching `DiagnosticReport.blankQuotes`.
pub fn blank_quotes(line: &str) -> String {
    let s1 = blank_ascii_double_quotes(line);
    let s2 = blank_curly_quotes(&s1);
    blank_single_quotes(&s2)
}

fn blank_ascii_double_quotes(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '"' {
            out.push_str("\"…\"");
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn blank_curly_quotes(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '“' {
            out.push_str("“…”");
            i += 1;
            while i < chars.len() {
                if chars[i] == '”' {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn blank_single_quotes(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let preceded_ok = i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '[' | '=' | ':');
        if chars[i] == '\'' && preceded_ok {
            out.push_str("'…'");
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == '\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn starts_with_exception_ident(line: &str) -> bool {
    let bytes = line.as_bytes();
    if bytes.is_empty() || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    let len = bytes
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || **b == b'.')
        .count();
    let ident = &line[..len];
    const SUFFIXES: &[&str] = &["Error", "Exception", "Warning", "Exit", "Interrupt"];
    SUFFIXES.iter().any(|suf| ident.ends_with(suf))
}

fn tail_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

#[cfg(test)]
mod aq_redact_tests {
    use super::*;

    #[test]
    fn redacts_google_aq_api_keys() {
        let synthetic = format!("AQ.{}", "A".repeat(36));
        let msg = format!("provider error key={synthetic} status=403");
        let out = redact_prefixed_tokens(&msg);
        assert!(!out.contains(&synthetic), "got: {out}");
        assert!(out.contains("[redacted]"), "got: {out}");
        assert!(out.contains("status=403"), "got: {out}");
    }
}
