//! The bundled brain (public #1213).
//!
//! The MSI puts the client in `bin\` (on PATH) and the brain's Python one
//! folder up, in `brain\python\`. A client started by hand connected to a
//! brain nobody had started and stopped at "connection refused". Now, when
//! nothing listens at `--brain` and the bundled brain is there, the client
//! starts it, waits until it listens, and stops it when the run ends, as the
//! Linux AppImage's AppRun does. If the brain exits first, or never listens,
//! the error carries the brain's own output.
//!
//! OS-neutral: the tests stand a shell script in for the brain's Python.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::owner::{self, Place};

use crate::state::creds::{APP_KEYS_ENV, is_inherited_api_key_env};
use crate::state::diagnostics::{BrainLogs, redact};
use crate::state::json::default_local_app_data_dir;

/// How long a brain may take to listen. Its first start can be slow while
/// Windows scans the files; the Start menu entry waits as long.
pub const START_WAIT: Duration = Duration::from_secs(60);
/// Win32 process creation flag that suppresses any console window for GUI children.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The most brain output lines kept for an error (the last ones).
const KEEP_LINES: usize = 200;
/// Graceful wait after closing child stdin before forcefully killing the process.
const GRACEFUL_STOP_WAIT: Duration = Duration::from_millis(200);

/// Options controlling how the desktop app launches its managed Python brain.
///
/// `env_keys` are injected ONLY into the child process environment: they are
/// redacted in [`fmt::Debug`], never written to disk or `brain.log`, and
/// scrubbed from any captured stdout/stderr lines.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BrainSpawnOptions {
    /// On Windows, set `CREATE_NO_WINDOW` (`0x0800_0000`) so `Freefall.exe`
    /// never flashes a black `python.exe` console window.
    pub hide_console_window: bool,
    /// Optional `--provider <spec>` passed to `freefall.cli serve`.
    pub provider: Option<String>,
    /// Optional `--decider <spec>` passed to `freefall.cli serve`.
    pub decider: Option<String>,
    /// Optional `--stt <spec>` passed to `freefall.cli serve`.
    pub stt: Option<String>,
    /// API keys injected ONLY into the child process environment (never logged
    /// or persisted to disk).
    pub env_keys: BTreeMap<String, String>,
    /// Optional path (e.g. `%LOCALAPPDATA%\Freefall\Logs\brain.log`) where
    /// sanitized child stdout/stderr lines are tee'd after rotation.
    pub log_file: Option<PathBuf>,
    /// Explicit Python interpreter override (used before [`discover_python_for_gui`]).
    pub python_override: Option<PathBuf>,
}

impl BrainSpawnOptions {
    /// Default options for GUI launches: `CREATE_NO_WINDOW` enabled and logs
    /// written to [`default_log_file`].
    pub fn for_gui() -> Self {
        Self {
            hide_console_window: true,
            log_file: Some(default_log_file()),
            ..Self::default()
        }
    }
}

impl fmt::Debug for BrainSpawnOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key_names: Vec<&str> = self.env_keys.keys().map(String::as_str).collect();
        f.debug_struct("BrainSpawnOptions")
            .field("hide_console_window", &self.hide_console_window)
            .field("provider", &self.provider)
            .field("decider", &self.decider)
            .field("stt", &self.stt)
            .field("env_keys", &key_names)
            .field("log_file", &self.log_file)
            .field("python_override", &self.python_override)
            .finish()
    }
}

/// Default brain log file (`%LOCALAPPDATA%\Freefall\Logs\brain.log` on Windows).
pub fn default_log_file() -> PathBuf {
    default_local_app_data_dir().join("Logs").join("brain.log")
}

/// The bundled brain's Python for the client at `exe`:
/// `<install>\bin\freefall-windows.exe` -> `<install>\brain\python\python.exe`.
/// None outside an install (a cargo build, a copied binary).
pub fn bundled_python(exe: &Path) -> Option<PathBuf> {
    let python = exe.parent()?.parent()?.join("brain").join("python").join("python.exe");
    python.is_file().then_some(python)
}

