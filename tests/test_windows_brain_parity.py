"""Simulated-Windows unit tests covering all fixed Windows brain parity paths.

Runs on every platform (Linux, macOS, Windows) so Win32 ACL policy, Codex CLI
lockdown, config home expansion, data-dir/run-log privacy enforcement, and
on-device speech Handy cache/locale detection are always exercised in CI.
"""

from __future__ import annotations

import asyncio
import importlib.util
import locale
import os
import signal
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from freefall import _win32, accounts, config, datadir
from freefall.audio import local_speech
from freefall.clock import SessionClock
from freefall.providers import chatgpt
from freefall.server import socket_path
from freefall.tasks import TaskStore
from freefall.telemetry import Telemetry

USER_SID = "S-1-5-21-1000-2000-3000-1001"
OTHER_SID = "S-1-5-21-1000-2000-3000-1002"


def _ace(sid: str, mask: int, ace_type: int = _win32.ACCESS_ALLOWED_ACE_TYPE, flags: int = 0) -> _win32.AceEntry:
    return _win32.AceEntry(ace_type=ace_type, flags=flags, mask=mask, sid=sid)


def _private_acl(owner: str = USER_SID) -> _win32.PathAcl:
    return _win32.PathAcl(
        owner_sid=owner,
        dacl_present=True,
        aces=(
            _ace(USER_SID, _win32.FILE_ALL_ACCESS),
            _ace(_win32.SID_SYSTEM, _win32.FILE_ALL_ACCESS),
            _ace(_win32.SID_ADMINISTRATORS, _win32.FILE_ALL_ACCESS),
        ),
    )


def _program_files_acl() -> _win32.PathAcl:
    return _win32.PathAcl(
        owner_sid=_win32.SID_TRUSTED_INSTALLER,
        dacl_present=True,
        aces=(
            _ace(_win32.SID_TRUSTED_INSTALLER, _win32.FILE_ALL_ACCESS),
            _ace(_win32.SID_SYSTEM, _win32.FILE_ALL_ACCESS),
            _ace(_win32.SID_ADMINISTRATORS, _win32.FILE_ALL_ACCESS),
            _ace(_win32.SID_USERS, _win32.FILE_GENERIC_READ | _win32.FILE_EXECUTE),
            _ace(_win32.SID_CREATOR_OWNER, _win32.GENERIC_ALL, flags=_win32.INHERIT_ONLY_ACE),
            _ace(_win32.SID_AUTHENTICATED_USERS, _win32.GENERIC_WRITE, flags=_win32.INHERIT_ONLY_ACE),
        ),
    )


def _read_shared_acl() -> _win32.PathAcl:
    base = _private_acl()
    return _win32.PathAcl(
        owner_sid=base.owner_sid,
        dacl_present=True,
        aces=base.aces + (_ace(_win32.SID_EVERYONE, _win32.FILE_GENERIC_READ),),
    )


def _write_shared_acl(mask: int = _win32.FILE_WRITE_DATA, sid: str = _win32.SID_EVERYONE) -> _win32.PathAcl:
    base = _private_acl()
    return _win32.PathAcl(
        owner_sid=base.owner_sid,
        dacl_present=True,
        aces=base.aces + (_ace(sid, mask),),
    )


