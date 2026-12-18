"""Small Win32 helpers shared by the Windows-only backends and security checks.

ctypes only: no new dependency, and nothing here calls Win32 DLLs on other
platforms except for pure-data constants and pure-Python ACL evaluation.
"""

from __future__ import annotations

import ctypes
import os
import signal
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any

# Marks our own injected events in dwExtraInfo so the input hook can tell
# agent input from real user input, like Quartz's kCGEventSourceUserData tag.
OUR_TAG = 0x05C7D1FE

_DPI_AWARE = False

# Well-known Windows SIDs used for ownership and DACL enforcement.
SID_EVERYONE = "S-1-1-0"
SID_CREATOR_OWNER = "S-1-3-0"
SID_AUTHENTICATED_USERS = "S-1-5-11"
SID_SYSTEM = "S-1-5-18"
SID_ADMINISTRATORS = "S-1-5-32-544"
SID_USERS = "S-1-5-32-545"
SID_TRUSTED_INSTALLER = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"

# Win32 security / ACL constants.
SE_FILE_OBJECT = 1
OWNER_SECURITY_INFORMATION = 0x00000001
DACL_SECURITY_INFORMATION = 0x00000004
PROTECTED_DACL_SECURITY_INFORMATION = 0x80000000

ACCESS_ALLOWED_ACE_TYPE = 0x00
ACCESS_DENIED_ACE_TYPE = 0x01

OBJECT_INHERIT_ACE = 0x01
CONTAINER_INHERIT_ACE = 0x02
INHERIT_ONLY_ACE = 0x08
SUB_CONTAINERS_AND_OBJECTS_INHERIT = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE

GRANT_ACCESS = 1
SET_ACCESS = 2
DENY_ACCESS = 3
TRUSTEE_IS_SID = 0
TRUSTEE_IS_UNKNOWN = 0

TOKEN_QUERY = 0x0008
TOKEN_USER = 1

CRED_TYPE_GENERIC = 1
ERROR_NOT_FOUND = 1168

# NTFS file and directory access rights.
FILE_READ_DATA = 0x0001
FILE_WRITE_DATA = 0x0002
FILE_APPEND_DATA = 0x0004
FILE_READ_EA = 0x0008
FILE_WRITE_EA = 0x0010
FILE_EXECUTE = 0x0020
FILE_DELETE_CHILD = 0x0040
FILE_READ_ATTRIBUTES = 0x0080
FILE_WRITE_ATTRIBUTES = 0x0100
DELETE = 0x00010000
READ_CONTROL = 0x00020000
WRITE_DAC = 0x00040000
WRITE_OWNER = 0x00080000
SYNCHRONIZE = 0x00100000
GENERIC_ALL = 0x10000000
GENERIC_EXECUTE = 0x20000000
GENERIC_WRITE = 0x40000000
GENERIC_READ = 0x80000000
FILE_ALL_ACCESS = 0x001F01FF
FILE_GENERIC_READ = READ_CONTROL | FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_READ_EA | SYNCHRONIZE

# Any right that lets a non-trusted principal replace, alter, delete, or take over a file/folder.
WRITE_ACCESS_MASK = (
    FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_DELETE_CHILD
    | FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_WRITE
    | GENERIC_ALL
)

# Any right that lets a non-trusted principal read contents, list a folder, or inspect metadata.
READ_ACCESS_MASK = (
    FILE_READ_DATA
    | FILE_READ_EA
    | FILE_READ_ATTRIBUTES
    | FILE_EXECUTE
    | READ_CONTROL
    | GENERIC_READ
    | GENERIC_EXECUTE
    | GENERIC_ALL
)


@dataclass(frozen=True)
class AceEntry:
    """One decoded ACE from a file or directory DACL."""

    ace_type: int
    flags: int
    mask: int
    sid: str


@dataclass(frozen=True)
class PathAcl:
    """Owner SID and DACL entries of a Windows filesystem path."""

    owner_sid: str
    dacl_present: bool  # False represents a NULL DACL (world full access).
    aces: tuple[AceEntry, ...]