/// Discover Python for GUI launches in priority order:
/// 1. [`bundled_python`] next to `exe` (`<install>\brain\python\python.exe`)
/// 2. `FREEFALL_PYTHON` environment variable (when pointing to an existing file)
/// 3. Repository `.venv` (`Scripts/python.exe`, `bin/python`, `bin/python3`)
pub fn discover_python_for_gui(exe: &Path) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    discover_python_for_gui_in(exe, cwd.as_deref(), std::env::var_os("FREEFALL_PYTHON").as_deref())
}

fn discover_python_for_gui_in(exe: &Path, cwd: Option<&Path>, env_python: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if let Some(bundled) = bundled_python(exe) {
        return Some(bundled);
    }
    if let Some(env_py) = env_python.filter(|v| !v.is_empty()) {
        let p = PathBuf::from(env_py);
        if p.is_file() {
            return Some(p);
        }
    }
    for root in [cwd, exe.parent(), exe.parent().and_then(Path::parent)]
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
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Scrub all known secret patterns, URL credentials, and explicit secret values
/// (longest-first) before storing or logging any line from the brain.
pub fn sanitize_log_line(line: &str, secrets: &[&str]) -> String {
    let mut sanitized = redact(line, secrets);
    let mut short_secrets: Vec<&str> = secrets
        .iter()
        .copied()
        .filter(|s| s.len() >= 4 && s.len() < 8)
        .collect();
    short_secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    short_secrets.dedup();
    for secret in short_secrets {
        sanitized = sanitized.replace(secret, "[redacted]");
    }
    sanitized
}

/// The brain command `freefall-brain.cmd` runs, on `addr`.
/// `token`: the owner token the brain proves to this client.
pub fn command(python: &Path, addr: SocketAddr, token: &str) -> Command {
    let mut cmd = Command::new(python);
    // -I: isolated, so user site-packages, PYTHONPATH and PYTHONUSERBASE
    // cannot load code into the brain (as freefall-brain.cmd).
    cmd.args(["-I", "-B", "-m", "freefall.cli", "serve", "--host"])
        .arg(addr.ip().to_string())
        .arg("--port")
        .arg(addr.port().to_string())
        // The brain keeps the shell's keys (the planner's key lives there),
        // but uses a hosted safety checker or speech-to-text only when the
        // user named one (config file, FREEFALL_DECIDER / _STT): a key
        // in the environment alone never sends anything to its company.
        .arg("--only-named-hosted")
        // The brain exits when its stdin closes: when this client exits,
        // even if it crashes, so no brain outlives the run.
        .env("FREEFALL_EXIT_WITH_APP", "1")
        // A brain given an owner token serves only the app holding it.
        // The brain reads it once and removes it from its environment.
        .env(owner::TOKEN_ENV, token);
    cmd
}

/// Build the brain command with GUI spawn options: optional `--provider`,
/// `--decider`, `--stt`, child-only `env_keys` (after stripping inherited
/// `*_API_KEY` env vars), and `CREATE_NO_WINDOW` on Windows when requested.
pub fn command_with_options(python: &Path, addr: SocketAddr, token: &str, opts: &BrainSpawnOptions) -> Command {
    let mut cmd = command(python, addr, token);
    if let Some(provider) = opts.provider.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--provider").arg(provider);
    }
    if let Some(decider) = opts.decider.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--decider").arg(decider);
    }
    if let Some(stt) = opts.stt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--stt").arg(stt);
    }

    // Strip any inherited API keys so GUI launches only expose explicitly
    // configured `env_keys` to the owned child brain.
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy();
        if is_inherited_api_key_env(&name) {
            cmd.env_remove(&k);
        }
    }

    let mut key_names = Vec::new();
    for (name, value) in &opts.env_keys {
        if !name.trim().is_empty() && !value.is_empty() {
            cmd.env(name, value);
            key_names.push(name.as_str());
        }
    }
    key_names.sort_unstable();
    key_names.dedup();
    cmd.env(APP_KEYS_ENV, key_names.join(","));
    cmd.env("PYTHONUNBUFFERED", "1");

    #[cfg(windows)]
    if opts.hide_console_window {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

/// Whether something accepts connections at `addr`.
pub fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// A brain this client started. Dropping it stops the brain.
pub struct StartedBrain {
    child: Child,
    output: Arc<Mutex<Vec<String>>>,
    readers: Vec<JoinHandle<()>>,
}

impl StartedBrain {
    /// Start `cmd` and wait up to `wait` for it to listen at `addr`. The
    /// error says why it did not, with what the brain printed.
    pub fn start(cmd: Command, addr: SocketAddr, wait: Duration) -> Result<Self, String> {
        Self::start_with_logging(cmd, addr, wait, None, Vec::new())
    }

    /// Start `cmd`, wait up to `wait` for it to listen at `addr`, and tee all
    /// sanitized stdout/stderr lines to `log_file` when configured. Any secret
    /// values in `redact_secrets` (along with all 13 secret patterns and URL
    /// credentials) are scrubbed before buffering or writing to `log_file`.
    pub fn start_with_logging(
        mut cmd: Command,
        addr: SocketAddr,
        wait: Duration,
        log_file: Option<&Path>,
        redact_secrets: Vec<String>,
    ) -> Result<Self, String> {
        let log_sink = log_file.and_then(open_private_log);
        let secrets = Arc::new(redact_secrets);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "cannot start the bundled brain ({}): {e}",
                    cmd.get_program().to_string_lossy()
                )
            })?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(read_lines(out, output.clone(), log_sink.clone(), secrets.clone()));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(read_lines(err, output.clone(), log_sink, secrets));
        }
        let mut brain = StartedBrain { child, output, readers };
        let start = Instant::now();
        loop {
            if let Ok(Some(status)) = brain.child.try_wait() {
                brain.stop();
                return Err(format!(
                    "the brain exited ({}) before it listened on {addr}.{}",
                    describe(status),
                    brain.printed()
                ));
            }
            if listening(addr) {
                return Ok(brain);
            }
            if start.elapsed() >= wait {
                brain.stop();
                return Err(format!(
                    "the brain did not listen on {addr} within {} s, so it was stopped.{}",
                    wait.as_secs(),
                    brain.printed()
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Child process PID (for diagnostics and teardown tests).
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// The brain's notes so far (missing keys, the checker it fell back to).
    pub fn notes(&self) -> Vec<String> {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        lines.iter().filter(|l| l.starts_with("note:")).cloned().collect()
    }

    /// When the brain has exited during the run: why, with its output.
    pub fn exited(&mut self) -> Option<String> {
        let status = self.child.try_wait().ok().flatten()?;
        self.stop();
        Some(format!(
            "the brain exited ({}) during the run.{}",
            describe(status),
            self.printed()
        ))
    }

    /// Stop the brain and collect the rest of its output. Safe to repeat.
    /// Closes stdin first so `FREEFALL_EXIT_WITH_APP=1` can exit cleanly, then
    /// kills the child if it does not exit within [`GRACEFUL_STOP_WAIT`].
    fn stop(&mut self) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + GRACEFUL_STOP_WAIT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }

    /// What the brain printed, one `brain:` line each, for an error.
    fn printed(&self) -> String {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        if lines.is_empty() {
            return " It printed nothing.".into();
        }
        let mut text = String::from(" Its output:");
        for line in lines.iter() {
            text.push_str("\nbrain: ");
            text.push_str(line);
        }
        text
    }
}

impl Drop for StartedBrain {
    fn drop(&mut self) {
        self.stop();
    }
}

fn open_private_log(path: &Path) -> Option<Arc<Mutex<File>>> {
    BrainLogs::rotate(path, BrainLogs::KEPT);
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path).ok().map(|f| Arc::new(Mutex::new(f)))
}

fn read_lines(
    stream: impl Read + Send + 'static,
    output: Arc<Mutex<Vec<String>>>,
    log_sink: Option<Arc<Mutex<File>>>,
    secrets: Arc<Vec<String>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        while matches!(reader.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            let raw = String::from_utf8_lossy(&buf).trim_end().to_string();
            buf.clear();
            let line = sanitize_log_line(&raw, &secret_refs);
            if let Some(sink) = &log_sink
                && let Ok(mut file) = sink.lock()
            {
                let _ = writeln!(file, "{line}");
                let _ = file.flush();
            }
            let mut lines = output.lock().unwrap_or_else(|e| e.into_inner());
            lines.push(line);
            if lines.len() > KEEP_LINES {
                lines.remove(0);
            }
        }
    })
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "stopped by a signal".into(),
    }
}

