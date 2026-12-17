"""Exercise the MSI staging step without a toolchain or downloads."""

import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = Path("clients/windows/packaging/build-msi.ps1")
CHECK_MSI = Path("scripts/ci/check_msi.py")


def _minimal_pe(imports: list[str]) -> bytes:
    """Minimal PE64 with clean system-only imports for check_msi.py imports."""
    va, raw, opt_size = 0x1000, 0x200, 240
    sec = bytearray(0x200)
    names_at = 0x100
    name_rva = {}
    for n in imports:
        name_rva[n] = va + names_at
        sec[names_at : names_at + len(n) + 1] = n.encode("ascii") + b"\0"
        names_at += len(n) + 1
    for i, n in enumerate(imports):
        struct.pack_into("<IIIII", sec, 20 * i, 0, 0, 0, name_rva[n], 0)
    head = bytearray(raw)
    head[:2] = b"MZ"
    struct.pack_into("<I", head, 0x3C, 0x40)
    head[0x40:0x44] = b"PE\0\0"
    struct.pack_into("<HH", head, 0x44, 0x8664, 1)
    struct.pack_into("<H", head, 0x44 + 16, opt_size)
    opt = 0x58
    struct.pack_into("<H", head, opt, 0x20B)
    dd = opt + 112
    struct.pack_into("<II", head, dd + 8, va, 20 * (len(imports) + 1))
    struct.pack_into("<8sIIII", head, opt + opt_size, b".idata", len(sec), va, len(sec), raw)
    return bytes(head + sec)


def test_build_msi_uses_literal_paths_for_both_binaries():
    """Cross-platform check: both Freefall.exe and freefall-windows.exe use -LiteralPath."""
    text = (ROOT / SCRIPT).read_text(encoding="utf-8")
    assert "--bin freefall-windows --bin Freefall" in text
    assert 'Copy-Item -LiteralPath (Join-Path $Root "clients\\target\\release\\freefall-windows.exe")' in text
    assert 'Copy-Item -LiteralPath (Join-Path $Root "clients\\target\\release\\Freefall.exe")' in text
    assert 'check_msi.py") imports (Join-Path $Stage "bin\\freefall-windows.exe")' in text
    assert 'check_msi.py") imports (Join-Path $Stage "bin\\Freefall.exe")' in text
    assert "Test-Path -LiteralPath $Stage" in text
    assert "Remove-Item -LiteralPath $Stage" in text


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
@pytest.mark.parametrize("checkout", ["plain", "build[2026]"])
def test_msi_uses_literal_checkout_paths(tmp_path, checkout):
    root = tmp_path / checkout
    script = root / SCRIPT
    script.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / SCRIPT, script)
    check_dest = root / CHECK_MSI
    check_dest.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / CHECK_MSI, check_dest)

    cli_bytes = _minimal_pe(["kernel32.dll"])
    app_bytes = _minimal_pe(["kernel32.dll", "user32.dll"])
    cli_exe = root / "clients/target/release/freefall-windows.exe"
    app_exe = root / "clients/target/release/Freefall.exe"
    cli_exe.parent.mkdir(parents=True)
    cli_exe.write_bytes(cli_bytes)
    app_exe.write_bytes(app_bytes)

    stage = script.parent / "out/stage"
    stage.mkdir(parents=True)
    stale = stage / "stale.txt"
    stale.touch()

    command = r"""
    $ErrorActionPreference = 'Stop'
    function cargo {
        $global:LASTEXITCODE = 0
    }
    function Invoke-WebRequest { throw 'stopped before download' }
    try {
        $script = Join-Path $env:CHECKOUT 'clients\windows\packaging\build-msi.ps1'
        & $script -HostPython $env:HOST_PYTHON -PythonSha256 ('0' * 64)
    } catch {
        if ($_.Exception.Message -ne 'stopped before download') { throw }
        exit 0
    }
    exit 1
    """
    subprocess.run(
        [shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
        cwd=tmp_path,
        env={**os.environ, "CHECKOUT": str(root), "HOST_PYTHON": sys.executable},
        check=True,
        timeout=30,
    )
    assert not stale.exists()
    assert (stage / "bin" / cli_exe.name).read_bytes() == cli_bytes
    assert (stage / "bin" / app_exe.name).read_bytes() == app_bytes