def evaluate_acl(
    acl: PathAcl,
    current_sid: str,
    *,
    allow_trusted_installer: bool = False,
) -> tuple[bool, bool, bool]:
    """Evaluate a Windows ACL against the current user and privileged accounts.

    Returns ``(owner_ok, others_write, others_read)``.
    Fail-closed on NULL DACLs and unrecognized ACE types.
    """
    trusted = {current_sid, SID_SYSTEM, SID_ADMINISTRATORS}
    if allow_trusted_installer:
        trusted.add(SID_TRUSTED_INSTALLER)
    owner_ok = bool(current_sid) and acl.owner_sid in trusted
    if not acl.dacl_present:
        # In Windows security semantics, a NULL DACL grants Everyone full access.
        return owner_ok, True, True

    denied_by_sid: dict[str, int] = {}
    others_write = False
    others_read = False
    for ace in acl.aces:
        # In Windows NTFS semantics, INHERIT_ONLY_ACE applies only to future
        # children (which receive their own effective ACE), never to the object itself.
        if ace.flags & INHERIT_ONLY_ACE:
            continue
        if ace.ace_type == ACCESS_DENIED_ACE_TYPE:
            denied_by_sid[ace.sid] = denied_by_sid.get(ace.sid, 0) | ace.mask
        elif ace.ace_type == ACCESS_ALLOWED_ACE_TYPE:
            if ace.sid in trusted:
                continue
            effective = ace.mask & ~denied_by_sid.get(ace.sid, 0)
            if effective & WRITE_ACCESS_MASK:
                others_write = True
            if effective & READ_ACCESS_MASK:
                others_read = True
        else:
            # Unknown ACE type in a DACL: fail closed.
            others_write = True
            others_read = True
    return owner_ok, others_write, others_read


# ------------------------------------------------------------------ Win32 ctypes structures & loaders
class _SID_AND_ATTRIBUTES(ctypes.Structure):
    _fields_ = [("Sid", ctypes.c_void_p), ("Attributes", ctypes.c_uint32)]


class _TOKEN_USER(ctypes.Structure):
    _fields_ = [("User", _SID_AND_ATTRIBUTES)]


class _ACL(ctypes.Structure):
    _fields_ = [
        ("AclRevision", ctypes.c_ubyte),
        ("Sbz1", ctypes.c_ubyte),
        ("AclSize", ctypes.c_uint16),
        ("AceCount", ctypes.c_uint16),
        ("Sbz2", ctypes.c_uint16),
    ]


class _ACE_HEADER(ctypes.Structure):
    _fields_ = [
        ("AceType", ctypes.c_ubyte),
        ("AceFlags", ctypes.c_ubyte),
        ("AceSize", ctypes.c_uint16),
    ]


class _ACCESS_ACE(ctypes.Structure):
    _fields_ = [
        ("Header", _ACE_HEADER),
        ("Mask", ctypes.c_uint32),
        ("SidStart", ctypes.c_uint32),
    ]


class _TRUSTEE_W(ctypes.Structure):
    _fields_ = [
        ("pMultipleTrustee", ctypes.c_void_p),
        ("MultipleTrusteeOperation", ctypes.c_uint32),
        ("TrusteeForm", ctypes.c_uint32),
        ("TrusteeType", ctypes.c_uint32),
        ("ptstrName", ctypes.c_void_p),
    ]


class _EXPLICIT_ACCESS_W(ctypes.Structure):
    _fields_ = [
        ("grfAccessPermissions", ctypes.c_uint32),
        ("grfAccessMode", ctypes.c_uint32),
        ("grfInheritance", ctypes.c_uint32),
        ("Trustee", _TRUSTEE_W),
    ]


_DLLS: tuple[Any, Any] | None = None