/// The brain a real run talks to.
pub struct Ensured {
    /// The brain this run started; dropping it stops the brain.
    pub started: Option<StartedBrain>,
    /// Where to connect: the asked URL, or the next free port when another
    /// program holds the asked one.
    pub url: String,
    /// The token the brain must prove (None: a brain this run did not start).
    pub owner_token: Option<String>,
}

/// How long one probe of the brain port may take.
const PROBE_WAIT: Duration = Duration::from_secs(1);

/// Before a run. A launcher (the Start menu entry) that started a brain for
/// `url` gave its token in the environment: while something listens there,
/// that brain must prove it. Otherwise,
/// in an install, start the bundled brain with a fresh owner token when
/// nothing listens at `url`, or on the next free port when another program
/// (not a Freefall brain) holds it. A Freefall brain someone else runs is
/// used as it is, unverified. Outside an install nothing is started.
pub fn ensure(url: &str, exe: &Path, wait: Duration) -> Result<Ensured, String> {
    ensure_with(url, exe, wait, owner::from_env(url))
}

/// [`ensure`] with the launcher's token for `url` (None: no launcher).
pub fn ensure_with(url: &str, exe: &Path, wait: Duration, launcher: Option<String>) -> Result<Ensured, String> {
    let unverified = || Ensured {
        started: None,
        url: url.to_string(),
        owner_token: None,
    };
    let addr = freefall_client_core::transport::loopback_addr(url)?;
    // The launcher's brain, while it still listens. If it has gone (its
    // window was closed), start our own below with a fresh token, as when no
    // launcher was involved.
    if let Some(token) = launcher
        && listening(addr)
    {
        return Ok(Ensured {
            owner_token: Some(token),
            ..unverified()
        });
    }
    let Some(python) = bundled_python(exe) else {
        return Ok(unverified());
    };
    match owner::place(addr, &|a| owner::listener(a, PROBE_WAIT))? {
        Place::Use(_) => Ok(unverified()),
        Place::Start { addr, moved } => {
            if let Some(note) = moved {
                eprintln!("{note}");
            }
            eprintln!("Starting the bundled brain on {addr}. It stops when this run ends.");
            let token = owner::random_hex()?;
            let started = StartedBrain::start(command(&python, addr, &token), addr, wait)?;
            Ok(Ensured {
                started: Some(started),
                url: owner::url(addr),
                owner_token: Some(token),
            })
        }
    }
}

