"""Offline security, contract, and PowerShell tests for scripts/install.ps1.

Verifies the Windows one-line installer enforces:
- HTTPS-only downloads (refusing cleartext HTTP on initial URLs and redirects);
- strict SHA-256 verification against SHA256SUMS BEFORE launching msiexec.exe;
- fail-closed behavior on checksum mismatch, missing hash, malformed line, or
  conflicting SHA256SUMS entries;
- support for -Repo, -Version, -DryRun, -Quiet, and -ReleaseUrl;
- truncated-download safety (main entry called only on the final line).

Static contract tests run on every OS; end-to-end PowerShell execution tests
also run whenever pwsh or Windows powershell.exe is present (Windows CI).
"""

from __future__ import annotations

import hashlib
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "install.ps1"
TEXT = SCRIPT.read_text(encoding="utf-8")
MSI_NAME = "Freefall-windows-x64.msi"
SUMS_NAME = "SHA256SUMS"


def _code_lines(text: str) -> list[str]:
    """Non-empty, non-comment lines (outside the block comment header)."""
    body = text.split("#>", 1)[1] if "#>" in text else text
    return [ln.strip() for ln in body.splitlines() if ln.strip() and not ln.strip().startswith("#")]


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _parse_sums_like_ps1(content: str, asset: str = MSI_NAME) -> str:
    """Python mirror of Get-ExpectedSha256 using the exact regex from install.ps1."""
    m = re.search(r"\$digest -notmatch '([^']+)'", TEXT)
    assert m, "install.ps1 must validate digest with an explicit regex"
    digest_re = re.compile(m.group(1))

    expected = ""
    for raw in content.splitlines():
        line = raw.strip()
        if not line:
            continue
        parts = re.split(r"\s+", line, maxsplit=1)
        if len(parts) != 2:
            continue
        digest, name = parts[0], parts[1].strip()
        if name.startswith("*"):
            name = name[1:]
        if name != asset:
            continue
        if not digest_re.match(digest):
            raise ValueError(f"{SUMS_NAME} has a malformed line for {asset}; nothing was installed")
        lower = digest.lower()
        if expected and expected != lower:
            raise ValueError(f"{SUMS_NAME} has conflicting entries for {asset}; nothing was installed")
        expected = lower
    if not expected:
        raise ValueError(f"{asset} is not listed in {SUMS_NAME}; nothing was installed")
    return expected


# --- Cross-platform offline contract tests (run on Linux, macOS, Windows) ---


def test_script_runs_only_from_its_last_line():
    """A download cut short mid-stream must execute nothing."""
    lines = _code_lines(TEXT)
    assert lines[-1] == "Invoke-FreefallInstall"
    assert '$ErrorActionPreference = "Stop"' in TEXT
    assert "Set-StrictMode -Version Latest" in TEXT
    # No dynamic code evaluation inside the installer itself (ignore header example comment).
    body = TEXT.split("#>", 1)[1]
    assert "Invoke-Expression" not in body
    assert re.search(r"(?<![A-Za-z0-9_-])iex(?![A-Za-z0-9_-])", body, re.IGNORECASE) is None


def test_balanced_powershell_delimiters():
    """Catch accidental syntax imbalance even when pwsh is not installed."""
    body = TEXT.split("#>", 1)[1]
    # Strip quoted strings and comments before checking delimiter balance.
    stripped = re.sub(r"'[^']*'", "", body)
    stripped = re.sub(r'"(?:`["`$nrt]|[^"])*"', "", stripped)
    stripped = "\n".join(ln.split("#", 1)[0] for ln in stripped.splitlines())
    assert stripped.count("{") == stripped.count("}")
    assert stripped.count("(") == stripped.count(")")


def test_parameters_and_release_asset_names_match_release_workflow():
    for needle in (
        '[string] $Repo = "walidboulanouar/freefall"',
        '[string] $Version = "latest"',
        "[switch] $DryRun",
        "[switch] $Quiet",
        '[string] $ReleaseUrl = ""',
        '$MsiName = "Freefall-windows-x64.msi"',
        '$SumsName = "SHA256SUMS"',
        "https://github.com/$RepoSlug/releases/latest/download",
        "https://github.com/$RepoSlug/releases/download/$tag",
    ):
        assert needle in TEXT, needle