def _security_dlls():
    """Return configured (kernel32, advapi32) WinDLL handles (Windows only)."""
    global _DLLS
    if _DLLS is not None:
        return _DLLS
    if sys.platform != "win32":
        raise OSError("Win32 security APIs are only available on Windows")

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.GetCurrentProcess.argtypes = []
    kernel32.GetCurrentProcess.restype = ctypes.c_void_p
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
    kernel32.CloseHandle.restype = ctypes.c_int
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p
    kernel32.GetUserDefaultLocaleName.argtypes = [ctypes.c_wchar_p, ctypes.c_int]
    kernel32.GetUserDefaultLocaleName.restype = ctypes.c_int

    advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)
    advapi32.OpenProcessToken.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.OpenProcessToken.restype = ctypes.c_int
    advapi32.GetTokenInformation.argtypes = [
        ctypes.c_void_p,
        ctypes.c_uint32,
        ctypes.c_void_p,
        ctypes.c_uint32,
        ctypes.POINTER(ctypes.c_uint32),
    ]
    advapi32.GetTokenInformation.restype = ctypes.c_int
    advapi32.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.ConvertSidToStringSidW.restype = ctypes.c_int
    advapi32.ConvertStringSidToSidW.argtypes = [ctypes.c_wchar_p, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.ConvertStringSidToSidW.restype = ctypes.c_int
    advapi32.GetNamedSecurityInfoW.argtypes = [
        ctypes.c_wchar_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
    ]
    advapi32.GetNamedSecurityInfoW.restype = ctypes.c_uint32
    advapi32.GetAce.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.GetAce.restype = ctypes.c_int
    advapi32.SetEntriesInAclW.argtypes = [
        ctypes.c_uint32,
        ctypes.POINTER(_EXPLICIT_ACCESS_W),
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_void_p),
    ]
    advapi32.SetEntriesInAclW.restype = ctypes.c_uint32
    advapi32.SetNamedSecurityInfoW.argtypes = [
        ctypes.c_wchar_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
    ]
    advapi32.SetNamedSecurityInfoW.restype = ctypes.c_uint32
    advapi32.CredReadW.argtypes = [
        ctypes.c_wchar_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.POINTER(ctypes.c_void_p),
    ]
    advapi32.CredReadW.restype = ctypes.c_int
    advapi32.CredFree.argtypes = [ctypes.c_void_p]
    advapi32.CredFree.restype = None

    _DLLS = (kernel32, advapi32)
    return _DLLS


def _sid_to_str(sid_ptr: int) -> str:
    kernel32, advapi32 = _security_dlls()
    str_ptr = ctypes.c_void_p()
    if not advapi32.ConvertSidToStringSidW(sid_ptr, ctypes.byref(str_ptr)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        return ctypes.wstring_at(str_ptr.value)
    finally:
        if str_ptr.value:
            kernel32.LocalFree(str_ptr.value)


def current_user_sid() -> str:
    """String SID of the current process's user token (e.g. ``S-1-5-21-...``)."""
    kernel32, advapi32 = _security_dlls()
    token = ctypes.c_void_p()
    if not advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), TOKEN_QUERY, ctypes.byref(token)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        needed = ctypes.c_uint32(0)
        advapi32.GetTokenInformation(token, TOKEN_USER, None, 0, ctypes.byref(needed))
        if not needed.value:
            raise ctypes.WinError(ctypes.get_last_error())
        buf = (ctypes.c_ubyte * needed.value)()
        if not advapi32.GetTokenInformation(token, TOKEN_USER, buf, needed.value, ctypes.byref(needed)):
            raise ctypes.WinError(ctypes.get_last_error())
        tu = ctypes.cast(buf, ctypes.POINTER(_TOKEN_USER)).contents
        return _sid_to_str(tu.User.Sid)
    finally:
        if token.value:
            kernel32.CloseHandle(token)


def win32_security_available() -> bool:
    """True when Win32 native owner/DACL verification can run."""
    if sys.platform != "win32":
        return False
    try:
        return bool(current_user_sid())
    except (OSError, AttributeError):
        return False


def read_path_acl(path: Path) -> PathAcl:
    """Read the owner SID and DACL entries of ``path`` via GetNamedSecurityInfoW."""
    kernel32, advapi32 = _security_dlls()
    owner_ptr = ctypes.c_void_p()
    dacl_ptr = ctypes.c_void_p()
    sd_ptr = ctypes.c_void_p()
    rc = advapi32.GetNamedSecurityInfoW(
        str(path),
        SE_FILE_OBJECT,
        OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
        ctypes.byref(owner_ptr),
        None,
        ctypes.byref(dacl_ptr),
        None,
        ctypes.byref(sd_ptr),
    )
    if rc != 0:
        raise ctypes.WinError(rc)
    try:
        owner_sid = _sid_to_str(owner_ptr.value) if owner_ptr.value else ""
        if not dacl_ptr.value:
            return PathAcl(owner_sid=owner_sid, dacl_present=False, aces=())
        acl_struct = ctypes.cast(dacl_ptr.value, ctypes.POINTER(_ACL)).contents
        aces: list[AceEntry] = []
        for idx in range(acl_struct.AceCount):
            ace_ptr = ctypes.c_void_p()
            if not advapi32.GetAce(dacl_ptr.value, idx, ctypes.byref(ace_ptr)):
                raise ctypes.WinError(ctypes.get_last_error())
            hdr = ctypes.cast(ace_ptr.value, ctypes.POINTER(_ACE_HEADER)).contents
            if hdr.AceType in (ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE):
                ace = ctypes.cast(ace_ptr.value, ctypes.POINTER(_ACCESS_ACE)).contents
                sid_addr = ace_ptr.value + _ACCESS_ACE.SidStart.offset
                aces.append(AceEntry(hdr.AceType, hdr.AceFlags, ace.Mask, _sid_to_str(sid_addr)))
            else:
                aces.append(AceEntry(hdr.AceType, hdr.AceFlags, 0, ""))
        return PathAcl(owner_sid=owner_sid, dacl_present=True, aces=tuple(aces))
    finally:
        if sd_ptr.value:
            kernel32.LocalFree(sd_ptr.value)


