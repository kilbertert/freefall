"""What the Freefall desktop app itself is missing, for `freefall doctor`.

`freefall doctor` runs in a terminal, which has its own permissions and
context. The desktop app records its own grants and readiness checks in
`readiness.json` (on macOS: `~/Library/Application Support/Freefall/readiness.json`;
on Windows: `%LOCALAPPDATA%\\Freefall\\readiness.json`; no keys, no request text).
This module reads that file and words the fixes for the app, not for the terminal.
"""

from __future__ import annotations

import json
import os
import sys
import time
from datetime import datetime
from pathlib import Path

STATUS_FILE = Path("Library/Application Support/Freefall/readiness.json")
APP_PLACES = (Path("/Applications/Freefall.app"), Path("Applications/Freefall.app"))
SETTINGS = "System Settings > Privacy & Security"

WIN_STATUS_FILE = Path("AppData/Local/Freefall/readiness.json")
WIN_APP_PLACES: tuple[Path, ...] = (
    Path("Freefall/bin/Freefall.exe"),
    Path("Freefall/bin/freefall-windows.exe"),
)
WIN_SETTINGS = "Settings > Privacy & security"


def status_path(home: Path | None = None) -> Path:
    if sys.platform == "win32":
        if home is not None:
            return home / WIN_STATUS_FILE
        local = os.environ.get("LOCALAPPDATA")
        if local:
            return Path(local) / "Freefall" / "readiness.json"
        return Path.home() / WIN_STATUS_FILE
    return (home or Path.home()) / STATUS_FILE


def _win_app_candidates(home: Path | None = None) -> list[Path]:
    bases: list[Path] = []
    if home is None:
        pf = os.environ.get("ProgramFiles") or os.environ.get("PROGRAMFILES")
        if pf:
            bases.append(Path(pf))
        local = os.environ.get("LOCALAPPDATA")
        bases.append((Path(local) if local else Path.home() / "AppData/Local") / "Programs")
    else:
        bases.append(home / "AppData/Local/Programs")

    out: list[Path] = []
    for place in WIN_APP_PLACES:
        if place.is_absolute():
            out.append(place)
    for base in bases:
        for place in WIN_APP_PLACES:
            if not place.is_absolute():
                out.append(base / place)
    return out


def installed_app(home: Path | None = None) -> Path | None:
    """Installed Freefall desktop app (Freefall.app on macOS, Freefall.exe on Windows), else None."""
    if sys.platform == "win32":
        for path in _win_app_candidates(home):
            if path.is_file():
                return path
        # Preserve macOS .app fixture detection when cross-platform tests pass a synthetic .app folder.
        base_home = home or Path.home()
        for place in APP_PLACES:
            path = place if place.is_absolute() else base_home / place
            if path.is_dir():
                return path
        return None
    home = home or Path.home()
    for place in APP_PLACES:
        path = place if place.is_absolute() else home / place
        if path.is_dir():
            return path
    return None


def read_status(path: Path) -> dict | None:
    """The app's last check, or None when missing or not readable as one."""
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict) or data.get("version") != 1:
        return None
    needed = {"checked_at": str, "screen_recording": bool, "accessibility": bool, "microphone": str}
    if any(not isinstance(data.get(k), t) for k, t in needed.items()):
        return None
    return data


def _age(checked_at: str, now: float) -> str:
    try:
        then = datetime.fromisoformat(checked_at.replace("Z", "+00:00")).timestamp()
    except ValueError:
        return "at an unknown time"
    s = max(0, int(now - then))
    if s < 90:
        return "just now"
    if s < 90 * 60:
        return f"{round(s / 60)} min ago"
    if s < 36 * 3600:
        return f"{round(s / 3600)} h ago"
    return f"{round(s / 86400)} days ago"


MIC_WORDS = {
    "allowed": "ok",
    "not-asked": "not asked yet (asked when you first hold the talk key)",
    "denied": "DENIED",
    "restricted": "restricted",
}


def _use_windows_wording(status: dict | None, app: Path | None) -> bool:
    if sys.platform != "win32":
        return False
    if status is not None and str(status.get("app_path") or "").endswith(".app"):
        return False
    if status is None and app is not None and app.suffix == ".app":
        return False
    return True


