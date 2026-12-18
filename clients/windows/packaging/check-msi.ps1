<#
.SYNOPSIS
  Install the built Freefall MSI, check what a user sees, then remove it.

.DESCRIPTION
  For a throwaway Windows machine (the msi CI job), run as administrator. It
  installs the MSI silently and checks:
  - Apps and features lists Freefall (an uninstall entry named Freefall, with
    its version and the uninstall command);
  - the Start menu entry "Freefall" points at bin\Freefall.exe in the install
    folder, and "Freefall (Terminal)" points at freefall.cmd;
  - the installed files are there, and the installed brain imports, with the
    parts of pywin32 that mcp uses;
  - bin\ is on the machine PATH, and freefall-brain.cmd, freefall-windows.exe,
    and Freefall.exe found by name there are the installed ones;
  - launching the installed bin\Freefall.exe with zero arguments proves
    first-run onboarding (zero ConsoleWindowClass, tray host, visible window,
    second-instance reopen, clean exit) and onboarded command box + bundled
    Python brain startup, real live PrintWindow HWND capture, and orphan-free
    shutdown;
  - removing it takes away the entry, both Start menu entries, the folder and
    the PATH entry.
  Both msiexec logs and the live HWND screenshot are written next to the MSI.

.EXAMPLE
  pwsh clients/windows/packaging/check-msi.ps1 -Msi clients/windows/packaging/out/Freefall-0.3.0-x64.msi