def set_private_dacl(path: Path) -> None:
    """Apply a protected owner-only DACL (current user, SYSTEM, Administrators)."""
    kernel32, advapi32 = _security_dlls()
    sids: list[str] = []
    for s in (current_user_sid(), SID_SYSTEM, SID_ADMINISTRATORS):
        if s and s not in sids:
            sids.append(s)

    inherit = SUB_CONTAINERS_AND_OBJECTS_INHERIT if path.is_dir() else 0
    allocated_sids: list[int] = []
    new_dacl = ctypes.c_void_p()
    try:
        entries = (_EXPLICIT_ACCESS_W * len(sids))()
        for i, sid_str in enumerate(sids):
            sid_ptr = ctypes.c_void_p()
            if not advapi32.ConvertStringSidToSidW(sid_str, ctypes.byref(sid_ptr)):
                raise ctypes.WinError(ctypes.get_last_error())
            allocated_sids.append(sid_ptr.value)
            entries[i] = _EXPLICIT_ACCESS_W(
                grfAccessPermissions=FILE_ALL_ACCESS,
                grfAccessMode=SET_ACCESS,
                grfInheritance=inherit,
                Trustee=_TRUSTEE_W(
                    pMultipleTrustee=None,
                    MultipleTrusteeOperation=0,
                    TrusteeForm=TRUSTEE_IS_SID,
                    TrusteeType=TRUSTEE_IS_UNKNOWN,
                    ptstrName=sid_ptr.value,
                ),
            )
        rc = advapi32.SetEntriesInAclW(len(sids), entries, None, ctypes.byref(new_dacl))
        if rc != 0:
            raise ctypes.WinError(rc)
        rc = advapi32.SetNamedSecurityInfoW(
            str(path),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            new_dacl.value,
            None,
        )
        if rc != 0:
            raise ctypes.WinError(rc)
    finally:
        if new_dacl.value:
            kernel32.LocalFree(new_dacl.value)
        for ptr in allocated_sids:
            kernel32.LocalFree(ptr)


def grant_sid_access(path: Path, sid_str: str, access_mask: int, *, inherit: bool = False) -> None:
    """Add an ACCESS_ALLOWED ACE for ``sid_str`` onto ``path``'s DACL (Windows tests)."""
    _modify_sid_ace(path, sid_str, access_mask, GRANT_ACCESS, inherit=inherit)


def deny_sid_access(path: Path, sid_str: str, access_mask: int, *, inherit: bool = False) -> None:
    """Add an ACCESS_DENIED ACE for ``sid_str`` onto ``path``'s DACL (Windows tests)."""
    _modify_sid_ace(path, sid_str, access_mask, DENY_ACCESS, inherit=inherit)