/// GUI-oriented [`ensure`]: discovers Python via `opts.python_override` then
/// [`discover_python_for_gui`], spawns with [`command_with_options`] (hiding
/// the console window on Windows when `hide_console_window` is true), injects
/// `opts.env_keys` ONLY into the child env, and tees sanitized logs to
/// `opts.log_file`.
pub fn ensure_with_options(url: &str, exe: &Path, wait: Duration, opts: &BrainSpawnOptions) -> Result<Ensured, String> {
    ensure_with_options_and_launcher(url, exe, wait, owner::from_env(url), opts)
}

/// [`ensure_with_options`] with an explicit launcher token override.
pub fn ensure_with_options_and_launcher(
    url: &str,
    exe: &Path,
    wait: Duration,
    launcher: Option<String>,
    opts: &BrainSpawnOptions,
) -> Result<Ensured, String> {
    let unverified = || Ensured {
        started: None,
        url: url.to_string(),
        owner_token: None,
    };
    let addr = freefall_client_core::transport::loopback_addr(url)?;
    if let Some(token) = launcher
        && listening(addr)
    {
        return Ok(Ensured {
            owner_token: Some(token),
            ..unverified()
        });
    }
    let Some(python) = opts.python_override.clone().or_else(|| discover_python_for_gui(exe)) else {
        return Ok(unverified());
    };
    match owner::place(addr, &|a| owner::listener(a, PROBE_WAIT))? {
        Place::Use(_) => Ok(unverified()),
        Place::Start { addr, moved } => {
            if !opts.hide_console_window {
                if let Some(note) = moved {
                    eprintln!("{note}");
                }
                eprintln!("Starting the managed brain on {addr}. It stops when this run ends.");
            }
            let token = owner::random_hex()?;
            let cmd = command_with_options(&python, addr, &token, opts);
            let mut redact_secrets: Vec<String> = opts.env_keys.values().filter(|v| !v.is_empty()).cloned().collect();
            redact_secrets.push(token.clone());
            let started = StartedBrain::start_with_logging(cmd, addr, wait, opts.log_file.as_deref(), redact_secrets)?;
            Ok(Ensured {
                started: Some(started),
                url: owner::url(addr),
                owner_token: Some(token),
            })
        }
    }
}