def test_cleartext_http_is_refused_on_initial_url_and_redirects():
    assert 'if ($Uri.Scheme -ceq "http")' in TEXT
    assert "refusing cleartext HTTP URL" in TEXT
    assert "$req.AllowAutoRedirect = $false" in TEXT
    assert "Assert-SafeScheme -Uri $next -AllowFile $false" in TEXT
    assert "[Net.SecurityProtocolType]::Tls12" in TEXT


def test_sha256_verification_strictly_precedes_msiexec_and_cleans_up():
    body = TEXT.split("function Invoke-FreefallInstall", 1)[1]
    get_expected = body.index("Get-ExpectedSha256")
    verify_hash = body.index("Assert-FileSha256")
    dry_run = body.index("if ($DryRun)")
    launch_msi = body.index('Start-Process -FilePath "msiexec.exe"')
    cleanup = body.index("finally {")
    assert get_expected < verify_hash < dry_run < launch_msi < cleanup
    assert "Remove-Item -LiteralPath $tmpDir -Recurse -Force" in body[cleanup:]
    assert "@(0, 3010, 1641)" in body
    assert "nothing was installed" in TEXT


@pytest.mark.parametrize(
    ("sums_text", "expected_ok"),
    [
        (f"{'a' * 64}  {MSI_NAME}\n", "a" * 64),
        (f"{'A' * 64} *{MSI_NAME}\n", "a" * 64),
        (f"{'b' * 64}  Freefall-macOS.dmg\n{'c' * 64}  {MSI_NAME}\n", "c" * 64),
    ],
)
def test_sha256sums_parser_accepts_valid_entries(sums_text, expected_ok):
    assert _parse_sums_like_ps1(sums_text) == expected_ok


@pytest.mark.parametrize(
    ("sums_text", "err_needle"),
    [
        ("", "not listed in SHA256SUMS"),
        (f"{'a' * 64}  Freefall-macOS.dmg\n", "not listed in SHA256SUMS"),
        (f"{'a' * 40}  {MSI_NAME}\n", "malformed line"),
        (f"{'g' * 64}  {MSI_NAME}\n", "malformed line"),
        (f"{'a' * 64}  {MSI_NAME}\n{'b' * 64}  {MSI_NAME}\n", "conflicting entries"),
    ],
)
def test_sha256sums_parser_fails_closed_on_missing_or_bad_entries(sums_text, err_needle):
    with pytest.raises(ValueError, match=err_needle):
        _parse_sums_like_ps1(sums_text)


def test_windows_arch_check_precedence_handles_wow64_and_arm64():
    """Verify FREEFALL_ARCH -> PROCESSOR_ARCHITEW6432 (WOW64) -> PROCESSOR_ARCHITECTURE."""
    body = TEXT.split("function Resolve-WindowsArch", 1)[1].split("function Assert-SafeScheme", 1)[0]
    i_override = body.index("$OverrideArch")
    i_wow64 = body.index("$Wow64Arch")
    i_proc = body.index("$ProcArch")
    assert i_override < i_wow64 < i_proc
    assert (
        "-OverrideArch $env:FREEFALL_ARCH -Wow64Arch $env:PROCESSOR_ARCHITEW6432 -ProcArch $env:PROCESSOR_ARCHITECTURE"
        in body
    )
    assert '@("AMD64", "X64")' in body

    def resolve_and_check(override: str, wow64: str, proc: str) -> bool:
        arch = override or wow64 or proc
        return not arch or arch.upper() in ("AMD64", "X64")

    # Native 64-bit PowerShell on x64 Windows
    assert resolve_and_check("", "", "AMD64") is True
    # 32-bit PowerShell (WOW64) on 64-bit x64 Windows: PROCESSOR_ARCHITECTURE is x86
    assert resolve_and_check("", "AMD64", "x86") is True
    # Native 32-bit x86 Windows
    assert resolve_and_check("", "", "x86") is False
    # Native ARM64 Windows and x86-emulated WOW64 on ARM64 Windows
    assert resolve_and_check("", "", "ARM64") is False
    assert resolve_and_check("", "ARM64", "x86") is False
    # Explicit FREEFALL_ARCH test override takes precedence
    assert resolve_and_check("AMD64", "ARM64", "x86") is True
    assert resolve_and_check("ARM64", "AMD64", "AMD64") is False