def _modify_sid_ace(path: Path, sid_str: str, access_mask: int, access_mode: int, *, inherit: bool = False) -> None:
    kernel32, advapi32 = _security_dlls()
    old_dacl = ctypes.c_void_p()
    sd_ptr = ctypes.c_void_p()
    sid_ptr = ctypes.c_void_p()
    new_dacl = ctypes.c_void_p()
    rc = advapi32.GetNamedSecurityInfoW(
        str(path),
        SE_FILE_OBJECT,
        DACL_SECURITY_INFORMATION,
        None,
        None,
        ctypes.byref(old_dacl),
        None,
        ctypes.byref(sd_ptr),
    )
    if rc != 0:
        raise ctypes.WinError(rc)
    try:
        if not advapi32.ConvertStringSidToSidW(sid_str, ctypes.byref(sid_ptr)):
            raise ctypes.WinError(ctypes.get_last_error())
        ea = _EXPLICIT_ACCESS_W(
            grfAccessPermissions=access_mask,
            grfAccessMode=access_mode,
            grfInheritance=SUB_CONTAINERS_AND_OBJECTS_INHERIT if inherit else 0,
            Trustee=_TRUSTEE_W(
                pMultipleTrustee=None,
                MultipleTrusteeOperation=0,
                TrusteeForm=TRUSTEE_IS_SID,
                TrusteeType=TRUSTEE_IS_UNKNOWN,
                ptstrName=sid_ptr.value,
            ),
        )
        rc = advapi32.SetEntriesInAclW(1, ctypes.byref(ea), old_dacl.value, ctypes.byref(new_dacl))
        if rc != 0:
            raise ctypes.WinError(rc)
        rc = advapi32.SetNamedSecurityInfoW(
            str(path),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            new_dacl.value,
            None,
        )
        if rc != 0:
            raise ctypes.WinError(rc)
    finally:
        if new_dacl.value:
            kernel32.LocalFree(new_dacl.value)
        if sid_ptr.value:
            kernel32.LocalFree(sid_ptr.value)
        if sd_ptr.value:
            kernel32.LocalFree(sd_ptr.value)


# ------------------------------------------------------------------ High-level security checks
def is_safe_owner(path: Path) -> bool:
    """True when ``path`` is owned by this user or a trusted Windows account and
    no untrusted account can modify or replace it. Fail-closed on errors."""
    try:
        sid = current_user_sid()
        acl = read_path_acl(path)
    except OSError:
        return False
    owner_ok, others_write, _ = evaluate_acl(acl, sid, allow_trusted_installer=True)
    return owner_ok and not others_write


def inspect_private_path(path: Path) -> tuple[str, str]:
    """Inspect a private user file/folder on Windows.

    Returns ``("private" | "shared", plain-English reason)``. Fail-closed on errors.
    """
    try:
        sid = current_user_sid()
        acl = read_path_acl(path)
    except OSError as exc:
        return "shared", f"could not verify Windows ACL ({exc})"
    owner_ok, others_write, others_read = evaluate_acl(acl, sid, allow_trusted_installer=False)
    if not owner_ok:
        return "shared", "owned by another account, not you"
    if others_write:
        return "shared", "Windows ACL lets other users modify it"
    if others_read:
        return "shared", "Windows ACL lets other users read it"
    return "private", "owner-only Windows ACL"


def is_private_path(path: Path) -> bool:
    """True only when ``path`` has a verified owner-only Windows ACL."""
    return inspect_private_path(path)[0] == "private"


def ensure_private_dir(path: Path, *, tighten_readonly: bool = False) -> None:
    """Verify ``path`` is private on Windows; optionally tighten read-only sharing.

    Never tightens a folder owned by another account or writable by other users
    (fail closed with ``PermissionError``).
    """
    try:
        sid = current_user_sid()
        acl = read_path_acl(path)
    except OSError as exc:
        raise PermissionError(f"{path} must be private (could not verify Windows ACL: {exc})") from exc

    owner_ok, others_write, others_read = evaluate_acl(acl, sid, allow_trusted_installer=False)
    if not owner_ok or others_write:
        raise PermissionError(f"{path} must be private (owner-only Windows ACL)")
    if others_read:
        if not tighten_readonly:
            raise PermissionError(f"{path} must be private (owner-only Windows ACL)")
        try:
            set_private_dacl(path)
            acl = read_path_acl(path)
        except OSError as exc:
            raise PermissionError(f"{path} must be private (could not tighten Windows ACL: {exc})") from exc
        owner_ok, others_write, others_read = evaluate_acl(acl, sid, allow_trusted_installer=False)
        if not owner_ok or others_write or others_read:
            raise PermissionError(f"{path} must be private (owner-only Windows ACL)")


def mkdir_private(path: Path) -> None:
    """Create ``path`` (and any missing parents) with owner-only permissions.

    On Windows, every newly created directory in the chain receives a protected
    owner-only DACL via :func:`set_private_dacl` so parent directories such as
    ``~/.freefall`` never inherit non-owner write ACEs before the brain starts.
    """
    if sys.platform != "win32":
        path.mkdir(mode=0o700, parents=True, exist_ok=True)
        return
    missing: list[Path] = []
    cur = path
    while not cur.exists():
        missing.append(cur)
        parent = cur.parent
        if parent == cur:
            break
        cur = parent
    for d in reversed(missing):
        try:
            d.mkdir(exist_ok=False)
        except FileExistsError:
            continue
        set_private_dacl(d)