def _report_windows(status: dict | None, app: Path | None, now: float) -> tuple[list[str], list[str]]:
    if status is None:
        if app is None:
            return ["Freefall for Windows: not found in Program Files or LocalAppData (CLI only)."], []
        return [f"Freefall at {app}: no check recorded yet."], [
            "Open Freefall from the Start menu once so it records its own readiness, then run freefall doctor again."
        ]
    where = status.get("app_path") or (str(app) if app else "Freefall.exe")
    lines = [f"Freefall's own readiness (recorded by the app {_age(status['checked_at'], now)}, {where}):"]
    lines.append(f"  {'Screen capture':<22} {'ok' if status['screen_recording'] else 'MISSING'}")
    lines.append(f"  {'Accessibility & input':<22} {'ok' if status['accessibility'] else 'MISSING'}")
    lines.append(f"  {'Microphone':<22} {MIC_WORDS.get(status['microphone'], status['microphone'])}")
    talk = status.get("talk_shortcut_problem")
    lines.append(f"  {'Talk shortcut':<22} {'ok' if not talk else 'NOT WORKING: ' + str(talk)}")

    fixes = []
    if not status["screen_recording"]:
        fixes.append(
            "Freefall cannot capture the screen (Windows.Graphics.Capture unavailable or blocked). "
            "Make sure you are in an interactive Windows desktop session (not Session 0) and "
            "graphics drivers are up to date."
        )
    if not status["accessibility"]:
        fixes.append(
            "Freefall cannot inspect or control other apps (UI Automation or input hooks unavailable). "
            "Restart Freefall; to control elevated (Administrator) apps, run Freefall as administrator."
        )
    if status["microphone"] == "denied":
        fixes.append(
            f"Freefall cannot hear you: microphone access is off in Windows. Open {WIN_SETTINGS} > Microphone "
            "and enable desktop app access, or type your request instead."
        )
    if talk:
        fixes.append(f"Freefall's talk shortcut does not work: {talk} Pick another in Freefall > Settings > Shortcuts.")
    return lines, fixes


def report(status: dict | None, app: Path | None, now: float | None = None) -> tuple[list[str], list[str]]:
    """(lines to print, fixes) for the Freefall desktop app's own permissions/readiness."""
    now = time.time() if now is None else now
    if _use_windows_wording(status, app):
        return _report_windows(status, app, now)
    if status is None:
        if app is None:
            return ["Freefall.app: not found in /Applications or ~/Applications (CLI only)."], []
        return [f"Freefall.app at {app}: no check recorded yet."], [
            "Open Freefall.app once (open -a Freefall) so it records its own permissions, then run freefall doctor again. "
            "The permissions listed at the top belong to this terminal, not to Freefall.app."
        ]
    where = status.get("app_path") or (str(app) if app else "Freefall.app")
    lines = [f"Freefall.app's own permissions (recorded by the app {_age(status['checked_at'], now)}, {where}):"]
    lines.append(f"  {'Screen Recording':<17} {'ok' if status['screen_recording'] else 'MISSING'}")
    lines.append(f"  {'Accessibility':<17} {'ok' if status['accessibility'] else 'MISSING'}")
    lines.append(f"  {'Microphone':<17} {MIC_WORDS.get(status['microphone'], status['microphone'])}")
    talk = status.get("talk_shortcut_problem")
    lines.append(f"  {'Talk shortcut':<17} {'ok' if not talk else 'NOT WORKING: ' + str(talk)}")

    fixes = []
    tail = "turn on Freefall (not this terminal), then quit and reopen Freefall."
    if not status["screen_recording"]:
        fixes.append(
            "Freefall.app cannot see the screen: Screen Recording is off for Freefall. Open "
            f"{SETTINGS} > Screen & System Audio Recording, {tail}"
        )
    if not status["accessibility"]:
        fixes.append(
            "Freefall.app cannot read or use other apps, so no screen is sent and nothing is clicked or typed: "
            f"Accessibility is off for Freefall. Open {SETTINGS} > Accessibility (on macOS 27.3 and later: System & "
            f"App Protection Override), {tail} Already on? Remove Freefall with - and add this copy with +."
        )
    if status["microphone"] == "denied":
        fixes.append(
            f"Freefall.app cannot hear you: the microphone is off for Freefall. Open {SETTINGS} > Microphone and "
            "turn on Freefall, or type your request instead."
        )
    if talk:
        fixes.append(
            f"Freefall.app's talk shortcut does not work: {talk} Pick another in Freefall > Settings > Shortcuts."
        )
    return lines, fixes


def check(home: Path | None = None, now: float | None = None) -> tuple[list[str], list[str], bool]:
    """(lines, fixes, the app is installed or has recorded a check)."""
    app = installed_app(home)
    status = read_status(status_path(home))
    lines, fixes = report(status, app, now)
    return lines, fixes, app is not None or status is not None
