<#
.SYNOPSIS
  Install Freefall for Windows x64 from GitHub Releases with strict SHA-256 verification.

.DESCRIPTION
  Windows PowerShell counterpart to scripts/install.sh (and the one-line release
  installer). Downloads Freefall-windows-x64.msi and SHA256SUMS over HTTPS only
  (refusing cleartext HTTP on initial URLs and redirects), verifies the exact
  SHA-256 digest before launching msiexec.exe, and fails closed if the checksum
  is missing, malformed, or does not match.

.EXAMPLE
  irm https://raw.githubusercontent.com/walidboulanouar/freefall/main/scripts/install.ps1 | iex

.EXAMPLE
  pwsh scripts/install.ps1 -Version 0.3.0 -DryRun
#>
param(
  [string] $Repo = "walidboulanouar/freefall",
  [string] $Version = "latest",
  [switch] $DryRun,
  [switch] $Quiet,
  [string] $ReleaseUrl = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$MsiName = "Freefall-windows-x64.msi"
$SumsName = "SHA256SUMS"

function Assert-ValidRepo([string] $Value) {
  if ($Value -like "*{{*") {
    throw "unrendered template repository '$Value'; specify -Repo owner/name"
  }
  if ($Value -notmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$' -or $Value -like "*..*") {
    throw "invalid -Repo '$Value' (expected owner/name)"
  }
}

function Resolve-WindowsArch([string] $OverrideArch, [string] $Wow64Arch, [string] $ProcArch) {
  if ($OverrideArch) { return $OverrideArch }
  if ($Wow64Arch) { return $Wow64Arch }
  return $ProcArch
}

function Assert-WindowsX64 {
  # Priority: explicit test override -> PROCESSOR_ARCHITEW6432 (32-bit WOW64 PowerShell
  # running on 64-bit Windows) -> native PROCESSOR_ARCHITECTURE.
  $arch = Resolve-WindowsArch -OverrideArch $env:FREEFALL_ARCH -Wow64Arch $env:PROCESSOR_ARCHITEW6432 -ProcArch $env:PROCESSOR_ARCHITECTURE
  if ($arch -and ($arch.ToUpperInvariant() -notin @("AMD64", "X64"))) {
    throw "the Windows MSI is for x64 (AMD64); this machine is $arch"
  }
  if (-not $env:FREEFALL_ARCH -and -not [Environment]::Is64BitOperatingSystem) {
    throw "Freefall for Windows requires a 64-bit (x64) Windows operating system"
  }
}

function Assert-SafeScheme([Uri] $Uri, [bool] $AllowFile) {
  if ($Uri.Scheme -ceq "http") {
    throw "refusing cleartext HTTP URL '$($Uri.AbsoluteUri)'; HTTPS is required; nothing was installed"
  }
  if ($Uri.Scheme -ceq "https") {
    return
  }
  if ($AllowFile -and $Uri.Scheme -ceq "file") {
    return
  }
  throw "refusing unsupported URL scheme '$($Uri.Scheme)' in '$($Uri.AbsoluteUri)'; HTTPS is required; nothing was installed"
}

function Resolve-ReleaseBase([string] $RepoSlug, [string] $RequestedVersion, [string] $UrlOverride) {
  $override = if ($UrlOverride) { $UrlOverride } elseif ($env:FREEFALL_RELEASE_URL) { $env:FREEFALL_RELEASE_URL } else { "" }
  if ($override) {
    $parsed = $null
    if (-not [Uri]::TryCreate($override, [UriKind]::Absolute, [ref] $parsed)) {
      throw "invalid release URL '$override'; nothing was installed"
    }
    Assert-SafeScheme -Uri $parsed -AllowFile $true
    return $parsed.AbsoluteUri.TrimEnd("/")
  }

  Assert-ValidRepo -Value $RepoSlug
  if ($RequestedVersion -ceq "latest") {
    return "https://github.com/$RepoSlug/releases/latest/download"
  }
  if ($RequestedVersion -notmatch '^v?(\d+\.\d+\.\d+)$') {
    throw "invalid -Version '$RequestedVersion' (expected 'latest' or MAJOR.MINOR.PATCH); nothing was installed"
  }
  $tag = "v" + $Matches[1]
  return "https://github.com/$RepoSlug/releases/download/$tag"
}

function Invoke-SafeDownload([string] $Url, [string] $Destination) {
  $uri = $null
  if (-not [Uri]::TryCreate($Url, [UriKind]::Absolute, [ref] $uri)) {
    throw "invalid download URL '$Url'; nothing was installed"
  }
  Assert-SafeScheme -Uri $uri -AllowFile $true

  if ($uri.Scheme -ceq "file") {
    $src = $uri.LocalPath
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
      throw "could not download $Url (file not found); nothing was installed"
    }
    [IO.File]::Copy($src, $Destination, $true)
    return
  }

  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  $current = $uri
  $maxRedirects = 5
  for ($hop = 0; $hop -le $maxRedirects; $hop++) {
    Assert-SafeScheme -Uri $current -AllowFile $false
    $req = [Net.HttpWebRequest]::Create($current)
    $req.Method = "GET"
    $req.AllowAutoRedirect = $false
    $req.UserAgent = "Freefall-Installer/1.0"
    $req.Timeout = 60000
    $req.ReadWriteTimeout = 120000

    $resp = $null
    try {
      try {
        $resp = [Net.HttpWebResponse] $req.GetResponse()
      } catch [Net.WebException] {
        if ($_.Exception.Response) {
          $resp = [Net.HttpWebResponse] $_.Exception.Response
        } else {
          throw "could not download $($current.AbsoluteUri): $($_.Exception.Message); nothing was installed"
        }
      }

      $code = [int] $resp.StatusCode
      if ($code -in @(301, 302, 303, 307, 308)) {
        $loc = $resp.Headers["Location"]
        if (-not $loc) {
          throw "redirect from $($current.AbsoluteUri) had no Location header; nothing was installed"
        }
        $next = $null
        if (-not [Uri]::TryCreate($current, $loc, [ref] $next)) {
          throw "invalid redirect target '$loc'; nothing was installed"
        }
        Assert-SafeScheme -Uri $next -AllowFile $false
        $current = $next
        continue
      }
      if ($code -lt 200 -or $code -ge 300) {
        throw "could not download $($current.AbsoluteUri) (HTTP $code); nothing was installed"
      }

      $inStream = $resp.GetResponseStream()
      $outStream = [IO.File]::Open($Destination, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::None)
      try {
        $inStream.CopyTo($outStream)
      } finally {
        $outStream.Dispose()
        $inStream.Dispose()
      }
      return
    } finally {
      if ($resp) { $resp.Dispose() }
    }
  }
  throw "too many redirects downloading $Url; nothing was installed"
}