# ------------------------------------------------------------------ Zero-skip guard
def test_windows_known_failures_is_empty():
    conftest_path = Path(__file__).with_name("conftest.py")
    spec = importlib.util.spec_from_file_location("_test_conftest_check", conftest_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    assert mod.WINDOWS_KNOWN_FAILURES == {}


# ------------------------------------------------------------------ Win32 ACL policy
def test_evaluate_acl_owner_only_and_program_files():
    assert _win32.evaluate_acl(_private_acl(), USER_SID, allow_trusted_installer=False) == (True, False, False)
    assert _win32.evaluate_acl(_private_acl(_win32.SID_ADMINISTRATORS), USER_SID, allow_trusted_installer=False) == (
        True,
        False,
        False,
    )
    # Program Files: TrustedInstaller + Users read-only is safe for executables, NOT private for user data.
    assert _win32.evaluate_acl(_program_files_acl(), USER_SID, allow_trusted_installer=True) == (True, False, True)
    assert _win32.evaluate_acl(_program_files_acl(), USER_SID, allow_trusted_installer=False) == (False, True, True)


def test_evaluate_acl_fails_closed_on_null_dacl_unknown_ace_and_foreign_owner():
    # NULL DACL = Everyone full access -> must fail closed.
    null_dacl = _win32.PathAcl(owner_sid=USER_SID, dacl_present=False, aces=())
    assert _win32.evaluate_acl(null_dacl, USER_SID, allow_trusted_installer=True) == (True, True, True)

    # Unrecognized ACE type -> must fail closed.
    weird = _win32.PathAcl(owner_sid=USER_SID, dacl_present=True, aces=(_ace(USER_SID, 0, ace_type=0x09),))
    assert _win32.evaluate_acl(weird, USER_SID, allow_trusted_installer=True) == (True, True, True)

    # Foreign owner -> owner_ok=False.
    foreign = _private_acl(owner=OTHER_SID)
    assert _win32.evaluate_acl(foreign, USER_SID, allow_trusted_installer=True) == (False, False, False)

    # Non-inherit-only CREATOR OWNER write -> treated as untrusted write.
    bad_co = _win32.PathAcl(
        owner_sid=USER_SID,
        dacl_present=True,
        aces=(_ace(_win32.SID_CREATOR_OWNER, _win32.FILE_WRITE_DATA, flags=0),),
    )
    assert _win32.evaluate_acl(bad_co, USER_SID, allow_trusted_installer=True) == (True, True, False)


@pytest.mark.parametrize(
    "mask",
    [
        _win32.FILE_WRITE_DATA,
        _win32.FILE_APPEND_DATA,
        _win32.FILE_DELETE_CHILD,
        _win32.DELETE,
        _win32.WRITE_DAC,
        _win32.WRITE_OWNER,
        _win32.GENERIC_WRITE,
        _win32.GENERIC_ALL,
    ],
)
def test_evaluate_acl_catches_every_write_bit_and_respects_preceding_deny(mask):
    acl = _write_shared_acl(mask=mask, sid=_win32.SID_USERS)
    owner_ok, others_write, _ = _win32.evaluate_acl(acl, USER_SID, allow_trusted_installer=True)
    assert owner_ok and others_write

    # An explicit DENY before ALLOW for the same SID cancels that mask.
    denied_first = _win32.PathAcl(
        owner_sid=USER_SID,
        dacl_present=True,
        aces=(
            _ace(_win32.SID_USERS, mask, ace_type=_win32.ACCESS_DENIED_ACE_TYPE),
            _ace(_win32.SID_USERS, mask, ace_type=_win32.ACCESS_ALLOWED_ACE_TYPE),
        ),
    )
    assert _win32.evaluate_acl(denied_first, USER_SID, allow_trusted_installer=True) == (True, False, False)


# ------------------------------------------------------------------ Simulated win32 privacy & stores
def test_windows_datadir_privacy_and_ensure_private_dir(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(_win32, "current_user_sid", lambda: USER_SID)

    folder = tmp_path / "data"
    folder.mkdir()
    acls: dict[Path, _win32.PathAcl] = {folder: _private_acl()}
    tightened: list[Path] = []

    monkeypatch.setattr(_win32, "read_path_acl", lambda p: acls[Path(p)])
    monkeypatch.setattr(
        _win32, "set_private_dacl", lambda p: (tightened.append(Path(p)), acls.__setitem__(Path(p), _private_acl()))
    )

    assert datadir._privacy(folder) == ("private", "owner-only Windows ACL")
    _win32.ensure_private_dir(folder, tighten_readonly=True)
    assert tightened == []

    # Read-only sharing: datadir reports shared; ensure_private_dir tightens when allowed and refuses when not.
    acls[folder] = _read_shared_acl()
    status, why = datadir._privacy(folder)
    assert status == "shared" and "read" in why
    with pytest.raises(PermissionError):
        _win32.ensure_private_dir(folder, tighten_readonly=False)
    _win32.ensure_private_dir(folder, tighten_readonly=True)
    assert tightened == [folder]
    assert datadir._privacy(folder) == ("private", "owner-only Windows ACL")

    # World-writable: datadir reports modify; ensure_private_dir refuses WITHOUT tightening.
    acls[folder] = _write_shared_acl()
    status, why = datadir._privacy(folder)
    assert status == "shared" and "modify" in why
    tightened.clear()
    with pytest.raises(PermissionError):
        _win32.ensure_private_dir(folder, tighten_readonly=True)
    assert tightened == []

    # Foreign owner: datadir reports another account; ensure_private_dir refuses.
    acls[folder] = _private_acl(owner=OTHER_SID)
    status, why = datadir._privacy(folder)
    assert status == "shared" and "another account" in why
    with pytest.raises(PermissionError):
        _win32.ensure_private_dir(folder, tighten_readonly=True)

    # ACL lookup failure fails closed (never silently reports private!).
    monkeypatch.setattr(_win32, "read_path_acl", lambda p: (_ for _ in ()).throw(OSError("access denied")))
    status, why = datadir._privacy(folder)
    assert status == "shared" and "could not verify" in why
    assert _win32.is_safe_owner(folder) is False
    with pytest.raises(PermissionError):
        _win32.ensure_private_dir(folder, tighten_readonly=True)


def test_windows_task_store_socket_path_and_telemetry_apply_private_dacls(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    monkeypatch.setattr(_win32, "current_user_sid", lambda: USER_SID)

    acls: dict[Path, _win32.PathAcl] = {}
    protected: list[Path] = []

    def fake_set_private(p: Path) -> None:
        protected.append(Path(p))
        acls[Path(p)] = _private_acl()

    monkeypatch.setattr(_win32, "set_private_dacl", fake_set_private)
    monkeypatch.setattr(_win32, "read_path_acl", lambda p: acls[Path(p)])

    # TaskStore creates ~/.freefall with private DACL.
    TaskStore(tmp_path / ".freefall" / "tasks.sqlite").close()
    assert tmp_path / ".freefall" in protected

    # socket_path returns control-<port>.json and tightens a read-only folder.
    acls[tmp_path / ".freefall"] = _read_shared_acl()
    protected.clear()
    assert socket_path(8765) == tmp_path / ".freefall" / "control-8765.json"
    assert protected == [tmp_path / ".freefall"]

    # socket_path refuses a world-writable folder without mutating it.
    acls[tmp_path / ".freefall"] = _write_shared_acl()
    protected.clear()
    with pytest.raises(PermissionError):
        socket_path(8765)
    assert protected == []

    # Telemetry protects newly created runs_dir and every log file, leaving existing runs_dir alone.
    runs_dir = tmp_path / "runs"
    protected.clear()
    t1 = Telemetry(runs_dir, SessionClock(), session_id="20270115-080000-aaaaaa")
    t1.close()
    assert protected == [runs_dir, t1.path]

    protected.clear()
    t2 = Telemetry(runs_dir, SessionClock(), session_id="20270115-080001-bbbbbb")
    t2.close()
    assert protected == [t2.path]


# ------------------------------------------------------------------ Simulated win32 chatgpt & accounts
def test_windows_chatgpt_discovery_pathext_and_security(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(_win32, "win32_security_available", lambda: True)
    monkeypatch.setattr(_win32, "current_user_sid", lambda: USER_SID)
    for var in ("APPDATA", "LOCALAPPDATA", "ProgramFiles", "PROGRAMFILES", "ProgramFiles(x86)", "PROGRAMFILES(X86)"):
        monkeypatch.delenv(var, raising=False)

    unsafe_paths: set[Path] = set()

    def fake_read_acl(p: Path) -> _win32.PathAcl:
        return _write_shared_acl() if Path(p).resolve() in unsafe_paths else _program_files_acl()

    monkeypatch.setattr(_win32, "read_path_acl", fake_read_acl)

    home = tmp_path / "home"
    npm_dir = home / "AppData" / "Roaming" / "npm"
    npm_dir.mkdir(parents=True)
    # npm writes both an extensionless POSIX script and a .cmd wrapper: Windows must pick .cmd, never extensionless.
    posix_shim = npm_dir / "codex"
    posix_shim.write_text("#!/bin/sh\n", encoding="utf-8")
    cmd_shim = npm_dir / "codex.cmd"
    cmd_shim.write_text("@echo off\r\n", encoding="utf-8")
    ps1_shim = npm_dir / "codex.ps1"
    ps1_shim.write_text("# powershell\n", encoding="utf-8")

    assert chatgpt.trusted_executable(posix_shim) is None
    assert chatgpt.trusted_executable(ps1_shim) is None
    assert chatgpt.trusted_executable(cmd_shim) == str(cmd_shim)
    assert chatgpt.find_codex(None, env={"PATH": ""}, home=home) == str(cmd_shim)

    # PATHEXT order respected (.EXE over .CMD when both exist), while unsafe extensions (.VBS/.JS) are ignored.
    exe_bin = npm_dir / "codex.exe"
    exe_bin.write_bytes(b"MZ")
    assert chatgpt.find_codex(None, env={"PATH": "", "PATHEXT": ".VBS;.JS;.CMD;.EXE"}, home=home) == str(cmd_shim)
    assert chatgpt.find_codex(None, env={"PATH": "", "PATHEXT": ".EXE;.CMD"}, home=home) == str(exe_bin)

    # Unsafe ACL on file or parent folder refuses it.
    unsafe_paths.add(exe_bin.resolve())
    assert chatgpt.trusted_executable(exe_bin) is None
    unsafe_paths.clear()
    unsafe_paths.add(npm_dir.resolve())
    assert chatgpt.trusted_executable(cmd_shim) is None
    assert chatgpt.find_codex(None, env={"PATH": str(npm_dir)}, home=tmp_path / "nobody") is None
    unsafe_paths.clear()

    # Relative, drive-relative, UNC, empty, and CWD PATH entries are refused.
    work = tmp_path / "work"
    work.mkdir()
    (work / "codex.exe").write_bytes(b"MZ")
    monkeypatch.chdir(work)
    for bad in ("", ".", ".\\", "\\work", "C:work", r"\\server\share", str(work), f";{work};"):
        assert chatgpt._path_dirs({"PATH": bad}) == [], bad
    assert chatgpt.trusted_executable(r"\\server\share\codex.exe") is None
    assert chatgpt.trusted_executable(r"\\?\UNC\server\share\codex.exe") is None

    # Candidate dirs include Windows install roots from env vars.
    pf = tmp_path / "PF"
    appdata = tmp_path / "Roaming"
    local = tmp_path / "Local"
    monkeypatch.setenv("ProgramFiles", str(pf))
    monkeypatch.setenv("APPDATA", str(appdata))
    monkeypatch.setenv("LOCALAPPDATA", str(local))
    cands = chatgpt._candidate_dirs(home)
    assert str(appdata / "npm") in cands
    assert str(local / "Programs") in cands
    assert str(local / "Microsoft" / "WinGet" / "Links") in cands
    assert str(pf / "nodejs") in cands

    # accounts.find also resolves Windows .cmd/.exe for non-codex CLIs (claude, agy).
    claude_cmd = npm_dir / "claude.cmd"
    claude_cmd.write_text("@echo off\r\n", encoding="utf-8")
    claude_cli = next(c for c in accounts.CLIS if c.id == "claude")
    assert accounts.find(claude_cli, env={"PATH": ""}, home=home) == str(claude_cmd)


def test_windows_chatgpt_child_env_and_spawn_argv(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(_win32, "win32_security_available", lambda: True)
    monkeypatch.setattr(_win32, "is_safe_owner", lambda p: True)

    sysroot = tmp_path / "Windows"
    (sysroot / "System32").mkdir(parents=True)
    cmd_exe = sysroot / "System32" / "cmd.exe"
    cmd_exe.write_bytes(b"MZ")
    codex_dir = tmp_path / "npm"
    codex_dir.mkdir()
    codex_cmd = codex_dir / "codex.cmd"
    codex_cmd.write_text("@echo off\r\n", encoding="utf-8")
    codex_exe = codex_dir / "codex.exe"
    codex_exe.write_bytes(b"MZ")

    env_in = {
        "SYSTEMROOT": str(sysroot),
        "COMSPEC": str(cmd_exe),
        "USERPROFILE": str(tmp_path),
        "APPDATA": str(tmp_path / "Roaming"),
        "LOCALAPPDATA": str(tmp_path / "Local"),
        "PATHEXT": ".COM;.EXE;.BAT;.CMD",
        "OPENAI_API_KEY": "sk-must-never-leak",
        "OPENROUTER_API_KEY": "sk-or-must-never-leak",
        "FREEFALL_APP_KEYS": "OPENAI_API_KEY",
    }
    trimmed = chatgpt.child_env(str(codex_cmd), env=env_in, home=tmp_path)
    assert "SYSTEMROOT" in trimmed and "COMSPEC" in trimmed and "USERPROFILE" in trimmed and "PATHEXT" in trimmed
    assert not {"OPENAI_API_KEY", "OPENROUTER_API_KEY", "FREEFALL_APP_KEYS"} & set(trimmed)
    path_parts = trimmed["PATH"].split(";")
    assert str(codex_dir) in path_parts
    assert str(sysroot / "System32") in path_parts

    # .exe spawns directly; .cmd wraps in System32\cmd.exe /d /c call; metacharacters are refused.
    assert chatgpt._spawn_argv([str(codex_exe), "login", "status"], trimmed) == [str(codex_exe), "login", "status"]
    wrapped = chatgpt._spawn_argv([str(codex_cmd), "app-server", "-c", 'web_search="disabled"'], trimmed)
    assert wrapped[:4] == [str(cmd_exe), "/d", "/c", "call"]
    assert wrapped[4:] == [str(codex_cmd), "app-server", "-c", 'web_search="disabled"']

    for bad_arg in ("foo&calc", "foo|bar", "foo>out", "%APPDATA%", "a\nb"):
        with pytest.raises(OSError, match="unsafe"):
            chatgpt._spawn_argv([str(codex_cmd), bad_arg], trimmed)

    # A tampered/untrusted or missing SYSTEMROOT\System32\cmd.exe must be refused (fail closed).
    monkeypatch.setattr(_win32, "is_safe_owner", lambda p: Path(p).resolve() != cmd_exe.resolve())
    with pytest.raises(OSError, match="trusted Windows cmd.exe"):
        chatgpt._spawn_argv([str(codex_cmd), "login", "status"], trimmed)
    monkeypatch.setattr(_win32, "is_safe_owner", lambda p: True)
    with pytest.raises(OSError, match="trusted Windows cmd.exe"):
        chatgpt._spawn_argv([str(codex_cmd), "login", "status"], {"SYSTEMROOT": str(tmp_path / "missing-win")})

    # Without SYSTEMROOT/WINDIR, an untrusted or relative COMSPEC is refused (fail closed).
    monkeypatch.delenv("SYSTEMROOT", raising=False)
    monkeypatch.delenv("SystemRoot", raising=False)
    monkeypatch.delenv("COMSPEC", raising=False)
    with pytest.raises(OSError, match="trusted Windows cmd.exe"):
        chatgpt._spawn_argv([str(codex_cmd), "login", "status"], {"COMSPEC": "cmd.exe"})


def test_windows_symlink_extension_mismatch_and_batch_target(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(_win32, "win32_security_available", lambda: True)
    monkeypatch.setattr(_win32, "is_safe_owner", lambda p: True)

    sysroot = tmp_path / "Windows"
    (sysroot / "System32").mkdir(parents=True)
    cmd_exe = sysroot / "System32" / "cmd.exe"
    cmd_exe.write_bytes(b"MZ")

    real_exe = tmp_path / "real" / "codex.exe"
    real_exe.parent.mkdir()
    real_exe.write_bytes(b"MZ")
    real_cmd = tmp_path / "real" / "codex.cmd"
    real_cmd.write_text("@echo off\r\n", encoding="utf-8")
    real_js = tmp_path / "real" / "codex.js"
    real_js.write_text("console.log(1)\n", encoding="utf-8")

    # Non-executable link name pointing to .exe is refused; .exe link pointing to .js is refused.
    txt_link = tmp_path / "links" / "codex.txt"
    txt_link.parent.mkdir()
    txt_link.symlink_to(real_exe)
    assert chatgpt.trusted_executable(txt_link) is None

    js_link = tmp_path / "links" / "codex-js.exe"
    js_link.symlink_to(real_js)
    assert chatgpt.trusted_executable(js_link) is None

    # .exe symlink pointing to .cmd resolves to the .cmd target and still wraps through trusted cmd.exe.
    cmd_link = tmp_path / "links" / "codex-batch.exe"
    cmd_link.symlink_to(real_cmd)
    assert chatgpt.trusted_executable(cmd_link) == str(cmd_link)
    wrapped = chatgpt._spawn_argv([str(cmd_link), "login", "status"], {"SYSTEMROOT": str(sysroot)})
    assert wrapped == [str(cmd_exe), "/d", "/c", "call", str(real_cmd.resolve()), "login", "status"]


def test_windows_process_tree_termination_and_callers(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")

    sysroot = tmp_path / "Windows"
    (sysroot / "System32").mkdir(parents=True)
    taskkill = sysroot / "System32" / "taskkill.exe"
    taskkill.write_bytes(b"MZ")
    monkeypatch.setenv("SYSTEMROOT", str(sysroot))
    monkeypatch.setattr(_win32, "is_safe_owner", lambda p: True)

    # Trusted System32\taskkill.exe is invoked with /F /T /PID and CREATE_NO_WINDOW.
    calls: list[tuple[list[str], dict]] = []
    kills: list[tuple[int, int]] = []

    def fake_run(argv, **kwargs):
        calls.append((argv, kwargs))
        return SimpleNamespace(returncode=0)

    monkeypatch.setattr(subprocess, "run", fake_run)
    monkeypatch.setattr(os, "kill", lambda pid, sig: kills.append((pid, sig)))
    assert _win32.terminate_process_tree(4242) is True
    assert calls[0][0] == [str(taskkill), "/F", "/T", "/PID", "4242"]
    assert kills == []

    # Untrusted/writable taskkill.exe is refused and falls back to os.kill(pid, SIGTERM).
    calls.clear()
    monkeypatch.setattr(_win32, "is_safe_owner", lambda p: False)
    assert _win32.terminate_process_tree(4343) is True
    assert calls == []
    assert kills == [(4343, signal.SIGTERM)]

    # Wire check: accounts.run_status timeout, _kill_leftovers, and ProcessTransport.close all call terminate_process_tree.
    terminated: list[int] = []
    monkeypatch.setattr(_win32, "terminate_process_tree", lambda pid, **kw: (terminated.append(pid), True)[1])

    # 1. accounts.run_status timeout
    class _HangingPopen:
        pid = 5151
        returncode = None

        def __init__(self, *a, **kw):
            self._calls = 0

        def communicate(self, timeout=None):
            self._calls += 1
            if self._calls == 1:
                raise subprocess.TimeoutExpired("codex", timeout)
            return b"", None

        def kill(self):
            self.returncode = -9

    monkeypatch.setattr(subprocess, "Popen", _HangingPopen)
    assert accounts.run_status(["C:\\tools\\codex.exe", "login", "status"], {}, str(tmp_path), timeout=0.1) is None
    assert 5151 in terminated

    # 2. chatgpt._kill_leftovers
    monkeypatch.setattr(chatgpt, "_LIVE_PIDS", {6161})
    chatgpt._kill_leftovers()
    assert 6161 in terminated

    # 3. ProcessTransport.close when process ignores EOF and times out
    class _FakeStdin:
        def is_closing(self):
            return False

        def close(self):
            pass

    class _FakeProc:
        pid = 7171
        returncode = None
        stdin = _FakeStdin()

        def __init__(self):
            self._wait_calls = 0

        async def wait(self):
            self._wait_calls += 1
            if self._wait_calls == 1:
                raise TimeoutError
            self.returncode = 1
            return 1

    transport = chatgpt.ProcessTransport(["codex.exe"], env={})
    transport.proc = _FakeProc()
    asyncio.run(transport.close())
    assert 7171 in terminated


def test_windows_chatgpt_fails_closed_when_win32_security_unavailable(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(_win32, "win32_security_available", lambda: False)
    exe = tmp_path / "codex.exe"
    exe.write_bytes(b"MZ")
    assert chatgpt.ownership_issue() is not None
    assert chatgpt.trusted_executable(exe) is None
    assert chatgpt.find_codex(SimpleNamespace(codex_bin=str(exe)), env={}, home=tmp_path) is None


# ------------------------------------------------------------------ Config home expansion
def test_windows_config_expands_userprofile_and_home_fallback(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.delenv("FREEFALL_MAX_TURNS", raising=False)

    prof = tmp_path / "profile"
    prof.mkdir()
    (prof / "cfg.toml").write_text("max_turns = 17\n", encoding="utf-8")
    monkeypatch.setenv("USERPROFILE", str(prof))
    monkeypatch.setenv("HOME", str(tmp_path / "ignored-home"))
    assert config.load_config("~/cfg.toml").max_turns == 17
    assert config.load_config(r"~\cfg.toml").max_turns == 17

    # Fallback to HOME when USERPROFILE is unset.
    fallback = tmp_path / "fallback-home"
    fallback.mkdir()
    (fallback / "cfg.toml").write_text("max_turns = 23\n", encoding="utf-8")
    monkeypatch.delenv("USERPROFILE", raising=False)
    monkeypatch.setenv("HOME", str(fallback))
    assert config.load_config("~/cfg.toml").max_turns == 23


# ------------------------------------------------------------------ Local speech Windows parity
def test_windows_local_speech_handy_copies_and_locale(monkeypatch, tmp_path):
    monkeypatch.setattr(sys, "platform", "win32")
    roaming = tmp_path / "Roaming"
    local = tmp_path / "Local"
    monkeypatch.setenv("APPDATA", str(roaming))
    monkeypatch.setenv("LOCALAPPDATA", str(local))
    assert local_speech.other_copies() == [
        roaming / "com.pais.handy" / "models",
        local / "com.pais.handy" / "models",
    ]

    # Fallback under home when APPDATA/LOCALAPPDATA are unset.
    monkeypatch.delenv("APPDATA", raising=False)
    monkeypatch.delenv("LOCALAPPDATA", raising=False)
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    assert local_speech.other_copies() == [
        tmp_path / "AppData/Roaming/com.pais.handy/models",
        tmp_path / "AppData/Local/com.pais.handy/models",
    ]

    # Windows locale detection: GetUserDefaultLocaleName -> locale.getlocale() -> fallback.
    monkeypatch.delenv("FREEFALL_SPEECH_LANGUAGE", raising=False)
    monkeypatch.delenv("LANG", raising=False)
    monkeypatch.setattr(_win32, "user_locale_name", lambda: "de-DE")
    assert local_speech.language(("en", "de", "es", "fr")) == "de"

    monkeypatch.setattr(_win32, "user_locale_name", lambda: "")
    monkeypatch.setattr(locale, "getlocale", lambda: ("French_France", "1252"))
    assert local_speech.language(("en", "de", "es", "fr")) == "fr"

    monkeypatch.setenv("FREEFALL_SPEECH_LANGUAGE", "es-MX")
    assert local_speech.language(("en", "de", "es", "fr")) == "es"