# --- Live PowerShell execution tests (run on Windows CI / hosts with pwsh) ---


def _normalize_ps_output(text: str) -> str:
    """Strip ANSI escape codes and PowerShell 7 error-view line-wrap prefixes."""
    no_ansi = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", text)
    unwrapped = re.sub(r"\r?\n\s*\|\s*", " ", no_ansi)
    return re.sub(r"\s+", " ", unwrapped)


def _run_ps1(
    tmp_path: Path,
    ps_args: list[str],
    *,
    env_extra: dict[str, str] | None = None,
    mock_msiexec: bool = False,
) -> subprocess.CompletedProcess:
    pwsh = shutil.which("pwsh") or "powershell.exe"
    tmp_dir = tmp_path / "worktmp"
    tmp_dir.mkdir(exist_ok=True)
    marker = tmp_path / "msiexec_called.txt"

    # Disable ANSI color and apply env_extra inside PowerShell as well so Windows
    # pwsh cannot overwrite PROCESSOR_ARCHITECTURE back to the host arch at startup.
    env_setup = [
        "$ErrorActionPreference = 'Stop'",
        "if (Get-Variable -Name PSStyle -ErrorAction SilentlyContinue) { $PSStyle.OutputRendering = 'PlainText' }",
    ]
    for key, val in (env_extra or {}).items():
        if val:
            safe_val = val.replace("'", "''")
            env_setup.append(f"$env:{key} = '{safe_val}'")
        else:
            env_setup.append(f"Remove-Item Env:{key} -ErrorAction SilentlyContinue")

    arg_tokens = " ".join(ps_args)
    if mock_msiexec:
        env_setup.append(
            f"function Start-Process {{ param([string]$FilePath, [string[]]$ArgumentList, [switch]$Wait, [switch]$PassThru) "
            f"[IO.File]::WriteAllText('{marker}', $FilePath + ' ' + ($ArgumentList -join ' ')); "
            f"return [pscustomobject]@{{ ExitCode = 0 }} }}"
        )
    env_setup.append(f"& '{SCRIPT}' {arg_tokens}")
    wrapper = "\n".join(env_setup) + "\n"

    env = {
        **os.environ,
        "NO_COLOR": "1",
        "FREEFALL_ARCH": "AMD64",
        "FREEFALL_INSTALL_TMP": str(tmp_dir),
        **(env_extra or {}),
    }
    return subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-Command", wrapper],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