/// The hint added to "cannot reach the brain" when this client did not
/// start one (no bundled brain next to it, or a brain that stopped).
pub const START_HINT: &str = "Start the brain first: run freefall-brain.cmd in another terminal and leave it open, \
     or start Freefall from the Start menu. If you pass --brain with another port, give the brain the same port \
     (freefall-brain.cmd --port N).";

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn free_addr() -> SocketAddr {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
    }

    #[test]
    fn the_bundled_python_is_one_folder_above_bin() {
        let root = std::env::temp_dir().join(format!("freefall-brain-layout-{}", std::process::id()));
        let python = root.join("brain").join("python");
        std::fs::create_dir_all(&python).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let exe = root.join("bin").join("freefall-windows.exe");
        assert_eq!(bundled_python(&exe), None, "no python.exe yet");
        std::fs::write(python.join("python.exe"), b"").unwrap();
        assert_eq!(bundled_python(&exe), Some(python.join("python.exe")));
        assert_eq!(bundled_python(Path::new("freefall-windows.exe")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_command_is_freefall_brain_cmd_on_the_clients_port() {
        let addr: SocketAddr = "127.0.0.1:8799".parse().unwrap();
        let cmd = command(Path::new("python.exe"), addr, &"a".repeat(64));
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "-I",
                "-B",
                "-m",
                "freefall.cli",
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "8799",
                "--only-named-hosted"
            ]
        );
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&("FREEFALL_EXIT_WITH_APP".as_ref(), Some("1".as_ref()))));
        let token = "a".repeat(64);
        assert!(envs.contains(&("FREEFALL_OWNER_TOKEN".as_ref(), Some(token.as_ref()))));
    }

    #[test]
    fn nothing_starts_outside_an_install_or_when_a_brain_listens() {
        let exe = Path::new("freefall-windows.exe");
        let addr = free_addr();
        assert!(
            ensure(&format!("ws://{addr}/v1/session"), exe, START_WAIT)
                .unwrap()
                .started
                .is_none()
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let ensured = ensure(&url, exe, START_WAIT).unwrap();
        assert!(ensured.started.is_none() && ensured.owner_token.is_none());
        assert_eq!(ensured.url, url);
        assert!(ensure("ws://example.com:8765/v1/session", exe, START_WAIT).is_err());
    }

    #[test]
    fn a_launcher_token_is_used_only_while_its_brain_listens() {
        let exe = Path::new("freefall-windows.exe");
        let token = Some("a".repeat(64));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let ensured = ensure_with(&url, exe, START_WAIT, token.clone()).unwrap();
        assert_eq!(ensured.owner_token, token, "the launcher's brain proves its token");
        // The launcher's brain has gone: the token is not offered to whatever
        // comes next; the run goes on as if no launcher were involved (here
        // outside an install, so nothing starts and nothing is verified).
        // (Port 1: nothing listens there, and no other test can take it.)
        let gone = "ws://127.0.0.1:1/v1/session";
        let ensured = ensure_with(gone, exe, START_WAIT, token).unwrap();
        assert!(ensured.started.is_none() && ensured.owner_token.is_none());
    }

    #[test]
    fn a_missing_brain_program_says_so() {
        let err = StartedBrain::start(Command::new("freefall-no-such-python"), free_addr(), START_WAIT)
            .err()
            .unwrap();
        assert!(
            err.starts_with("cannot start the bundled brain (freefall-no-such-python):"),
            "{err}"
        );
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_exits_at_once_reports_its_own_output() {
        let cmd = sh("echo 'brain python: test'; echo 'ModuleNotFoundError: No module named freefall' >&2; exit 3");
        let addr = free_addr();
        let err = StartedBrain::start(cmd, addr, START_WAIT).err().unwrap();
        assert!(
            err.starts_with(&format!("the brain exited (exit code 3) before it listened on {addr}.")),
            "{err}"
        );
        assert!(
            err.contains("\nbrain: ModuleNotFoundError: No module named freefall"),
            "{err}"
        );
        assert!(err.contains("\nbrain: brain python: test"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_brain_that_never_listens_is_stopped() {
        let start = Instant::now();
        let err = StartedBrain::start(sh("exec sleep 30"), free_addr(), Duration::from_millis(500))
            .err()
            .unwrap();
        assert!(err.contains("did not listen"), "{err}");
        assert!(err.ends_with("It printed nothing."), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10), "stopped, not waited out");
    }

    #[cfg(unix)]
    #[test]
    fn a_listening_brain_is_used_and_stopped_on_drop() {
        // A stand-in brain that prints a note and then listens until killed.
        let addr = free_addr();
        let script = format!(
            "echo 'note: model x needs KEY, which is not set'; \
             exec python3 -c 'import socket, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); time.sleep(60)'",
            addr.port()
        );
        let mut brain = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        assert_eq!(brain.notes(), ["note: model x needs KEY, which is not set"]);
        assert!(brain.exited().is_none(), "still running");
        drop(brain);
        assert!(!listening(addr), "the brain stopped with the run");
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_dies_during_the_run_says_why() {
        let addr = free_addr();
        let script = format!(
            "exec python3 -c 'import socket, sys, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); \
             time.sleep(1); print(\"error: boom\", file=sys.stderr); sys.exit(4)'",
            addr.port()
        );
        let mut brain = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let why = loop {
            if let Some(why) = brain.exited() {
                break why;
            }
            assert!(Instant::now() < deadline, "the stand-in brain should exit");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(
            why,
            "the brain exited (exit code 4) during the run. Its output:\nbrain: error: boom"
        );
    }

    #[test]
    fn discover_python_for_gui_checks_bundled_then_env_then_repo_venv() {
        let root = std::env::temp_dir().join(format!("freefall-gui-py-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install_bin = root.join("install").join("bin");
        let bundled = root.join("install").join("brain").join("python").join("python.exe");
        let env_py = root.join("env-python.exe");
        let repo = root.join("repo");
        let venv_py = repo.join(".venv").join("Scripts").join("python.exe");
        std::fs::create_dir_all(&install_bin).unwrap();
        std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        std::fs::create_dir_all(venv_py.parent().unwrap()).unwrap();
        std::fs::write(&env_py, b"").unwrap();
        std::fs::write(repo.join("pyproject.toml"), b"[project]\nname = \"freefall\"\n").unwrap();
        std::fs::write(&venv_py, b"").unwrap();

        let install_exe = install_bin.join("Freefall.exe");
        // Without bundled python.exe, FREEFALL_PYTHON wins over repo .venv.
        assert_eq!(
            discover_python_for_gui_in(&install_exe, Some(&repo), Some(env_py.as_os_str())),
            Some(env_py.clone())
        );
        // Without bundled or FREEFALL_PYTHON, repo .venv is found.
        assert_eq!(
            discover_python_for_gui_in(&install_exe, Some(&repo), None),
            Some(venv_py)
        );
        // With bundled python.exe present, bundled always wins over FREEFALL_PYTHON and .venv.
        std::fs::write(&bundled, b"").unwrap();
        assert_eq!(
            discover_python_for_gui_in(&install_exe, Some(&repo), Some(env_py.as_os_str())),
            Some(bundled)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
