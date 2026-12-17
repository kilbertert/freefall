"""The MSI build's remapping flags are temporary, even when Cargo fails."""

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


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
@pytest.mark.parametrize("original", [None, "-C debuginfo=2"])
@pytest.mark.parametrize("outcome", ["success", "failure", "throw"])
def test_msi_restores_rustflags(tmp_path, original, outcome):
    script = tmp_path / SCRIPT
    script.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / SCRIPT, script)
    check_dest = tmp_path / CHECK_MSI
    check_dest.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / CHECK_MSI, check_dest)

    pe_bytes = _minimal_pe(["kernel32.dll"])
    for rel in ("clients/target/release/freefall-windows.exe", "clients/target/release/Freefall.exe"):
        exe = tmp_path / rel
        exe.parent.mkdir(parents=True, exist_ok=True)
        exe.write_bytes(pe_bytes)

    env = dict(os.environ, CARGO_OUTCOME=outcome, HOST_PYTHON=sys.executable)
    if original is None:
        env.pop("RUSTFLAGS", None)
    else:
        env["RUSTFLAGS"] = original

    command = r"""
    $ErrorActionPreference = 'Stop'
    $before = $env:RUSTFLAGS
    function cargo {
        $global:observed = $env:RUSTFLAGS
        if ($env:CARGO_OUTCOME -eq 'throw') { throw 'cannot start cargo' }
        $global:LASTEXITCODE = if ($env:CARGO_OUTCOME -eq 'failure') { 1 } else { 0 }
    }
    function Invoke-WebRequest { throw 'stopped before download' }
    $expected = @{ success = 'stopped before download'; failure = 'cargo build failed'; throw = 'cannot start cargo' }
    try {
        & .\clients\windows\packaging\build-msi.ps1 -HostPython $env:HOST_PYTHON -PythonSha256 ('0' * 64)
    } catch {
        if ($_.Exception.Message -ne $expected[$env:CARGO_OUTCOME]) { throw }
        if ($observed -notlike '*--remap-path-prefix=*=freefall*--remap-path-prefix=*=cargo*') {
            throw 'missing remapping flags'
        }
        if ($before -cne $env:RUSTFLAGS) { throw 'RUSTFLAGS changed' }
        exit 0
    }
    exit 1
    """
    subprocess.run(
        [shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
        cwd=tmp_path,
        env=env,
        timeout=30,
        check=True,
    )