def test_ps1_dry_run_verifies_good_hash_without_launching_msiexec(tmp_path):
    release = tmp_path / "release"
    release.mkdir()
    msi = release / MSI_NAME
    msi.write_bytes(b"fake-msi-payload-good")
    digest = _sha256(msi.read_bytes())
    (release / SUMS_NAME).write_text(f"{digest.upper()} *{MSI_NAME}\n", encoding="utf-8")

    r = _run_ps1(tmp_path, ["-DryRun", "-ReleaseUrl", f"'{release.as_uri()}'"], mock_msiexec=True)
    assert r.returncode == 0, r.stdout + r.stderr
    assert f"Checksum OK ({MSI_NAME})" in r.stdout
    assert "Dry run:" in r.stdout
    assert not (tmp_path / "msiexec_called.txt").exists()
    assert list((tmp_path / "worktmp").iterdir()) == []


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
def test_ps1_launches_msiexec_only_after_matching_hash(tmp_path):
    release = tmp_path / "release"
    release.mkdir()
    msi = release / MSI_NAME
    msi.write_bytes(b"fake-msi-payload-install")
    digest = _sha256(msi.read_bytes())
    (release / SUMS_NAME).write_text(f"{digest}  {MSI_NAME}\n", encoding="utf-8")

    r = _run_ps1(tmp_path, ["-Quiet", "-ReleaseUrl", f"'{release.as_uri()}'"], mock_msiexec=True)
    assert r.returncode == 0, r.stdout + r.stderr
    called = (tmp_path / "msiexec_called.txt").read_text(encoding="utf-8")
    assert called.startswith("msiexec.exe /i ") and "/qn" in called
    assert list((tmp_path / "worktmp").iterdir()) == []


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
@pytest.mark.parametrize("case", ["mismatch", "missing", "malformed"])
def test_ps1_refuses_bad_or_missing_hash_and_never_runs_msiexec(tmp_path, case):
    release = tmp_path / "release"
    release.mkdir()
    msi = release / MSI_NAME
    msi.write_bytes(b"fake-msi-payload")
    good = _sha256(msi.read_bytes())
    if case == "mismatch":
        bad = ("0" if good[0] != "0" else "1") + good[1:]
        (release / SUMS_NAME).write_text(f"{bad}  {MSI_NAME}\n", encoding="utf-8")
        want_err = "checksum mismatch"
    elif case == "missing":
        (release / SUMS_NAME).write_text(f"{good}  Freefall-macOS.dmg\n", encoding="utf-8")
        want_err = "not listed in SHA256SUMS"
    else:
        (release / SUMS_NAME).write_text(f"{good[:40]}  {MSI_NAME}\n", encoding="utf-8")
        want_err = "malformed line"

    r = _run_ps1(tmp_path, ["-ReleaseUrl", f"'{release.as_uri()}'"], mock_msiexec=True)
    assert r.returncode != 0
    combined = _normalize_ps_output(r.stdout + r.stderr)
    assert want_err in combined and "nothing was installed" in combined
    assert not (tmp_path / "msiexec_called.txt").exists()
    assert list((tmp_path / "worktmp").iterdir()) == []


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
def test_ps1_allows_wow64_32bit_powershell_on_x64_windows(tmp_path):
    """Under 32-bit PowerShell (WOW64) on x64 Windows, PROCESSOR_ARCHITECTURE is
    x86 while PROCESSOR_ARCHITEW6432 is AMD64; install.ps1 must allow it."""
    release = tmp_path / "release"
    release.mkdir()
    msi = release / MSI_NAME
    msi.write_bytes(b"fake-msi-wow64")
    digest = _sha256(msi.read_bytes())
    (release / SUMS_NAME).write_text(f"{digest}  {MSI_NAME}\n", encoding="utf-8")

    r = _run_ps1(
        tmp_path,
        ["-DryRun", "-ReleaseUrl", f"'{release.as_uri()}'"],
        env_extra={"FREEFALL_ARCH": "", "PROCESSOR_ARCHITECTURE": "x86", "PROCESSOR_ARCHITEW6432": "AMD64"},
        mock_msiexec=True,
    )
    assert r.returncode == 0, r.stdout + r.stderr
    assert f"Checksum OK ({MSI_NAME})" in r.stdout


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
@pytest.mark.parametrize(
    ("env_extra", "expected_arch"),
    [
        ({"FREEFALL_ARCH": "", "PROCESSOR_ARCHITECTURE": "ARM64", "PROCESSOR_ARCHITEW6432": ""}, "ARM64"),
        ({"FREEFALL_ARCH": "", "PROCESSOR_ARCHITECTURE": "x86", "PROCESSOR_ARCHITEW6432": "ARM64"}, "ARM64"),
        ({"FREEFALL_ARCH": "", "PROCESSOR_ARCHITECTURE": "x86", "PROCESSOR_ARCHITEW6432": ""}, "x86"),
    ],
)
def test_ps1_refuses_arm64_and_32bit_architectures(tmp_path, env_extra, expected_arch):
    r = _run_ps1(
        tmp_path,
        ["-DryRun", "-ReleaseUrl", f"'{tmp_path.as_uri()}'"],
        env_extra=env_extra,
        mock_msiexec=True,
    )
    assert r.returncode != 0
    combined = _normalize_ps_output(r.stdout + r.stderr)
    assert "x64 (AMD64)" in combined and expected_arch in combined
    assert not (tmp_path / "msiexec_called.txt").exists()


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
@pytest.mark.parametrize(
    ("args", "want_err"),
    [
        (["-ReleaseUrl", "'http://example.com/releases'"], "refusing cleartext HTTP"),
        (["-Repo", "'../evil'"], "invalid -Repo"),
        (["-Version", "'bad-ver'"], "invalid -Version"),
    ],
)
def test_ps1_refuses_cleartext_http_and_invalid_inputs(tmp_path, args, want_err):
    r = _run_ps1(tmp_path, args, mock_msiexec=True)
    assert r.returncode != 0
    assert want_err in _normalize_ps_output(r.stdout + r.stderr)
    assert not (tmp_path / "msiexec_called.txt").exists()
