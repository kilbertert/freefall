"""~/.freefall holds the brain's control socket/endpoint, so it must stay private."""

import ntpath
import sys

import pytest

from freefall import _win32
from freefall.server import socket_path
from freefall.tasks import TaskStore

_WIN_UNSAFE_MASKS = {
    0o775: _win32.FILE_WRITE_DATA,
    0o777: _win32.FILE_ALL_ACCESS,
    0o757: _win32.FILE_APPEND_DATA | _win32.DELETE,
}


def mode(path):
    return path.stat().st_mode & 0o777


@pytest.fixture
def home(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    return tmp_path


def test_task_store_creates_a_private_data_dir(home):
    TaskStore(home / ".freefall" / "tasks.sqlite").close()
    if sys.platform == "win32":
        assert _win32.is_private_path(home / ".freefall")
    else:
        assert mode(home / ".freefall") == 0o700


def test_cli_then_brain_works_on_a_fresh_home(home):
    # Check Windows home resolution even on POSIX runners.
    assert ntpath.expanduser("~") == str(home)
    TaskStore(home / ".freefall" / "tasks.sqlite").close()
    endpoint = "control-8765.json" if sys.platform == "win32" else "control-8765.sock"
    assert socket_path(8765) == home / ".freefall" / endpoint


def test_acting_lock_and_app_notes_keep_data_dir_private_for_brain(home, monkeypatch):
    from freefall.app_notes import AppNotes
    from freefall.safety import acting as acting_mod

    monkeypatch.setattr(acting_mod, "lock_path", lambda: home / ".freefall" / acting_mod.FILE_NAME)
    with acting_mod.acting():
        pass
    if sys.platform == "win32":
        assert _win32.is_private_path(home / ".freefall")
    else:
        assert mode(home / ".freefall") == 0o700

    store = AppNotes(home / ".freefall" / "app-notes.json")
    store.add("Notepad", "keep it short")
    endpoint = "control-8765.json" if sys.platform == "win32" else "control-8765.sock"
    assert socket_path(8765) == home / ".freefall" / endpoint


def test_brain_tightens_a_dir_others_could_only_read(home):
    folder = home / ".freefall"
    if sys.platform == "win32":
        folder.mkdir()
        _win32.set_private_dacl(folder)
        _win32.grant_sid_access(folder, _win32.SID_EVERYONE, _win32.FILE_GENERIC_READ)
        assert not _win32.is_private_path(folder)
        socket_path(8765)
        assert _win32.is_private_path(folder)
        return
    folder.mkdir(mode=0o755)
    folder.chmod(0o755)
    socket_path(8765)
    assert mode(folder) == 0o700


@pytest.mark.parametrize("unsafe", [0o775, 0o777, 0o757])
def test_brain_still_refuses_a_dir_others_could_write(home, unsafe):
    folder = home / ".freefall"
    if sys.platform == "win32":
        folder.mkdir()
        _win32.set_private_dacl(folder)
        _win32.grant_sid_access(folder, _win32.SID_EVERYONE, _WIN_UNSAFE_MASKS[unsafe])
        try:
            with pytest.raises(PermissionError):
                socket_path(8765)
            status, why = _win32.inspect_private_path(folder)
            assert status == "shared" and "modify" in why
        finally:
            _win32.set_private_dacl(folder)
        return
    folder.mkdir()
    folder.chmod(unsafe)
    with pytest.raises(PermissionError):
        socket_path(8765)
    assert mode(folder) == unsafe