function Get-ExpectedSha256([string] $SumsPath, [string] $AssetName) {
  $lines = [IO.File]::ReadAllLines($SumsPath, [Text.Encoding]::UTF8)
  $expected = ""
  foreach ($raw in $lines) {
    $line = $raw.Trim()
    if (-not $line) { continue }
    $parts = $line -split '\s+', 2
    if ($parts.Count -ne 2) { continue }
    $digest = $parts[0]
    $name = $parts[1].Trim()
    if ($name.StartsWith("*")) { $name = $name.Substring(1) }
    if ($name -cne $AssetName) { continue }
    if ($digest -notmatch '^[0-9a-fA-F]{64}$') {
      throw "$SumsName has a malformed line for $AssetName; nothing was installed"
    }
    $lower = $digest.ToLowerInvariant()
    if ($expected -and $expected -cne $lower) {
      throw "$SumsName has conflicting entries for $AssetName; nothing was installed"
    }
    $expected = $lower
  }
  if (-not $expected) {
    throw "$AssetName is not listed in $SumsName; nothing was installed"
  }
  return $expected
}

function Assert-FileSha256([string] $FilePath, [string] $Expected, [string] $AssetName) {
  $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $FilePath).Hash.ToLowerInvariant()
  if ($actual -cne $Expected) {
    throw "checksum mismatch for $AssetName (expected $Expected, got $actual); nothing was installed"
  }
  Write-Host "Checksum OK ($AssetName)"
}

function Invoke-FreefallInstall {
  Assert-WindowsX64
  $base = Resolve-ReleaseBase -RepoSlug $Repo -RequestedVersion $Version -UrlOverride $ReleaseUrl

  $tmpRoot = if ($env:FREEFALL_INSTALL_TMP) { $env:FREEFALL_INSTALL_TMP } else { [IO.Path]::GetTempPath() }
  $tmpDir = Join-Path $tmpRoot ("freefall-install-" + [Guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

  try {
    $sumsPath = Join-Path $tmpDir $SumsName
    $msiPath = Join-Path $tmpDir $MsiName

    Write-Host "Downloading $SumsName"
    Invoke-SafeDownload -Url "$base/$SumsName" -Destination $sumsPath
    $expected = Get-ExpectedSha256 -SumsPath $sumsPath -AssetName $MsiName

    Write-Host "Downloading $MsiName"
    Invoke-SafeDownload -Url "$base/$MsiName" -Destination $msiPath

    # Verify exact SHA-256 before ever touching msiexec.exe.
    Assert-FileSha256 -FilePath $msiPath -Expected $expected -AssetName $MsiName

    $msiArgs = @("/i", "`"$msiPath`"")
    if ($Quiet) {
      $msiArgs += @("/qn", "/norestart")
    }

    if ($DryRun) {
      Write-Host "Dry run: verified $MsiName ($expected); would run: msiexec.exe $($msiArgs -join ' ')"
      return
    }

    Write-Host "Installing Freefall..."
    $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList $msiArgs -Wait -PassThru
    if ($proc.ExitCode -eq 1602) {
      throw "installation was cancelled by user (exit code 1602)"
    }
    if ($proc.ExitCode -notin @(0, 3010, 1641)) {
      throw "msiexec.exe failed with exit code $($proc.ExitCode)"
    }
    Write-Host "Freefall installed. Launch Freefall from the Start menu."
  } finally {
    if (Test-Path -LiteralPath $tmpDir) {
      Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
  }
}

# Everything runs from here, so a download cut short by the network runs nothing.
Invoke-FreefallInstall