# ------------------------------------------------------------------ Credential Manager & Locale
def credential_exists(target: str) -> bool | None:
    """Check whether a Windows Credential Manager generic item exists.

    Returns ``True`` if present, ``False`` if not found, or ``None`` if Credential
    Manager could not be queried. Never reads or exposes the credential secret.
    """
    if sys.platform != "win32":
        return None
    try:
        _, advapi32 = _security_dlls()
    except OSError:
        return None
    pcred = ctypes.c_void_p()
    if advapi32.CredReadW(target, CRED_TYPE_GENERIC, 0, ctypes.byref(pcred)):
        if pcred.value:
            advapi32.CredFree(pcred.value)
        return True
    err = ctypes.get_last_error()
    return False if err == ERROR_NOT_FOUND else None


def user_locale_name() -> str:
    """Return the Windows user's BCP-47 locale name (e.g. ``fr-FR``), or ``""``."""
    if sys.platform != "win32":
        return ""
    try:
        kernel32, _ = _security_dlls()
        buf = ctypes.create_unicode_buffer(85)
        if kernel32.GetUserDefaultLocaleName(buf, len(buf)) > 0:
            return buf.value
    except (OSError, AttributeError):
        pass
    return ""


def terminate_process_tree(pid: int, *, timeout: float = 5.0) -> bool:
    """Terminate ``pid`` and its descendant processes on Windows.

    Runs trusted ``%SystemRoot%\\System32\\taskkill.exe /F /T /PID <pid>``
    (verified with ``is_safe_owner`` and ``CREATE_NO_WINDOW``) so `.cmd`/`.bat`
    wrappers do not orphan grandchildren holding stdout/stderr pipes open.
    Falls back to ``os.kill(pid, signal.SIGTERM)`` when ``taskkill.exe`` is
    unavailable, untrusted, or returns an error.
    """
    if not isinstance(pid, int) or pid <= 0:
        return False
    used_taskkill = False
    root = (
        os.environ.get("SYSTEMROOT")
        or os.environ.get("SystemRoot")
        or os.environ.get("WINDIR")
        or os.environ.get("windir")
        or ""
    )
    if root:
        taskkill = Path(root) / "System32" / "taskkill.exe"
        try:
            real = taskkill.resolve(strict=True)
        except (OSError, RuntimeError):
            real = None
        if (
            real is not None
            and real.is_file()
            and taskkill.suffix.lower() == ".exe"
            and real.suffix.lower() == ".exe"
            and all(is_safe_owner(x) for x in {taskkill.parent, real, real.parent})
        ):
            try:
                res = subprocess.run(
                    [str(taskkill), "/F", "/T", "/PID", str(pid)],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=timeout,
                    creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                )
                if res.returncode == 0:
                    return True
                used_taskkill = True
            except (OSError, subprocess.SubprocessError, TypeError):
                pass
    try:
        os.kill(pid, signal.SIGTERM)
        return True
    except OSError:
        return used_taskkill


def ensure_dpi_aware() -> None:
    """Put the process in per-monitor DPI-aware mode (once).

    Display rects, cursor positions and mouse injection then all share the
    same physical virtual-screen pixel space instead of being virtualized by
    Windows at non-100% scaling.
    """
    global _DPI_AWARE
    if _DPI_AWARE or sys.platform != "win32":
        return
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    # Windows 10 1703+ supports per-monitor awareness v2.
    set_context = getattr(user32, "SetProcessDpiAwarenessContext", None)
    if set_context and set_context(ctypes.c_void_p(-4)):
        _DPI_AWARE = True
        return

    # Earlier builds support v1. If the host already set a DPI mode, Windows
    # rejects changes. Verify that the current mode still gives physical pixels.
    shcore = ctypes.WinDLL("shcore", use_last_error=True)
    per_monitor = 2
    if shcore.SetProcessDpiAwareness(per_monitor) != 0:
        current = ctypes.c_int()
        if shcore.GetProcessDpiAwareness(None, ctypes.byref(current)) != 0 or current.value != per_monitor:
            raise RuntimeError("Per-monitor DPI awareness unavailable. Run Freefall in a fresh Python process.")
    _DPI_AWARE = True