#>
param(
  [Parameter(Mandatory = $true)] [string] $Msi,
  # Default: the version in the file name build-msi.ps1 gives it.
  [string] $Version = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Msi = (Resolve-Path -LiteralPath $Msi).Path
if (-not $Version) {
  if ((Split-Path -Leaf $Msi) -notmatch '^Freefall-(\d+\.\d+\.\d+)-x64\.msi$') { throw "pass -Version: no version in the file name $Msi" }
  $Version = $Matches[1]
}
$Logs = Split-Path -Parent $Msi
$InstallDir = Join-Path $env:ProgramFiles "Freefall"
$Shortcut = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Freefall.lnk"
$TerminalShortcut = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Freefall (Terminal).lnk"
$UninstallKeys = @(
  "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
  "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
)

function Get-AppsEntry {
  @(Get-ItemProperty -Path $UninstallKeys -ErrorAction SilentlyContinue |
    Where-Object { $_.PSObject.Properties["DisplayName"] -and $_.DisplayName -ceq "Freefall" })
}

function Invoke-Msiexec([string[]] $Arguments) {
  $p = Start-Process -FilePath "msiexec.exe" -ArgumentList $Arguments -Wait -PassThru
  # 3010: done, a restart is needed to finish; 1641: done, a restart was started.
  if ($p.ExitCode -notin @(0, 3010, 1641)) { throw "msiexec $($Arguments -join ' ') exited with $($p.ExitCode)" }
}

if (Get-AppsEntry) { throw "Freefall is already installed on this machine; this check needs a clean one" }

Write-Host "install"
Invoke-Msiexec @("/i", "`"$Msi`"", "/qn", "/norestart", "/l*v", "`"$(Join-Path $Logs 'install.log')`"")

$Entry = @(Get-AppsEntry)
if ($Entry.Count -ne 1) { throw "Apps and features: expected one Freefall entry, found $($Entry.Count)" }
$Entry = $Entry[0]
if ($Entry.DisplayVersion -ne $Version) { throw "Apps and features: version $($Entry.DisplayVersion), expected $Version" }
if ($Entry.Publisher -ne "Freefall") { throw "Apps and features: publisher '$($Entry.Publisher)'" }
if (-not ($Entry.UninstallString -match "MsiExec\.exe")) { throw "Apps and features: no uninstall command ($($Entry.UninstallString))" }
Write-Host "Apps and features: $($Entry.DisplayName) $($Entry.DisplayVersion)"

foreach ($f in @("freefall.cmd", "freefall-brain.cmd", "bin\freefall-brain.cmd", "bin\freefall-windows.exe", "bin\Freefall.exe", "brain\python\python.exe", "LICENSE.txt")) {
  if (-not (Test-Path -LiteralPath (Join-Path $InstallDir $f))) { throw "missing after install: $f" }
}

# What a user types in a new CMD window finds all shipped commands on PATH (public
# #1105: freefall-brain.cmd was only in the install folder, not on PATH). A new
# terminal reads PATH from the registry; this process still has the old one.
# The installer adds bin\ to the machine PATH (System="yes"), and the
# uninstall takes it away again (public #1131).
function Get-MachinePathEntries {
  @(([Environment]::GetEnvironmentVariable("Path", "Machine") + "") -split ";" |
    Where-Object { $_ } | ForEach-Object { $_.TrimEnd("\") })
}
$BinDir = Join-Path $InstallDir "bin"
if ((Get-MachinePathEntries) -notcontains $BinDir) { throw "machine PATH is missing $BinDir" }
# cmd.exe and where.exe look in the current folder before PATH: run from one
# with no launcher in it, so only the installed copy can answer (public #1131).
Push-Location -LiteralPath $env:TEMP
$OldPath = $env:Path
$env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [Environment]::GetEnvironmentVariable("Path", "User")
try {
  foreach ($Name in @("freefall-brain.cmd", "freefall-windows.exe", "Freefall.exe")) {
    $Found = @(& where.exe $Name 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $Found) { throw "$Name is not on PATH after install" }
    $Want = Join-Path $BinDir $Name
    if ($Found[0].Trim() -ne $Want) { throw "$Name resolves to '$($Found[0])', expected '$Want'" }
    Write-Host "on PATH: $Name -> $($Found[0])"
  }
  # By name, through the bin\ launcher, to the brain: it answers --help.
  $Help = & cmd.exe /d /c "freefall-brain.cmd --help" | Out-String
  if ($LASTEXITCODE -ne 0 -or $Help -notmatch "usage") { throw "freefall-brain.cmd --help by name failed: $Help" }
  Write-Host "freefall-brain.cmd by name: starts the brain"
  # Piping Out-String waits synchronously for the GUI-subsystem binary and captures stdout.
  $AppVer = (& Freefall.exe --version | Out-String).Trim()
  if ($LASTEXITCODE -ne 0 -or $AppVer -notmatch [regex]::Escape($Version)) { throw "Freefall.exe --version by name failed: $AppVer" }
  Write-Host "Freefall.exe by name: $AppVer"
} finally {
  $env:Path = $OldPath
  Pop-Location
}
# The launchers keep CRLF line ends (cmd can miss a goto label in LF-only files).
$Launcher = [IO.File]::ReadAllText((Join-Path $InstallDir "freefall.cmd"))
if ($Launcher -match "[^\r]`n") { throw "freefall.cmd was installed with LF-only line ends" }

$Shell = New-Object -ComObject WScript.Shell
if (-not (Test-Path -LiteralPath $Shortcut)) { throw "no Start menu entry at $Shortcut" }
$Link = $Shell.CreateShortcut($Shortcut)
$WantApp = Join-Path $InstallDir "bin\Freefall.exe"
if ($Link.TargetPath -ne $WantApp) { throw "the Start menu entry points at '$($Link.TargetPath)', expected '$WantApp'" }
Write-Host "Start menu: Freefall -> $($Link.TargetPath)"

if (-not (Test-Path -LiteralPath $TerminalShortcut)) { throw "no Start menu terminal entry at $TerminalShortcut" }
$TerminalLink = $Shell.CreateShortcut($TerminalShortcut)
$WantTerm = Join-Path $InstallDir "freefall.cmd"
if ($TerminalLink.TargetPath -ne $WantTerm) { throw "the Start menu terminal entry points at '$($TerminalLink.TargetPath)', expected '$WantTerm'" }
Write-Host "Start menu: Freefall (Terminal) -> $($TerminalLink.TargetPath)"

$Python = Join-Path $InstallDir "brain\python\python.exe"
& $Python -I -B -c "import freefall.cli, pywintypes, win32api, win32con, win32job, mcp.os.win32.utilities; print('installed brain imports')"
if ($LASTEXITCODE -ne 0) { throw "the installed brain does not import" }

# ---------------------------------------------------------------------------
# Real Installed Freefall.exe Zero-Argument Live-GUI Acceptance
# ---------------------------------------------------------------------------
Write-Host "live-gui acceptance: launching installed bin\Freefall.exe (0 args)"

if (-not ("FreefallMsiWin32" -as [type])) {
  Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Runtime.InteropServices;
using System.Text;

public sealed class FreefallMsiWindowInfo {
  public IntPtr Hwnd;
  public uint ProcessId;
  public uint ThreadId;
  public string ClassName;
  public string Title;
  public bool Visible;
  public int Left;
  public int Top;
  public int Right;
  public int Bottom;
  public int Width { get { return Right - Left; } }
  public int Height { get { return Bottom - Top; } }
}

public sealed class FreefallMsiCaptureResult {
  public bool Ok;
  public int Width;
  public int Height;
  public long BytesWritten;
  public int DistinctColors;
  public int NonBlackPixels;
  public int NonWhitePixels;
  public string Error;
}

public static class FreefallMsiWin32 {
  private const uint WM_CLOSE = 0x0010;
  private const uint WM_QUIT = 0x0012;
  private const uint PW_RENDERFULLCONTENT = 0x00000002;
  private const uint DIB_RGB_COLORS = 0;
  private const int BI_RGB = 0;

  private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

  [StructLayout(LayoutKind.Sequential)]
  private struct RECT {
    public int Left;
    public int Top;
    public int Right;
    public int Bottom;
  }

  [StructLayout(LayoutKind.Sequential)]
  private struct BITMAPINFOHEADER {
    public uint biSize;
    public int biWidth;
    public int biHeight;
    public ushort biPlanes;
    public ushort biBitCount;
    public uint biCompression;
    public uint biSizeImage;
    public int biXPelsPerMeter;
    public int biYPelsPerMeter;
    public uint biClrUsed;
    public uint biClrImportant;
  }

  [StructLayout(LayoutKind.Sequential)]
  private struct BITMAPINFO {
    public BITMAPINFOHEADER bmiHeader;
    public uint bmiColors;
  }

  [DllImport("user32.dll", SetLastError = true)]
  private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

  [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern IntPtr FindWindow(string lpClassName, string lpWindowName);

  [DllImport("user32.dll", SetLastError = true)]
  private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

  [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

  [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

  [DllImport("user32.dll")]
  private static extern bool IsWindowVisible(IntPtr hWnd);

  [DllImport("user32.dll", SetLastError = true)]
  private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

  [DllImport("user32.dll", SetLastError = true)]
  private static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);

  [DllImport("user32.dll", SetLastError = true)]
  private static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

  [DllImport("user32.dll", SetLastError = true)]
  private static extern bool PostThreadMessageW(uint idThread, uint msg, IntPtr wParam, IntPtr lParam);

  [DllImport("user32.dll")]
  private static extern IntPtr GetDC(IntPtr hWnd);

  [DllImport("user32.dll")]
  private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

  [DllImport("gdi32.dll", SetLastError = true)]
  private static extern IntPtr CreateCompatibleDC(IntPtr hdc);

  [DllImport("gdi32.dll", SetLastError = true)]
  private static extern bool DeleteDC(IntPtr hdc);

  [DllImport("gdi32.dll", SetLastError = true)]
  private static extern IntPtr CreateDIBSection(
    IntPtr hdc,
    ref BITMAPINFO pbmi,
    uint usage,
    out IntPtr ppvBits,
    IntPtr hSection,
    uint offset);

  [DllImport("gdi32.dll", SetLastError = true)]
  private static extern IntPtr SelectObject(IntPtr hdc, IntPtr hgdiobj);

  [DllImport("gdi32.dll", SetLastError = true)]
  private static extern bool DeleteObject(IntPtr hObject);

  public static IntPtr FindWindowByClass(string className) {
    return FindWindow(className, null);
  }

  public static uint GetThreadAndPid(IntPtr hwnd, out uint pid) {
    return GetWindowThreadProcessId(hwnd, out pid);
  }

  public static bool PostClose(IntPtr hwnd) {
    return PostMessageW(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
  }

  public static bool PostQuitToThread(uint threadId) {
    return PostThreadMessageW(threadId, WM_QUIT, IntPtr.Zero, IntPtr.Zero);
  }

  public static FreefallMsiWindowInfo[] EnumWindowsForPids(uint[] pids) {
    var wanted = new HashSet<uint>(pids);
    var list = new List<FreefallMsiWindowInfo>();
    EnumWindows((hwnd, lParam) => {
      uint pid;
      uint tid = GetWindowThreadProcessId(hwnd, out pid);
      if (!wanted.Contains(pid)) {
        return true;
      }
      var cls = new StringBuilder(256);
      GetClassName(hwnd, cls, cls.Capacity);
      var title = new StringBuilder(512);
      GetWindowText(hwnd, title, title.Capacity);
      RECT rc;
      GetWindowRect(hwnd, out rc);
      list.Add(new FreefallMsiWindowInfo {
        Hwnd = hwnd,
        ProcessId = pid,
        ThreadId = tid,
        ClassName = cls.ToString(),
        Title = title.ToString(),
        Visible = IsWindowVisible(hwnd),
        Left = rc.Left,
        Top = rc.Top,
        Right = rc.Right,
        Bottom = rc.Bottom
      });
      return true;
    }, IntPtr.Zero);
    return list.ToArray();
  }

  public static int CountConsoleWindows(uint[] pids) {
    int count = 0;
    foreach (var w in EnumWindowsForPids(pids)) {
      if (string.Equals(w.ClassName, "ConsoleWindowClass", StringComparison.Ordinal)) {
        count++;
      }
    }
    return count;
  }

  public static FreefallMsiCaptureResult CaptureWindowPng(IntPtr hwnd, string outPath) {
    var res = new FreefallMsiCaptureResult();
    RECT rc;
    if (!GetWindowRect(hwnd, out rc)) {
      res.Error = "GetWindowRect failed";
      return res;
    }
    int w = rc.Right - rc.Left;
    int h = rc.Bottom - rc.Top;
    if (w <= 0 || h <= 0) {
      res.Error = "Window has zero dimensions";
      return res;
    }

    IntPtr screenDc = GetDC(IntPtr.Zero);
    if (screenDc == IntPtr.Zero) {
      res.Error = "GetDC failed";
      return res;
    }
    IntPtr memDc = IntPtr.Zero;
    IntPtr hBmp = IntPtr.Zero;
    IntPtr oldObj = IntPtr.Zero;
    try {
      memDc = CreateCompatibleDC(screenDc);
      if (memDc == IntPtr.Zero) {
        res.Error = "CreateCompatibleDC failed";
        return res;
      }
      var bmi = new BITMAPINFO();
      bmi.bmiHeader.biSize = (uint)Marshal.SizeOf(typeof(BITMAPINFOHEADER));
      bmi.bmiHeader.biWidth = w;
      bmi.bmiHeader.biHeight = -h; // top-down DIB
      bmi.bmiHeader.biPlanes = 1;
      bmi.bmiHeader.biBitCount = 32;
      bmi.bmiHeader.biCompression = BI_RGB;

      IntPtr bits;
      hBmp = CreateDIBSection(memDc, ref bmi, DIB_RGB_COLORS, out bits, IntPtr.Zero, 0);
      if (hBmp == IntPtr.Zero || bits == IntPtr.Zero) {
        res.Error = "CreateDIBSection failed";
        return res;
      }
      oldObj = SelectObject(memDc, hBmp);

      bool printed = PrintWindow(hwnd, memDc, PW_RENDERFULLCONTENT);
      if (!printed) {
        printed = PrintWindow(hwnd, memDc, 0);
      }
      if (!printed) {
        res.Error = "PrintWindow returned false";
        return res;
      }

      byte[] bgra = new byte[w * h * 4];
      Marshal.Copy(bits, bgra, 0, bgra.Length);

      var colors = new HashSet<int>();
      int nonBlack = 0;
      int nonWhite = 0;
      int rowStride = 1 + w * 3;
      byte[] rawScanlines = new byte[rowStride * h];

      for (int y = 0; y < h; y++) {
        int dstRow = y * rowStride;
        rawScanlines[dstRow] = 0; // PNG filter type 0 (None)
        int srcRow = y * w * 4;
        for (int x = 0; x < w; x++) {
          int si = srcRow + x * 4;
          byte b = bgra[si];
          byte g = bgra[si + 1];
          byte r = bgra[si + 2];
          int di = dstRow + 1 + x * 3;
          rawScanlines[di] = r;
          rawScanlines[di + 1] = g;
          rawScanlines[di + 2] = b;

          if ((r | g | b) != 0) {
            nonBlack++;
          }
          if (r != 255 || g != 255 || b != 255) {
            nonWhite++;
          }
          if (colors.Count < 256) {
            colors.Add((r << 16) | (g << 8) | b);
          }
        }
      }

      byte[] png = EncodeRgbPng(w, h, rawScanlines);
      File.WriteAllBytes(outPath, png);

      res.Ok = true;
      res.Width = w;
      res.Height = h;
      res.BytesWritten = png.LongLength;
      res.DistinctColors = colors.Count;
      res.NonBlackPixels = nonBlack;
      res.NonWhitePixels = nonWhite;
      return res;
    } finally {
      if (oldObj != IntPtr.Zero && memDc != IntPtr.Zero) {
        SelectObject(memDc, oldObj);
      }
      if (hBmp != IntPtr.Zero) {
        DeleteObject(hBmp);
      }
      if (memDc != IntPtr.Zero) {
        DeleteDC(memDc);
      }
      ReleaseDC(IntPtr.Zero, screenDc);
    }
  }

  private static byte[] EncodeRgbPng(int width, int height, byte[] rawScanlines) {
    using (var ms = new MemoryStream()) {
      ms.Write(new byte[] { 137, 80, 78, 71, 13, 10, 26, 10 }, 0, 8);

      byte[] ihdr = new byte[13];
      WriteBe32(ihdr, 0, (uint)width);
      WriteBe32(ihdr, 4, (uint)height);
      ihdr[8] = 8;  // bit depth
      ihdr[9] = 2;  // color type: RGB
      ihdr[10] = 0; // compression
      ihdr[11] = 0; // filter
      ihdr[12] = 0; // interlace
      WriteChunk(ms, "IHDR", ihdr);

      byte[] zlibData = ZlibCompress(rawScanlines);
      WriteChunk(ms, "IDAT", zlibData);
      WriteChunk(ms, "IEND", new byte[0]);
      return ms.ToArray();
    }
  }

  private static byte[] ZlibCompress(byte[] raw) {
    using (var ms = new MemoryStream()) {
      // RFC 1950 zlib header: CMF=0x78 (deflate, 32K window), FLG=0x9C (default).
      ms.WriteByte(0x78);
      ms.WriteByte(0x9C);
      using (var ds = new DeflateStream(ms, CompressionLevel.Optimal, true)) {
        ds.Write(raw, 0, raw.Length);
      }
      uint s1 = 1;
      uint s2 = 0;
      for (int i = 0; i < raw.Length; i++) {
        s1 = (s1 + raw[i]) % 65521u;
        s2 = (s2 + s1) % 65521u;
      }
      uint adler = (s2 << 16) | s1;
      byte[] tail = new byte[4];
      WriteBe32(tail, 0, adler);
      ms.Write(tail, 0, 4);
      return ms.ToArray();
    }
  }

  private static void WriteChunk(Stream s, string type, byte[] data) {
    byte[] lenBytes = new byte[4];
    WriteBe32(lenBytes, 0, (uint)data.Length);
    s.Write(lenBytes, 0, 4);

    byte[] typeBytes = Encoding.ASCII.GetBytes(type);
    s.Write(typeBytes, 0, 4);
    if (data.Length > 0) {
      s.Write(data, 0, data.Length);
    }

    uint crc = 0xFFFFFFFFu;
    crc = UpdateCrc32(crc, typeBytes);
    crc = UpdateCrc32(crc, data);
    crc ^= 0xFFFFFFFFu;

    byte[] crcBytes = new byte[4];
    WriteBe32(crcBytes, 0, crc);
    s.Write(crcBytes, 0, 4);
  }

  private static uint UpdateCrc32(uint crc, byte[] buf) {
    for (int i = 0; i < buf.Length; i++) {
      crc ^= buf[i];
      for (int bit = 0; bit < 8; bit++) {
        crc = ((crc & 1u) != 0) ? ((crc >> 1) ^ 0xEDB88320u) : (crc >> 1);
      }
    }
    return crc;
  }

  private static void WriteBe32(byte[] dst, int offset, uint val) {
    dst[offset] = (byte)((val >> 24) & 0xFF);
    dst[offset + 1] = (byte)((val >> 16) & 0xFF);
    dst[offset + 2] = (byte)((val >> 8) & 0xFF);
    dst[offset + 3] = (byte)(val & 0xFF);
  }
}
'@
}

function Get-BundledPythonPids([string]$ExpectedPythonPath) {
  $fullWant = [IO.Path]::GetFullPath($ExpectedPythonPath)
  $pids = New-Object System.Collections.Generic.List[uint32]
  foreach ($proc in @([System.Diagnostics.Process]::GetProcessesByName("python"))) {
    try {
      $exePath = $null
      try { $exePath = $proc.MainModule.FileName } catch { $exePath = $null }
      if (-not $exePath) {
        $cim = Get-CimInstance -ClassName Win32_Process -Filter "ProcessId = $($proc.Id)" -ErrorAction SilentlyContinue
        if ($cim) { $exePath = $cim.ExecutablePath }
      }
      if ($exePath -and ([IO.Path]::GetFullPath($exePath) -ieq $fullWant)) {
        $pids.Add([uint32]$proc.Id)
      }
    } catch {
      # Process exited during enumeration; ignore.
    } finally {
      $proc.Dispose()
    }
  }
  return @($pids.ToArray())
}

function Stop-FreefallGuiCleanly(
  [System.Diagnostics.Process]$Proc,
  [IntPtr]$TrayHwnd,
  [IntPtr]$UiHwnd,
  [int]$TimeoutMs,
  [string]$PhaseName
) {
  if ($Proc.HasExited) { return }
  [uint32]$ownerPid = 0
  [uint32]$uiTid = 0
  if ($TrayHwnd -ne [IntPtr]::Zero) {
    $uiTid = [FreefallMsiWin32]::GetThreadAndPid($TrayHwnd, [ref]$ownerPid)
    if ($ownerPid -ne [uint32]$Proc.Id) { $uiTid = 0 }
  }
  if ($uiTid -eq 0 -and $UiHwnd -ne [IntPtr]::Zero) {
    $uiTid = [FreefallMsiWin32]::GetThreadAndPid($UiHwnd, [ref]$ownerPid)
    if ($ownerPid -ne [uint32]$Proc.Id) { $uiTid = 0 }
  }
  if ($uiTid -ne 0) {
    [void][FreefallMsiWin32]::PostQuitToThread($uiTid)
  } elseif ($UiHwnd -ne [IntPtr]::Zero) {
    [void][FreefallMsiWin32]::PostClose($UiHwnd)
  }
  if (-not $Proc.WaitForExit($TimeoutMs)) {
    throw "$PhaseName`: installed Freefall.exe (pid $($Proc.Id)) did not exit cleanly within ${TimeoutMs}ms"
  }
  if ($Proc.ExitCode -ne 0) {
    throw "$PhaseName`: installed Freefall.exe exited with code $($Proc.ExitCode), expected 0"
  }
}

$PrevStateDir = $env:FREEFALL_STATE_DIR
$PrevFreefallPython = $env:FREEFALL_PYTHON

# Phase 1: Default first-run launch (0 args, settings.json absent -> Onboarding)
$StateDir1 = Join-Path $env:TEMP ("freefall-msi-firstrun-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $StateDir1 | Out-Null
$p1 = $null
$p2 = $null
try {
  $env:FREEFALL_STATE_DIR = $StateDir1
  Remove-Item Env:FREEFALL_PYTHON -ErrorAction SilentlyContinue

  $sw1 = [System.Diagnostics.Stopwatch]::StartNew()
  $p1 = Start-Process -FilePath $WantApp -WorkingDirectory $InstallDir -PassThru
  $trayHwnd1 = [IntPtr]::Zero
  $onboardingWin = $null
  $deadline1 = [DateTime]::UtcNow.AddSeconds(8)

  while ([DateTime]::UtcNow -lt $deadline1) {
    if ($p1.HasExited) {
      throw "first-run: installed Freefall.exe exited prematurely with code $($p1.ExitCode)"
    }
    $p1Pids = [uint32[]]@([uint32]$p1.Id)
    $consoleCount = [FreefallMsiWin32]::CountConsoleWindows($p1Pids)
    if ($consoleCount -gt 0) {
      throw "first-run: installed Freefall.exe owns $consoleCount ConsoleWindowClass window(s) (expected 0)"
    }
    $candidateTray = [FreefallMsiWin32]::FindWindowByClass("FreefallTrayHostWindow")
    if ($candidateTray -ne [IntPtr]::Zero) {
      [uint32]$trayPid = 0
      [void][FreefallMsiWin32]::GetThreadAndPid($candidateTray, [ref]$trayPid)
      if ($trayPid -eq [uint32]$p1.Id) { $trayHwnd1 = $candidateTray }
    }
    $wins = [FreefallMsiWin32]::EnumWindowsForPids($p1Pids)
    $onboardingWin = $wins | Where-Object {
      $_.ClassName -eq "FreefallUiHostWindow" -and
      $_.Visible -and
      $_.Title -eq "Freefall" -and
      $_.Width -ge 700 -and
      $_.Height -ge 680
    } | Select-Object -First 1
    if ($trayHwnd1 -ne [IntPtr]::Zero -and $null -ne $onboardingWin) { break }
    Start-Sleep -Milliseconds 100
  }
  $sw1.Stop()

  if ($trayHwnd1 -eq [IntPtr]::Zero) {
    throw "first-run: FreefallTrayHostWindow was not registered within 8s"
  }
  if ($null -eq $onboardingWin) {
    throw "first-run: visible FreefallUiHostWindow ('Freefall', >=700x680) did not open within 8s"
  }
  if ([FreefallMsiWin32]::CountConsoleWindows([uint32[]]@([uint32]$p1.Id)) -ne 0) {
    throw "first-run: ConsoleWindowClass detected on installed Freefall.exe"
  }
  Write-Host "first-run GUI: PASS in $($sw1.ElapsedMilliseconds)ms (hwnd=$($onboardingWin.Hwnd), $($onboardingWin.Width)x$($onboardingWin.Height), 0 console windows)"

  # Second-instance reopen proof (0 args): must signal primary and exit 0 within 5s.
  $p2 = Start-Process -FilePath $WantApp -WorkingDirectory $InstallDir -PassThru
  if (-not $p2.WaitForExit(5000)) {
    throw "second-instance: second Freefall.exe (pid $($p2.Id)) did not exit within 5s"
  }
  if ($p2.ExitCode -ne 0) {
    throw "second-instance: second Freefall.exe exited with code $($p2.ExitCode), expected 0"
  }
  if ($p1.HasExited) {
    throw "second-instance: primary Freefall.exe exited unexpectedly after second launch"
  }
  if ([FreefallMsiWin32]::CountConsoleWindows([uint32[]]@([uint32]$p1.Id)) -ne 0) {
    throw "second-instance: ConsoleWindowClass detected after reopen"
  }
  Write-Host "second-instance reopen: PASS (second exited 0, primary pid $($p1.Id) stayed alive)"

  Stop-FreefallGuiCleanly -Proc $p1 -TrayHwnd $trayHwnd1 -UiHwnd $onboardingWin.Hwnd -TimeoutMs 5000 -PhaseName "first-run"
  Write-Host "first-run clean quit: PASS"
} finally {
  if ($null -ne $p2 -and -not $p2.HasExited) { try { $p2.Kill() } catch {} }
  if ($null -ne $p1 -and -not $p1.HasExited) { try { $p1.Kill() } catch {} }
  if (Test-Path -LiteralPath $StateDir1) { Remove-Item -LiteralPath $StateDir1 -Recurse -Force -ErrorAction SilentlyContinue }
  if ([string]::IsNullOrEmpty($PrevStateDir)) { Remove-Item Env:FREEFALL_STATE_DIR -ErrorAction SilentlyContinue } else { $env:FREEFALL_STATE_DIR = $PrevStateDir }
  if ([string]::IsNullOrEmpty($PrevFreefallPython)) { Remove-Item Env:FREEFALL_PYTHON -ErrorAction SilentlyContinue } else { $env:FREEFALL_PYTHON = $PrevFreefallPython }
}

# Phase 2: Onboarded installed launch (0 args) + real bundled Python brain + live PrintWindow HWND capture
$StateDir2 = Join-Path $env:TEMP ("freefall-msi-onboarded-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $StateDir2 | Out-Null
$PopoverPng = Join-Path $Logs "msi-live-popover-hwnd.png"
if (Test-Path -LiteralPath $PopoverPng) { Remove-Item -LiteralPath $PopoverPng -Force }
$p3 = $null
try {
  # PersistedSettings uses camelCase keys: seeFreefall=true maps to let_model_see_freefall=true
  # (disabling WDA_EXCLUDEFROMCAPTURE so PrintWindow captures real visible pixels), and
  # autoStartBrain=true starts the installed bundled Python brain automatically.
  $settingsJson = @'
{
  "onboarded": true,
  "provider": "Demo",
  "model": "demo",
  "autoStartBrain": true,
  "seeFreefall": true,
  "disclosureRecipients": []
}
'@
  [IO.File]::WriteAllText((Join-Path $StateDir2 "settings.json"), $settingsJson, (New-Object System.Text.UTF8Encoding($false)))

  $env:FREEFALL_STATE_DIR = $StateDir2
  Remove-Item Env:FREEFALL_PYTHON -ErrorAction SilentlyContinue

  $sw2 = [System.Diagnostics.Stopwatch]::StartNew()
  $p3 = Start-Process -FilePath $WantApp -WorkingDirectory $InstallDir -PassThru
  $trayHwnd2 = [IntPtr]::Zero
  $popoverWin = $null
  $brainPids = @()
  $deadline2 = [DateTime]::UtcNow.AddSeconds(15)

  while ([DateTime]::UtcNow -lt $deadline2) {
    if ($p3.HasExited) {
      throw "onboarded: installed Freefall.exe exited prematurely with code $($p3.ExitCode)"
    }
    $candidateTray = [FreefallMsiWin32]::FindWindowByClass("FreefallTrayHostWindow")
    if ($candidateTray -ne [IntPtr]::Zero) {
      [uint32]$trayPid = 0
      [void][FreefallMsiWin32]::GetThreadAndPid($candidateTray, [ref]$trayPid)
      if ($trayPid -eq [uint32]$p3.Id) { $trayHwnd2 = $candidateTray }
    }
    $wins = [FreefallMsiWin32]::EnumWindowsForPids([uint32[]]@([uint32]$p3.Id))
    $popoverWin = $wins | Where-Object {
      $_.ClassName -eq "FreefallUiHostWindow" -and
      $_.Visible -and
      $_.Title -eq "Freefall" -and
      $_.Width -ge 340 -and
      $_.Height -ge 150
    } | Select-Object -First 1
    $brainPids = @(Get-BundledPythonPids -ExpectedPythonPath $Python)
    $allPids = [uint32[]](@([uint32]$p3.Id) + @($brainPids))
    $consoleCount = [FreefallMsiWin32]::CountConsoleWindows($allPids)
    if ($consoleCount -gt 0) {
      throw "onboarded: Freefall.exe or bundled python.exe owns $consoleCount ConsoleWindowClass window(s) (expected 0)"
    }
    if ($trayHwnd2 -ne [IntPtr]::Zero -and $null -ne $popoverWin -and $brainPids.Count -ge 1) { break }
    Start-Sleep -Milliseconds 150
  }
  $sw2.Stop()

  if ($trayHwnd2 -eq [IntPtr]::Zero) {
    throw "onboarded: FreefallTrayHostWindow was not registered within 15s"
  }
  if ($null -eq $popoverWin) {
    throw "onboarded: visible 360px Command Box Popover (FreefallUiHostWindow) did not appear within 15s"
  }
  if ($brainPids.Count -lt 1) {
    throw "onboarded: bundled $Python child process did not start within 15s"
  }
  $allPids = [uint32[]](@([uint32]$p3.Id) + @($brainPids))
  if ([FreefallMsiWin32]::CountConsoleWindows($allPids) -ne 0) {
    throw "onboarded: ConsoleWindowClass detected on Freefall.exe or bundled python.exe"
  }

  # Capture real live HWND screenshot via PrintWindow (PW_RENDERFULLCONTENT=2).
  # Retry briefly so the first Direct2D/GDI WM_PAINT frame has finished compositing.
  $capture = $null
  $capDeadline = [DateTime]::UtcNow.AddSeconds(3)
  while ([DateTime]::UtcNow -lt $capDeadline) {
    $capture = [FreefallMsiWin32]::CaptureWindowPng($popoverWin.Hwnd, $PopoverPng)
    if ($capture.Ok -and $capture.BytesWritten -gt 3072 -and $capture.DistinctColors -ge 8 -and $capture.NonBlackPixels -gt 0 -and $capture.NonWhitePixels -gt 0) {
      break
    }
    Start-Sleep -Milliseconds 200
  }
  if ($null -eq $capture -or -not $capture.Ok) {
    $err = if ($null -ne $capture) { $capture.Error } else { "unknown" }
    throw "onboarded: PrintWindow capture failed: $err"
  }
  if (-not (Test-Path -LiteralPath $PopoverPng)) {
    throw "onboarded: live HWND PNG was not written to $PopoverPng"
  }
  $pngSize = (Get-Item -LiteralPath $PopoverPng).Length
  if ($pngSize -le 3072) {
    throw "onboarded: live HWND PNG is too small ($pngSize bytes, expected > 3072 bytes)"
  }
  if ($capture.DistinctColors -lt 8 -or $capture.NonBlackPixels -eq 0 -or $capture.NonWhitePixels -eq 0) {
    throw "onboarded: live HWND PNG appears uniform/blank (distinctColors=$($capture.DistinctColors), nonBlack=$($capture.NonBlackPixels), nonWhite=$($capture.NonWhitePixels))"
  }
  Write-Host "onboarded live GUI + bundled brain: PASS in $($sw2.ElapsedMilliseconds)ms (popover=$($capture.Width)x$($capture.Height), png=${pngSize}B, colors=$($capture.DistinctColors), brainPids=$($brainPids -join ','), 0 console windows)"

  # Clean quit: both Freefall.exe and bundled brain\python\python.exe must exit within 8s.
  $quitDeadline = [DateTime]::UtcNow.AddSeconds(8)
  Stop-FreefallGuiCleanly -Proc $p3 -TrayHwnd $trayHwnd2 -UiHwnd $popoverWin.Hwnd -TimeoutMs 8000 -PhaseName "onboarded"
  while ([DateTime]::UtcNow -lt $quitDeadline) {
    $remaining = @(Get-BundledPythonPids -ExpectedPythonPath $Python)
    if ($remaining.Count -eq 0) { break }
    Start-Sleep -Milliseconds 150
  }
  $orphans = @(Get-BundledPythonPids -ExpectedPythonPath $Python)
  if ($orphans.Count -gt 0) {
    throw "onboarded: orphan bundled python.exe process(es) still running after quit: $($orphans -join ',')"
  }
  Write-Host "onboarded clean teardown: PASS (0 orphan processes)"
} finally {
  if ($null -ne $p3 -and -not $p3.HasExited) { try { $p3.Kill() } catch {} }
  foreach ($orphanPid in @(Get-BundledPythonPids -ExpectedPythonPath $Python)) {
    try { Stop-Process -Id $orphanPid -Force -ErrorAction SilentlyContinue } catch {}
  }
  if (Test-Path -LiteralPath $StateDir2) { Remove-Item -LiteralPath $StateDir2 -Recurse -Force -ErrorAction SilentlyContinue }
  if ([string]::IsNullOrEmpty($PrevStateDir)) { Remove-Item Env:FREEFALL_STATE_DIR -ErrorAction SilentlyContinue } else { $env:FREEFALL_STATE_DIR = $PrevStateDir }
  if ([string]::IsNullOrEmpty($PrevFreefallPython)) { Remove-Item Env:FREEFALL_PYTHON -ErrorAction SilentlyContinue } else { $env:FREEFALL_PYTHON = $PrevFreefallPython }
}

Write-Host "uninstall"
Invoke-Msiexec @("/x", "`"$Msi`"", "/qn", "/norestart", "/l*v", "`"$(Join-Path $Logs 'uninstall.log')`"")
if (Get-AppsEntry) { throw "Apps and features still lists Freefall after uninstall" }
if (Test-Path -LiteralPath $Shortcut) { throw "the Start menu entry is still there after uninstall" }
if (Test-Path -LiteralPath $TerminalShortcut) { throw "the Start menu terminal entry is still there after uninstall" }
if (Test-Path -LiteralPath $InstallDir) { throw "$InstallDir is still there after uninstall" }
if ((Get-MachinePathEntries) -contains $BinDir) { throw "machine PATH still has $BinDir after uninstall" }
Write-Host "install check: PASS"
