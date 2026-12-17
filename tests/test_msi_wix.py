"""The MSI tool cache must respect the WiX version selected for this build."""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
BUILD_MSI = ROOT / "clients/windows/packaging/build-msi.ps1"


def test_wix_tool_and_ui_extension_are_pinned_per_version():
    """Cross-platform check: WiX CLI and UI extension live in version-scoped paths."""
    build = BUILD_MSI.read_text(encoding="utf-8")
    assert '[string] $WixVersion = "5.0.2"' in build
    assert 'Join-Path $Out ("tools\\wix-" + [Uri]::EscapeDataString($WixVersion))' in build
    assert "dotnet tool install --tool-path $Tools wix --version $WixVersion" in build
    assert '$UiExt = "WixToolset.UI.wixext/$WixVersion"' in build
    assert "& $Wix extension add $UiExt" in build
    assert "-arch x64 -ext $UiExt" in build


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
def test_wix_cache_follows_the_requested_version(tmp_path):
    build = BUILD_MSI.read_text(encoding="utf-8")
    # Run just the tool selection. The fake installer records the version
    # as plain text instead of downloading or executing any binaries.
    setup = build[build.index('Write-Host "4/4 MSI') : build.index("$Msi = ")]
    old = tmp_path / "tools/wix.exe"
    old.parent.mkdir()
    old.write_text("previous", encoding="ascii")
    command = (
        r"""
        $ErrorActionPreference = 'Stop'
        $Out = (Get-Location).Path
        $global:installed = @()
        function dotnet {
            $dir = $args[$args.IndexOf('--tool-path') + 1]
            $version = $args[$args.IndexOf('--version') + 1]
            $global:installed += $version
            [IO.Directory]::CreateDirectory($dir) | Out-Null
            [IO.File]::WriteAllText((Join-Path $dir 'wix.exe'), $version)
            $global:LASTEXITCODE = 0
        }
        foreach ($WixVersion in '5.0.2', '5.0.3', '5.0.2') {
        """
        + setup
        + r"""
            if ([IO.File]::ReadAllText((Join-Path $Tools 'wix.exe')) -ne $WixVersion) {
                throw "wrong tool for WiX $WixVersion"
            }
        }
        if (($installed -join ',') -ne '5.0.2,5.0.3') { throw 'expected one install per version' }
        """
    )
    subprocess.run(
        [shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
        cwd=tmp_path,
        check=True,
        timeout=30,
    )
    assert old.read_text(encoding="ascii") == "previous"
