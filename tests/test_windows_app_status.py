"""Windows 1:1 parity tests for `freefall.app_status` and `freefall doctor`."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from unittest.mock import AsyncMock

import pytest

from freefall import _win32, app_status, cli
from freefall.config import Config

NOW = 1_800_000_000.0  # 2027-01-15


def win_status(**over) -> dict:
    base = {
        "version": 1,
        "checked_at": "2027-01-15T07:57:00Z",
        "app_path": r"C:\Program Files\Freefall\bin\Freefall.exe",
        "screen_recording": True,
        "accessibility": True,
        "microphone": "allowed",
        "model_key": "saved",
        "provider": "OpenAI",
        "problems": [],
    }
    base.update(over)
    return base


def _as_windows(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(sys, "platform", "win32")


def test_windows_status_path_uses_localappdata_and_home_override(monkeypatch, tmp_path):
    _as_windows(monkeypatch)
    local = tmp_path / "LocalAppData"
    monkeypatch.setenv("LOCALAPPDATA", str(local))
    assert app_status.status_path() == local / "Freefall" / "readiness.json"
    # Explicit home argument isolates tests from host LOCALAPPDATA.
    custom = tmp_path / "custom-home"
    assert app_status.status_path(custom) == custom / "AppData/Local/Freefall/readiness.json"
    # Fallback when LOCALAPPDATA is unset.
    monkeypatch.delenv("LOCALAPPDATA", raising=False)
    monkeypatch.setattr(Path, "home", lambda: custom)
    assert app_status.status_path() == custom / "AppData/Local/Freefall/readiness.json"


def test_windows_installed_app_finds_program_files_and_localappdata(monkeypatch, tmp_path):
    _as_windows(monkeypatch)
    monkeypatch.setattr(
        app_status,
        "WIN_APP_PLACES",
        (Path("Freefall/bin/Freefall.exe"), Path("Freefall/bin/freefall-windows.exe")),
    )
    pf = tmp_path / "ProgramFiles"
    local = tmp_path / "LocalAppData"
    monkeypatch.setenv("ProgramFiles", str(pf))
    monkeypatch.setenv("LOCALAPPDATA", str(local))
    assert app_status.installed_app() is None

    # LocalAppData legacy binary name is found when ProgramFiles has none.
    local_legacy = local / "Programs/Freefall/bin/freefall-windows.exe"
    local_legacy.parent.mkdir(parents=True)
    local_legacy.write_bytes(b"MZ")
    assert app_status.installed_app() == local_legacy

    # LocalAppData Freefall.exe wins over freefall-windows.exe in same base.
    local_exe = local / "Programs/Freefall/bin/Freefall.exe"
    local_exe.write_bytes(b"MZ")
    assert app_status.installed_app() == local_exe

    # ProgramFiles install wins over per-user LocalAppData install.
    pf_exe = pf / "Freefall/bin/Freefall.exe"
    pf_exe.parent.mkdir(parents=True)
    pf_exe.write_bytes(b"MZ")
    assert app_status.installed_app() == pf_exe

    # Explicit home checks only home/AppData/Local/Programs (isolated from ProgramFiles).
    isolated_home = tmp_path / "isolated-home"
    assert app_status.installed_app(isolated_home) is None
    iso_exe = isolated_home / "AppData/Local/Programs/Freefall/bin/Freefall.exe"
    iso_exe.parent.mkdir(parents=True)
    iso_exe.write_bytes(b"MZ")
    assert app_status.installed_app(isolated_home) == iso_exe


def test_windows_report_no_app_and_installed_without_readiness(monkeypatch, tmp_path):
    _as_windows(monkeypatch)
    lines, fixes = app_status.report(None, None, now=NOW)
    assert fixes == []
    assert lines == ["Freefall for Windows: not found in Program Files or LocalAppData (CLI only)."]

    exe = tmp_path / "Freefall.exe"
    lines, fixes = app_status.report(None, exe, now=NOW)
    assert lines == [f"Freefall at {exe}: no check recorded yet."]
    assert len(fixes) == 1
    assert "Start menu" in fixes[0]
    assert "open -a Freefall" not in fixes[0]


def test_windows_report_all_ready_has_no_fixes_and_no_macos_wording(monkeypatch):
    _as_windows(monkeypatch)
    lines, fixes = app_status.report(win_status(), None, now=NOW)
    text = "\n".join(lines)
    assert fixes == []
    assert "Freefall's own readiness (recorded by the app 3 min ago," in lines[0]
    assert "Screen capture" in text and "Accessibility & input" in text
    assert "Microphone" in text and "Talk shortcut" in text
    assert "Freefall.app" not in text
    assert "System Settings" not in text


def test_windows_report_emits_windows_accurate_fixes(monkeypatch):
    _as_windows(monkeypatch)
    s = win_status(
        screen_recording=False,
        accessibility=False,
        microphone="denied",
        talk_shortcut_problem="Ctrl+Space is already used by another app.",
    )
    lines, fixes = app_status.report(s, None, now=NOW)
    joined_lines = "\n".join(lines)
    joined_fixes = "\n".join(fixes)
    assert "MISSING" in joined_lines and "DENIED" in joined_lines and "NOT WORKING" in joined_lines
    assert len(fixes) == 4
    assert "Windows.Graphics.Capture" in fixes[0] and "Session 0" in fixes[0]
    assert "UI Automation or input hooks" in fixes[1] and "administrator" in fixes[1]
    assert "Settings > Privacy & security > Microphone" in fixes[2] and "desktop app access" in fixes[2]
    assert "Freefall's talk shortcut does not work: Ctrl+Space" in fixes[3]
    assert "Freefall > Settings > Shortcuts" in fixes[3]
    # Zero macOS TCC / System Settings leaks.
    assert "System Settings" not in joined_fixes
    assert "Freefall.app" not in joined_fixes
    assert "Screen Recording is off" not in joined_fixes


def test_windows_report_mic_not_asked_is_not_a_fix(monkeypatch):
    _as_windows(monkeypatch)
    lines, fixes = app_status.report(win_status(microphone="not-asked"), None, now=NOW)
    assert fixes == []
    assert any("not asked yet" in line for line in lines)


def test_windows_check_reads_readiness_from_home(monkeypatch, tmp_path):
    _as_windows(monkeypatch)
    path = app_status.status_path(tmp_path)
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps(win_status(microphone="denied")), encoding="utf-8")
    lines, fixes, has_app = app_status.check(tmp_path, now=NOW)
    assert has_app is True
    assert "Freefall's own readiness" in lines[0]
    assert len(fixes) == 1 and "Settings > Privacy & security > Microphone" in fixes[0]


def test_windows_preserves_macos_bundle_fixtures(monkeypatch):
    _as_windows(monkeypatch)
    mac = win_status(app_path="/Applications/Freefall.app", screen_recording=False)
    lines, fixes = app_status.report(mac, None, now=NOW)
    assert "Freefall.app's own permissions" in lines[0]
    assert "System Settings > Privacy & Security" in fixes[0]


def test_windows_app_selection_reads_settings_and_credential_manager(monkeypatch, tmp_path):
    _as_windows(monkeypatch)
    monkeypatch.setenv("FREEFALL_KEYCHAIN_SERVICE", "ai.freefall.test")
    settings = tmp_path / "AppData/Local/Freefall/settings.json"
    # Missing settings file -> (None, None).
    assert cli.app_selection(settings_path=settings) == (None, None)

    settings.parent.mkdir(parents=True)
    seen_targets: list[str] = []

    def fake_cred(target: str) -> bool:
        seen_targets.append(target)
        return target.endswith(":OPENROUTER_API_KEY")

    settings.write_text(json.dumps({"provider": "OpenRouter"}), encoding="utf-8")
    assert cli.app_selection(settings_path=settings, credential_check=fake_cred) == ("OpenRouter", True)
    assert seen_targets == ["ai.freefall.test:OPENROUTER_API_KEY"]

    settings.write_text(json.dumps({"provider": "OpenAI"}), encoding="utf-8")
    assert cli.app_selection(settings_path=settings, credential_check=fake_cred) == ("OpenAI", False)
    assert seen_targets[-1] == "ai.freefall.test:OPENAI_API_KEY"

    # Keyless providers never touch Credential Manager.
    for keyless in ("Demo", "Local", "ChatGPT plan"):
        settings.write_text(json.dumps({"provider": keyless}), encoding="utf-8")
        before = len(seen_targets)
        assert cli.app_selection(settings_path=settings, credential_check=fake_cred) == (keyless, None)
        assert len(seen_targets) == before

    # Invalid JSON -> (None, None).
    settings.write_text("{bad", encoding="utf-8")
    assert cli.app_selection(settings_path=settings, credential_check=fake_cred) == (None, None)


def test_windows_selected_key_report_and_all_good_line(monkeypatch):
    _as_windows(monkeypatch)
    monkeypatch.setenv("OPENROUTER_API_KEY", "sk-or-test-value-never-printed")
    cfg = Config(provider="openrouter:x/y")

    lines = cli.selected_key_report(cfg, "OpenRouter", True, windows=True)
    assert "Windows Credential Manager" in lines[1]
    assert "Freefall uses OpenRouter" in lines[1]
    assert "Freefall.app" not in lines[1]
    assert "sk-or-test-value" not in "\n".join(lines)

    missing = cli.selected_key_report(cfg, "OpenRouter", False, windows=True)
    assert "FAIL: Freefall uses OpenRouter" in missing[1]
    assert "Freefall > Settings > Models" in missing[1]

    unknown = cli.selected_key_report(cfg, "OpenRouter", None, windows=True)
    assert "could not check Windows Credential Manager" in unknown[1]

    demo = cli.selected_key_report(Config(provider="fake:demo"), "Demo", None, windows=True)
    assert demo[1] == "Freefall uses Demo, which needs no key."

    assert "system tray icon" in cli.all_good_line(True, False)
    assert "Freefall.app" not in cli.all_good_line(True, True)
    assert cli.all_good_line(True, True).endswith(cli.CLI_TRY)

    mic_fixes = cli.terminal_permission_fixes([("Microphone", "DENIED", "--voice")], "Windows Terminal")
    assert len(mic_fixes) == 1
    assert "Settings > Privacy & security > Microphone" in mic_fixes[0]
    assert "System Settings" not in mic_fixes[0]

    # _model_fixes uses "Freefall" (not "Freefall.app") when terminal and app providers differ on Windows.
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    monkeypatch.delenv("CLAUDE_API_KEY", raising=False)
    fixes = cli.doctor_fixes(
        [],
        {"openrouter"},
        set(),
        Config(provider="anthropic:claude-haiku-5-5"),
        host_app="Windows Terminal",
        app=("OpenRouter", True),
        app_installed=True,
    )
    assert len(fixes) == 1
    assert "Freefall uses OpenRouter." in fixes[0]
    assert "Freefall.app" not in fixes[0]


def test_windows_doctor_end_to_end(monkeypatch, capsys, tmp_path):
    _as_windows(monkeypatch)
    monkeypatch.setenv("OPENROUTER_API_KEY", "x")
    monkeypatch.setenv("OPENAI_API_KEY", "x")

    # Write Windows readiness.json and settings.json in isolated tmp_path.
    readiness = app_status.status_path(tmp_path)
    readiness.parent.mkdir(parents=True)
    readiness.write_text(json.dumps(win_status(microphone="denied")), encoding="utf-8")

    settings = tmp_path / "AppData/Local/Freefall/settings.json"
    settings.write_text(json.dumps({"provider": "OpenAI"}), encoding="utf-8")

    real_check = app_status.check
    monkeypatch.setattr(app_status, "check", lambda: real_check(tmp_path, now=NOW))
    monkeypatch.setattr(cli, "app_settings_path", lambda home=None: settings)
    monkeypatch.setattr(_win32, "credential_exists", lambda target: target.endswith(":OPENAI_API_KEY"))
    monkeypatch.setattr(_win32, "inspect_private_path", lambda folder: ("private", "owner-only Windows ACL"))
    monkeypatch.setattr(cli, "_config_from_args", lambda args: Config(data_dir=str(tmp_path / "data")))
    monkeypatch.setattr(
        cli,
        "_perm_checks",
        lambda: [
            ("Screen capture", "ok", "capture (no permission prompt on Windows)"),
            ("Input injection", "limited", "--live (elevated targets need running as administrator)"),
            ("Microphone", "ok", "--voice"),
        ],
    )
    monkeypatch.setattr(cli, "_local_servers", AsyncMock(return_value=[]))
    monkeypatch.setattr(cli, "_port_open", lambda *args: False)
    monkeypatch.setattr(cli, "_host_app", lambda: "Windows Terminal")
    monkeypatch.setattr(cli, "agent_accounts_check", lambda: ["ChatGPT (codex): not found"])
    for fn in ("pointer_check", "voice_check", "chatgpt_plan_check"):
        monkeypatch.setattr(cli, fn, lambda cfg: ("ok", None))
    from freefall.capture import displays

    monkeypatch.setattr(displays, "list_displays", lambda: [])
    monkeypatch.setattr(displays, "cursor_position", lambda: (0, 0))

    assert cli.main(["doctor"]) == 0
    out = capsys.readouterr().out
    flat = " ".join(out.split())
    assert "Freefall's own readiness (recorded by the app 3 min ago," in flat
    assert "Windows Credential Manager" in flat
    assert "Freefall starts one by itself; by hand: freefall serve" in flat
    assert "Agent CLIs signed in on this Windows PC" in flat
    assert "Settings > Privacy & security > Microphone" in flat
    assert "System Settings" not in flat
    assert "Freefall.app" not in flat
